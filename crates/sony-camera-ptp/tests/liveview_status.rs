//! `wait_live_view_ready` and `live_view_frame` against a simulated v2
//! camera whose Live View Status (`0xD221`) follows a script: disabled for
//! the first few property snapshots, then a fixed value.

use std::time::{Duration, Instant};

use sony_camera_ptp::codes::{OpCode, ResponseCode};
use sony_camera_ptp::sony::values::LiveViewStatus;
use sony_camera_ptp::transport::{
    Command, DataPhase, Event, PtpTransport, RecoveryOutcome, Response, TransactionOptions,
    TransportCapabilities, TransportKind,
};
use sony_camera_ptp::{ConnectOptions, Error, SonyCamera};

const DISABLED: u8 = 0;
const ENABLED: u8 = 1;
const NOT_SUPPORTED: u8 = 2;

struct SimCamera {
    /// Snapshots that report `DISABLED` before `then` takes over.
    disabled_for: u32,
    then: u8,
    snapshots: u32,
    /// `GetObject` on the live-view handle answers `AccessDenied`.
    deny_frames: bool,
    /// `GetObject` calls that answer `OK` with an empty image first.
    empty_frames: u32,
    events_waited: u32,
}

/// The JPEG every frame carries.
const JPEG: [u8; 4] = [0xFF, 0xD8, 0xFF, 0xD9];

impl SimCamera {
    fn new(disabled_for: u32, then: u8) -> Self {
        Self {
            disabled_for,
            then,
            snapshots: 0,
            deny_frames: false,
            empty_frames: 0,
            events_waited: 0,
        }
    }

    /// A v2 live-view dataset: image offset and size, then the image.
    fn frame(&mut self) -> Vec<u8> {
        let jpeg: &[u8] = if self.empty_frames > 0 {
            self.empty_frames -= 1;
            &[]
        } else {
            &JPEG
        };
        let mut b = Vec::new();
        b.extend_from_slice(&8u32.to_le_bytes());
        b.extend_from_slice(&(jpeg.len() as u32).to_le_bytes());
        b.extend_from_slice(jpeg);
        b
    }

    fn snapshot(&mut self) -> Vec<u8> {
        let status = if self.snapshots < self.disabled_for {
            DISABLED
        } else {
            self.then
        };
        self.snapshots += 1;
        let mut b = Vec::new();
        b.extend_from_slice(&1u64.to_le_bytes());
        // Live View Status: UINT8, get-only, enabled, no form.
        b.extend_from_slice(&0xD221u16.to_le_bytes());
        b.extend_from_slice(&0x0002u16.to_le_bytes());
        b.extend_from_slice(&[0, 1, status, status, 0]);
        b
    }
}

fn ptp_string(s: &str, out: &mut Vec<u8>) {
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

fn device_info() -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&100u16.to_le_bytes());
    b.extend_from_slice(&0x11u32.to_le_bytes());
    b.extend_from_slice(&100u16.to_le_bytes());
    ptp_string("Sony PTP Extensions", &mut b);
    b.extend_from_slice(&0u16.to_le_bytes());
    u16_array(
        &[
            0x1001, 0x1002, 0x1003, 0x9201, 0x9202, 0x9205, 0x9207, 0x9209,
        ],
        &mut b,
    );
    for _ in 0..4 {
        u16_array(&[], &mut b);
    }
    for s in ["Sony Corporation", "SIM-CAMERA", "1.0", "0000"] {
        ptp_string(s, &mut b);
    }
    b
}

impl PtpTransport for SimCamera {
    fn open_session(
        &mut self,
        _id: u32,
        _o: &TransactionOptions,
    ) -> sony_camera_ptp::Result<Response> {
        Response::new(ResponseCode::OK, &[], 0)
    }
    fn close_session(&mut self, _o: &TransactionOptions) -> sony_camera_ptp::Result<Response> {
        Response::new(ResponseCode::OK, &[], 0)
    }
    fn transaction(
        &mut self,
        cmd: &Command,
        data: DataPhase<'_>,
        _o: &TransactionOptions,
    ) -> sony_camera_ptp::Result<Response> {
        let reply: Vec<u8> = match cmd.op() {
            OpCode::GET_DEVICE_INFO => device_info(),
            OpCode::SDIO_CONNECT => vec![0; 8],
            // Version 2.00, properties [D221], no controls.
            OpCode::SDIO_GET_EXT_DEVICE_INFO => vec![0xC8, 0, 1, 0, 0, 0, 0x21, 0xD2, 0, 0, 0, 0],
            OpCode::SDIO_GET_ALL_EXT_DEVICE_PROP_INFO => self.snapshot(),
            OpCode::GET_OBJECT_INFO => vec![0; 52],
            OpCode::GET_OBJECT if self.deny_frames => {
                return Response::new(ResponseCode::ACCESS_DENIED, &[], 0);
            }
            OpCode::GET_OBJECT => self.frame(),
            op => panic!("unexpected {op:?}"),
        };
        let n = reply.len() as u64;
        if let DataPhase::In(w) = data {
            w.write_all(&reply).unwrap();
        }
        Response::new(ResponseCode::OK, &[], n)
    }
    fn next_event(&mut self, t: Duration) -> sony_camera_ptp::Result<Option<Event>> {
        // No events; wait a little so polling doesn't spin.
        self.events_waited += 1;
        std::thread::sleep(t.min(Duration::from_millis(5)));
        Ok(None)
    }
    fn recover(&mut self) -> sony_camera_ptp::Result<RecoveryOutcome> {
        Ok(RecoveryOutcome::PipeRestored)
    }
    fn capabilities(&self) -> TransportCapabilities {
        TransportCapabilities::new(TransportKind::Other("sim"))
    }
}

fn connect(sim: SimCamera) -> SonyCamera<SimCamera> {
    SonyCamera::connect(sim, ConnectOptions::default()).expect("connect")
}

#[test]
fn waits_for_disabled_to_turn_enabled() {
    let mut cam = connect(SimCamera::new(5, ENABLED));
    cam.wait_live_view_ready(Duration::from_secs(5))
        .expect("live view turns enabled");
    assert_eq!(cam.live_view_status(), Some(LiveViewStatus::Enabled));
    assert!(
        cam.transport_mut().snapshots > 5,
        "polled past the disabled snapshots"
    );
}

/// Disabled in every snapshot taken while connecting, enabled from the
/// next one on.
fn stale_disabled() -> SonyCamera<SimCamera> {
    let mut cam = connect(SimCamera::new(u32::MAX, ENABLED));
    let sim = cam.transport_mut();
    sim.disabled_for = sim.snapshots;
    sim.events_waited = 0;
    assert_eq!(cam.live_view_status(), Some(LiveViewStatus::Disabled));
    cam
}

#[test]
fn stale_snapshot_costs_no_wait() {
    let mut cam = stale_disabled();
    let t = Instant::now();
    cam.wait_live_view_ready(Duration::from_secs(5)).unwrap();
    assert_eq!(cam.transport_mut().events_waited, 0);
    assert!(t.elapsed() < Duration::from_millis(500));
}

#[test]
fn live_view_frame_waits_for_enabled_then_returns_a_frame() {
    let mut cam = connect(SimCamera::new(5, ENABLED));
    assert_eq!(cam.live_view_status(), Some(LiveViewStatus::Disabled));
    let f = cam
        .live_view_frame()
        .expect("a frame once live view is enabled");
    assert_eq!(f.jpeg, JPEG);
}

#[test]
fn live_view_turned_off_mid_stream_is_reported() {
    let mut cam = stale_disabled();
    cam.live_view_frame().unwrap();
    // Switched to playback: no more frames, and the status says why.
    let sim = cam.transport_mut();
    sim.then = DISABLED;
    sim.deny_frames = true;
    let e = cam.live_view_frame().unwrap_err();
    assert!(
        matches!(e, Error::LiveViewUnavailable { status: DISABLED }),
        "{e:?}"
    );
}

#[test]
fn no_frame_while_enabled_is_access_denied() {
    let mut cam = stale_disabled();
    cam.transport_mut().deny_frames = true;
    let e = cam.live_view_frame().unwrap_err();
    assert!(
        matches!(
            e,
            Error::Response {
                code: ResponseCode::ACCESS_DENIED,
                ..
            }
        ),
        "{e:?}"
    );
}

#[test]
fn not_supported_fails_at_once() {
    let mut cam = connect(SimCamera::new(0, NOT_SUPPORTED));
    let t = Instant::now();
    let e = cam
        .wait_live_view_ready(Duration::from_secs(5))
        .unwrap_err();
    assert!(
        matches!(
            e,
            Error::LiveViewUnavailable {
                status: NOT_SUPPORTED
            }
        ),
        "{e:?}"
    );
    assert!(t.elapsed() < Duration::from_millis(500));
}

#[test]
fn stays_disabled_times_out() {
    let mut cam = connect(SimCamera::new(u32::MAX, ENABLED));
    let t = Instant::now();
    let e = cam
        .wait_live_view_ready(Duration::from_millis(200))
        .unwrap_err();
    assert!(
        matches!(e, Error::LiveViewUnavailable { status: DISABLED }),
        "{e:?}"
    );
    let waited = t.elapsed();
    assert!(waited >= Duration::from_millis(200), "{waited:?}");
    assert!(waited < Duration::from_secs(2), "{waited:?}");
}

#[test]
fn empty_images_are_retried_until_a_frame_comes() {
    let mut cam = stale_disabled();
    cam.transport_mut().empty_frames = 3;
    let f = cam.live_view_frame().unwrap();
    assert_eq!(f.jpeg, JPEG);
    assert_eq!(cam.transport_mut().empty_frames, 0);
}

#[test]
fn only_empty_images_is_not_ready() {
    let mut cam = stale_disabled();
    cam.transport_mut().empty_frames = u32::MAX;
    let e = cam.live_view_frame().unwrap_err();
    assert!(matches!(e, Error::NotReady { .. }), "{e:?}");
}
