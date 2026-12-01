//! PTP-over-USB containers and session logic, on top of `UsbIo`.

use core::time::Duration;
use std::collections::VecDeque;
use std::io::Write;
use std::time::Instant;

use super::UsbOptions;
use super::io::UsbIo;
use crate::codes::{EventCode, OpCode, ResponseCode};
use crate::error::{EndpointKind, Error, Result};
use crate::transport::{
    Command, DataPhase, Event, PtpTransport, RecoveryOutcome, Response, TransactionIds,
    TransactionOptions, TransportCapabilities, TransportKind,
};

pub(crate) const HEADER_LEN: usize = 12;
/// Largest unexpected data phase silently drained when none was expected.
pub(crate) const MAX_DISCARD: u64 = 64 * 1024;
const MAX_LEADING_ZLPS: usize = 4;
const MAX_MIDSTREAM_ZLPS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContainerType {
    Command = 1,
    Data = 2,
    Response = 3,
    Event = 4,
}

impl ContainerType {
    fn from_u16(v: u16) -> Option<Self> {
        Some(match v {
            1 => Self::Command,
            2 => Self::Data,
            3 => Self::Response,
            4 => Self::Event,
            _ => return None,
        })
    }
}

pub(crate) fn encode_header(len: u32, kind: ContainerType, code: u16, tid: u32) -> [u8; 12] {
    let mut h = [0u8; 12];
    h[0..4].copy_from_slice(&len.to_le_bytes());
    h[4..6].copy_from_slice(&(kind as u16).to_le_bytes());
    h[6..8].copy_from_slice(&code.to_le_bytes());
    h[8..12].copy_from_slice(&tid.to_le_bytes());
    h
}

struct Header {
    len: u32,
    kind: ContainerType,
    code: u16,
    tid: u32,
}

fn parse_header(b: &[u8]) -> Result<Header> {
    let len = u32::from_le_bytes(b[0..4].try_into().unwrap());
    let raw_kind = u16::from_le_bytes(b[4..6].try_into().unwrap());
    let code = u16::from_le_bytes(b[6..8].try_into().unwrap());
    let tid = u32::from_le_bytes(b[8..12].try_into().unwrap());
    let kind = ContainerType::from_u16(raw_kind)
        .ok_or_else(|| Error::UnexpectedContainer(format!("unknown container type {raw_kind}")))?;
    if (len as usize) < HEADER_LEN {
        return Err(Error::UnexpectedContainer(format!(
            "container length {len} < 12"
        )));
    }
    if len == u32::MAX {
        return Err(Error::UnexpectedContainer(
            "indefinite-length containers are not supported".into(),
        ));
    }
    Ok(Header {
        len,
        kind,
        code,
        tid,
    })
}

fn params_from(b: &[u8]) -> Vec<u32> {
    b.chunks_exact(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
        .collect()
}

/// Where an incoming data phase goes.
enum DataSink<'a> {
    User {
        w: &'a mut dyn Write,
        err: Option<std::io::Error>,
    },
    /// No data phase was expected: drain up to `MAX_DISCARD`.
    Discard,
}

impl DataSink<'_> {
    fn deliver(&mut self, bytes: &[u8]) {
        if let DataSink::User { w, err } = self {
            if err.is_none() {
                if let Err(e) = w.write_all(bytes) {
                    *err = Some(e);
                }
            }
        }
    }
}

struct Received {
    kind: ContainerType,
    code: u16,
    tid: u32,
    params: Vec<u32>,
    data_len: u64,
}

/// A PTP session over some `UsbIo`.
pub(crate) struct UsbSession<I: UsbIo> {
    pub(crate) io: I,
    pub(crate) ids: TransactionIds,
    opts: UsbOptions,
    /// Bytes read past the end of the previous container.
    residual: Vec<u8>,
    /// The bulk pipe may hold unread data from a failed transaction.
    desync: bool,
    stalled: Vec<EndpointKind>,
    event_buf: Vec<u8>,
    events: VecDeque<Event>,
}

impl<I: UsbIo> UsbSession<I> {
    pub(crate) fn new(io: I, opts: UsbOptions) -> Self {
        Self {
            io,
            ids: TransactionIds::new(),
            opts,
            residual: Vec::new(),
            desync: false,
            stalled: Vec::new(),
            event_buf: Vec::new(),
            events: VecDeque::new(),
        }
    }

    fn round_up_in(&self, n: usize) -> usize {
        let mps = self.io.mps_in();
        n.max(1).div_ceil(mps) * mps
    }

    fn note_err(&mut self, e: Error) -> Error {
        if let Error::Stall { endpoint } = e {
            if endpoint != EndpointKind::Control && !self.stalled.contains(&endpoint) {
                self.stalled.push(endpoint);
            }
        }
        // A transfer that failed for another USB reason (e.g. a protocol
        // fault while the device still answers) may leave part of a data
        // phase queued too: drain before the next transaction.
        if e.needs_recovery() || matches!(e, Error::Usb(_)) {
            self.desync = true;
        }
        e
    }

    /// The timeout for the next transfer: `t`, cut down to what is left of
    /// the transaction's deadline. `Timeout` once the deadline has passed.
    fn budget(t: Duration, deadline: Option<Instant>) -> Result<Duration> {
        match deadline {
            Some(d) => {
                let left = d.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    Err(Error::Timeout)
                } else {
                    Ok(t.min(left))
                }
            }
            None => Ok(t),
        }
    }

    /// One host IN transfer of at least `want` bytes (rounded up to MPS),
    /// served from the residual buffer first.
    fn chunk(&mut self, want: usize, t: Duration, deadline: Option<Instant>) -> Result<Vec<u8>> {
        if !self.residual.is_empty() {
            tracing::warn!(
                bytes = self.residual.len(),
                "using bytes left over from the previous container"
            );
            return Ok(std::mem::take(&mut self.residual));
        }
        let t = Self::budget(t, deadline)?;
        let len = self.round_up_in(want);
        self.io.bulk_in(len, t)
    }

    fn write_out(&mut self, bytes: &[u8], t: Duration, deadline: Option<Instant>) -> Result<()> {
        let t = Self::budget(t, deadline)?;
        self.io.bulk_out(bytes, t)
    }

    fn send_container(
        &mut self,
        header: [u8; 12],
        payload: &[u8],
        t: Duration,
        deadline: Option<Instant>,
    ) -> Result<()> {
        let total = HEADER_LEN + payload.len();
        // Every chunk but the last must be a whole number of packets: a
        // short packet would end the transfer at the device.
        let mps = self.io.mps_out();
        let chunk = self.opts.chunk_size.max(HEADER_LEN + 1).div_ceil(mps) * mps;
        let first = payload.len().min(chunk - HEADER_LEN);
        let mut buf = Vec::with_capacity(HEADER_LEN + first);
        buf.extend_from_slice(&header);
        buf.extend_from_slice(&payload[..first]);
        self.write_out(&buf, t, deadline)?;
        for c in payload[first..].chunks(chunk) {
            self.write_out(c, t, deadline)?;
        }
        // One ZLP after the whole container, never between chunks.
        if self.opts.send_zlp && total % mps == 0 {
            self.write_out(&[], t, deadline)?;
        }
        Ok(())
    }

    fn send_command(
        &mut self,
        tid: u32,
        cmd: &Command,
        t: Duration,
        deadline: Option<Instant>,
    ) -> Result<()> {
        let mut payload = Vec::with_capacity(cmd.params().len() * 4);
        for p in cmd.params() {
            payload.extend_from_slice(&p.to_le_bytes());
        }
        let h = encode_header(
            (HEADER_LEN + payload.len()) as u32,
            ContainerType::Command,
            cmd.op().0,
            tid,
        );
        self.send_container(h, &payload, t, deadline)
    }

    fn send_data(
        &mut self,
        tid: u32,
        op: OpCode,
        data: &[u8],
        t: Duration,
        deadline: Option<Instant>,
    ) -> Result<()> {
        let len = u32::try_from(HEADER_LEN + data.len())
            .map_err(|_| Error::InvalidArgument("data phase too large for a PTP container"))?;
        let h = encode_header(len, ContainerType::Data, op.0, tid);
        self.send_container(h, data, t, deadline)
    }

    /// Read one container from Bulk-IN.
    fn read_container(
        &mut self,
        sink: &mut DataSink<'_>,
        max_in: u64,
        t: Duration,
        deadline: Option<Instant>,
    ) -> Result<Received> {
        let mps = self.io.mps_in();
        // Header: the first read of each container is exactly one MPS, so a
        // container can never run into the next one. Skip leading ZLPs.
        let mut buf = Vec::new();
        let mut zlps = 0;
        while buf.len() < HEADER_LEN {
            let c = self.chunk(mps, t, deadline)?;
            if c.is_empty() {
                zlps += 1;
                if zlps > MAX_LEADING_ZLPS {
                    return Err(Error::UnexpectedContainer(
                        "repeated zero-length packets".into(),
                    ));
                }
                continue;
            }
            buf.extend_from_slice(&c);
        }
        let h = parse_header(&buf)?;
        let total = h.len as usize;
        if buf.len() > total {
            self.residual = buf.split_off(total);
        }

        if h.kind != ContainerType::Data {
            let max = match h.kind {
                ContainerType::Event => HEADER_LEN + 12,
                _ => HEADER_LEN + 20,
            };
            if total > max {
                return Err(Error::UnexpectedContainer(format!(
                    "{:?} container of {total} bytes",
                    h.kind
                )));
            }
            let mut zlps = 0;
            while buf.len() < total {
                let c = self.chunk(total - buf.len(), t, deadline)?;
                if c.is_empty() {
                    zlps += 1;
                    if zlps > MAX_LEADING_ZLPS {
                        return Err(Error::UnexpectedContainer(format!(
                            "zero-length packets inside a {:?} container",
                            h.kind
                        )));
                    }
                    continue;
                }
                buf.extend_from_slice(&c);
                if buf.len() > total {
                    self.residual = buf.split_off(total);
                }
            }
            return Ok(Received {
                kind: h.kind,
                code: h.code,
                tid: h.tid,
                params: params_from(&buf[HEADER_LEN..total]),
                data_len: 0,
            });
        }

        // Data container.
        let payload_len = (total - HEADER_LEN) as u64;
        let limit = match sink {
            DataSink::Discard => MAX_DISCARD,
            DataSink::User { .. } => max_in.min(self.opts.max_data_container_bytes),
        };
        if payload_len > limit {
            // The rest of this data phase is still in the pipe.
            self.desync = true;
            return Err(match sink {
                DataSink::Discard => Error::UnexpectedContainer(format!(
                    "unexpected data phase of {payload_len} bytes"
                )),
                DataSink::User { .. } => Error::DataTooLarge {
                    announced: payload_len,
                    limit,
                },
            });
        }
        if matches!(sink, DataSink::Discard) && payload_len > 0 {
            tracing::warn!(
                op = h.code,
                bytes = payload_len,
                "discarding unexpected data phase"
            );
        }
        sink.deliver(&buf[HEADER_LEN..]);
        let mut remaining = total - buf.len();
        let mut zlps = 0;
        while remaining > 0 {
            let want = remaining.min(self.opts.chunk_size);
            let mut c = self.chunk(want, t, deadline)?;
            if c.is_empty() {
                zlps += 1;
                if zlps > MAX_MIDSTREAM_ZLPS {
                    return Err(Error::UnexpectedContainer(
                        "zero-length packets inside a data phase".into(),
                    ));
                }
                continue;
            }
            zlps = 0;
            if c.len() > remaining {
                self.residual = c.split_off(remaining);
            }
            sink.deliver(&c);
            remaining -= c.len();
        }
        Ok(Received {
            kind: ContainerType::Data,
            code: h.code,
            tid: h.tid,
            params: Vec::new(),
            data_len: payload_len,
        })
    }

    fn run_transaction(
        &mut self,
        tid: u32,
        cmd: &Command,
        data: DataPhase<'_>,
        topts: &TransactionOptions,
    ) -> Result<Response> {
        let t = topts.transfer_timeout;
        let deadline = topts.deadline.map(|d| Instant::now() + d);
        let max_in = topts.max_in_bytes.unwrap_or(u64::MAX);
        self.send_command(tid, cmd, t, deadline)?;
        let mut sent_data = false;
        let mut sink = match data {
            DataPhase::Out(d) => {
                self.send_data(tid, cmd.op(), d, t, deadline)?;
                sent_data = true;
                DataSink::Discard
            }
            DataPhase::In(w) => DataSink::User { w, err: None },
            DataPhase::None => DataSink::Discard,
        };
        let mut data_len = 0;
        let mut saw_data = false;
        loop {
            let c = self.read_container(&mut sink, max_in, t, deadline)?;
            match c.kind {
                ContainerType::Event => {
                    tracing::warn!(code = c.code, "event container on the bulk pipe");
                    if let Ok(e) = Event::new(EventCode(c.code), &c.params[..c.params.len().min(3)])
                    {
                        self.events.push_back(e);
                    }
                    continue;
                }
                ContainerType::Command => {
                    return Err(Error::UnexpectedContainer(
                        "command container from device".into(),
                    ));
                }
                _ => {}
            }
            if c.tid != tid {
                return Err(Error::TransactionMismatch {
                    expected: tid,
                    got: c.tid,
                });
            }
            match c.kind {
                ContainerType::Data => {
                    if sent_data {
                        return Err(Error::UnexpectedContainer(
                            "data phase in both directions".into(),
                        ));
                    }
                    // ISO 15740: at most one data container per transaction
                    // (a second one would also get around max_in_bytes).
                    if saw_data {
                        return Err(Error::UnexpectedContainer(
                            "second data container in one transaction".into(),
                        ));
                    }
                    saw_data = true;
                    // A discarded (unexpected) data phase reports no data.
                    if matches!(sink, DataSink::User { .. }) {
                        data_len = c.data_len;
                    }
                }
                ContainerType::Response => {
                    if let DataSink::User { err, .. } = &mut sink {
                        if let Some(e) = err.take() {
                            return Err(Error::Sink(e));
                        }
                    }
                    let n = c.params.len().min(5);
                    return Response::new(ResponseCode(c.code), &c.params[..n], data_len);
                }
                _ => unreachable!(),
            }
        }
    }

    /// Discard whatever is waiting on Bulk-IN (bounded).
    fn drain_bulk_in(&mut self) {
        self.residual.clear();
        let mps = self.io.mps_in();
        let len = self.opts.chunk_size.max(mps) / mps * mps;
        let mut drained = 0usize;
        for _ in 0..512 {
            match self.io.bulk_in(len, Duration::from_millis(100)) {
                Ok(c) if !c.is_empty() => drained += c.len(),
                Ok(_) => {}
                Err(Error::Timeout) => break,
                Err(e) => {
                    let _ = self.note_err(e);
                    break;
                }
            }
        }
        if drained > 0 {
            tracing::info!(bytes = drained, "drained stale data from Bulk-IN");
        }
    }

    fn probe(&mut self) -> Result<()> {
        let topts = TransactionOptions::default().with_transfer_timeout(Duration::from_secs(2));
        let cmd = Command::new(OpCode::GET_DEVICE_INFO);
        let tid = self.ids.next_id();
        let mut sink = std::io::sink();
        self.run_transaction(tid, &cmd, DataPhase::In(&mut sink), &topts)?
            .ok_or_error(OpCode::GET_DEVICE_INFO)
            .map(|_| ())
    }

    fn clear_stalled(&mut self) {
        for ep in std::mem::take(&mut self.stalled) {
            if ep == EndpointKind::InterruptIn {
                self.io.cancel_interrupt();
            }
            if let Err(e) = self.io.clear_halt(ep) {
                tracing::warn!(?ep, error = %e, "clear_halt failed");
            }
        }
    }

    fn parse_event(&mut self) -> Option<Event> {
        if self.event_buf.len() < HEADER_LEN {
            return None;
        }
        let h = match parse_header(&self.event_buf) {
            Ok(h) if h.kind == ContainerType::Event && h.len as usize <= HEADER_LEN + 12 => h,
            _ => {
                tracing::warn!(
                    bytes = self.event_buf.len(),
                    "discarding malformed event data"
                );
                self.event_buf.clear();
                return None;
            }
        };
        let total = h.len as usize;
        if self.event_buf.len() < total {
            return None;
        }
        let params = params_from(&self.event_buf[HEADER_LEN..total]);
        self.event_buf.drain(..total);
        Event::new(EventCode(h.code), &params).ok()
    }
}

impl<I: UsbIo> PtpTransport for UsbSession<I> {
    fn open_session(&mut self, session_id: u32, topts: &TransactionOptions) -> Result<Response> {
        if session_id == 0 {
            return Err(Error::InvalidArgument("session ID 0 is reserved"));
        }
        self.ids.session_closed();
        let cmd = Command::new(OpCode::OPEN_SESSION).with_params(&[session_id])?;
        let r = self.transaction_with_tid(0, &cmd, DataPhase::None, topts)?;
        if r.is_ok() {
            self.ids.session_opened();
        }
        Ok(r)
    }

    fn close_session(&mut self, topts: &TransactionOptions) -> Result<Response> {
        if !self.ids.session_open() {
            // E.g. after SessionAlreadyOpen: the camera has a session we didn't open.
            self.ids.session_opened();
        }
        let r = self.transaction(&Command::new(OpCode::CLOSE_SESSION), DataPhase::None, topts);
        self.ids.session_closed();
        r
    }

    fn transaction(
        &mut self,
        cmd: &Command,
        data: DataPhase<'_>,
        topts: &TransactionOptions,
    ) -> Result<Response> {
        let tid = self.ids.next_id();
        self.transaction_with_tid(tid, cmd, data, topts)
    }

    fn next_event(&mut self, timeout: Duration) -> Result<Option<Event>> {
        if let Some(e) = self.events.pop_front() {
            return Ok(Some(e));
        }
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(e) = self.parse_event() {
                return Ok(Some(e));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self.io.interrupt_in(left) {
                Ok(Some(b)) => self.event_buf.extend_from_slice(&b),
                Ok(None) => return Ok(None),
                Err(e) => return Err(self.note_err(e)),
            }
            // Parse before checking the deadline, so an event read with a
            // zero timeout is returned now, not on the next call.
            if let Some(e) = self.parse_event() {
                return Ok(Some(e));
            }
            // A partial event stays buffered for the next call.
            if Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }

    fn recover(&mut self) -> Result<RecoveryOutcome> {
        // Level 1: drain pipes, clear halts we saw.
        tracing::info!("recovery level 1: drain and clear halts");
        self.io.cancel_interrupt();
        self.event_buf.clear();
        self.clear_stalled();
        self.drain_bulk_in();
        // The drain may itself have hit a halt.
        self.clear_stalled();
        self.desync = false;
        if let Err(e) = self.probe() {
            let _ = self.note_err(e);
        } else {
            return Ok(RecoveryOutcome::PipeRestored);
        }

        // Level 2: ask the device which endpoints are halted.
        tracing::info!("recovery level 2: Get Device Status");
        for _ in 0..10 {
            match self.io.class_get_device_status() {
                Ok(s) if s.len() >= 4 => {
                    // Bytes 0-1 are wLength: ignore any padding after it.
                    let w_len = usize::from(u16::from_le_bytes([s[0], s[1]]));
                    let s = &s[..s.len().min(w_len.max(4))];
                    let code = u16::from_le_bytes([s[2], s[3]]);
                    for ep in s[4..]
                        .chunks_exact(4)
                        .filter_map(|c| self.io.endpoint_kind(c[0]))
                    {
                        if !self.stalled.contains(&ep) {
                            self.stalled.push(ep);
                        }
                    }
                    self.clear_stalled();
                    if code == ResponseCode::OK.0 {
                        break;
                    }
                }
                Ok(_) => break,
                Err(e) => {
                    tracing::warn!(error = %e, "Get Device Status failed");
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        self.drain_bulk_in();
        self.desync = false;
        if self.probe().is_ok() {
            return Ok(RecoveryOutcome::PipeRestored);
        }

        // Level 3: device reset. The session is gone.
        tracing::warn!("recovery level 3: Device Reset");
        self.io.cancel_interrupt();
        self.io.class_device_reset()?;
        self.ids.session_closed();
        std::thread::sleep(Duration::from_millis(200));
        self.drain_bulk_in();
        self.desync = false;
        self.probe()?;
        Ok(RecoveryOutcome::DeviceReset)
    }

    fn capabilities(&self) -> TransportCapabilities {
        TransportCapabilities::new(TransportKind::Usb)
            .with_max_data_len(Some(self.opts.max_data_container_bytes))
    }
}

impl<I: UsbIo> UsbSession<I> {
    fn transaction_with_tid(
        &mut self,
        tid: u32,
        cmd: &Command,
        data: DataPhase<'_>,
        topts: &TransactionOptions,
    ) -> Result<Response> {
        if self.desync {
            tracing::info!("bulk pipe out of sync after an earlier error; draining first");
            self.drain_bulk_in();
            self.desync = false;
        }
        self.run_transaction(tid, cmd, data, topts)
            .map_err(|e| self.note_err(e))
    }
}

#[cfg(test)]
mod tests {
    use super::super::io::fake::FakeIo;
    use super::*;

    fn container(kind: ContainerType, code: u16, tid: u32, payload: &[u8]) -> Vec<u8> {
        let mut v = encode_header((12 + payload.len()) as u32, kind, code, tid).to_vec();
        v.extend_from_slice(payload);
        v
    }

    fn response(tid: u32, code: u16) -> Vec<u8> {
        container(ContainerType::Response, code, tid, &[])
    }

    fn session(mps: usize) -> UsbSession<FakeIo> {
        UsbSession::new(
            FakeIo::new(mps),
            UsbOptions::default().with_chunk_size(4096),
        )
    }

    fn topts() -> TransactionOptions {
        TransactionOptions::default()
    }

    fn get(s: &mut UsbSession<FakeIo>, op: OpCode) -> (Result<Response>, Vec<u8>) {
        let mut out = Vec::new();
        let r = s.transaction(&Command::new(op), DataPhase::In(&mut out), &topts());
        (r, out)
    }

    #[test]
    fn command_encoding_matches_observed_wire_bytes() {
        // Observed on the wire (RX100 IV): SDIO_Connect(1,0,0) with TID 2.
        let mut s = session(512);
        s.ids.session_opened();
        s.ids.next_id(); // 1 used by GetDeviceInfo
        s.io.push_in(container(ContainerType::Data, 0x9201, 2, &[0; 8]));
        s.io.push_in(response(2, 0x2001));
        let cmd = Command::new(OpCode::SDIO_CONNECT)
            .with_params(&[1, 0, 0])
            .unwrap();
        let mut sink = std::io::sink();
        let r = s
            .transaction(&cmd, DataPhase::In(&mut sink), &topts())
            .unwrap();
        assert!(r.is_ok());
        assert_eq!(r.data_len(), 8);
        assert_eq!(
            s.io.bulk_out[0],
            [
                0x18, 0, 0, 0, 1, 0, 0x01, 0x92, 2, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            ]
        );
    }

    #[test]
    fn first_read_is_one_mps_then_exact_remainder() {
        let mut s = session(512);
        let payload: Vec<u8> = (0..3000u32).map(|i| i as u8).collect();
        s.io.push_in(container(ContainerType::Data, 0x1009, 0, &payload));
        s.io.push_in(response(0, 0x2001));
        let (r, out) = get(&mut s, OpCode::GET_OBJECT);
        assert_eq!(r.unwrap().data_len(), 3000);
        assert_eq!(out, payload);
        // 3012 bytes: 512 header read, then 2500 rounded up to 2560, then 512 for the response.
        assert_eq!(s.io.in_requests, vec![512, 2560, 512]);
    }

    #[test]
    fn trailing_zlp_after_exact_multiple_is_skipped() {
        let mut s = session(512);
        let payload = vec![7u8; 1024 - 12];
        s.io.push_in(container(ContainerType::Data, 0x1009, 0, &payload));
        s.io.push_in(Vec::new()); // device ZLP
        s.io.push_in(response(0, 0x2001));
        let (r, out) = get(&mut s, OpCode::GET_OBJECT);
        assert!(r.unwrap().is_ok());
        assert_eq!(out.len(), 1012);
    }

    #[test]
    fn missing_data_phase_is_ok_with_zero_length() {
        let mut s = session(512);
        s.io.push_in(response(0, 0x2009));
        let (r, out) = get(&mut s, OpCode::GET_OBJECT_INFO);
        let r = r.unwrap();
        assert_eq!(r.code(), ResponseCode::INVALID_OBJECT_HANDLE);
        assert_eq!(r.data_len(), 0);
        assert!(out.is_empty());
    }

    #[test]
    fn unexpected_small_data_phase_is_discarded() {
        let mut s = session(512);
        s.io.push_in(container(ContainerType::Data, 0x9201, 0, &[0; 8]));
        s.io.push_in(response(0, 0x2001));
        let r = s
            .transaction(
                &Command::new(OpCode::SDIO_CONNECT),
                DataPhase::None,
                &topts(),
            )
            .unwrap();
        assert!(r.is_ok());
        assert_eq!(r.data_len(), 0, "discarded data isn't reported");
    }

    #[test]
    fn second_data_container_is_rejected() {
        let mut s = session(512);
        s.io.push_in(container(ContainerType::Data, 0x1009, 0, &[1; 8]));
        s.io.push_in(container(ContainerType::Data, 0x1009, 0, &[2; 8]));
        s.io.push_in(response(0, 0x2001));
        let (r, _) = get(&mut s, OpCode::GET_OBJECT);
        assert!(matches!(r, Err(Error::UnexpectedContainer(_))), "{r:?}");
    }

    #[test]
    fn zlps_inside_a_response_container_are_bounded() {
        let mut s = session(16);
        let full = container(ContainerType::Response, 0x2001, 0, &[0; 20]);
        s.io.push_in(full[..16].to_vec());
        for _ in 0..10 {
            s.io.push_in(Vec::new());
        }
        let r = s.transaction(
            &Command::new(OpCode::SDIO_CONNECT),
            DataPhase::None,
            &topts(),
        );
        assert!(matches!(r, Err(Error::UnexpectedContainer(_))), "{r:?}");
    }

    #[test]
    fn unexpected_large_data_phase_is_an_error_and_marks_desync() {
        let mut s = session(512);
        s.io.push_in(container(ContainerType::Data, 0x1009, 0, &vec![0; 70_000]));
        let r = s.transaction(&Command::new(OpCode::GET_OBJECT), DataPhase::None, &topts());
        assert!(matches!(r, Err(Error::UnexpectedContainer(_))));
        assert!(s.desync);
    }

    #[test]
    fn size_cap_refuses_before_writing() {
        let mut s = session(512);
        s.io.push_in(container(ContainerType::Data, 0x1009, 0, &vec![1; 2000]));
        let mut out = Vec::new();
        let o = topts().with_max_in_bytes(Some(1000));
        let r = s.transaction(
            &Command::new(OpCode::GET_OBJECT),
            DataPhase::In(&mut out),
            &o,
        );
        assert!(matches!(
            r,
            Err(Error::DataTooLarge {
                announced: 2000,
                limit: 1000
            })
        ));
        assert!(out.is_empty());
    }

    #[test]
    fn transaction_id_mismatch_is_detected() {
        let mut s = session(512);
        s.io.push_in(response(7, 0x2001));
        let (r, _) = get(&mut s, OpCode::GET_DEVICE_INFO);
        assert!(matches!(
            r,
            Err(Error::TransactionMismatch {
                expected: 0,
                got: 7
            })
        ));
    }

    #[test]
    fn garbage_header_is_unexpected_container() {
        let mut s = session(512);
        s.io.push_in(vec![0xAB; 512]);
        let (r, _) = get(&mut s, OpCode::GET_DEVICE_INFO);
        assert!(matches!(r, Err(Error::UnexpectedContainer(_))));
    }

    #[test]
    fn one_zlp_after_a_multi_chunk_exact_mps_container() {
        let mut s = UsbSession::new(FakeIo::new(512), UsbOptions::default().with_chunk_size(512));
        s.io.push_in(response(0, 0x2001));
        let data = vec![9u8; 3 * 512 - 12];
        s.transaction(
            &Command::new(OpCode::SDIO_SET_EXT_DEVICE_PROP_VALUE),
            DataPhase::Out(&data),
            &topts(),
        )
        .unwrap();
        // command, then 3 data chunks, then exactly one ZLP.
        let sizes: Vec<usize> = s.io.bulk_out.iter().map(|b| b.len()).collect();
        assert_eq!(sizes, vec![12, 512, 512, 512, 0]);
    }

    #[test]
    fn no_zlp_when_not_a_multiple() {
        let mut s = session(512);
        s.io.push_in(response(0, 0x2001));
        s.transaction(
            &Command::new(OpCode::SDIO_SET_EXT_DEVICE_PROP_VALUE),
            DataPhase::Out(&[1]),
            &topts(),
        )
        .unwrap();
        let sizes: Vec<usize> = s.io.bulk_out.iter().map(|b| b.len()).collect();
        assert_eq!(sizes, vec![12, 13]);
    }

    #[test]
    fn out_chunks_are_whole_packets_when_chunk_size_is_not() {
        // chunk_size 1000 on a 512-byte endpoint: every chunk but the last
        // must be a multiple of 512, or a short packet ends the transfer.
        let mut s = UsbSession::new(
            FakeIo::new(512),
            UsbOptions::default().with_chunk_size(1000),
        );
        s.io.push_in(response(0, 0x2001));
        let data = vec![7u8; 3000];
        s.transaction(
            &Command::new(OpCode::SDIO_SET_EXT_DEVICE_PROP_VALUE),
            DataPhase::Out(&data),
            &topts(),
        )
        .unwrap();
        let sizes: Vec<usize> = s.io.bulk_out.iter().map(|b| b.len()).collect();
        assert_eq!(sizes[0], 12, "command");
        let (last, full) = sizes[1..].split_last().unwrap();
        assert!(full.iter().all(|n| n % 512 == 0), "{sizes:?}");
        assert_eq!(full.iter().sum::<usize>() + last, 3012);
    }

    #[test]
    fn passed_deadline_times_out_before_any_transfer() {
        let mut s = session(512);
        s.io.push_in(response(0, 0x2001));
        let opts = topts().with_deadline(Some(Duration::ZERO));
        let r = s.transaction(
            &Command::new(OpCode::GET_DEVICE_INFO),
            DataPhase::None,
            &opts,
        );
        assert!(matches!(r, Err(Error::Timeout)));
        assert!(s.io.bulk_out.is_empty());
    }

    #[test]
    fn event_read_with_zero_timeout_is_returned_at_once() {
        let mut s = session(512);
        let ev = vec![
            0x10, 0, 0, 0, 4, 0, 0x03, 0xC2, 0xFF, 0xFF, 0xFF, 0xFF, 0x1D, 0xD2, 0, 0,
        ];
        s.io.interrupts.push_back(ev);
        let e = s.next_event(Duration::ZERO).unwrap();
        assert_eq!(e.unwrap().code(), EventCode::SONY_DEVICE_PROP_CHANGED);
        assert!(s.event_buf.is_empty());
    }

    #[test]
    fn open_session_uses_tid_zero_then_counts_from_one() {
        let mut s = session(512);
        s.io.push_in(response(0, 0x2001));
        s.io.push_in(response(1, 0x2001));
        assert!(s.open_session(1, &topts()).unwrap().is_ok());
        let (r, _) = get(&mut s, OpCode::GET_DEVICE_INFO);
        assert!(r.unwrap().is_ok());
        assert_eq!(&s.io.bulk_out[1][8..12], &1u32.to_le_bytes());
    }

    #[test]
    fn events_are_reassembled_and_parsed() {
        let mut s = session(512);
        // Observed on the wire: 0xC203 with TID 0xFFFFFFFF and param 0xD21D.
        let ev = vec![
            0x10, 0, 0, 0, 4, 0, 0x03, 0xC2, 0xFF, 0xFF, 0xFF, 0xFF, 0x1D, 0xD2, 0, 0,
        ];
        s.io.interrupts.push_back(ev[..8].to_vec());
        s.io.interrupts.push_back(ev[8..].to_vec());
        let e = s.next_event(Duration::from_millis(10)).unwrap().unwrap();
        assert_eq!(e.code(), EventCode::SONY_DEVICE_PROP_CHANGED);
        assert_eq!(e.params(), &[0xD21D]);
        assert!(s.next_event(Duration::from_millis(1)).unwrap().is_none());
    }

    #[test]
    fn sink_failure_still_drains_and_reports() {
        struct Failing;
        impl Write for Failing {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("disk full"))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut s = session(512);
        s.io.push_in(container(ContainerType::Data, 0x1009, 0, &[1; 100]));
        s.io.push_in(response(0, 0x2001));
        let mut w = Failing;
        let r = s.transaction(
            &Command::new(OpCode::GET_OBJECT),
            DataPhase::In(&mut w),
            &topts(),
        );
        assert!(matches!(r, Err(Error::Sink(_))));
        assert!(s.io.bulk_in.is_empty(), "response was consumed");
        assert!(!s.desync);
    }

    #[test]
    fn recovery_level_one_restores_pipe() {
        let mut s = session(512);
        s.ids.session_opened();
        s.io.push_in(vec![0xEE; 300]); // stale bytes
        // drain hits the end of the script → Timeout ends the drain; the probe
        // needs a fresh script:
        let r = {
            s.stalled.push(EndpointKind::BulkIn);
            s.io.cancel_interrupt();
            s.clear_stalled();
            s.drain_bulk_in();
            s.io.push_in(container(ContainerType::Data, 0x1001, 1, &[0; 4]));
            s.io.push_in(response(1, 0x2001));
            s.probe()
        };
        assert!(r.is_ok());
        assert_eq!(s.io.halts_cleared, vec![EndpointKind::BulkIn]);
    }
}
