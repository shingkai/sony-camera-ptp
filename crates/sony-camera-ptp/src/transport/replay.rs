//! Replaying a recorded JSONL trace as a transport.

use core::time::Duration;
use std::collections::VecDeque;
use std::io::BufRead;
use std::path::Path;

use super::trace_format::{
    FORMAT_VERSION, SAME_AS_PREVIOUS, TraceRecord, TraceResponse, from_hex, to_hex,
};

/// Largest elided data phase replayed as zeros when the caller sets no limit.
const MAX_ELIDED_BYTES: u64 = 1 << 31;
use super::{
    Command, DataPhase, Event, PtpTransport, RecoveryOutcome, Response, TransactionOptions,
    TransportCapabilities, TransportKind,
};
use crate::codes::{EventCode, ResponseCode};
use crate::error::{EndpointKind, Error, Result};

/// A replay doesn't match what the code under test asked for.
#[derive(Debug, thiserror::Error)]
#[error("replay mismatch: {0}")]
pub struct ReplayMismatch(pub String);

/// Serves a recorded trace. Each request must match the next recorded one.
pub struct ReplayTransport {
    records: VecDeque<TraceRecord>,
    events: VecDeque<Event>,
    redacted: bool,
    last_in: std::collections::HashMap<u16, Vec<u8>>,
}

fn mismatch(msg: String) -> Error {
    Error::transport(ReplayMismatch(msg))
}

fn to_response(r: &Option<TraceResponse>, err: &Option<String>) -> Result<Response> {
    match (r, err) {
        (Some(r), _) => Response::new(ResponseCode(r.code), &r.params, r.data_len),
        (None, Some(e)) if e == &Error::Timeout.to_string() => Err(Error::Timeout),
        (None, Some(e)) if e == &Error::Disconnected.to_string() => Err(Error::Disconnected),
        (None, Some(e)) if e.starts_with("endpoint ") && e.ends_with(" stalled") => {
            let endpoint = match &e["endpoint ".len()..e.len() - " stalled".len()] {
                "BulkOut" => EndpointKind::BulkOut,
                "BulkIn" => EndpointKind::BulkIn,
                "InterruptIn" => EndpointKind::InterruptIn,
                "Control" => EndpointKind::Control,
                other => return Err(mismatch(format!("recorded stall on {other}"))),
            };
            Err(Error::Stall { endpoint })
        }
        (None, Some(e)) if e.starts_with("unexpected container: ") => Err(
            Error::UnexpectedContainer(e["unexpected container: ".len()..].to_string()),
        ),
        (None, Some(e)) => Err(mismatch(format!("recorded error: {e}"))),
        (None, None) => Err(mismatch("record has neither response nor error".into())),
    }
}

impl ReplayTransport {
    /// Load a trace from JSONL.
    pub fn from_reader(r: impl BufRead) -> Result<Self> {
        let mut records = VecDeque::new();
        let mut redacted = false;
        for (n, line) in r.lines().enumerate() {
            let line = line.map_err(|e| mismatch(format!("reading trace: {e}")))?;
            if line.trim().is_empty() {
                continue;
            }
            let rec: TraceRecord = serde_json::from_str(&line)
                .map_err(|e| mismatch(format!("trace line {}: {e}", n + 1)))?;
            if let TraceRecord::Header {
                redacted: r,
                format,
                ..
            } = &rec
            {
                if *format > FORMAT_VERSION {
                    return Err(mismatch(format!(
                        "trace format {format} is newer than this crate supports ({FORMAT_VERSION})"
                    )));
                }
                redacted = *r;
                continue;
            }
            records.push_back(rec);
        }
        Ok(Self {
            records,
            events: VecDeque::new(),
            redacted,
            last_in: std::collections::HashMap::new(),
        })
    }

    /// Load a trace file.
    pub fn from_path(p: impl AsRef<Path>) -> Result<Self> {
        let f =
            std::fs::File::open(p.as_ref()).map_err(|e| mismatch(format!("opening trace: {e}")))?;
        Self::from_reader(std::io::BufReader::new(f))
    }

    /// Whether the trace was recorded with redaction.
    pub fn is_redacted(&self) -> bool {
        self.redacted
    }

    /// Records not consumed yet.
    pub fn remaining(&self) -> usize {
        self.records.len()
    }

    /// Next non-event record; events met on the way are queued.
    fn next_record(&mut self) -> Result<TraceRecord> {
        loop {
            match self.records.pop_front() {
                Some(TraceRecord::Event { code, params, .. }) => {
                    self.events.push_back(Event::new(EventCode(code), &params)?);
                }
                Some(r) => return Ok(r),
                None => return Err(mismatch("trace exhausted".into())),
            }
        }
    }
}

impl PtpTransport for ReplayTransport {
    fn open_session(&mut self, session_id: u32, _opts: &TransactionOptions) -> Result<Response> {
        match self.next_record()? {
            TraceRecord::OpenSession {
                session_id: s,
                response,
                error,
                ..
            } if s == session_id => to_response(&response, &error),
            other => Err(mismatch(format!(
                "expected open_session({session_id}), trace has {other:?}"
            ))),
        }
    }

    fn close_session(&mut self, _opts: &TransactionOptions) -> Result<Response> {
        match self.next_record()? {
            TraceRecord::CloseSession {
                response, error, ..
            } => to_response(&response, &error),
            other => Err(mismatch(format!(
                "expected close_session, trace has {other:?}"
            ))),
        }
    }

    fn transaction(
        &mut self,
        cmd: &Command,
        data: DataPhase<'_>,
        opts: &TransactionOptions,
    ) -> Result<Response> {
        let rec = self.next_record()?;
        let TraceRecord::Transaction {
            op,
            params,
            dir,
            data: hex,
            orig_len,
            elided,
            response,
            error,
            ..
        } = rec
        else {
            return Err(mismatch(format!(
                "expected {:?}, trace has {rec:?}",
                cmd.op()
            )));
        };
        if op != cmd.op().0 || params != cmd.params() {
            return Err(mismatch(format!(
                "expected {:?} {:?}, trace has op 0x{op:04X} {params:?}",
                cmd.op(),
                cmd.params()
            )));
        }
        let want_dir = match &data {
            DataPhase::None => "none",
            DataPhase::Out(_) => "out",
            DataPhase::In(_) => "in",
        };
        if dir != want_dir {
            return Err(mismatch(format!(
                "op 0x{op:04X}: data phase {want_dir}, trace has {dir}"
            )));
        }
        if let DataPhase::Out(d) = &data {
            // What we send must be what was recorded (a swapped press and
            // release or a wrong-width write would otherwise replay fine).
            let matches = match hex.as_deref() {
                Some(h) if !elided => from_hex(h).is_some_and(|b| b == *d),
                _ => d.len() as u64 == orig_len,
            };
            if !matches {
                return Err(mismatch(format!(
                    "op 0x{op:04X}: sent {}, trace has {}",
                    to_hex(d),
                    hex.as_deref().unwrap_or("(elided)")
                )));
            }
        }
        if let DataPhase::In(w) = data {
            if orig_len > 0 {
                if let Some(max) = opts.max_in_bytes {
                    if orig_len > max {
                        return Err(Error::DataTooLarge {
                            announced: orig_len,
                            limit: max,
                        });
                    }
                }
                let bytes = if elided {
                    if orig_len > MAX_ELIDED_BYTES {
                        return Err(mismatch(format!(
                            "elided data phase of {orig_len} bytes is larger than replay allows"
                        )));
                    }
                    vec![0; orig_len as usize]
                } else if hex.as_deref() == Some(SAME_AS_PREVIOUS) {
                    self.last_in.get(&op).cloned().ok_or_else(|| {
                        mismatch(format!("\"...\" for op 0x{op:04X} with no earlier data"))
                    })?
                } else {
                    let b = hex
                        .as_deref()
                        .and_then(from_hex)
                        .ok_or_else(|| mismatch("bad hex in trace".into()))?;
                    self.last_in.insert(op, b.clone());
                    b
                };
                if bytes.len() as u64 != orig_len {
                    return Err(mismatch(format!(
                        "op 0x{op:04X}: {} data bytes for orig_len {orig_len}",
                        bytes.len()
                    )));
                }
                w.write_all(&bytes).map_err(Error::Sink)?;
            }
        }
        to_response(&response, &error)
    }

    fn next_event(&mut self, timeout: Duration) -> Result<Option<Event>> {
        if let Some(e) = self.events.pop_front() {
            return Ok(Some(e));
        }
        if let Some(TraceRecord::Event { .. }) = self.records.front() {
            if let Some(TraceRecord::Event { code, params, .. }) = self.records.pop_front() {
                return Ok(Some(Event::new(EventCode(code), &params)?));
            }
        }
        // Replay doesn't advance time, so loops bounded by wall-clock time
        // (a bulb hold) poll here; yield instead of spinning a core.
        if !timeout.is_zero() {
            std::thread::sleep(timeout.min(Duration::from_millis(1)));
        }
        Ok(None)
    }

    fn recover(&mut self) -> Result<RecoveryOutcome> {
        match self.next_record()? {
            TraceRecord::Recover { outcome, error, .. } => match (outcome.as_deref(), error) {
                (Some("PipeRestored"), _) => Ok(RecoveryOutcome::PipeRestored),
                (Some("DeviceReset"), _) => Ok(RecoveryOutcome::DeviceReset),
                (_, Some(e)) => Err(mismatch(format!("recorded recovery error: {e}"))),
                (o, None) => Err(mismatch(format!("unknown recovery outcome {o:?}"))),
            },
            other => Err(mismatch(format!("expected recover, trace has {other:?}"))),
        }
    }

    fn capabilities(&self) -> TransportCapabilities {
        TransportCapabilities::new(TransportKind::Replay)
    }
}
