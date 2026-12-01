//! Connect to the first Sony camera and print what it reports.
//!
//! ```text
//! cargo run --example info
//! ```

use sony_camera_ptp::codes::PropCode;
use sony_camera_ptp::sony::names::property_name;
use sony_camera_ptp::sony::values::{FNumber, Iso, ShutterSpeed};
use sony_camera_ptp::transport::usb::{UsbOptions, UsbTransport};
use sony_camera_ptp::{ConnectOptions, SonyCamera};

fn main() -> sony_camera_ptp::Result<()> {
    let transport = UsbTransport::open_first(UsbOptions::default())?;
    let cam = SonyCamera::connect(transport, ConnectOptions::default())?;

    let info = cam.device_info();
    println!(
        "{} ({}), protocol {:?}",
        info.model,
        info.device_version,
        cam.protocol_version()
    );

    let props = cam.properties();
    if let Some(v) = props.current(PropCode::SHUTTER_SPEED) {
        println!("shutter: {}", ShutterSpeed::from_raw(v as u32));
    }
    if let Some(v) = props.current(PropCode::F_NUMBER) {
        println!("aperture: {}", FNumber::from_raw(v as u16));
    }
    if let Some(v) = props.current(PropCode::ISO_SENSITIVITY) {
        println!("ISO: {}", Iso::from_raw(v as u32));
    }

    println!("\n{} properties:", props.len());
    for p in props.iter() {
        let name = property_name(p.code.0).unwrap_or("?");
        println!("  0x{:04X} {name:<40} {}", p.code.0, p.current);
    }
    Ok(())
}
