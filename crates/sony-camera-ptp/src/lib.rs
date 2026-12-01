//! Pure-Rust control of Sony cameras over PTP, using Sony's Camera Control
//! PTP extensions (protocol v2 for bodies before 2020, v3 for later ones):
//! the protocol behind the cameras' PC Remote mode.
//!
//! ```no_run
//! # #[cfg(feature = "usb")]
//! # fn main() -> sony_camera_ptp::Result<()> {
//! use sony_camera_ptp::transport::usb::{UsbOptions, UsbTransport};
//! use sony_camera_ptp::{CaptureOptions, ConnectOptions, SonyCamera};
//!
//! let transport = UsbTransport::open_first(UsbOptions::default())?;
//! let mut cam = SonyCamera::connect(transport, ConnectOptions::default())?;
//! println!("{} speaks {:?}", cam.device_info().model, cam.protocol_version());
//! for file in cam.capture(&CaptureOptions::default())? {
//!     std::fs::write(&file.info.filename, &file.data).expect("write");
//! }
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "usb"))]
//! # fn main() {}
//! ```
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod codes;
mod error;
pub mod ptp;
pub mod sony;
pub mod transport;

pub use error::{EndpointKind, Error, Result, UnsupportedReason};
pub use sony::{
    CameraModel, CaptureOptions, ConnectOptions, ProtocolRequest, ProtocolVersion, SonyCamera,
    SupportTier,
};
