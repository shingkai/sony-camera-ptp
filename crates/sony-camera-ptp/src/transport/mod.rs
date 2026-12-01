//! The public, transaction-level transport trait and its types.
//!
//! The trait has no USB concepts (packet sizes, zero-length packets, class
//! requests), so other transports (PTP/IP, OS-mediated backends) can
//! implement it.

use core::time::Duration;
use std::io::Write;

use crate::codes::{EventCode, OpCode, ResponseCode};
use crate::error::{Error, Result};

#[cfg(feature = "trace")]
pub mod record;
#[cfg(feature = "trace")]
pub mod replay;
#[cfg(feature = "trace")]
mod trace_format;
#[cfg(feature = "trace")]
pub use trace_format::SAME_AS_PREVIOUS;
#[cfg(feature = "usb")]
pub mod usb;

/// One PTP transport: sessions, transactions, events, recovery.
pub trait PtpTransport: Send {
    /// Open a PTP session. Resets the transaction-ID counter so the next
    /// transaction uses ID 1. Transports with `manages_session == true`
    /// succeed without sending anything. A non-OK response (e.g. `SessionAlreadyOpen`) is returned as
    /// `Ok(response)`; the caller decides what to do.
    fn open_session(&mut self, session_id: u32, opts: &TransactionOptions) -> Result<Response>;

    /// Close the current session. Same no-op rule as `open_session`.
    fn close_session(&mut self, opts: &TransactionOptions) -> Result<Response>;

    /// One transaction: command, optional data phase, response.
    ///
    /// Contract:
    /// - With `DataPhase::In`, a response without a data phase is `Ok` with
    ///   `data_len() == 0`.
    /// - With `DataPhase::None`, an unexpected data phase of up to 64 KiB is
    ///   read and discarded (logged); anything larger is
    ///   `Error::UnexpectedContainer`.
    /// - A data phase above `opts.max_in_bytes` is refused with
    ///   `Error::DataTooLarge` before anything is allocated or written.
    /// - A non-OK response code is returned as `Ok(response)`.
    fn transaction(
        &mut self,
        cmd: &Command,
        data: DataPhase<'_>,
        opts: &TransactionOptions,
    ) -> Result<Response>;

    /// Next event from the device's event channel. Returns `Ok(None)` on
    /// timeout without losing events.
    fn next_event(&mut self, timeout: Duration) -> Result<Option<Event>>;

    /// Transport-level recovery after a failed transaction.
    fn recover(&mut self) -> Result<RecoveryOutcome>;

    /// What this transport can do.
    fn capabilities(&self) -> TransportCapabilities;
}

impl<T: PtpTransport + ?Sized> PtpTransport for Box<T> {
    fn open_session(&mut self, session_id: u32, opts: &TransactionOptions) -> Result<Response> {
        (**self).open_session(session_id, opts)
    }
    fn close_session(&mut self, opts: &TransactionOptions) -> Result<Response> {
        (**self).close_session(opts)
    }
    fn transaction(
        &mut self,
        cmd: &Command,
        data: DataPhase<'_>,
        opts: &TransactionOptions,
    ) -> Result<Response> {
        (**self).transaction(cmd, data, opts)
    }
    fn next_event(&mut self, timeout: Duration) -> Result<Option<Event>> {
        (**self).next_event(timeout)
    }
    fn recover(&mut self) -> Result<RecoveryOutcome> {
        (**self).recover()
    }
    fn capabilities(&self) -> TransportCapabilities {
        (**self).capabilities()
    }
}

/// The data phase of a transaction.
///
/// Exhaustive on purpose: implementers must handle every variant, and ISO
/// 15740 defines exactly these three directions.
pub enum DataPhase<'a> {
    /// No data phase expected.
    None,
    /// Send this data to the device.
    Out(&'a [u8]),
    /// Stream incoming data into this sink.
    In(&'a mut dyn Write),
}

impl core::fmt::Debug for DataPhase<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::None => f.write_str("None"),
            Self::Out(d) => write!(f, "Out({} bytes)", d.len()),
            Self::In(_) => f.write_str("In(..)"),
        }
    }
}

/// Per-transaction options.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct TransactionOptions {
    /// Timeout for each USB transfer or socket read.
    pub transfer_timeout: Duration,
    /// Budget for the whole transaction (`None` = no overall limit).
    pub deadline: Option<Duration>,
    /// Maximum accepted Data-IN payload.
    pub max_in_bytes: Option<u64>,
}

impl Default for TransactionOptions {
    fn default() -> Self {
        Self {
            transfer_timeout: Duration::from_secs(5),
            deadline: None,
            max_in_bytes: None,
        }
    }
}

impl TransactionOptions {
    /// Set the per-transfer timeout.
    pub fn with_transfer_timeout(mut self, t: Duration) -> Self {
        self.transfer_timeout = t;
        self
    }
    /// Set the whole-transaction deadline.
    pub fn with_deadline(mut self, d: Option<Duration>) -> Self {
        self.deadline = d;
        self
    }
    /// Set the Data-IN size cap.
    pub fn with_max_in_bytes(mut self, n: Option<u64>) -> Self {
        self.max_in_bytes = n;
        self
    }
}

/// The kind of transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TransportKind {
    /// USB.
    Usb,
    /// PTP/IP.
    PtpIp,
    /// A replayed trace.
    Replay,
    /// A third-party transport.
    Other(&'static str),
}

/// What a transport can do.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct TransportCapabilities {
    /// The kind of transport.
    pub kind: TransportKind,
    /// The transport (or the OS) owns the PTP session.
    pub manages_session: bool,
    /// Largest data phase the transport can carry.
    pub max_data_len: Option<u64>,
}

impl TransportCapabilities {
    /// Capabilities for a transport of `kind`, with defaults for the rest.
    pub fn new(kind: TransportKind) -> Self {
        Self {
            kind,
            manages_session: false,
            max_data_len: None,
        }
    }
    /// Set `manages_session`.
    pub fn with_manages_session(mut self, v: bool) -> Self {
        self.manages_session = v;
        self
    }
    /// Set `max_data_len`.
    pub fn with_max_data_len(mut self, v: Option<u64>) -> Self {
        self.max_data_len = v;
        self
    }
}

/// How far transport-level recovery had to go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RecoveryOutcome {
    /// Pipes drained and cleared; session and camera state are intact.
    PipeRestored,
    /// The device was reset; the session and all vendor state are gone.
    DeviceReset,
}

/// A PTP command: operation code plus up to five parameters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    op: OpCode,
    params: Vec<u32>,
}

impl Command {
    /// A command with no parameters.
    pub fn new(op: OpCode) -> Self {
        Self {
            op,
            params: Vec::new(),
        }
    }

    /// Set the parameters (at most five).
    pub fn with_params(mut self, params: &[u32]) -> Result<Self> {
        if params.len() > 5 {
            return Err(Error::InvalidArgument(
                "a PTP command has at most 5 parameters",
            ));
        }
        self.params = params.to_vec();
        Ok(self)
    }

    /// The operation code.
    pub fn op(&self) -> OpCode {
        self.op
    }

    /// The parameters.
    pub fn params(&self) -> &[u32] {
        &self.params
    }
}

/// A PTP response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    code: ResponseCode,
    params: Vec<u32>,
    data_len: u64,
}

impl Response {
    /// Build a response (for transport implementers). At most five parameters.
    pub fn new(code: ResponseCode, params: &[u32], data_len: u64) -> Result<Self> {
        if params.len() > 5 {
            return Err(Error::InvalidArgument(
                "a PTP response has at most 5 parameters",
            ));
        }
        Ok(Self {
            code,
            params: params.to_vec(),
            data_len,
        })
    }

    /// The response code.
    pub fn code(&self) -> ResponseCode {
        self.code
    }

    /// The parameters.
    pub fn params(&self) -> &[u32] {
        &self.params
    }

    /// Bytes received in the data phase (0 if there was none).
    pub fn data_len(&self) -> u64 {
        self.data_len
    }

    /// Whether the code is `OK`.
    pub fn is_ok(&self) -> bool {
        self.code.is_ok()
    }

    /// `Ok(self)` if the code is `OK`, else `Error::Response`.
    pub fn ok_or_error(self, op: OpCode) -> Result<Self> {
        if self.is_ok() {
            Ok(self)
        } else {
            Err(Error::Response {
                op,
                code: self.code,
            })
        }
    }
}

/// A PTP event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    code: EventCode,
    params: Vec<u32>,
}

impl Event {
    /// Build an event (for transport implementers). At most three parameters.
    pub fn new(code: EventCode, params: &[u32]) -> Result<Self> {
        if params.len() > 3 {
            return Err(Error::InvalidArgument(
                "a PTP event has at most 3 parameters",
            ));
        }
        Ok(Self {
            code,
            params: params.to_vec(),
        })
    }

    /// The event code.
    pub fn code(&self) -> EventCode {
        self.code
    }

    /// The parameters.
    pub fn params(&self) -> &[u32] {
        &self.params
    }
}

/// Transaction-ID rules, shared by transports: 0 outside a session (and for
/// `OpenSession` itself), then 1.. inside a session, wrapping to 1, never 0.
#[derive(Clone, Debug, Default)]
pub struct TransactionIds {
    session_open: bool,
    next: u32,
}

impl TransactionIds {
    /// A counter with no session open.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether a session is open.
    pub fn session_open(&self) -> bool {
        self.session_open
    }

    /// The ID for the next transaction.
    pub fn next_id(&mut self) -> u32 {
        if !self.session_open {
            return 0;
        }
        let id = self.next;
        self.next = if id == u32::MAX { 1 } else { id + 1 };
        id
    }

    /// Call after a session was opened.
    pub fn session_opened(&mut self) {
        self.session_open = true;
        self.next = 1;
    }

    /// Call after the session was closed or lost (e.g. device reset).
    pub fn session_closed(&mut self) {
        self.session_open = false;
        self.next = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transaction_ids_follow_ptp_rules() {
        let mut ids = TransactionIds::new();
        assert_eq!(ids.next_id(), 0);
        assert_eq!(ids.next_id(), 0);
        ids.session_opened();
        assert_eq!(ids.next_id(), 1);
        assert_eq!(ids.next_id(), 2);
        ids.next = u32::MAX;
        assert_eq!(ids.next_id(), u32::MAX);
        assert_eq!(ids.next_id(), 1, "wraps to 1, never 0");
        ids.session_closed();
        assert_eq!(ids.next_id(), 0);
    }

    #[test]
    fn parameter_limits_are_enforced() {
        assert!(
            Command::new(OpCode::GET_DEVICE_INFO)
                .with_params(&[0; 6])
                .is_err()
        );
        assert!(Response::new(ResponseCode::OK, &[0; 6], 0).is_err());
        assert!(Event::new(EventCode(0x4002), &[0; 4]).is_err());
    }
}
