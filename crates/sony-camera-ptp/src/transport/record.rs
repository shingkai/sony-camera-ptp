//! Recording any transport to a JSONL trace, with optional redaction.

use core::time::Duration;
use std::io::Write;
use std::time::Instant;

use super::SAME_AS_PREVIOUS;
use super::trace_format::{FORMAT_VERSION, TraceRecord, TraceResponse, to_hex};
use super::{
    Command, DataPhase, Event, PtpTransport, RecoveryOutcome, Response, TransactionOptions,
    TransportCapabilities,
};
use crate::codes::OpCode;
use crate::error::Result;
use crate::ptp::DeviceInfo;

/// Options for [`RecordingTransport`].
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct RecordOptions {
    /// Redact identifying data (the serial number, string property values)
    /// and elide object payloads.
    /// Data lengths are always kept.
    pub redact: bool,
    /// Data phases longer than this are elided (length kept).
    pub max_data_bytes: usize,
    /// Store an incoming data phase identical to the previous one of the
    /// same operation as [`SAME_AS_PREVIOUS`].
    /// On by default: repeated polls otherwise dominate trace size.
    pub compact: bool,
}

impl Default for RecordOptions {
    fn default() -> Self {
        Self {
            redact: false,
            max_data_bytes: 1 << 20,
            compact: true,
        }
    }
}

impl RecordOptions {
    /// Set `compact`.
    pub fn with_compact(mut self, v: bool) -> Self {
        self.compact = v;
        self
    }

    /// Set `redact`.
    pub fn with_redact(mut self, v: bool) -> Self {
        self.redact = v;
        self
    }
    /// Set `max_data_bytes`.
    pub fn with_max_data_bytes(mut self, v: usize) -> Self {
        self.max_data_bytes = v;
        self
    }
}

/// Operations whose payloads are camera content (images), elided when redacting.
const CONTENT_OPS: &[OpCode] = &[
    OpCode::GET_OBJECT,
    OpCode::GET_PARTIAL_OBJECT,
    OpCode::GET_THUMB,
];

/// Replace the serial number with `X`s of the same length (so lengths and
/// framing stay identical).
pub(crate) fn redact_device_info(data: &[u8]) -> Option<Vec<u8>> {
    let mut di = DeviceInfo::parse(data).ok()?;
    di.serial_number = "X".repeat(di.serial_number.chars().count());
    let out = di.encode();
    (out.len() == data.len()).then_some(out)
}

/// Wraps a transport and writes every operation to a JSONL trace.
pub struct RecordingTransport<T> {
    inner: T,
    out: Box<dyn Write + Send>,
    opts: RecordOptions,
    t0: Instant,
    last_in: std::collections::HashMap<u16, String>,
}

struct Tee<'a> {
    inner: &'a mut dyn Write,
    captured: Vec<u8>,
    cap: usize,
    total: u64,
}

impl Write for Tee<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        let take = n.min(self.cap.saturating_sub(self.captured.len()));
        self.captured.extend_from_slice(&buf[..take]);
        self.total += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn resp(r: &Result<Response>) -> (Option<TraceResponse>, Option<String>) {
    match r {
        Ok(r) => (
            Some(TraceResponse {
                code: r.code().0,
                params: r.params().to_vec(),
                data_len: r.data_len(),
            }),
            None,
        ),
        Err(e) => (None, Some(e.to_string())),
    }
}

impl<T: PtpTransport> RecordingTransport<T> {
    /// Record `inner` to `out`.
    pub fn new(inner: T, out: Box<dyn Write + Send>, opts: RecordOptions) -> Self {
        let mut s = Self {
            inner,
            out,
            opts,
            t0: Instant::now(),
            last_in: std::collections::HashMap::new(),
        };
        let header = TraceRecord::Header {
            format: FORMAT_VERSION,
            crate_version: env!("CARGO_PKG_VERSION").into(),
            redacted: s.opts.redact,
        };
        s.write(&header);
        s
    }

    /// The wrapped transport.
    pub fn inner_mut(&mut self) -> &mut T {
        &mut self.inner
    }

    fn t(&self) -> f64 {
        self.t0.elapsed().as_secs_f64()
    }

    fn write(&mut self, rec: &TraceRecord) {
        let line = serde_json::to_string(rec).expect("trace record serializes");
        if let Err(e) = writeln!(self.out, "{line}").and_then(|_| self.out.flush()) {
            tracing::warn!(error = %e, "writing the trace failed");
        }
    }

    fn data_field(&self, op: OpCode, bytes: &[u8], total: u64) -> (Option<String>, bool) {
        let content = CONTENT_OPS.contains(&op);
        if total > self.opts.max_data_bytes as u64
            || (self.opts.redact && content)
            || bytes.len() as u64 != total
        {
            return (None, true);
        }
        if self.opts.redact && op == OpCode::SDIO_GET_ALL_EXT_DEVICE_PROP_INFO {
            return match crate::sony::property::redact_strings(bytes) {
                Some(r) => (Some(to_hex(&r)), false),
                None => (None, true),
            };
        }
        if self.opts.redact && op == OpCode::GET_DEVICE_INFO {
            return match redact_device_info(bytes) {
                Some(r) => (Some(to_hex(&r)), false),
                None => (None, true),
            };
        }
        (Some(to_hex(bytes)), false)
    }
}

impl<T: PtpTransport> PtpTransport for RecordingTransport<T> {
    fn open_session(&mut self, session_id: u32, opts: &TransactionOptions) -> Result<Response> {
        let t = self.t();
        let r = self.inner.open_session(session_id, opts);
        let (response, error) = resp(&r);
        self.write(&TraceRecord::OpenSession {
            t,
            session_id,
            response,
            error,
        });
        r
    }

    fn close_session(&mut self, opts: &TransactionOptions) -> Result<Response> {
        let t = self.t();
        let r = self.inner.close_session(opts);
        let (response, error) = resp(&r);
        self.write(&TraceRecord::CloseSession { t, response, error });
        r
    }

    fn transaction(
        &mut self,
        cmd: &Command,
        data: DataPhase<'_>,
        opts: &TransactionOptions,
    ) -> Result<Response> {
        let t = self.t();
        let (r, dir, bytes, total) = match data {
            DataPhase::None => (
                self.inner.transaction(cmd, DataPhase::None, opts),
                "none",
                Vec::new(),
                0,
            ),
            DataPhase::Out(d) => {
                let r = self.inner.transaction(cmd, DataPhase::Out(d), opts);
                (r, "out", d.to_vec(), d.len() as u64)
            }
            DataPhase::In(w) => {
                let mut tee = Tee {
                    inner: w,
                    captured: Vec::new(),
                    cap: self.opts.max_data_bytes,
                    total: 0,
                };
                let r = self.inner.transaction(cmd, DataPhase::In(&mut tee), opts);
                (r, "in", tee.captured, tee.total)
            }
        };
        let (mut data_hex, elided) = if total == 0 {
            (None, false)
        } else {
            self.data_field(cmd.op(), &bytes, total)
        };
        if dir == "in" {
            if let Some(h) = &data_hex {
                if self.opts.compact && self.last_in.get(&cmd.op().0) == Some(h) {
                    data_hex = Some(SAME_AS_PREVIOUS.into());
                } else {
                    self.last_in.insert(cmd.op().0, h.clone());
                }
            }
        }
        let (response, error) = resp(&r);
        self.write(&TraceRecord::Transaction {
            t,
            op: cmd.op().0,
            params: cmd.params().to_vec(),
            dir: dir.into(),
            data: data_hex,
            orig_len: total,
            elided,
            response,
            error,
        });
        r
    }

    fn next_event(&mut self, timeout: Duration) -> Result<Option<Event>> {
        let r = self.inner.next_event(timeout);
        if let Ok(Some(e)) = &r {
            let rec = TraceRecord::Event {
                t: self.t(),
                code: e.code().0,
                params: e.params().to_vec(),
            };
            self.write(&rec);
        }
        r
    }

    fn recover(&mut self) -> Result<RecoveryOutcome> {
        let t = self.t();
        let r = self.inner.recover();
        let (outcome, error) = match &r {
            Ok(o) => (Some(format!("{o:?}")), None),
            Err(e) => (None, Some(e.to_string())),
        };
        self.write(&TraceRecord::Recover { t, outcome, error });
        r
    }

    fn capabilities(&self) -> TransportCapabilities {
        self.inner.capabilities()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_info_redaction_keeps_length_and_hides_serial() {
        let di = crate::ptp::sample_device_info();
        let raw = di.encode();
        let red = redact_device_info(&raw).unwrap();
        assert_eq!(red.len(), raw.len());
        let back = DeviceInfo::parse(&red).unwrap();
        assert!(back.serial_number.chars().all(|c| c == 'X'));
        assert_eq!(back.model, di.model);
    }

    /// Shared buffer to capture what the recorder writes.
    #[derive(Clone, Default)]
    struct Shared(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl Write for Shared {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn read_op(t: &mut impl PtpTransport) -> Vec<u8> {
        let mut buf = Vec::new();
        t.transaction(
            &Command::new(OpCode(0x9209)),
            DataPhase::In(&mut buf),
            &TransactionOptions::default(),
        )
        .unwrap();
        buf
    }

    /// Repeated identical reads are stored as "..." and replay restores
    /// the bytes; a changed read is stored in full.
    #[test]
    fn compaction_round_trips() {
        let rec = |data: &str| {
            format!(
                r#"{{"kind":"transaction","t":0,"op":37385,"params":[],"dir":"in","data":"{data}","orig_len":{},"response":{{"code":8193,"params":[],"data_len":{}}}}}"#,
                data.len() / 2,
                data.len() / 2
            )
        };
        let src = [rec("0102"), rec("0102"), rec("0103"), rec("0103")].join("\n");
        let inner = super::super::replay::ReplayTransport::from_reader(src.as_bytes()).unwrap();
        let out = Shared::default();
        let mut t = RecordingTransport::new(inner, Box::new(out.clone()), RecordOptions::default());
        let got: Vec<Vec<u8>> = (0..4).map(|_| read_op(&mut t)).collect();
        assert_eq!(got, vec![vec![1, 2], vec![1, 2], vec![1, 3], vec![1, 3]]);
        let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
        let stored: Vec<String> = text
            .lines()
            .skip(1)
            .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["data"].to_string())
            .collect();
        assert_eq!(stored, vec!["\"0102\"", "\"...\"", "\"0103\"", "\"...\""]);

        let mut replay =
            super::super::replay::ReplayTransport::from_reader(text.as_bytes()).unwrap();
        let again: Vec<Vec<u8>> = (0..4).map(|_| read_op(&mut replay)).collect();
        assert_eq!(again, got);
    }

    /// "..." with nothing earlier to repeat is a replay error, not a panic.
    #[test]
    fn dangling_same_as_previous_is_an_error() {
        let src = r#"{"kind":"transaction","t":0,"op":37385,"params":[],"dir":"in","data":"...","orig_len":2,"response":{"code":8193,"params":[],"data_len":2}}"#;
        let mut t = super::super::replay::ReplayTransport::from_reader(src.as_bytes()).unwrap();
        let mut buf = Vec::new();
        assert!(
            t.transaction(
                &Command::new(OpCode(0x9209)),
                DataPhase::In(&mut buf),
                &TransactionOptions::default(),
            )
            .is_err()
        );
    }
}
