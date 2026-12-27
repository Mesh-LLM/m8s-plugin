//! Operator-only B300 qualification. Keep the privileged cleanup worker private.
//! Embed the audited sources so cwd cannot substitute a credential reader.
use crate::{Error, Result};
use std::{
    io::Write,
    process::{Command, Stdio},
};

const SOURCE: &str = include_str!("../../../../tools/nebius-smoke/smoke.py");
const GUEST: &str = include_str!("../../../../tools/nebius-smoke/guest.py");

const STOCK: &str = include_str!("../../../../tools/nebius-smoke/stock.py");

const BOOT: &str = r#"
import sys, json, types
EMBEDDED_SOURCE, EMBEDDED_GUEST, source = json.load(sys.stdin)
stock = types.ModuleType("stock")
exec(compile(source, "nebius-stock", "exec"), stock.__dict__)
exec(compile(EMBEDDED_SOURCE, "nebius-runner", "exec"))
"#;

pub fn run(args: &[String]) -> Result<()> {
    if !matches!(
        args.first().map(String::as_str),
        Some("preflight" | "launch" | "mesh" | "recover" | "--help")
    ) {
        return Err(Error::Invalid);
    }
    let mut child = Command::new("/usr/bin/python3")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("TMPDIR", std::env::temp_dir())
        .args(["-I", "-B", "-c", BOOT])
        .args(args)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|_| Error::Unavailable)?;
    let sent = child
        .stdin
        .take()
        .ok_or(Error::Unavailable)?
        .write_all(&serde_json::to_vec(&(SOURCE, GUEST, STOCK)).map_err(|_| Error::Invalid)?);
    let status = child.wait().map_err(|_| Error::Unavailable)?;
    if sent.is_err() || !status.success() {
        return Err(Error::Unavailable);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_reaper_is_not_an_operator_command() {
        assert!(matches!(run(&["reaper".into()]), Err(Error::Invalid)));
    }

    #[test]
    fn embedded_cli_loads_without_credentials() {
        run(&["preflight".into(), "--help".into()]).unwrap();
        run(&["mesh".into(), "--help".into()]).unwrap();
        run(&["recover".into(), "--help".into()]).unwrap();
        run(&["launch".into(), "--help".into()]).unwrap();
    }
}
