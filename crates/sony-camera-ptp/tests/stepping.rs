//! `set_exposure` on v2 against a simulated camera that steps like our
//! bodies do: one notch per step whatever the step's size, enum lists that
//! hold values the camera never steps to, wrap-around past either end of
//! the range, and (optionally) dropped steps. The real stepping loop has
//! timing-based exits, so it is tested here rather than by trace replay.

use std::time::Duration;

use sony_camera_ptp::codes::{OpCode, PropCode, ResponseCode};
use sony_camera_ptp::transport::{
    Command, DataPhase, Event, PtpTransport, RecoveryOutcome, Response, TransactionOptions,
    TransportCapabilities, TransportKind,
};
use sony_camera_ptp::{ConnectOptions, Error, SonyCamera};

const AUTO: u32 = 0x00FF_FFFF;

/// A v2 camera with one stepped property: ISO.
struct SimCamera {
    /// The values a step moves through, in order (ISO AUTO first).
    reachable: Vec<u32>,
    /// The enum list the camera reports (may hold unreachable values).
    listed: Vec<u32>,
    /// Index into `reachable`.
    at: usize,
    /// A +1 step moves down instead of up.
    inverted: bool,
    /// Drop every n-th step (0: never).
    drop_every: u32,
    /// Steps past the top are ignored instead of wrapping.
    clamp_top: bool,
    steps_seen: u32,
    steps_applied: u32,
}

impl SimCamera {
    fn new(reachable: &[u32], listed: &[u32], start: u32) -> Self {
        Self {
            at: reachable.iter().position(|&v| v == start).unwrap(),
            reachable: reachable.to_vec(),
            listed: listed.to_vec(),
            inverted: false,
            drop_every: 0,
            clamp_top: false,
            steps_seen: 0,
            steps_applied: 0,
        }
    }

    fn step(&mut self, delta: i8) {
        self.steps_seen += 1;
        if self.drop_every > 0 && self.steps_seen % self.drop_every == 0 {
            return;
        }
        self.steps_applied += 1;
        let up = (delta > 0) != self.inverted;
        let n = self.reachable.len();
        if up && self.clamp_top && self.at == n - 1 {
            return;
        }
        // Past either end the camera wraps around.
        self.at = if up {
            (self.at + 1) % n
        } else {
            (self.at + n - 1) % n
        };
    }

    fn snapshot(&self) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&2u64.to_le_bytes());
        // ISO: UINT32, get-only, enabled, enum.
        b.extend_from_slice(&0xD21Eu16.to_le_bytes());
        b.extend_from_slice(&0x0006u16.to_le_bytes());
        b.extend_from_slice(&[0, 1]);
        b.extend_from_slice(&AUTO.to_le_bytes());
        b.extend_from_slice(&self.reachable[self.at].to_le_bytes());
        b.push(2);
        b.extend_from_slice(&(self.listed.len() as u16).to_le_bytes());
        for v in &self.listed {
            b.extend_from_slice(&v.to_le_bytes());
        }
        // Focus indication: unlocked, so no lock needs releasing.
        b.extend_from_slice(&0xD213u16.to_le_bytes());
        b.extend_from_slice(&0x0002u16.to_le_bytes());
        b.extend_from_slice(&[0, 1, 1, 1, 2]);
        b.extend_from_slice(&3u16.to_le_bytes());
        b.extend_from_slice(&[1, 2, 3]);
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
            // Version 2.00, properties [D21E, D213], controls [D2C1].
            OpCode::SDIO_GET_EXT_DEVICE_INFO => {
                vec![
                    0xC8, 0, 2, 0, 0, 0, 0x1E, 0xD2, 0x13, 0xD2, 1, 0, 0, 0, 0xC1, 0xD2,
                ]
            }
            OpCode::SDIO_GET_ALL_EXT_DEVICE_PROP_INFO => self.snapshot(),
            OpCode::SDIO_CONTROL_DEVICE => {
                assert_eq!(cmd.params(), &[0xD21E], "only ISO is stepped");
                let DataPhase::Out(d) = data else {
                    panic!("step without data")
                };
                assert_eq!(d.len(), 1, "v2 exposure steps are one signed byte");
                self.step(d[0] as i8);
                return Response::new(ResponseCode::OK, &[], 0);
            }
            op => panic!("unexpected {op:?}"),
        };
        let n = reply.len() as u64;
        if let DataPhase::In(w) = data {
            w.write_all(&reply).unwrap();
        }
        Response::new(ResponseCode::OK, &[], n)
    }
    fn next_event(&mut self, _t: Duration) -> sony_camera_ptp::Result<Option<Event>> {
        Ok(None)
    }
    fn recover(&mut self) -> sony_camera_ptp::Result<RecoveryOutcome> {
        Ok(RecoveryOutcome::PipeRestored)
    }
    fn capabilities(&self) -> TransportCapabilities {
        TransportCapabilities::new(TransportKind::Other("sim"))
    }
}

/// RX100 IV-like ISO: AUTO, then 80..12800 in third stops; the list also
/// holds 25, 50 and 64, which the camera never steps to.
fn rx100_iso() -> (Vec<u32>, Vec<u32>) {
    let manual = [
        80, 100, 125, 160, 200, 250, 320, 400, 500, 640, 800, 1000, 1250, 1600, 2000, 2500, 3200,
        4000, 5000, 6400, 8000, 10000, 12800,
    ];
    let reachable: Vec<u32> = std::iter::once(AUTO).chain(manual).collect();
    let listed: Vec<u32> = std::iter::once(AUTO)
        .chain([25, 50, 64])
        .chain(manual)
        .collect();
    (reachable, listed)
}

fn connect(sim: SimCamera) -> SonyCamera<SimCamera> {
    SonyCamera::connect(sim, ConnectOptions::default()).expect("connect")
}

fn iso(cam: &SonyCamera<SimCamera>) -> Option<i128> {
    cam.properties().current(PropCode::ISO_SENSITIVITY)
}

#[test]
fn long_moves_batch_and_never_wrap_past_auto() {
    let (reachable, listed) = rx100_iso();
    let mut cam = connect(SimCamera::new(&reachable, &listed, AUTO));
    cam.set_exposure(PropCode::ISO_SENSITIVITY, 3200).unwrap();
    assert_eq!(iso(&cam), Some(3200));
    // 17 notches: batches mean no extra steps beyond the distance.
    assert_eq!(cam.transport_mut().steps_seen, 17);

    // Back down to AUTO, the bottom of the range: overshooting would wrap
    // to the top (12800).
    cam.set_exposure(PropCode::ISO_SENSITIVITY, i128::from(AUTO))
        .unwrap();
    assert_eq!(iso(&cam), Some(i128::from(AUTO)));
}

#[test]
fn dropped_steps_are_made_up() {
    let (reachable, listed) = rx100_iso();
    let mut sim = SimCamera::new(&reachable, &listed, 100);
    sim.drop_every = 2;
    let mut cam = connect(sim);
    cam.set_exposure(PropCode::ISO_SENSITIVITY, 6400).unwrap();
    assert_eq!(iso(&cam), Some(6400));
    let sim = cam.transport_mut();
    assert_eq!(sim.steps_applied, 18, "100 to 6400 is 18 notches");
    assert!(sim.steps_seen > sim.steps_applied);
}

#[test]
fn step_direction_is_learned() {
    let (reachable, listed) = rx100_iso();
    let mut sim = SimCamera::new(&reachable, &listed, 400);
    sim.inverted = true;
    let mut cam = connect(sim);
    cam.set_exposure(PropCode::ISO_SENSITIVITY, 2000).unwrap();
    assert_eq!(iso(&cam), Some(2000));
}

#[test]
fn unreachable_target_fails_fast() {
    // a7 III with an ISO range limit: 800 is the lowest manual value, and
    // one step below it is AUTO.
    let reachable: Vec<u32> = std::iter::once(AUTO)
        .chain([800, 1000, 1250, 1600, 2000, 2500, 3200])
        .collect();
    let listed: Vec<u32> = std::iter::once(AUTO)
        .chain([100, 200, 400, 800, 1000, 1250, 1600, 2000, 2500, 3200])
        .collect();
    let mut cam = connect(SimCamera::new(&reachable, &listed, 1600));
    match cam.set_exposure(PropCode::ISO_SENSITIVITY, 400) {
        Err(Error::SetNotApplied { .. }) => {}
        other => panic!("expected SetNotApplied, got {other:?}"),
    }
    assert!(
        cam.transport_mut().steps_seen < 12,
        "gave up without cycling"
    );
}

#[test]
fn starting_at_the_end_of_the_range_flips_direction() {
    // At the top of the range, a step the "wrong" way is ignored (no wrap
    // at this end) and the loop must try the other way.
    let reachable: Vec<u32> = [AUTO, 100, 200, 400, 800].to_vec();
    let mut sim = SimCamera::new(&reachable, &reachable, 800);
    sim.inverted = true;
    sim.clamp_top = true;
    let mut cam = connect(sim);
    cam.set_exposure(PropCode::ISO_SENSITIVITY, 200).unwrap();
    assert_eq!(iso(&cam), Some(200));
}

#[test]
fn short_move_on_an_inverted_control() {
    // 1-5 notch moves go one step at a time; after the learning step goes
    // the wrong way, the next one passes back through the start value.
    let (reachable, listed) = rx100_iso();
    for target in [500, 640] {
        let mut sim = SimCamera::new(&reachable, &listed, 400);
        sim.inverted = true;
        let mut cam = connect(sim);
        cam.set_exposure(PropCode::ISO_SENSITIVITY, target).unwrap();
        assert_eq!(iso(&cam), Some(target));
    }
}

#[test]
fn wrap_on_the_learning_step_is_recognised() {
    // At ISO AUTO (the bottom) on an inverted control: the first step goes
    // down, wraps to the top (12800) and looks like a move up.
    let (reachable, listed) = rx100_iso();
    let mut sim = SimCamera::new(&reachable, &listed, AUTO);
    sim.inverted = true;
    let mut cam = connect(sim);
    cam.set_exposure(PropCode::ISO_SENSITIVITY, 400).unwrap();
    assert_eq!(iso(&cam), Some(400));
}
