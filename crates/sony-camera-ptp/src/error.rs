//! Error type.

use crate::codes::{OpCode, PropCode, ResponseCode};

/// Result alias for this crate.
pub type Result<T, E = Error> = core::result::Result<T, E>;

/// Which USB endpoint an error refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum EndpointKind {
    /// The default control pipe (class requests).
    Control,
    /// Bulk OUT (commands and outgoing data).
    BulkOut,
    /// Bulk IN (incoming data and responses).
    BulkIn,
    /// Interrupt IN (events).
    InterruptIn,
}

/// Why an operation is unsupported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum UnsupportedReason {
    /// The camera doesn't report this control.
    Control(PropCode),
    /// The camera doesn't report this operation.
    Operation(OpCode),
    /// The feature needs a different Sony protocol version than the one
    /// negotiated (e.g. stepping controls are v2, direct exposure writes v3).
    ProtocolVersion,
}

/// Errors returned by this crate.
///
/// Variants are deliberately not individually `#[non_exhaustive]`, so
/// third-party transports can construct them.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// A USB-level failure without a more specific variant.
    #[error("USB error: {0}")]
    Usb(String),
    /// A failure inside a third-party transport.
    #[error("transport error: {0}")]
    Transport(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// A transfer or transaction timed out.
    #[error("timed out")]
    Timeout,
    /// An endpoint stalled.
    #[error("endpoint {endpoint:?} stalled")]
    Stall {
        /// The stalled endpoint.
        endpoint: EndpointKind,
    },
    /// The device was disconnected.
    #[error("device disconnected")]
    Disconnected,
    /// Another process (or the OS) holds the camera's interface.
    #[error("camera interface is busy: {hint}")]
    InterfaceBusy {
        /// What to do about it.
        hint: &'static str,
    },
    /// The OS denied access to the device.
    #[error("permission denied opening the camera: {hint}")]
    PermissionDenied {
        /// What to do about it.
        hint: &'static str,
    },
    /// No matching camera was found.
    #[error("no matching camera found")]
    NotFound,
    /// The device sent a container that doesn't fit the protocol at this point.
    #[error("unexpected container: {0}")]
    UnexpectedContainer(String),
    /// An incoming data phase is larger than allowed.
    #[error("data phase of {announced} bytes exceeds the limit of {limit} bytes")]
    DataTooLarge {
        /// Payload size announced by the device.
        announced: u64,
        /// The limit in force.
        limit: u64,
    },
    /// A container's transaction ID didn't match the command's.
    #[error("transaction ID mismatch: expected {expected}, got {got}")]
    TransactionMismatch {
        /// The command's transaction ID.
        expected: u32,
        /// The ID in the device's container.
        got: u32,
    },
    /// A dataset ended before a field could be read.
    #[error("truncated data at offset {offset} (needed {needed} more bytes)")]
    Truncated {
        /// Byte offset where the read failed.
        offset: usize,
        /// Bytes needed.
        needed: usize,
    },
    /// A dataset couldn't be parsed.
    #[error("parse error at offset {offset}{}: {reason}", prop.map(|p| format!(" (property {p})")).unwrap_or_default())]
    Parse {
        /// The property being parsed, if any.
        prop: Option<PropCode>,
        /// Byte offset of the problem.
        offset: usize,
        /// What went wrong.
        reason: String,
    },
    /// The camera answered an operation with a non-OK response code.
    #[error("{op} failed with response {code}")]
    Response {
        /// The operation.
        op: OpCode,
        /// The response code.
        code: ResponseCode,
    },
    /// A property the operation needs isn't in the property snapshot.
    #[error("property {prop} is not available")]
    PropertyUnavailable {
        /// The missing property.
        prop: PropCode,
    },
    /// The camera isn't in a USB mode this crate can control.
    #[error("camera is not in PC Remote mode{}: {hint}", vendor_ext_note(.found_vendor_ext))]
    WrongUsbMode {
        /// The vendor extension ID the camera reported, if it was read (a
        /// Mass Storage device has no PTP interface to read it from).
        found_vendor_ext: Option<u32>,
        /// What to do about it.
        hint: &'static str,
    },
    /// The operation isn't supported by this camera or this crate version.
    #[error("unsupported: {0:?}")]
    Unsupported(UnsupportedReason),
    /// Writing to the caller's data sink failed. The transfer was drained to
    /// keep the connection in sync.
    #[error("writing to the data sink failed: {0}")]
    Sink(#[source] std::io::Error),
    /// Invalid argument passed to this crate.
    #[error("invalid argument: {0}")]
    InvalidArgument(&'static str),
    /// The camera's settings didn't become valid in time (right after the
    /// camera appears, some bodies report placeholder values).
    #[error("camera not ready: {hint}")]
    NotReady {
        /// What to do about it.
        hint: &'static str,
    },
    /// Autofocus was active, reported no focus, and no shot appeared.
    #[error("no shot: autofocus didn't find focus")]
    NoFocus,
    /// No shot became ready before the deadline.
    #[error("capture timed out: {hint}")]
    CaptureTimeout {
        /// What to check.
        hint: &'static str,
    },
    /// Shots are already waiting (or still processing) in camera memory
    /// and pre-draining is off.
    #[error("{count} shot(s) already waiting in camera memory; download them first")]
    ShotsWaiting {
        /// How many.
        count: u16,
    },
    /// The camera kept offering the same file after it was downloaded, so
    /// draining stopped.
    #[error(
        "shooting file info stayed 0x{raw:04X} and the same file was offered again; stopped draining"
    )]
    DrainStalled {
        /// The raw `0xD215` value.
        raw: u16,
    },
    /// A property write was accepted but the value didn't change in time.
    /// The camera answers OK and silently ignores values it can't apply now.
    #[error("{prop} didn't change to the requested value (still {current})")]
    SetNotApplied {
        /// The property.
        prop: PropCode,
        /// Its value when giving up.
        current: String,
    },
    /// Live view isn't available right now (Live View Status isn't enabled).
    #[error("live view is not available (Live View Status = {status})")]
    LiveViewUnavailable {
        /// The raw Live View Status value.
        status: u8,
    },
    /// A downloaded object's length doesn't match its `ObjectInfo`.
    #[error("object size mismatch: ObjectInfo says {expected} bytes, received {got}")]
    ObjectSizeMismatch {
        /// `ObjectCompressedSize`.
        expected: u64,
        /// Bytes received.
        got: u64,
    },
}

impl Error {
    /// Wrap a third-party transport error.
    pub fn transport(e: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::Transport(Box::new(e))
    }

    /// Whether this error suggests the connection is out of sync and
    /// `recover()` should be attempted.
    pub fn needs_recovery(&self) -> bool {
        matches!(
            self,
            Error::Timeout
                | Error::Stall { .. }
                | Error::UnexpectedContainer(_)
                | Error::TransactionMismatch { .. }
        )
    }
}

fn vendor_ext_note(v: &Option<u32>) -> String {
    match v {
        Some(v) => format!(" (vendor extension 0x{v:08X})"),
        None => String::new(),
    }
}
