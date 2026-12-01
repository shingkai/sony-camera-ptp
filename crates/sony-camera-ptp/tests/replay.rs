//! Replay tests: redacted traces recorded from our test bodies (RX100 IV
//! and a7 III, both v2) with `sony-camera-ptp --redact --trace`, replayed
//! through the library. Each test makes the same library calls as the CLI
//! command that recorded it, so a change in what the library sends fails
//! the test. Image data is elided in redacted traces and replays as zeros
//! of the recorded length.

use std::path::PathBuf;
use std::time::Duration;

use sony_camera_ptp::codes::PropCode;
use sony_camera_ptp::sony::values::ShootingFileInfo;
use sony_camera_ptp::transport::replay::ReplayTransport;
use sony_camera_ptp::{CameraModel, CaptureOptions, ConnectOptions, ProtocolVersion, SonyCamera};

fn fixture(model: &str, name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(model)
        .join(format!("{name}.jsonl"))
}

fn connect(model: &str, name: &str) -> SonyCamera<ReplayTransport> {
    let t = ReplayTransport::from_path(fixture(model, name)).expect("fixture");
    assert!(t.is_redacted(), "fixtures must be redacted");
    SonyCamera::connect(t, ConnectOptions::default()).expect("connect")
}

/// Close the session and check the whole trace was used.
fn finish(mut cam: SonyCamera<ReplayTransport>) {
    cam.close().expect("close");
    assert_eq!(
        cam.transport_mut().remaining(),
        0,
        "trace not fully replayed"
    );
}

const BODIES: [(&str, usize); 2] = [("rx100m4", 35), ("ilce7m3", 60)];

#[test]
fn connect_negotiates_v2_and_parses_every_descriptor() {
    for (body, descriptors) in BODIES {
        let cam = connect(body, "connect");
        assert_eq!(cam.protocol_version(), ProtocolVersion::V2, "{body}");
        let p = cam.properties();
        assert!(!p.is_partial(), "{body}: {:?}", p.parse_failure());
        assert_eq!(p.len(), descriptors, "{body}");
        assert_eq!(p.declared_count(), Some(descriptors as u64), "{body}");
        assert!(cam.has_control(PropCode::S1_BUTTON), "{body}");
        assert!(cam.settings_ready(), "{body}");
        finish(cam);
    }
    let cam = connect("ilce7m3", "connect");
    assert_eq!(cam.model(), &CameraModel::Ilce7M3);
    finish(cam);
}

#[test]
fn capture_downloads_every_file() {
    let cases: [(&str, &[&str]); 2] = [
        ("rx100m4", &["DSC08491.JPG"]),
        // RAW & JPEG: JPEG first, then the ARW, under one count.
        ("ilce7m3", &["A7_00716.JPG", "A7_00716.ARW"]),
    ];
    for (body, names) in cases {
        let mut cam = connect(body, "capture");
        let files = cam.capture(&CaptureOptions::default()).expect(body);
        let got: Vec<&str> = files.iter().map(|f| f.info.filename.as_str()).collect();
        assert_eq!(got, names, "{body}");
        for f in &files {
            assert_eq!(
                f.data.len() as u64,
                u64::from(f.info.object_compressed_size)
            );
            assert!(!f.taken_before_capture);
        }
        assert_eq!(cam.shooting_file_info(), Some(ShootingFileInfo::None));
        finish(cam);
    }
}

#[test]
fn one_shot_then_drain() {
    let cases: [(&str, &[&str]); 2] = [
        ("rx100m4", &["DSC08495.JPG"]),
        ("ilce7m3", &["A7_00719.JPG", "A7_00719.ARW"]),
    ];
    for (body, names) in cases {
        let mut cam = connect(body, "one-shot");
        cam.request_one_shot().expect(body);
        assert!(
            cam.wait_for_shot_start(Duration::from_secs(10))
                .expect(body)
        );
        finish(cam);

        let mut cam = connect(body, "drain");
        let files = cam.drain(&CaptureOptions::default()).expect(body);
        let got: Vec<&str> = files.iter().map(|f| f.info.filename.as_str()).collect();
        assert_eq!(got, names, "{body}");
        finish(cam);
    }
}

#[test]
fn live_view_frames() {
    for (body, _) in BODIES {
        let mut cam = connect(body, "liveview");
        for _ in 0..30 {
            // Frame data is elided in the fixture; the request sequence and
            // the dataset framing are what's checked.
            cam.live_view_frame().expect(body);
        }
        finish(cam);
    }
}

#[test]
fn burst_downloads_every_shot() {
    // RX100 IV in Continuous drive, S2 held 1.5 s: 8 shots.
    let mut cam = connect("rx100m4", "burst");
    let opts = CaptureOptions::default().with_hold(Duration::from_millis(1500));
    let files = cam.capture(&opts).unwrap();
    let names: Vec<String> = (8502..=8509).map(|n| format!("DSC0{n}.JPG")).collect();
    let got: Vec<&str> = files.iter().map(|f| f.info.filename.as_str()).collect();
    assert_eq!(got, names);
    finish(cam);
}

#[test]
fn bulb_exposure() {
    // RX100 IV in M with the shutter at BULB: S1 and S2 held 5 s.
    let mut cam = connect("rx100m4", "bulb");
    let files = cam
        .capture_bulb(Duration::from_secs(5), &CaptureOptions::default())
        .unwrap();
    let got: Vec<&str> = files.iter().map(|f| f.info.filename.as_str()).collect();
    assert_eq!(got, ["DSC08510.JPG"]);
    finish(cam);
}
