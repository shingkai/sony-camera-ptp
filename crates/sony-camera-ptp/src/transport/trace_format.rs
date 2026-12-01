//! The JSONL trace format shared by recording and replay.

use serde::{Deserialize, Serialize};

/// Current trace format version.
pub(crate) const FORMAT_VERSION: u32 = 1;

/// Stored in `data` in place of the hex when an incoming data phase is
/// byte-identical to the previous incoming data phase of the same
/// operation (repeated `0x9209` polls, mostly). Replay reuses those bytes.
pub const SAME_AS_PREVIOUS: &str = "...";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct TraceResponse {
    pub(crate) code: u16,
    pub(crate) params: Vec<u32>,
    pub(crate) data_len: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum TraceRecord {
    Header {
        format: u32,
        crate_version: String,
        redacted: bool,
    },
    OpenSession {
        t: f64,
        session_id: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        response: Option<TraceResponse>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    CloseSession {
        t: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        response: Option<TraceResponse>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Transaction {
        t: f64,
        op: u16,
        params: Vec<u32>,
        /// "none", "in" or "out".
        dir: String,
        /// Hex of the data phase, unless elided, or [`SAME_AS_PREVIOUS`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<String>,
        /// Original data-phase length (bytes), even when elided.
        orig_len: u64,
        /// The data bytes were not stored (redaction or size limit); replay
        /// produces zeros of `orig_len` bytes.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        elided: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        response: Option<TraceResponse>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Event {
        t: f64,
        code: u16,
        params: Vec<u32>,
    },
    Recover {
        t: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

pub(crate) fn to_hex(b: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for &x in b {
        s.push(H[(x >> 4) as usize] as char);
        s.push(H[(x & 15) as usize] as char);
    }
    s
}

pub(crate) fn from_hex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    let nib = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    s.as_bytes()
        .chunks_exact(2)
        .map(|p| Some(nib(p[0])? << 4 | nib(p[1])?))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip() {
        let b: Vec<u8> = (0..=255).collect();
        assert_eq!(from_hex(&to_hex(&b)).unwrap(), b);
        assert!(from_hex("abc").is_none());
        assert!(from_hex("zz").is_none());
    }
}
