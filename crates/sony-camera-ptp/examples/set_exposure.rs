//! Set ISO, then shutter speed, then aperture.
//!
//! The camera must be in a mode where you can change them by hand (e.g. M).
//! On cameras from before 2020 this works by stepping, which takes a
//! fraction of a second per notch.
//!
//! ```text
//! cargo run --example set_exposure
//! ```

use sony_camera_ptp::codes::PropCode;
use sony_camera_ptp::sony::values::{FNumber, Iso, ShutterSpeed};
use sony_camera_ptp::transport::usb::{UsbOptions, UsbTransport};
use sony_camera_ptp::{ConnectOptions, SonyCamera};

fn main() -> sony_camera_ptp::Result<()> {
    let transport = UsbTransport::open_first(UsbOptions::default())?;
    let mut cam = SonyCamera::connect(transport, ConnectOptions::default())?;

    // ISO 800.
    cam.set_exposure(PropCode::ISO_SENSITIVITY, 800)?;
    // 1/125 s: numerator in the upper 16 bits, denominator in the lower.
    cam.set_exposure(PropCode::SHUTTER_SPEED, (1 << 16) | 125)?;
    // f/5.6: f-number × 100.
    cam.set_exposure(PropCode::F_NUMBER, 560)?;

    let p = cam.properties();
    let get = |c| p.current(c).unwrap_or_default();
    println!(
        "{}, {}, {}",
        Iso::from_raw(get(PropCode::ISO_SENSITIVITY) as u32),
        ShutterSpeed::from_raw(get(PropCode::SHUTTER_SPEED) as u32),
        FNumber::from_raw(get(PropCode::F_NUMBER) as u16),
    );
    Ok(())
}
