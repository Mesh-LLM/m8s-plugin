//! Transport-independent framing and bounded request encoding.
use crate::{Request, validation::diagnostic_id};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    time::{Duration, Instant},
};

/// Maximum bytes in a control frame, including its newline.
pub const MAX_FRAME: usize = 65536;

pub(super) fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid control frame")
}

pub(super) fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "control deadline exceeded"))
}

/// Read the first newline-terminated frame, including its newline.
/// Use once per exchange. Buffered reads may consume bytes beyond the frame.
pub fn read_frame(stream: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut frame = Vec::new();
    BufReader::new(stream.take((MAX_FRAME + 1) as u64)).read_until(b'\n', &mut frame)?;
    if frame.len() > MAX_FRAME || !frame.ends_with(b"\n") {
        return Err(invalid());
    }
    Ok(frame)
}

struct RequestBuffer {
    bytes: Vec<u8>,
    deadline: Instant,
}
impl Write for RequestBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        remaining(self.deadline)?;
        if bytes.len() > MAX_FRAME - self.bytes.len() {
            return Err(invalid());
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        remaining(self.deadline).map(|_| ())
    }
}
/// Encode a complete request within the caller's absolute deadline and byte limit.
pub fn encode_request(request: &Request, deadline: Instant) -> io::Result<Vec<u8>> {
    remaining(deadline)?;
    // Bound individual request strings before scanning. Raw bytes past the
    // frame limit cannot fit JSON.
    if matches!(request, Request::Up {tier} | Request::Scale {tier,..} if tier.len()>MAX_FRAME) {
        return Err(invalid());
    }
    if let Request::ExplainTier { tier } = request
        && !diagnostic_id(tier)
    {
        return Err(invalid());
    }
    if let Request::ScaleBatch { targets } = request {
        let mut seen = std::collections::BTreeSet::new();
        if targets.is_empty() || targets.len() > 32 {
            return Err(invalid());
        }
        for target in targets {
            if !diagnostic_id(&target.tier) || target.replicas > 16 || !seen.insert(&target.tier) {
                return Err(invalid());
            }
        }
    }
    let mut buffer = RequestBuffer {
        bytes: vec![],
        deadline,
    };
    let result = serde_json::to_writer(&mut buffer, request);
    remaining(deadline)?;
    result.map_err(|_| invalid())?;
    buffer.write_all(b"\n")?;
    Ok(buffer.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_size_includes_newline_and_only_the_first_frame_is_returned() {
        let mut boundary = vec![b'x'; MAX_FRAME - 1];
        boundary.push(b'\n');
        assert_eq!(read_frame(&mut boundary.as_slice()).unwrap(), boundary);
        assert_eq!(
            read_frame(&mut b"first\nsecond\n".as_slice()).unwrap(),
            b"first\n"
        );

        for data in [b"no-newline".to_vec(), vec![b'x'; MAX_FRAME], {
            let mut oversized = vec![b'x'; MAX_FRAME];
            oversized.push(b'\n');
            oversized
        }] {
            assert_eq!(
                read_frame(&mut data.as_slice()).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }

    #[test]
    fn bounded_request_encoding_checks_deadline_and_json_expansion() {
        let request = Request::Status {};
        let frame = encode_request(&request, Instant::now() + Duration::from_secs(1)).unwrap();
        assert_eq!(frame, b"{\"command\":\"status\"}\n");
        assert_eq!(
            encode_request(&request, Instant::now()).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );

        let escaped = Request::Up {
            tier: "\"".repeat(MAX_FRAME / 2),
        };
        assert_eq!(
            encode_request(&escaped, Instant::now() + Duration::from_secs(1))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn batch_preparation_rejects_unbounded_or_invalid_inputs_before_transport() {
        for targets in [
            vec![],
            vec![
                crate::ScaleTarget {
                    tier: "a".into(),
                    replicas: 1
                };
                33
            ],
            vec![crate::ScaleTarget {
                tier: "x".repeat(MAX_FRAME + 1),
                replicas: 1,
            }],
            vec![crate::ScaleTarget {
                tier: "a".into(),
                replicas: 17,
            }],
            vec![
                crate::ScaleTarget {
                    tier: "a".into(),
                    replicas: 1
                };
                2
            ],
        ] {
            assert!(
                encode_request(
                    &Request::ScaleBatch { targets },
                    Instant::now() + Duration::from_secs(1)
                )
                .is_err()
            );
        }
    }

    #[test]
    fn explanation_preparation_is_bounded_and_path_free() {
        for tier in [
            "".to_string(),
            "x".repeat(MAX_FRAME + 1),
            "bad.id".into(),
            "bad\n".into(),
        ] {
            assert!(
                encode_request(
                    &Request::ExplainTier { tier },
                    Instant::now() + Duration::from_secs(1)
                )
                .is_err()
            );
        }
    }
}
