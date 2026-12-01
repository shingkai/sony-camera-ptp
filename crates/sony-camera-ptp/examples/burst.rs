//! Shoot a one-second burst in continuous drive and save every shot.
//!
//! Drive mode values differ by model; this picks the first mode from a
//! list of known continuous modes (`CONTINUOUS`) that the camera offers.
//!
//! ```text
//! cargo run --example burst
//! ```

use std::time::Duration;

use sony_camera_ptp::codes::PropCode;
use sony_camera_ptp::sony::PropertyForm;
use sony_camera_ptp::transport::usb::{UsbOptions, UsbTransport};
use sony_camera_ptp::{CaptureOptions, ConnectOptions, SonyCamera};

/// Continuous drive values seen on our test bodies (RX100 IV, a7 III).
const CONTINUOUS: [i128; 5] = [0x8013, 0x0002, 0x8012, 0x8015, 0x8010];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let transport = UsbTransport::open_first(UsbOptions::default())?;
    let mut cam = SonyCamera::connect(transport, ConnectOptions::default())?;

    let drive = cam.properties().require(PropCode::STILL_CAPTURE_MODE)?;
    let original = drive.current_i128().unwrap_or(1);
    let offered: Vec<i128> = match &drive.form {
        PropertyForm::Enum { settable, .. } => {
            settable.iter().filter_map(|v| v.as_i128()).collect()
        }
        _ => Vec::new(),
    };
    let continuous = CONTINUOUS
        .into_iter()
        .find(|v| offered.contains(v))
        .ok_or("the camera offers no continuous drive mode here")?;

    cam.set_property_and_wait(
        PropCode::STILL_CAPTURE_MODE,
        continuous,
        Duration::from_secs(3),
    )?;
    let files = cam.capture(&CaptureOptions::default().with_hold(Duration::from_secs(1)));
    // Put the drive mode back whatever happened, but report a capture
    // error ahead of a restore error.
    let restored = cam.set_property_and_wait(
        PropCode::STILL_CAPTURE_MODE,
        original,
        Duration::from_secs(3),
    );
    let files = files?;
    restored?;

    for file in files {
        std::fs::write(&file.info.filename, &file.data)?;
        println!("saved {} ({} bytes)", file.info.filename, file.data.len());
    }
    Ok(())
}
