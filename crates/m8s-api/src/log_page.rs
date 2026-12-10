//! Retained local-history paging contract and bounded client validation.
use crate::MAX_FRAME;
#[cfg(unix)]
use crate::{Request, client};
use serde::{Deserialize, Serialize};
use std::io;
#[cfg(unix)]
use std::path::Path;
/// One retained local-history event, not inference or secret transport.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LogEvent {
    pub seq: i64,
    pub at: i64,
    pub message: String,
}
/// Separate wire shape; legacy Response and call remain unchanged.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogPageResponse {
    pub ok: bool,
    pub mode: String,
    pub inference: String,
    pub error: Option<String>,
    pub records: Vec<LogEvent>,
    pub next_cursor: u64,
    pub has_more: bool,
}
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid log page")
}
fn validate_page_bounds(after: u64, limit: u32) -> io::Result<()> {
    if after > i64::MAX as u64 || !(1..=200).contains(&limit) {
        return Err(invalid());
    }
    Ok(())
}
#[cfg(unix)]
pub fn call_log_page(path: &Path, after: u64, limit: u32) -> io::Result<LogPageResponse> {
    validate_page_bounds(after, limit)?;
    let frame = client::exchange(path, &Request::LogsPage { after, limit })?;
    decode_log_page(&frame, after, limit)
}
/// Decode a bounded log page using the cursor and page size from its request.
pub fn decode_log_page(frame: &[u8], after: u64, limit: u32) -> io::Result<LogPageResponse> {
    validate_page_bounds(after, limit)?;
    if frame.len() > MAX_FRAME {
        return Err(invalid());
    }
    let response: LogPageResponse = serde_json::from_slice(frame).map_err(|_| invalid())?;
    if response.mode != "mock-only"
        || response.inference != "not-carried"
        || response.records.len() > limit as usize
    {
        return Err(invalid());
    }
    let mut cursor = after;
    for event in &response.records {
        if event.seq <= 0 || event.seq as u64 <= cursor || event.message.len() > 4096 {
            return Err(invalid());
        }
        cursor = event.seq as u64;
    }
    if response.next_cursor != cursor
        || (response.has_more && response.records.len() != limit as usize)
        || (response.ok && response.error.is_some())
        || (!response.ok
            && (response.error.is_none() || !response.records.is_empty() || response.has_more))
    {
        return Err(invalid());
    }
    Ok(response)
}

#[cfg(test)]
mod log_page_tests {
    use super::*;
    use crate::Request;

    #[test]
    fn strict_page_request() {
        assert!(matches!(
            serde_json::from_str::<Request>(r#"{"command":"logs_page","after":0,"limit":2}"#),
            Ok(Request::LogsPage { after: 0, limit: 2 })
        ));
        for frame in [
            r#"{"command":"logs_page","after":0,"limit":2,"extra":true}"#,
            r#"{"command":"logs_page","after":0,"after":1,"limit":2}"#,
            r#"{"command":"logs_page","after":0,"limit":2,"limit":1}"#,
            r#"{"command":"logs_page","after":-1,"limit":2}"#,
            r#"{"command":"logs_page","command":"status","after":0,"limit":2}"#,
        ] {
            assert!(serde_json::from_str::<Request>(frame).is_err());
        }
    }

    #[test]
    fn portable_page_decoder_checks_bounds_and_cursor() {
        let frame = br#"{"ok":true,"mode":"mock-only","inference":"not-carried","error":null,"records":[{"seq":3,"at":1,"message":"event"}],"next_cursor":3,"has_more":false}"#;
        assert_eq!(decode_log_page(frame, 2, 1).unwrap().next_cursor, 3);
        assert!(decode_log_page(frame, 3, 1).is_err());
        assert!(decode_log_page(frame, 2, 0).is_err());
        let mut oversized = frame.to_vec();
        oversized.resize(MAX_FRAME + 1, b' ');
        assert!(decode_log_page(&oversized, 2, 1).is_err());
    }
}
