//! Take a picture and save every file it produced (JPEG, RAW, or both) to
//! the current directory.
//!
//! ```text
//! cargo run --example capture
//! ```

use sony_camera_ptp::transport::usb::{UsbOptions, UsbTransport};
use sony_camera_ptp::{CaptureOptions, ConnectOptions, SonyCamera};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let transport = UsbTransport::open_first(UsbOptions::default())?;
    let mut cam = SonyCamera::connect(transport, ConnectOptions::default())?;

    // Focuses (unless the camera is in MF), shoots, waits for the camera to
    // process the shot, and downloads it. Shots that were already waiting
    // in the camera are downloaded first and marked `taken_before_capture`.
    for file in cam.capture(&CaptureOptions::default())? {
        std::fs::write(&file.info.filename, &file.data)?;
        println!("saved {} ({} bytes)", file.info.filename, file.data.len());
    }
    Ok(())
}
