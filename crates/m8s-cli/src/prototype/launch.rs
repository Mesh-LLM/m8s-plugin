//! Single paid attempt. Durable intent and independent cleanup precede create.
use super::attachment::{Attached, Client, Signer};
use super::owner::{self, OwnerClient, private_file, utc};
use m8s_bootstrap::{
    BundleSettings, EndpointId, LaunchBinding,
    mp001::{Mp001CertificateVerifier, Mp001TrustPin, signing::Mp001NodeSigner},
};
use m8s_provider::vast::{
    provision::{ProvisionPacket, ProvisioningSession},
    provision_protocol::{API_PORT, CONSOLE_PORT, CONTROL_BIND},
    readonly::{access::NodeAccess, launch::LaunchRequest, recovery::RecoveryIntent},
    watchdog::ArmedCleanup,
};
use m8s_secrets::SecretValue;
use m8sd::{
    Store,
    bootstrap_delivery::{
        DeliveryPlan,
        session::{BootstrapDirection, OwnerSessionPlan},
    },
    budget::*,
    nonce::{LaunchIdentity, ObservationStatus},
    operation::vast::{DispatchOutcome, VastExecutor},
};
use std::{
    fs,
    io::Read,
    num::NonZeroU64,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;
type Result<T> = std::result::Result<T, &'static str>;
const ERROR: &str = "prototype-launch-refused";
use super::demo_model::DemoModel;
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    schema: String,
    #[serde(default)]
    model: DemoModel,
    directory: PathBuf,
    #[serde(default)]
    control_directory: Option<PathBuf>,
    mesh: PathBuf,
    #[serde(default)]
    attachment: Option<PathBuf>,
    #[serde(default)]
    token_target: Option<PathBuf>,
    credential_file: PathBuf,
    image: String,
    offer_id: Option<NonZeroU64>,
    #[serde(default)]
    offer_machine_id: Option<NonZeroU64>,
    expected_account_id: u64,
    disk_gb: u32,
    owner: String,
    node_uid: String,
    tier: String,
    policy: AdminBudget,
    request: BudgetRequest,
}
// The operator selects the worker. Refuse known incompatible builds even
// when mirrored under another name. A valid pin alone cannot prove GPU support.
fn glimmer_image_candidate(image: &str) -> bool {
    let Some((_, digest)) = image.split_once("@sha256:") else {
        return false;
    };
    // Two SM120-only workers and the 0.81 build with a misplaced CUDA bundle.
    const INCOMPATIBLE: [&str; 3] = [
        "84d54fe349c24a214a53a691277831e6652234a375f25eb287a01f09ae4ea064",
        "35f7b629876cc888f951410485012799cb2c2fc4ca928a07f51aa531526e26e9",
        "3cb48cd1f73b1130c0a01978209f2d3bf0abb274d994b35f7112f1ba43e06562",
    ];
    !INCOMPATIBLE
        .iter()
        .any(|bad| digest.eq_ignore_ascii_case(bad))
}
fn load(path: &Path) -> Result<Plan> {
    let bytes = super::super::models::load_bytes(path).map_err(|_| ERROR)?;
    parse_plan(&bytes)
}
fn parse_plan(bytes: &[u8]) -> Result<Plan> {
    if bytes.len() > 32768 {
        return Err(ERROR);
    }
    let p: Plan = serde_json::from_slice(bytes).map_err(|_| ERROR)?;
    RecoveryIntent::new(&p.owner, &p.node_uid, &p.tier, &p.image).map_err(|_| ERROR)?;
    if (p.token_target.is_some()
        && (p.attachment.is_some() || !matches!(p.model, DemoModel::Qwen38 | DemoModel::Glimmer)))
        || (matches!(p.model, DemoModel::Glimmer)
            && (p.token_target.is_none()
                || p.tier != "glimmer-30b"
                || !glimmer_image_candidate(&p.image)))
        || !p.model.accepts_disk(p.disk_gb)
        || p.schema != "m8s.vast-demo/v1"
        || p.owner != p.policy.owner
        || p.owner != p.request.owner
        || p.node_uid != p.request.node_uid
        || attempt_allowance(
            p.policy.trial_all_in,
            p.policy.baseline.prior_lifetime_spent,
        )
        .is_err()
        || p.policy.max_instances != 1
        || p.request
            .quote
            .runtime_seconds
            .checked_add(p.request.quote.cleanup_seconds)
            .is_none_or(|v| v > 1800)
        || !p.directory.is_absolute()
        || !p.credential_file.is_absolute()
    {
        return Err(ERROR);
    }
    Ok(p)
}
// Retained historical reservations remain charged against the cumulative cap.
// Only the additional allowance is compared with today's spendable credits.
fn attempt_allowance(cumulative: u64, retained: u64) -> Result<u64> {
    cumulative
        .checked_sub(retained)
        .filter(|n| (1..=6_000_000).contains(n))
        .ok_or(ERROR)
}
// Explicitly selected dotenv file only. No environment search or shell evaluation.
fn credential(path: &Path) -> Result<SecretValue> {
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| ERROR)?;
    let m = f.metadata().map_err(|_| ERROR)?;
    if !m.is_file()
        || m.uid() != unsafe { libc::geteuid() }
        || m.mode() & 0o022 != 0
        || m.len() > 65536
        || m.nlink() != 1
    {
        return Err(ERROR);
    }
    let mut bytes = Zeroizing::new(Vec::new());
    f.take(65537).read_to_end(&mut bytes).map_err(|_| ERROR)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| ERROR)?;
    let mut found = None;
    for line in text.lines() {
        let line = line.trim().strip_prefix("export ").unwrap_or(line.trim());
        if let Some(value) = line.strip_prefix("VAST_API_KEY=") {
            if found.is_some() {
                return Err(ERROR);
            }
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
                .unwrap_or(value);
            if value.is_empty()
                || value.len() > 4096
                || !value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            {
                return Err(ERROR);
            }
            found = Some(SecretValue::new(value.as_bytes().to_vec()));
        }
    }
    found.ok_or(ERROR)
}
fn observation<'a>(
    p: &'a Plan,
    binding: &'a LaunchBinding,
    observed_at: i64,
) -> LaunchIdentity<'a> {
    LaunchIdentity {
        owner: &p.owner,
        node_uid: &p.node_uid,
        binding,
        observed_at,
        status: ObservationStatus::Complete,
    }
}
fn ssh_key(root: &Path) -> Result<String> {
    let key = root.join("provision-key");
    let status = Command::new("/usr/bin/ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "m8s-provision", "-f"])
        .arg(&key)
        .env_clear()
        .env("HOME", root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|_| ERROR)?;
    if !status.success() {
        return Err(ERROR);
    }
    let public = fs::read_to_string(root.join("provision-key.pub")).map_err(|_| ERROR)?;
    Ok(public
        .split_whitespace()
        .take(2)
        .collect::<Vec<_>>()
        .join(" "))
}
pub(super) fn check(args: &[String]) -> Result<()> {
    if args.len() != 2 || args[0] != "--plan" {
        return Err(ERROR);
    }
    let p = load(Path::new(&args[1]))?;
    super::demo_control::validate(&p.control_directory)
}
pub(super) fn run(args: &[String]) -> Result<()> {
    if args.len() != 2 || args[0] != "--plan" {
        return Err("invalid-prototype-launch-arguments");
    }
    let mut p = load(Path::new(&args[1]))?;
    super::demo_control::validate(&p.control_directory)?;
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&p.directory)
        .map_err(|_| ERROR)?;
    if p.directory.canonicalize().map_err(|_| ERROR)? != p.directory {
        return Err(ERROR);
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|_| ERROR)?;
    let signer_key = mesh_llm_identity::OwnerKeypair::generate();
    let owner_key = owner::fresh_key()?;
    let node_key = owner::fresh_key()?;
    let a = std::net::TcpListener::bind("127.0.0.1:0").map_err(|_| ERROR)?;
    let b = std::net::TcpListener::bind("127.0.0.1:0").map_err(|_| ERROR)?;
    let ports = (
        a.local_addr().map_err(|_| ERROR)?.port(),
        b.local_addr().map_err(|_| ERROR)?.port(),
    );
    drop((a, b));
    let mut client = if let Some(path) = &p.token_target {
        Client::Token(super::token_join::TokenClient::load(path)?)
    } else if let Some(path) = &p.attachment {
        Client::Attached(Attached::load(path)?)
    } else {
        let _enter = runtime.enter();
        Client::Dedicated(OwnerClient::start(
            &p.mesh,
            &p.directory.join("owner-client"),
            &signer_key,
            ports.0,
            ports.1,
            utc()? + 1800,
        )?)
    };
    let result = run_with_client(
        &mut p,
        &runtime,
        &signer_key,
        owner_key,
        node_key,
        &mut client,
    );
    let stopped = runtime.block_on(client.stop());
    let _ = fs::remove_file(p.directory.join("provision-key"));
    let evidence = result?;
    stopped?;
    private_file(
        &p.directory.join("demo-evidence.json"),
        &serde_json::to_vec_pretty(&evidence).map_err(|_| ERROR)?,
    )?;
    println!("{}", serde_json::to_string(&evidence).map_err(|_| ERROR)?);
    Ok(())
}
fn run_with_client(
    p: &mut Plan,
    runtime: &tokio::runtime::Runtime,
    signer_key: &mesh_llm_identity::OwnerKeypair,
    owner_key: iroh::SecretKey,
    node_key: iroh::SecretKey,
    client: &mut Client,
) -> Result<serde_json::Value> {
    let invite = runtime.block_on(client.invite())?;
    if p.control_directory.is_some() {
        private_file(
            &p.directory.join("desktop-owner.json"),
            &serde_json::to_vec(&client.desktop_attachment()).map_err(|_| ERROR)?,
        )?;
    }
    if matches!(client, Client::Token(_)) {
        eprintln!("prototype stage: token-owner-target-verified");
    } else {
        eprintln!("prototype stage: certified-owner-client-ready");
    }
    let ssh_public = ssh_key(&p.directory)?;
    eprintln!("prototype stage: provisioning-key-created");
    let key = credential(&p.credential_file)?;
    eprintln!("prototype stage: selected-credential-read");
    let mut preflight = m8s_provider::vast::readonly::preflight::PreflightHttps::new(|| {
        Ok(SecretValue::new(key.expose().to_vec()))
    })
    .map_err(|_| ERROR)?;
    eprintln!("prototype stage: provider-client-initialized");
    let fresh = preflight
        .observe_on_machine(
            p.expected_account_id,
            p.offer_id,
            p.disk_gb,
            p.model.requirements(),
            p.offer_machine_id,
        )
        .map_err(|_| {
            eprintln!("preflight stage: {}", preflight.last_stage());
            preflight
                .transport_failure()
                .unwrap_or(preflight.last_stage())
        })?;
    eprintln!("prototype stage: fresh-account-and-offer-qualified");
    if attempt_allowance(
        p.policy.trial_all_in,
        p.policy.baseline.prior_lifetime_spent,
    )? > fresh.available_credit_micro_usd
    {
        return Err("prototype-credit-below-attempt-cap");
    }
    // Only a fresh full empty inventory can refresh baseline currentness. Never
    // reset cumulative spent/reserved fields or silently extend approval dates.
    if p.policy.baseline.external_liability != ExternalLiability::NoneConfirmed {
        return Err(ERROR);
    }
    p.policy.baseline.observed_at = fresh.observed_at;
    p.policy.baseline.status = EvidenceStatus::Complete;
    p.policy.baseline.provenance = "vast-complete-empty-account-inventory".into();
    p.request.quote.observed_at = fresh.observed_at;
    p.request.quote.valid_until = fresh.observed_at
        + (p.request.quote.runtime_seconds + p.request.quote.cleanup_seconds) as i64
        + 30;
    p.request.quote.status = EvidenceStatus::Complete;
    p.request.quote.compute_unit = RateUnit::MicroUsdPerHour;
    p.request.quote.storage_unit = RateUnit::MicroUsdPerHour;
    p.request.quote.totals_unit = TotalUnit::MicroUsd;
    p.request.quote.compute_hourly = fresh.compute_micro_usd_per_hour;
    p.request.quote.storage_hourly = fresh.storage_micro_usd_per_hour;
    p.request.quote.transfer_total = fresh
        .transfer_micro_usd_per_gb
        .checked_mul(p.model.transfer_reserve_gb(p.disk_gb))
        .ok_or(ERROR)?;
    p.request.quote.provenance = "vast-on-demand-price-observed-model-transfer-reserve".into();
    private_file(
        &p.directory.join("preflight-evidence.json"),
        &serde_json::to_vec_pretty(&fresh).map_err(|_| ERROR)?,
    )?;
    let identity =
        RecoveryIntent::new(&p.owner, &p.node_uid, &p.tier, &p.image).map_err(|_| ERROR)?;
    let request = LaunchRequest::new(fresh.offer_id, identity.clone(), ssh_public, p.disk_gb)
        .map_err(|_| ERROR)?;
    let mut executor = VastExecutor::new(
        request,
        &p.owner,
        &p.node_uid,
        &p.tier,
        NonZeroU64::new(fresh.account_id).ok_or(ERROR)?,
    )
    .map_err(|_| ERROR)?;
    if p.control_directory
        .as_ref()
        .is_some_and(|d| super::demo_control::requested(d))
    {
        return Err("prototype-down-requested-before-reservation");
    }
    let store = Store::open(p.directory.join("state.db"), &p.owner).map_err(|_| ERROR)?;
    store.scale(&p.tier, 1).map_err(|_| ERROR)?;
    let prepared = executor
        .prepare_launch(
            &store,
            &p.policy,
            &p.policy.baseline.initial_period,
            &p.request,
            "single-create",
        )
        .map_err(|_| "prototype-launch-preparation-refused")?;
    let reserved = prepared.reservation;
    let intent = prepared.intent;
    let serving_at = i64::try_from(prepared.cleanup_starts_at).map_err(|_| ERROR)?;
    let now = utc()?;
    let plan = serde_json::json!({"schema":"m8s.vast-watchdog/v1","owner":p.owner,"node_uid":p.node_uid,"tier":p.tier,"image":p.image,"created_at":now,"destroy_at":serving_at});
    let plan_path = p.directory.join("watchdog-plan.json");
    private_file(&plan_path, &serde_json::to_vec(&plan).map_err(|_| ERROR)?)?;
    let mut cleanup =
        ArmedCleanup::arm_cli(&plan_path, key).map_err(|_| "prototype-cleanup-arm-failed")?;
    eprintln!("prototype stage: cleanup-armed");
    if p.control_directory
        .as_ref()
        .is_some_and(|d| super::demo_control::requested(d))
    {
        return Err("prototype-down-requested-before-create");
    }
    if matches!(client, Client::Attached(_)) {
        let _ = runtime.block_on(client.invite())?;
    }
    match executor
        .dispatch_prepared(&store, &intent, &mut cleanup)
        .map_err(|_| ERROR)?
    {
        DispatchOutcome::NotInvoked => return Err("prototype-create-not-invoked"),
        DispatchOutcome::Candidate(_) | DispatchOutcome::Ambiguous => (),
    }
    let observation = loop {
        if utc()? >= serving_at {
            return Err("prototype-create-unresolved-cleanup-retained");
        }
        if let Ok(Some(observation)) = cleanup.observe_owned() {
            break observation;
        }
        std::thread::sleep(Duration::from_secs(3));
    };
    let owned = observation.owned();
    eprintln!("prototype stage: exact-instance-network-observed");
    // Once positively bound, every subsequent outcome passes through independent
    // provider-confirmed cleanup before reporting success or inference content.
    let work = (|| {
        // Bind before any fallible local writes or network admission. A refused
        // port map must still reach exact-ID removal and journal finalization.
        executor
            .bind_observed(&store, &intent, owned)
            .map_err(|_| ERROR)?;
        if matches!(client, Client::Token(_)) {
            // Preserve exact cleanup attribution even if SSH/admission fails.
            private_file(
                &p.directory.join("desktop-node.json"),
                &serde_json::to_vec(&serde_json::json!({
                    "instance_id":owned.instance_id().get(), "image":p.image,
                    "model":p.model.request_model(), "certificate_verified":false
                }))
                .map_err(|_| ERROR)?,
            )?;
        }
        let access = observation
            .access()
            .map_err(|_| "prototype-access-refused")?;
        if !matches!(p.model, DemoModel::Qwen) {
            wait_provisioning_listener(
                access.ssh_address(),
                serving_at,
                p.control_directory.as_deref(),
            )?;
        }
        // The adapter itself bounds asynchronous log generation. Do not retry
        // an authorization refusal, malformed host key, or unknown log route.
        let host_key = cleanup
            .provisioning_host_key(access)
            .map_err(|_| "prototype-host-key-unavailable")?;
        eprintln!("prototype stage: provisioning-host-key-pinned");
        let fresh_observation = cleanup.observe_owned().map_err(|_| ERROR)?.ok_or(ERROR)?;
        let fresh_access = fresh_observation
            .access()
            .map_err(|_| "prototype-access-refused")?;
        if fresh_access.instance_id() != access.instance_id() {
            return Err(ERROR);
        }
        if let Client::Token(token) = client {
            return runtime.block_on(super::token_join::serve(
                token,
                &p.directory,
                p.control_directory.as_deref(),
                fresh_access,
                &host_key,
                &p.image,
                p.model,
                invite,
                serving_at,
            ));
        }
        runtime.block_on(bootstrap(
            p,
            &store,
            signer_key,
            owner_key,
            node_key,
            client,
            invite,
            fresh_access,
            &host_key,
            serving_at,
        ))
    })();
    let _ = store.down();
    eprintln!("prototype stage: cleanup-requested");
    cleanup.request_cleanup();
    let deadline = Instant::now() + Duration::from_secs(180);
    let absent = loop {
        if let Ok(Some(receipt)) =
            cleanup.confirm_owned_absent(owned, NonZeroU64::new(fresh.account_id).ok_or(ERROR)?)
        {
            break receipt;
        }
        if Instant::now() >= deadline {
            return Err("prototype-removal-unresolved-retain-liability");
        }
        std::thread::sleep(Duration::from_secs(3));
    };
    private_file(&p.directory.join("cleanup-evidence.json"), &serde_json::to_vec_pretty(&serde_json::json!({"schema":"m8s.vast-removal/v1","instance_id":absent.instance_id().get(),"image":p.image,"creator_account_id":p.expected_account_id,"provider_confirmed_absent":true,"observed_at":utc()?})).map_err(|_| ERROR)?)?;
    eprintln!("prototype stage: exact-instance-absence-confirmed");
    executor
        .finalize_removal(&store, &intent, &absent, &reserved.period)
        .map_err(|_| "prototype-removal-finalization-refused")?;
    let completion = work?;
    Ok(
        serde_json::json!({"schema":"m8s.vast-demo-evidence/v1","instance_id":absent.instance_id().get(),"image":p.image,"model":p.model.served(),"api_model":p.model.request_model(),"artifact_name":p.model.label(),"certificate_verified":!matches!(client,Client::Token(_)),"admission":if matches!(client,Client::Token(_)){"token-only-provider-trusted"}else{"owner-certified"},"owner_routed_inference":true,"provider_confirmed_absent":true,"reserved_micro_usd":reserved.reserved_all_in,"final_billing":"unknown-liability-retained","resource_row_removed":true,"completion":completion}),
    )
}
// Container "running" can precede SSH startup. A TCP listener is only
// startup progress: provider-observed host-key pinning and TLS admission follow.
fn wait_provisioning_listener(
    address: std::net::SocketAddr,
    serving_at: i64,
    control: Option<&Path>,
) -> Result<()> {
    let remaining = serving_at
        .checked_sub(utc()?)
        .filter(|n| *n > 0)
        .ok_or(ERROR)?;
    let deadline = Instant::now() + Duration::from_secs((remaining as u64).min(300));
    while Instant::now() < deadline && utc()? < serving_at {
        if control.is_some_and(super::demo_control::requested) {
            return Err("prototype-down-requested-before-provisioning");
        }
        if std::net::TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    Err("prototype-provisioning-listener-unavailable")
}
#[allow(clippy::too_many_arguments)]
async fn bootstrap(
    p: &Plan,
    store: &Store,
    signer_key: &mesh_llm_identity::OwnerKeypair,
    owner_key: iroh::SecretKey,
    node_key: iroh::SecretKey,
    client: &mut Client,
    invite: Zeroizing<Vec<u8>>,
    access: &NodeAccess,
    host_key: &m8s_provider::vast::readonly::provisioning_log::HostPublicKey,
    expires: i64,
) -> Result<serde_json::Value> {
    let owner = EndpointId(*owner_key.public().as_bytes());
    let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .secret_key(owner_key)
        .clear_ip_transports()
        .bind_addr(
            "0.0.0.0:0"
                .parse::<std::net::SocketAddr>()
                .map_err(|_| ERROR)?,
        )
        .map_err(|_| ERROR)?
        .clear_relay_transports()
        .clear_address_lookup()
        .alpns(vec![
            m8s_bootstrap::BOOT_ALPN.to_vec(),
            m8s_bootstrap::CONTROL_ALPN.to_vec(),
        ])
        .bind()
        .await
        .map_err(|_| ERROR)?;
    let digest = p.image.rsplit_once("@sha256:").ok_or(ERROR)?.1;
    let image_sha256: [u8; 32] = hex::decode(digest)
        .map_err(|_| ERROR)?
        .try_into()
        .map_err(|_| ERROR)?;
    let binding = LaunchBinding {
        owner,
        instance_id: access.instance_id().to_string(),
        container_id: access.instance_id().to_string(),
        provider_ip: access.control_address().ip(),
        image_sha256,
    };
    let mut nonce = Zeroizing::new([0; 32]);
    getrandom::fill(nonce.as_mut()).map_err(|_| ERROR)?;
    store
        .issue_bootstrap_nonce(
            &nonce,
            observation(p, &binding, access.observed_at()),
            utc()?,
        )
        .map_err(|_| ERROR)?;
    let (signing_key, mesh_owner_id) = match &client {
        Client::Token(_) => return Err("token-mode-cannot-use-certified-bootstrap"),
        Client::Dedicated(_) => (
            *signer_key.verifying_key().as_bytes(),
            signer_key.owner_id(),
        ),
        Client::Attached(attached) => {
            tokio::task::block_in_place(|| attached.invite())?;
            (attached.signing_key, attached.owner_id.clone())
        }
    };
    private_file(&p.directory.join("desktop-node.json"), &serde_json::to_vec(&serde_json::json!({
        "node_id":node_key.public().fmt_short().to_string(), "instance_id":access.instance_id().get(),
        "owner_id":mesh_owner_id,"model":p.model.request_model(),"image":p.image
    })).map_err(|_| ERROR)?)?;
    let config = serde_json::json!({
        "schema":"m8s.vast-node/v1",
        "instance_id":access.instance_id().get(), "container_id":access.instance_id().to_string(),
        "image_sha256":digest, "owner_endpoint":hex::encode(owner.0),
        "owner_signing_key":hex::encode(signing_key),
        "mesh_owner_id":mesh_owner_id, "trust":mesh_llm_identity::TrustStore::default(),
        "owner_address":"127.0.0.1:1", "bind_address":CONTROL_BIND,
        "program":"/opt/mesh/mesh-llm", "gguf":p.model.gguf(),
        "material_root":"/var/lib/m8s/material", "model":p.model.label(),
        "heartbeat_ttl_seconds":30, "max_lifetime_seconds":1800,
        "port":API_PORT, "console_port":CONSOLE_PORT
    });
    let packet = ProvisionPacket::new(
        &config,
        SecretValue::new(nonce.to_vec()),
        SecretValue::new(node_key.to_bytes().to_vec()),
    )
    .map_err(|_| ERROR)?;
    let mut provision = ProvisioningSession::start(
        access,
        host_key,
        &p.directory,
        &p.directory.join("provision-key"),
        packet,
    )
    .await
    .map_err(|_| "prototype-ssh-provision-failed")?;
    eprintln!("prototype stage: ssh-provision-sent");
    provision.wait_listening().await?;
    eprintln!("prototype stage: provisioned-control-listener-ready");
    let pin = Mp001TrustPin::new(owner, signing_key).map_err(|_| ERROR)?;
    let port = client.port();
    let mut signer = match client {
        Client::Token(_) => return Err("token-mode-cannot-use-certified-bootstrap"),
        Client::Dedicated(_) => {
            Signer::Dedicated(Mp001NodeSigner::new(signer_key, &pin, 1800, 5).map_err(|_| ERROR)?)
        }
        Client::Attached(attached) => Signer::Attached(attached),
    };
    let verifier = Mp001CertificateVerifier::new(
        Mp001TrustPin::new(owner, signing_key).map_err(|_| ERROR)?,
        mesh_llm_identity::TrustStore::default(),
    )
    .map_err(|_| ERROR)?;
    let plan = OwnerSessionPlan {
        node_address: iroh::EndpointAddr::new(node_key.public())
            .with_ip_addr(access.control_address()),
        direction: BootstrapDirection::OwnerInitiates,
        delivery: DeliveryPlan {
            observation: observation(p, &binding, access.observed_at()),
            cert_expires_at: expires,
            join_token: invite,
            settings: BundleSettings {
                model: p.model.label().into(),
                config: Zeroizing::new(Vec::new()),
                heartbeat_ttl_seconds: 30,
            },
        },
        bootstrap_timeout: Duration::from_secs(60),
    };
    let model = p.model;
    let directory = p.directory.clone();
    let remaining = expires
        .checked_sub(utc()?)
        .filter(|v| *v > 0)
        .ok_or(ERROR)?;
    let work_deadline = Instant::now() + Duration::from_secs(remaining as u64);
    let complete = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let shutdown = super::demo_control::cancellation(p.control_directory.clone(), complete.clone());
    let control_directory = p.control_directory.clone();
    let result = store.with_bootstrapped_node(&endpoint,plan,&mut signer,&verifier,|_| async move {
        eprintln!("prototype stage: certificate-delivered-control-established");
        let completion = tokio::task::spawn_blocking(move || {
            let discovered = super::model_wait::wait_exact(port,&[model.request_model(),model.served()],if matches!(model, DemoModel::Qwen38 | DemoModel::Glimmer) { work_deadline } else { (Instant::now()+Duration::from_secs(300)).min(work_deadline) }).map_err(|_| m8s_bootstrap::Error::Unavailable)?;
            eprintln!("prototype stage: owner-routed-model-observed");
            if matches!(model, DemoModel::Flint) {
                return super::benchmark::run(port, model.served(), work_deadline, &directory)
                    .map_err(|_| m8s_bootstrap::Error::Unavailable);
            }
            let mut request = model.completion_request();
            request["model"] = serde_json::json!(discovered);
            let body = serde_json::to_vec(&request).map_err(|_| m8s_bootstrap::Error::Unavailable)?;
            let bytes = super::http::exchange(port,&body,(Instant::now()+Duration::from_secs(60)).min(work_deadline)).map_err(|_| m8s_bootstrap::Error::Unavailable)?;
            let value = super::project(&bytes,model.served()).map_err(|_| m8s_bootstrap::Error::Unavailable)?;
            if matches!(model, DemoModel::Glimmer) && value["finish_reason"] != "stop" {
                return Err(m8s_bootstrap::Error::Unavailable);
            }
            eprintln!("prototype stage: owner-routed-inference-completed");
            Ok(serde_json::json!({"content":value["content"],"finish_reason":value["finish_reason"]}))
        }).await.map_err(|_| m8s_bootstrap::Error::Unavailable)??;
        super::demo_control::hold(control_directory, complete).await;
        Ok(completion)
    },shutdown,|| utc().unwrap_or(-1)).await.map_err(|error| { eprintln!("prototype bootstrap category: {}", bootstrap_category(&error)); "prototype-bootstrap-or-inference-failed" });
    let _ = provision.stop().await;
    endpoint.close().await;
    result
}

// Missing --model preserves the original Qwen operator protocol.
fn offer_profile(args: &[String]) -> Result<(&[String], DemoModel)> {
    match args {
        [rest @ .., flag, model] if flag == "--model" => match model.as_str() {
            "glimmer-30b" => Ok((rest, DemoModel::Glimmer)),
            "qwen3.8-27b" => Ok((rest, DemoModel::Qwen38)),
            _ => Err("invalid-offer-model"),
        },
        _ => Ok((args, DemoModel::Qwen38)),
    }
}
pub(super) fn quote(args: &[String]) -> Result<()> {
    let (args, model) = offer_profile(args)?;
    if !matches!(args.len(), 8 | 10)
        || args[0] != "--credential-file"
        || args[2] != "--account"
        || args[4] != "--disk-gb"
        || args[6] != "--offer"
        || (args.len() == 10 && args[8] != "--machine")
    {
        return Err("invalid-quote-arguments");
    }
    let key = credential(Path::new(&args[1]))?;
    let mut client = m8s_provider::vast::readonly::preflight::PreflightHttps::new(|| {
        Ok(SecretValue::new(key.expose().to_vec()))
    })
    .map_err(|_| ERROR)?;
    let quote = client
        .observe_on_machine(
            args[3].parse().map_err(|_| ERROR)?,
            Some(args[7].parse().map_err(|_| ERROR)?),
            args[5].parse().map_err(|_| ERROR)?,
            model.requirements(),
            if args.len() == 10 {
                Some(args[9].parse().map_err(|_| ERROR)?)
            } else {
                None
            },
        )
        .map_err(|_| client.transport_failure().unwrap_or(client.last_stage()))?;
    println!("{}", serde_json::to_string(&quote).map_err(|_| ERROR)?);
    Ok(())
}

pub(super) fn offers(args: &[String]) -> Result<()> {
    let (args, model) = offer_profile(args)?;
    if args.len() != 4 || args[0] != "--credential-file" || args[2] != "--disk-gb" {
        return Err("invalid-offer-arguments");
    }
    let key = credential(Path::new(&args[1]))?;
    let disk = args[3].parse().map_err(|_| ERROR)?;
    let mut client = m8s_provider::vast::readonly::preflight::PreflightHttps::new(|| {
        Ok(SecretValue::new(key.expose().to_vec()))
    })
    .map_err(|_| ERROR)?;
    let offers = client
        .browse(disk, model.requirements())
        .map_err(|_| "vast-catalog-unavailable")?;
    println!("{}", serde_json::to_string(&offers).map_err(|_| ERROR)?);
    Ok(())
}

pub(super) fn preflight(args: &[String]) -> Result<()> {
    if !matches!(args.len(), 6 | 8)
        || args[0] != "--credential-file"
        || args[2] != "--account"
        || args[4] != "--disk-gb"
    {
        return Err("invalid-preflight-arguments");
    }
    let model = if args.len() == 8 {
        if args[6] != "--model" {
            return Err("invalid-preflight-arguments");
        }
        match args[7].as_str() {
            "flint" => DemoModel::Flint,
            "glimmer-30b" => DemoModel::Glimmer,
            "qwen3.8-27b" => DemoModel::Qwen38,
            _ => return Err("invalid-preflight-arguments"),
        }
    } else {
        DemoModel::Qwen
    };
    let key = credential(Path::new(&args[1]))?;
    let account = args[3].parse().map_err(|_| ERROR)?;
    let disk = args[5].parse().map_err(|_| ERROR)?;
    if !model.accepts_disk(disk) {
        return Err(ERROR);
    }
    let mut client = m8s_provider::vast::readonly::preflight::PreflightHttps::new(|| {
        Ok(SecretValue::new(key.expose().to_vec()))
    })
    .map_err(|_| "vast-client-initialization")?;
    let proof = client
        .observe_sized(account, None, disk, model.requirements())
        .map_err(|_| {
            eprintln!("preflight stage: {}", client.last_stage());
            client.transport_failure().unwrap_or(client.last_stage())
        })?;
    println!("{}", serde_json::to_string(&proof).map_err(|_| ERROR)?);
    Ok(())
}

pub(super) fn cancel_uninvoked(args: &[String]) -> Result<()> {
    if args.len() != 8
        || args[0] != "--directory"
        || args[2] != "--owner"
        || args[4] != "--request"
        || args[6] != "--authorization"
    {
        return Err("invalid-cancel-uninvoked-arguments");
    }
    let root = Path::new(&args[1]);
    if !root.is_absolute() || root.canonicalize().map_err(|_| ERROR)? != root {
        return Err(ERROR);
    }
    let path = root.join("state.db");
    if !fs::symlink_metadata(&path).map_err(|_| ERROR)?.is_file() {
        return Err(ERROR);
    }
    let store = Store::open(path, &args[3]).map_err(|_| ERROR)?;
    let reservation = store
        .cancel_uninvoked_budget(&args[5], &args[7], utc()?)
        .map_err(|_| "prototype-uninvoked-cancellation-refused")?;
    println!(
        "{}",
        serde_json::json!({"schema":"m8s.uninvoked-cancellation/v1",
        "request_id":reservation.request.request_id,"state":reservation.state,
        "original_reserved_micro_usd":reservation.reserved_all_in,
        "cancellation":reservation.uninvoked_cancellation,"provider_calls":false,
        "claim_reset":false,"provider_absence_claimed":false})
    );
    Ok(())
}
pub(super) fn audit(args: &[String]) -> Result<()> {
    if args.len() != 4 || args[0] != "--directory" || args[2] != "--owner" {
        return Err("invalid-prototype-audit-arguments");
    }
    let path = Path::new(&args[1]).join("state.db");
    if !fs::symlink_metadata(&path).map_err(|_| ERROR)?.is_file() {
        return Err(ERROR);
    }
    let store = Store::open(path, &args[3]).map_err(|_| "prototype-audit-unavailable")?;
    let snapshot = store.vast_audit().map_err(|_| ERROR)?;
    let operations = snapshot.operations;
    let records: Vec<_> = operations.iter().map(|r|serde_json::json!({"operation_id":r.intent.operation_id,"state":r.state,"invocation_started_at":r.invocation_started_at,"provider_result_recorded":r.result.is_some(),"uncertainty_observed":r.uncertainty_observed})).collect();
    let removals = snapshot.removals;
    let budgets: Vec<_> = snapshot.budgets.into_iter().map(|r|serde_json::json!({"request_id":r.request.request_id,"state":r.state,"reserved_micro_usd":r.reserved_all_in,"reserved_at":r.reserved_at,"uninvoked_cancellation":r.uninvoked_cancellation})).collect();
    let output = serde_json::to_vec(&serde_json::json!({"schema":"m8s.prototype-attempt-audit/v1","operations":records,"budgets":budgets,"removals":removals,"attempts":snapshot.attempts,"provider_calls":false,"scope":"stored-journal-snapshot"})).map_err(|_| ERROR)?;
    // Refuse before writing any success bytes; no truncated audit can look empty.
    if output.len() >= 1_048_576 {
        return Err(ERROR);
    }
    println!("{}", std::str::from_utf8(&output).map_err(|_| ERROR)?);
    Ok(())
}

// Closed vocabulary only: neither native output nor contextual errors cross
// the daemon's log boundary.
fn bootstrap_category(error: &m8s_bootstrap::Error) -> &'static str {
    match error {
        m8s_bootstrap::Error::Refused => "refused",
        m8s_bootstrap::Error::Unavailable => "unavailable",
        m8s_bootstrap::Error::Storage => "storage",
        m8s_bootstrap::Error::Transport => "transport",
        m8s_bootstrap::Error::Certificate => "certificate",
    }
}

#[cfg(test)]
mod allowance_tests {
    use super::{DemoModel, attempt_allowance, glimmer_image_candidate, offer_profile};
    #[test]
    fn glimmer_offer_selection_and_legacy_image_refusal() {
        let args = ["--disk-gb", "64", "--model", "glimmer-30b"].map(str::to_string);
        let (rest, profile) = offer_profile(&args).unwrap();
        assert_eq!(rest.len(), 2);
        assert!(matches!(profile, DemoModel::Glimmer));
        assert!(matches!(offer_profile(rest).unwrap().1, DemoModel::Qwen38));
        assert!(offer_profile(&["--model".into(), "auto".into()]).is_err());
        let stock: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../deploy/container/stock-image.json"
        ))
        .unwrap();
        for field in ["image", "live_accepted_image"] {
            assert!(!glimmer_image_candidate(stock[field].as_str().unwrap()));
        }
        assert!(!glimmer_image_candidate("example:latest"));
        assert!(!glimmer_image_candidate(
            "mirror.example/old@sha256:3cb48cd1f73b1130c0a01978209f2d3bf0abb274d994b35f7112f1ba43e06562"
        ));
        let worker: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../deploy/container/worker-image.json"
        ))
        .unwrap();
        assert!(glimmer_image_candidate(worker["image"].as_str().unwrap()));
        assert!(glimmer_image_candidate(&format!(
            "registry.example/team/custom@sha256:{}",
            "a".repeat(64)
        )));
    }
    #[test]
    fn example_plans_accept_operator_pins_and_reject_mutable_or_invalid_images() {
        for profile in [
            include_str!("../../../../examples/glimmer-30b/profile.json"),
            include_str!("../../../../examples/qwen-27b/profile.json"),
        ] {
            let mut plan: serde_json::Value =
                serde_json::from_str(include_str!("../../../../docs/v0-plan.template.json"))
                    .unwrap();
            let fields: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(profile).unwrap();
            plan.as_object_mut().unwrap().extend(fields);
            plan["policy"]["trial_all_in"] = 1_500_000.into();
            let pin = format!("registry.example/team/custom@sha256:{}", "a".repeat(64));
            plan["image"] = pin.clone().into();
            let parse =
                |plan: &serde_json::Value| super::parse_plan(&serde_json::to_vec(plan).unwrap());
            assert_eq!(parse(&plan).unwrap().image, pin);
            for image in [
                "custom:latest",
                "custom@sha256:1234",
                "",
                &pin.replace("aaaa", "xxxx"),
            ] {
                plan["image"] = image.into();
                assert!(parse(&plan).is_err());
            }
        }
    }
    #[test]
    fn retained_claims_do_not_become_new_spendable_credit() {
        assert_eq!(attempt_allowance(19_355_168, 13_355_168), Ok(6_000_000));
        assert!(attempt_allowance(19_355_169, 13_355_168).is_err());
        assert!(attempt_allowance(13_355_168, 13_355_168).is_err());
        assert!(attempt_allowance(1, 2).is_err());
        assert!(attempt_allowance(u64::MAX, 0).is_err());
    }
}
