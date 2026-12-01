//! A transport implemented outside the crate, using only public API, drives
//! the full connect sequence. Proves third-party transports are possible and
//! pins the connect sequence's order.

use std::collections::VecDeque;
use std::time::Duration;

use sony_camera_ptp::codes::{OpCode, ResponseCode};
use sony_camera_ptp::transport::{
    Command, DataPhase, Event, PtpTransport, RecoveryOutcome, Response, TransactionOptions,
    TransportCapabilities, TransportKind,
};
use sony_camera_ptp::{ConnectOptions, Error, ProtocolRequest, ProtocolVersion, SonyCamera};

/// One expected call and the camera's reply.
struct Step {
    op: OpCode,
    params: Vec<u32>,
    data_in: Vec<u8>,
    code: ResponseCode,
    resp_params: Vec<u32>,
}

struct Scripted {
    steps: VecDeque<Step>,
    sent: Vec<(OpCode, Vec<u32>, Vec<u8>)>,
}

impl Scripted {
    fn serve(&mut self, cmd: &Command, data: DataPhase<'_>) -> sony_camera_ptp::Result<Response> {
        let s = self
            .steps
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected {:?}", cmd.op()));
        assert_eq!(
            (s.op, s.params.as_slice()),
            (cmd.op(), cmd.params()),
            "call order"
        );
        let mut out = Vec::new();
        let n = match data {
            DataPhase::In(w) => {
                w.write_all(&s.data_in).unwrap();
                s.data_in.len() as u64
            }
            DataPhase::Out(d) => {
                out = d.to_vec();
                0
            }
            DataPhase::None => 0,
        };
        self.sent.push((cmd.op(), cmd.params().to_vec(), out));
        Response::new(s.code, &s.resp_params, n)
    }
}

impl PtpTransport for Scripted {
    fn open_session(
        &mut self,
        id: u32,
        _o: &TransactionOptions,
    ) -> sony_camera_ptp::Result<Response> {
        let cmd = Command::new(OpCode::OPEN_SESSION).with_params(&[id])?;
        self.serve(&cmd, DataPhase::None)
    }
    fn close_session(&mut self, _o: &TransactionOptions) -> sony_camera_ptp::Result<Response> {
        self.serve(&Command::new(OpCode::CLOSE_SESSION), DataPhase::None)
    }
    fn transaction(
        &mut self,
        cmd: &Command,
        data: DataPhase<'_>,
        _o: &TransactionOptions,
    ) -> sony_camera_ptp::Result<Response> {
        self.serve(cmd, data)
    }
    fn next_event(&mut self, _t: Duration) -> sony_camera_ptp::Result<Option<Event>> {
        Ok(None)
    }
    fn recover(&mut self) -> sony_camera_ptp::Result<RecoveryOutcome> {
        Ok(RecoveryOutcome::PipeRestored)
    }
    fn capabilities(&self) -> TransportCapabilities {
        TransportCapabilities::new(TransportKind::Other("scripted"))
            .with_manages_session(false)
            .with_max_data_len(None)
    }
}

fn ptp_string(s: &str, out: &mut Vec<u8>) {
    if s.is_empty() {
        out.push(0);
        return;
    }
    let units: Vec<u16> = s.encode_utf16().chain([0]).collect();
    out.push(units.len() as u8);
    for u in units {
        out.extend_from_slice(&u.to_le_bytes());
    }
}

fn u16_array(v: &[u16], out: &mut Vec<u8>) {
    out.extend_from_slice(&(v.len() as u32).to_le_bytes());
    for x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
}

fn device_info(vendor_ext: u32) -> Vec<u8> {
    device_info_with(vendor_ext, &[])
}

fn device_info_with(vendor_ext: u32, extra_ops: &[u16]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&100u16.to_le_bytes());
    b.extend_from_slice(&vendor_ext.to_le_bytes());
    b.extend_from_slice(&100u16.to_le_bytes());
    ptp_string("Sony PTP Extensions", &mut b);
    b.extend_from_slice(&0u16.to_le_bytes());
    let mut ops = vec![
        0x1001, 0x1002, 0x1003, 0x9201, 0x9202, 0x9205, 0x9207, 0x9209,
    ];
    ops.extend_from_slice(extra_ops);
    u16_array(&ops, &mut b);
    u16_array(&[0xC201, 0xC203], &mut b);
    u16_array(&[], &mut b);
    u16_array(&[], &mut b);
    u16_array(&[], &mut b);
    ptp_string("Sony Corporation", &mut b);
    ptp_string("DSC-RX100M4", &mut b);
    ptp_string("1.0", &mut b);
    ptp_string("0000000000000000TEST", &mut b);
    b
}

fn step(op: OpCode, params: &[u32], data_in: Vec<u8>) -> Step {
    Step {
        op,
        params: params.to_vec(),
        data_in,
        code: ResponseCode::OK,
        resp_params: Vec::new(),
    }
}

fn connect_script() -> Vec<Step> {
    // 0x9202 reply: version 200, properties [0x5004], controls [0xD2C1].
    let ext = vec![0xC8, 0x00, 1, 0, 0, 0, 0x04, 0x50, 1, 0, 0, 0, 0xC1, 0xD2];
    // 0x9209 reply: header + the observed 0x5004 descriptor.
    let mut all = vec![1, 0, 0, 0, 0, 0, 0, 0];
    all.extend_from_slice(&[
        0x04, 0x50, 0x02, 0x00, 0x01, 0x01, 0x02, 0x04, 0x02, 0x05, 0x00, 0x02, 0x03, 0x04, 0x10,
        0x13,
    ]);
    vec![
        step(OpCode::GET_DEVICE_INFO, &[], device_info(0x11)),
        step(OpCode::OPEN_SESSION, &[1], vec![]),
        step(OpCode::SDIO_CONNECT, &[1, 0, 0], vec![0; 8]),
        step(OpCode::SDIO_CONNECT, &[2, 0, 0], vec![0; 8]),
        step(OpCode::SDIO_GET_EXT_DEVICE_INFO, &[0x12C], ext),
        step(OpCode::SDIO_CONNECT, &[3, 0, 0], vec![0; 8]),
        step(OpCode::GET_DEVICE_INFO, &[], device_info(0x11)),
        step(OpCode::SDIO_GET_ALL_EXT_DEVICE_PROP_INFO, &[], all),
        step(OpCode::CLOSE_SESSION, &[], vec![]),
    ]
}

#[test]
fn connect_sequence_runs_in_order_through_a_third_party_transport() {
    let t = Scripted {
        steps: connect_script().into(),
        sent: Vec::new(),
    };
    let mut cam = SonyCamera::connect(t, ConnectOptions::default()).unwrap();
    assert_eq!(cam.protocol_version(), ProtocolVersion::V2);
    assert_eq!(cam.properties().len(), 1);
    assert!(!cam.properties().is_partial());
    cam.close().unwrap();
    assert!(cam.transport_mut().steps.is_empty());
}

#[test]
fn mtp_mode_is_reported_as_wrong_usb_mode() {
    let t = Scripted {
        // The RX100 IV in MTP mode reports vendor extension 0xFFFFFFFF.
        steps: vec![step(OpCode::GET_DEVICE_INFO, &[], device_info(0xFFFF_FFFF))].into(),
        sent: Vec::new(),
    };
    match SonyCamera::connect(t, ConnectOptions::default()) {
        Err(Error::WrongUsbMode {
            found_vendor_ext: Some(0xFFFF_FFFF),
            ..
        }) => {}
        Err(e) => panic!("unexpected error {e}"),
        Ok(_) => panic!("connect should fail"),
    }
}

#[test]
fn stale_session_is_closed_and_reopened() {
    let mut s = connect_script();
    s[1].code = ResponseCode::SESSION_ALREADY_OPEN;
    s.insert(2, step(OpCode::CLOSE_SESSION, &[], vec![]));
    s.insert(3, step(OpCode::OPEN_SESSION, &[1], vec![]));
    let t = Scripted {
        steps: s.into(),
        sent: Vec::new(),
    };
    let cam = SonyCamera::connect(t, ConnectOptions::default()).unwrap();
    assert_eq!(cam.protocol_version(), ProtocolVersion::V2);
}

#[test]
fn v3_camera_gets_v3_descriptor_parsing() {
    let mut s = connect_script();
    // Version 300; the 0x5004 enum is followed by a second (get/set) list.
    s[4].data_in = vec![0x2C, 0x01, 1, 0, 0, 0, 0x04, 0x50, 1, 0, 0, 0, 0xC1, 0xD2];
    let mut all = vec![1, 0, 0, 0, 0, 0, 0, 0];
    all.extend_from_slice(&[
        0x04, 0x50, 0x02, 0x00, 0x01, 0x01, 0x02, 0x04, 0x02, 0x02, 0x00, 0x03, 0x04, 0x03, 0x00,
        0x02, 0x03, 0x04,
    ]);
    s[7].data_in = all;
    let t = Scripted {
        steps: s.into(),
        sent: Vec::new(),
    };
    let cam = SonyCamera::connect(t, ConnectOptions::default()).unwrap();
    assert_eq!(cam.protocol_version(), ProtocolVersion::V3);
    assert_eq!(cam.properties().len(), 1);
    assert!(!cam.properties().is_partial());
}

#[test]
fn v2_can_be_requested() {
    let mut s = connect_script();
    s[4].params = vec![0xC8];
    let t = Scripted {
        steps: s.into(),
        sent: Vec::new(),
    };
    let cam = SonyCamera::connect(
        t,
        ConnectOptions::default().with_protocol(ProtocolRequest::V2),
    )
    .unwrap();
    assert_eq!(cam.protocol_version(), ProtocolVersion::V2);
}

#[test]
fn v3_extended_codes_and_host_priority() {
    // A v3 body with vendor code version 3.10 (response parameter 1 of
    // 0x9202) and a Position Key Setting.
    let ext = vec![0x2C, 0x01, 1, 0, 0, 0, 0x5A, 0xD2, 1, 0, 0, 0, 0xC1, 0xD2];
    // 0xD25A, UINT8, get/set, enabled, default 0, current `cur`, enum set [0,1], get/set [0,1].
    let snapshot = |cur: u8| {
        let mut all = vec![1, 0, 0, 0, 0, 0, 0, 0];
        all.extend_from_slice(&[
            0x5A, 0xD2, 0x02, 0x00, 0x01, 0x01, 0x00, cur, 0x02, 0x02, 0x00, 0x00, 0x01, 0x02,
            0x00, 0x00, 0x01,
        ]);
        all
    };
    let di = device_info(0x11);
    let mut first = step(OpCode::SDIO_GET_EXT_DEVICE_INFO, &[0x12C], ext.clone());
    first.resp_params = vec![0x136];
    let steps = vec![
        step(OpCode::GET_DEVICE_INFO, &[], di.clone()),
        step(OpCode::OPEN_SESSION, &[1], vec![]),
        step(OpCode::SDIO_CONNECT, &[1, 0, 0], vec![0; 8]),
        step(OpCode::SDIO_CONNECT, &[2, 0, 0], vec![0; 8]),
        first,
        step(OpCode::SDIO_GET_EXT_DEVICE_INFO, &[0x12C, 1], ext),
        step(OpCode::SDIO_CONNECT, &[3, 0, 0], vec![0; 8]),
        step(OpCode::GET_DEVICE_INFO, &[], di),
        step(
            OpCode::SDIO_GET_ALL_EXT_DEVICE_PROP_INFO,
            &[0, 1],
            snapshot(0),
        ),
        step(OpCode::SDIO_SET_EXT_DEVICE_PROP_VALUE, &[0xD25A, 1], vec![]),
        // Re-read after the write.
        step(
            OpCode::SDIO_GET_ALL_EXT_DEVICE_PROP_INFO,
            &[0, 1],
            snapshot(1),
        ),
        step(OpCode::CLOSE_SESSION, &[], vec![]),
    ];
    let t = Scripted {
        steps: steps.into(),
        sent: Vec::new(),
    };
    let mut cam = SonyCamera::connect(t, ConnectOptions::default()).unwrap();
    assert_eq!(cam.protocol_version(), ProtocolVersion::V3);
    assert!(cam.extended_codes());
    assert_eq!(cam.vendor_code_version(), Some(0x136));
    assert_eq!(
        cam.properties()
            .current(sony_camera_ptp::codes::PropCode::POSITION_KEY_SETTING),
        Some(1),
        "snapshot re-read after the priority write"
    );
    cam.close().unwrap();
    let t = cam.transport_mut();
    assert!(t.steps.is_empty());
    let prio = t
        .sent
        .iter()
        .find(|s| s.0 == OpCode::SDIO_SET_EXT_DEVICE_PROP_VALUE)
        .unwrap();
    assert_eq!(prio.2, vec![1], "PC Remote priority written as one byte");
}
