//! Save 30 live-view frames as JPEG files (`frame000.jpg`, ...).
//!
//! ```text
//! cargo run --example live_view
//! ```

use sony_camera_ptp::transport::usb::{UsbOptions, UsbTransport};
use sony_camera_ptp::{ConnectOptions, SonyCamera};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let transport = UsbTransport::open_first(UsbOptions::default())?;
    let mut cam = SonyCamera::connect(transport, ConnectOptions::default())?;

    // Frames are JPEGs, at most 30 per second; `live_view_frame` paces
    // requests and retries while the camera has no frame ready (e.g. while
    // it shows the image it just took).
    for i in 0..30 {
        let frame = cam.live_view_frame()?;
        std::fs::write(format!("frame{i:03}.jpg"), &frame.jpeg)?;
    }
    println!("saved 30 frames");
    Ok(())
}
