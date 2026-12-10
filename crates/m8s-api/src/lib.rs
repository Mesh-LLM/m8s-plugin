//! Local, control-only newline JSON protocol (v1). Never carries inference or secret values.
#[cfg(unix)]
mod client;
mod config_status;
mod explain;
mod log_page;
mod protocol;
mod reload_check;
mod validation;
#[cfg(windows)]
pub mod windows_pipe;
mod wire;

#[cfg(unix)]
pub use config_status::call_config_status;
pub use config_status::{ConfigStatusResponse, ConfigTierBounds, decode_config_status};
#[cfg(unix)]
pub use explain::call_explain_tier;
pub use explain::{ExplainTierResponse, StoredLaunchGates, StoredPhaseCount, decode_explain_tier};
#[cfg(unix)]
pub use log_page::call_log_page;
pub use log_page::{LogEvent, LogPageResponse, decode_log_page};
pub use protocol::{Request, Response, ScaleTarget};
#[cfg(unix)]
pub use reload_check::call_reload_check;
pub use reload_check::{ReloadCheckResponse, decode_reload_check};
pub use wire::{MAX_FRAME, encode_request, read_frame};

#[cfg(unix)]
use std::{io, path::Path};

/// Explicit one-attempt prototype metadata, never provider/readiness proof.
pub const VAST_DEMO_MODE: &str = "vast-prototype";
pub const VAST_DEMO_SECURITY: &str = "real bounded prototype; readiness not advertised; retained status is not fresh provider absence";
#[cfg(unix)]
pub fn call(path: &Path, request: &Request) -> io::Result<Response> {
    let frame = client::exchange(path, request)?;
    serde_json::from_slice(&frame)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid control response"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_fields_and_commands_fail_closed() {
        for frame in [
            r#"{"command":"status","unexpected":true}"#,
            r#"{"command":"down","secret":"not-accepted"}"#,
            r#"{"command":"up","tier":"test","unexpected":1}"#,
            r#"{"command":"infer"}"#,
            r#"{"command":"scale","tier":"test","replicas":-1}"#,
        ] {
            assert!(serde_json::from_str::<Request>(frame).is_err(), "{frame}");
        }
        assert!(serde_json::from_str::<Request>(r#"{"command":"status"}"#).is_ok());
    }
}
