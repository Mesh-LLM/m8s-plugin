//! The owner supplies a short-lived, single-VM bearer through a private pipe.
//! No service-account signing keys or project-wide credentials on the node.
use super::{
    Effect, Outcome, Path, REFUSED, Read, Result, SecretValue, WorkerTeardown, Zeroizing,
    private_input,
};
use m8s_provider::nebius::destroy::{ScopedDestroyHttps, Target};
use std::io::IsTerminal;

// IMDS receives only a constant path and header. The bearer goes exclusively
// to the authenticated HTTPS API, never to this guest-local metadata service.
fn local_instance() -> Result<String> {
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .map_err(|_| REFUSED)?;
    let response = client
        .get("http://metadata.nebius.internal/v1/instance-data/id")
        .header("Metadata", "true")
        .send()
        .map_err(|_| REFUSED)?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(REFUSED);
    }
    parse_id(response)
}

fn parse_id(input: impl Read) -> Result<String> {
    let mut bytes = String::new();
    input
        .take(131)
        .read_to_string(&mut bytes)
        .map_err(|_| REFUSED)?;
    let id = bytes
        .strip_suffix("\r\n")
        .or_else(|| bytes.strip_suffix('\n'))
        .unwrap_or(&bytes);
    let suffix = id.strip_prefix("computeinstance-").ok_or(REFUSED)?;
    if id.len() > 128
        || suffix.is_empty()
        || !suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(REFUSED);
    }
    Ok(id.into())
}

fn bearer(reader: impl Read) -> Result<SecretValue> {
    const MAX: usize = 16_384;
    let mut bytes = Zeroizing::new(Vec::with_capacity(MAX + 1));
    reader
        .take((MAX + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| REFUSED)?;
    if bytes.is_empty() || bytes.len() > MAX || !bytes.iter().all(|b| b.is_ascii_graphic()) {
        return Err(REFUSED);
    }
    Ok(SecretValue::new(std::mem::take(&mut *bytes)))
}

fn target(id: &str, json: &[u8]) -> Result<Target> {
    let value: Target = serde_json::from_slice(json).map_err(|_| REFUSED)?;
    if value.instance_id != id {
        return Err(REFUSED);
    }
    Ok(value)
}

pub(super) fn driver(id: &str, path: &Path) -> Result<WorkerTeardown> {
    let target = target(id, private_input(path, 4096)?.expose())?;
    if std::io::stdin().is_terminal()
        || std::env::var_os("CONTAINER_API_KEY").is_some()
        || local_instance()? != id
    {
        return Err(REFUSED);
    }
    // A peer that never closes the one-shot SSH input cannot hold boot open.
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .spawn(move || {
            let _ = sender.send(bearer(std::io::stdin().lock()));
        })
        .map_err(|_| REFUSED)?;
    let token = receiver
        .recv_timeout(std::time::Duration::from_secs(5))
        .map_err(|_| REFUSED)??;
    let mut client = ScopedDestroyHttps::connect(target, token).map_err(|_| REFUSED)?;
    WorkerTeardown::spawn(move |effect| match effect {
        Effect::Drain => Outcome::Success,
        Effect::Destroy if client.destroy().is_ok() => Outcome::Success,
        // Only the independent owner can verify absence after VM termination.
        Effect::Destroy | Effect::Wipe | Effect::ConfirmAbsent => Outcome::Failure,
    })
    .map_err(|_| REFUSED)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_requires_one_complete_vm_id() {
        for invalid in [
            "",
            "42",
            "computeinstance-",
            "computeinstance-a\nfoo",
            "computeinstance-x?y",
            &format!("computeinstance-{}", "x".repeat(130)),
        ] {
            assert!(parse_id(invalid.as_bytes()).is_err());
        }
        assert_eq!(
            parse_id("computeinstance-abc\n".as_bytes()).unwrap(),
            "computeinstance-abc"
        );
    }

    #[test]
    fn token_input_is_bounded_and_never_trims_or_accepts_pem() {
        for input in [
            "",
            "one two",
            "token\n",
            "-----BEGIN PRIVATE KEY-----",
            &"a".repeat(16385),
        ] {
            assert!(bearer(input.as_bytes()).is_err());
        }
        assert!(bearer("synthetic.token".as_bytes()).is_ok());
    }

    #[test]
    fn scoped_target_must_match_full_vm_id() {
        let json = br#"{"instance_id":"computeinstance-x","project":"project-a","owner":"o","node_uid":"n","tier":"t"}"#;
        assert!(target("computeinstance-x", json).is_ok());
        assert!(target("computeinstance-y", json).is_err());
        assert!(target("42", json).is_err());
    }
}
