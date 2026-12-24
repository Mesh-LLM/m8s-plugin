//! Operator-selected, single-use Nebius qualification. No long-lived booking.
use super::*;

pub(super) const SCHEMA: &str = "m8s.nebius-qualification/v1";

fn text<'a>(value: &'a Value, name: &str) -> Result<&'a str> {
    value[name]
        .as_str()
        .filter(|v| !v.is_empty())
        .context("Missing Nebius plan field")
}

fn args(plan: &Value, command: &str) -> Result<Vec<String>> {
    let mut args = vec!["prototype".into(), "nebius".into(), command.into()];
    for name in [
        "profile",
        "credential_file",
        "service_account",
        "key_id",
        "project",
        "tenant",
        "image",
        "subnet",
    ] {
        let option = if name == "credential_file" {
            "private-key".to_owned()
        } else {
            name.replace('_', "-")
        };
        args.push(format!("--{option}={}", text(plan, name)?));
    }
    Ok(args)
}

fn terms(plan: &Value) -> Result<(u64, u64, u64, u64)> {
    let (id, hourly) = match text(plan, "profile")? {
        "b300" => (1, 9_500_000u64),
        "rtx6000" => (2, 1_800_000u64),
        "rtx6000-uk" => (3, 1_800_000u64),
        _ => anyhow::bail!("Invalid Nebius profile"),
    };
    let budget = plan["budget_micro_usd"]
        .as_u64()
        .context("Missing attempt budget")?;
    let additional = plan["additional_micro_usd"]
        .as_u64()
        .context("Missing additional reserve")?;
    let reserve = (hourly / 2)
        .checked_add(additional)
        .context("Invalid reserve")?;
    ensure!(
        additional >= 6225 && reserve <= budget && budget <= 6_000_000,
        "Invalid bounded Nebius quote"
    );
    Ok((id, hourly, reserve, budget))
}

const GGUF: &str = "322e194ff79741c7baa497c240f677f54b201b0efab44ca8e50f122b39123482";

fn valid_completion(facts: &Value) -> bool {
    let digest = |key: &str| {
        facts[key]
            .as_str()
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    facts["gguf_sha256"] == GGUF
        && digest("hosted_name_sha256")
        && digest("answer_sha256")
        && facts["error"] == false
        && facts["answer_bytes"]
            .as_u64()
            .is_some_and(|n| (1..=32768).contains(&n))
        && ["single_choice", "index_zero", "assistant", "finished"]
            .iter()
            .all(|key| facts[*key] == true)
}

fn status(c: &Config, directory: &Path, intent: &Path) -> Value {
    let load = |name: &str| read(&directory.join(name)).unwrap_or(Value::Null);
    let record = read(intent).unwrap_or(Value::Null);
    let plan = load("plan.json");
    let cleanup = load("cleanup-evidence.json");
    let evidence = load("inference-evidence.json");
    let instance = load("instance.json");
    let bound = record["quote_id"].is_string()
        && record["quote_id"] == plan["operator_quote"]
        && plan["schema"] == "m8s.nebius-stock-plan/v0"
        && plan["owner"].is_string()
        && plan["project"] == c.plan["project"]
        && plan["worker_image"] == c.plan["worker_image"]
        && plan["profile"] == c.plan["profile"]
        && plan["target_node"] == record["target_node"]
        && plan["target_mesh"] == record["target_mesh"];
    let removed = bound
        && cleanup["owner"] == plan["owner"]
        && cleanup["schema"] == "m8s.nebius-smoke-cleanup/v1"
        && cleanup["provider_confirmed_absent"] == true;
    let verified = removed
        && instance["owner"] == plan["owner"]
        && instance["id"].is_string()
        && instance["id"] == evidence["instance_id"]
        && cleanup["exact_resources"]["instances"]
            .as_array()
            .is_some_and(|ids| ids.len() == 1 && ids[0] == instance["id"])
        && evidence["schema"] == "m8s.nebius-token-inference/v0"
        && evidence["image"] == plan["worker_image"]
        && evidence["mesh_id"] == plan["target_mesh"]
        && evidence["success"] == true
        && valid_completion(&evidence["completion"])
        && evidence["gpu_residency_observed"] == true
        && evidence["certificate_verified"] == false;
    json!({"attempt_consumed":intent.exists(),"provider_confirmed_removed":removed,
        "removal_requested":c.root.join("down-requested").exists(),"ready":false,
        "inference_verified":verified,"provider_configured":provider_configured(&c.plan)})
}

pub(super) async fn execute(c: &Config, request: Request) -> Result<Value> {
    let plan = &c.plan;
    let intent = c.root.join("operator-intent.json");
    let directory = Path::new(text(plan, "directory")?);
    ensure!(
        directory.is_absolute(),
        "Absolute Nebius directory required"
    );
    let result = match request {
        Request::Status {} => status(c, directory, &intent),
        Request::Remove {} => {
            ensure!(intent.try_exists()?, "No Nebius attempt");
            let stop = c.root.join("down-requested");
            if !stop.try_exists()? {
                write_new(&stop, &json!({"requested":true}))?;
            }
            if directory.join("launch-intent.json").try_exists()?
                && !directory.join("cleanup-evidence.json").try_exists()?
            {
                let record = read(&intent)?;
                let mut child = tokio::process::Command::new(&c.cli)
                    .args(["prototype", "nebius", "recover", "--directory"])
                    .arg(directory)
                    .arg("--control-directory")
                    .arg(&c.root)
                    .arg("--operator-quote")
                    .arg(text(&record, "quote_id")?)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?;
                tokio::spawn(async move {
                    let _ = child.wait().await;
                });
            }
            json!({"removal_requested":true,"removed":false})
        }
        _ => {
            ensure!(
                !intent.try_exists()?
                    && !directory.try_exists()?
                    && !c.root.join("down-requested").try_exists()?,
                "Attempt already consumed"
            );
            let (id, hourly, reserve, budget) = terms(plan)?;
            let target = c.target()?;
            ensure!(
                target["schema"] == "m8s.token-target/v0"
                    && target["admission"] == "token-only-provider-trusted",
                "Explicit token-only target required"
            );
            let selected = verify_target(&target).await?;
            ensure!(
                selected["is_host"] == false
                    && selected["peers"].as_array().is_some_and(Vec::is_empty),
                "Passive isolated owner required"
            );
            match request {
                Request::Offers {} | Request::Quote { .. } => {
                    let live = c.cli(args(plan, "preflight")?).await?;
                    ensure!(
                        live["authenticated"] == true
                            && live["gpu_quota_available"] == true
                            && live["inventory_counts"]
                                == json!({"instances":0,"disks":0,"allocations":0}),
                        "Incomplete Nebius preflight"
                    );
                    let offer = json!({"offer_id":id,"machine_id":0,"profile":plan["profile"],"gpu_count":1,
                        "compute_micro_usd_per_hour":hourly,"capacity_reserved":false});
                    if let Request::Quote {
                        offer_id,
                        machine_id,
                    } = request
                    {
                        ensure!(offer_id == id && machine_id == 0, "Unknown Nebius profile");
                        let mut nonce = [0u8; 32];
                        getrandom::fill(&mut nonce)
                            .map_err(|_| anyhow::anyhow!("Randomness unavailable"))?;
                        let key: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
                        let expires = now() + 30;
                        write_new(
                            &c.root.join(format!("quote-{key}.json")),
                            &json!({"quote_id":key,"expires_at":expires,"plan":plan,"target":target}),
                        )?;
                        json!({"quote_id":key,"expires_at":expires,"prices":offer,"estimated_reserve_micro_usd":reserve,"cap_micro_usd":budget})
                    } else {
                        json!({"offers":[offer]})
                    }
                }
                Request::Launch { quote_id } => {
                    ensure!(
                        quote_id.len() == 64 && quote_id.bytes().all(|b| b.is_ascii_hexdigit()),
                        "Invalid quote"
                    );
                    let quote = read(&c.root.join(format!("quote-{quote_id}.json")))?;
                    ensure!(
                        quote["quote_id"] == quote_id
                            && quote["expires_at"].as_u64().is_some_and(|t| t > now())
                            && quote["plan"] == *plan
                            && quote["target"] == target,
                        "Expired or changed quote"
                    );
                    let mut command = args(plan, "mesh")?;
                    for name in [
                        "token_target",
                        "directory",
                        "worker_image",
                        "authorization",
                        "control_directory",
                    ] {
                        command.push(format!(
                            "--{}={}",
                            name.replace('_', "-"),
                            text(plan, name)?
                        ));
                    }
                    if let Some(archive) = plan.get("worker_archive") {
                        command.push(format!(
                            "--worker-archive={}",
                            archive.as_str().context("Invalid archive")?
                        ));
                    }
                    command.extend([
                        format!("--expected-node={}", text(&target, "node_id")?),
                        format!("--expected-mesh={}", text(&target, "mesh_id")?),
                        format!("--operator-quote={quote_id}"),
                        format!("--budget-micro-usd={budget}"),
                        format!("--additional-micro-usd={}", reserve - hourly / 2),
                    ]);
                    let log = fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(c.root.join("operator.log"))?;
                    write_new(
                        &intent,
                        &json!({"quote_id":quote_id,"target_node":target["node_id"],"target_mesh":target["mesh_id"],"created_at":now()}),
                    )?;
                    fs::File::open(&c.root)?.sync_all()?;
                    let mut child = tokio::process::Command::new(&c.cli)
                        .args(command)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(log)
                        .spawn()?;
                    tokio::spawn(async move {
                        let _ = child.wait().await;
                    });
                    json!({"accepted":true,"ready":false})
                }
                _ => unreachable!(),
            }
        }
    };
    let mut result = result;
    result["provider"] = json!("nebius");
    result["qualification_only"] = json!(true);
    result["certificate_verified"] = json!(false);
    result["admission"] = json!("token-only-provider-trusted");
    Ok(json!({"schema":"m8s.operator/v0","result":result}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn bounded_fixed_profiles() {
        let mut plan =
            json!({"profile":"rtx6000","budget_micro_usd":1250000,"additional_micro_usd":350000});
        assert_eq!(terms(&plan).unwrap(), (2, 1800000, 1250000, 1250000));
        plan["profile"] = json!("rtx6000-uk");
        assert_eq!(terms(&plan).unwrap(), (3, 1800000, 1250000, 1250000));
        plan["profile"] = json!("b300");
        assert!(terms(&plan).is_err());
        plan["budget_micro_usd"] = json!(5100000);
        assert_eq!(terms(&plan).unwrap().0, 1);
        plan["additional_micro_usd"] = json!(u64::MAX);
        assert!(terms(&plan).is_err());
    }

    #[tokio::test]
    async fn one_quote_one_launch_and_exact_receipts() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let cli = root.join("controller");
        let attempt = root.join("attempt");
        let target = root.join("target");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        write_new(&target,&json!({"schema":"m8s.token-target/v0","admission":"token-only-provider-trusted","node_id":"node","mesh_id":"mesh","console_port":port})).unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().unwrap();
                let mut buf = [0; 4096];
                let _ = socket.read(&mut buf).unwrap();
                let body = r#"{"node_id":"node","mesh_id":"mesh","is_host":false,"peers":[]}"#;
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .unwrap();
            }
        });
        fs::write(&cli,r#"#!/bin/sh
test "$1" = prototype && test "$2" = nebius || exit 1
if test "$3" = preflight; then
echo '{"authenticated":true,"gpu_quota_available":true,"inventory_counts":{"instances":0,"disks":0,"allocations":0}}'
elif test "$3" = recover; then
test "$4" = --directory && test "$6" = --control-directory && test "$8" = --operator-quote || exit 1
printf '%s' "$9" > "$7/recovered"
else
test "$3" = mesh || exit 1
echo "synthetic preflight refusal" >&2
fi
"#).unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
        let plan = json!({"schema":SCHEMA,"token_target":target,"control_directory":root,"directory":attempt,
            "profile":"rtx6000","budget_micro_usd":1250000,"additional_micro_usd":350000,
            "credential_file":"/synthetic/key","service_account":"account","key_id":"key","project":"project",
            "tenant":"tenant","subnet":"subnet","image":"boot","worker_image":"worker","authorization":"approval"});
        let c = Config {
            cli,
            plan,
            root: root.clone(),
        };
        let q = execute_config(
            &c,
            Request::Quote {
                offer_id: 2,
                machine_id: 0,
            },
        )
        .await
        .unwrap();
        assert!(!q.to_string().contains("synthetic"));
        let id = q["result"]["quote_id"].as_str().unwrap().to_owned();
        execute_config(
            &c,
            Request::Launch {
                quote_id: id.clone(),
            },
        )
        .await
        .unwrap();
        server.join().unwrap();
        let log = root.join("operator.log");
        assert_eq!(
            fs::metadata(&log).unwrap().permissions().mode() & 0o777,
            0o600
        );
        for _ in 0..100 {
            if fs::read_to_string(&log)
                .unwrap()
                .contains("synthetic preflight refusal")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            fs::read_to_string(&log)
                .unwrap()
                .contains("synthetic preflight refusal")
        );
        assert!(
            !execute_config(&c, Request::Status {})
                .await
                .unwrap()
                .to_string()
                .contains("synthetic preflight refusal")
        );
        assert!(
            execute_config(
                &c,
                Request::Launch {
                    quote_id: id.clone()
                }
            )
            .await
            .is_err()
        );
        execute_config(&c, Request::Remove {}).await.unwrap();
        assert!(root.join("down-requested").exists());
        fs::create_dir(&attempt).unwrap();
        write_new(
            &attempt.join("launch-intent.json"),
            &json!({"owner":"owner"}),
        )
        .unwrap();
        execute_config(&c, Request::Remove {}).await.unwrap();
        for _ in 0..100 {
            if fs::read_to_string(root.join("recovered")).is_ok_and(|v| v == id) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(fs::read_to_string(root.join("recovered")).unwrap(), id);
        write_new(&attempt.join("plan.json"),&json!({"schema":"m8s.nebius-stock-plan/v0","operator_quote":id,"target_node":"node","target_mesh":"mesh","owner":"owner","project":"project","worker_image":"worker","profile":"rtx6000"})).unwrap();
        write_new(
            &attempt.join("instance.json"),
            &json!({"id":"vm","owner":"owner"}),
        )
        .unwrap();
        let mut completion = json!({
            "gguf_sha256": GGUF, "hosted_name_sha256":"a".repeat(64),
            "answer_sha256":"b".repeat(64), "answer_bytes":24, "error":false,
            "single_choice":true, "index_zero":true, "assistant":true, "finished":true
        });
        write_new(
            &attempt.join("inference-evidence.json"),
            &json!({
                "schema":"m8s.nebius-token-inference/v0", "success":true,
                "instance_id":"vm", "image":"worker", "mesh_id":"mesh",
                "gpu_residency_observed":true, "certificate_verified":false,
                "completion":completion
            }),
        )
        .unwrap();
        for key in [
            "gguf_sha256",
            "hosted_name_sha256",
            "answer_bytes",
            "error",
            "assistant",
        ] {
            let field = completion[key].take();
            assert!(!valid_completion(&completion));
            completion[key] = field;
        }
        let path = attempt.join("cleanup-evidence.json");
        for (vm, ok) in [("other", false), ("vm", true)] {
            write_new(&path,&json!({"schema":"m8s.nebius-smoke-cleanup/v1","owner":"owner","provider_confirmed_absent":true,"exact_resources":{"instances":[vm]}})).unwrap();
            let status = execute_config(&c, Request::Status {}).await.unwrap();
            assert_eq!(status["result"]["inference_verified"], ok);
            assert_eq!(status["result"]["ready"], false);
            fs::remove_file(&path).unwrap();
        }
    }
}
