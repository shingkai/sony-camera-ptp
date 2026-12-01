//! USB transport (nusb): discovery, claiming, and the PTP-over-USB session.

mod io;
mod nusb_io;
mod session;

use core::time::Duration;
use std::io::Write;
use std::time::Instant;

use nusb::descriptors::TransferType;
use nusb::transfer::Direction;
use nusb::{ErrorKind, MaybeFuture};

use self::nusb_io::NusbIo;
use self::session::UsbSession;
use crate::error::{Error, Result};
use crate::transport::{
    Command, DataPhase, Event, PtpTransport, RecoveryOutcome, Response, TransactionOptions,
    TransportCapabilities,
};

/// Sony Corporation's USB vendor ID.
pub const SONY_VENDOR_ID: u16 = 0x054C;

const CLASS_STILL_IMAGE: (u8, u8, u8) = (0x06, 0x01, 0x01);
const CLASS_MASS_STORAGE: u8 = 0x08;

/// Options for the USB transport.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct UsbOptions {
    /// Bulk transfer size for large data phases (rounded to the packet size).
    pub chunk_size: usize,
    /// Upper bound on any incoming data phase.
    pub max_data_container_bytes: u64,
    /// Send a zero-length packet after an outgoing container whose length is
    /// an exact multiple of the packet size.
    pub send_zlp: bool,
    /// Attempts at claiming the interface when it's busy.
    pub open_attempts: u32,
    /// Delay between claim attempts.
    pub open_backoff: Duration,
}

impl Default for UsbOptions {
    fn default() -> Self {
        Self {
            chunk_size: 1024 * 1024,
            max_data_container_bytes: 128 * 1024 * 1024,
            send_zlp: true,
            open_attempts: 1,
            open_backoff: Duration::from_millis(500),
        }
    }
}

impl UsbOptions {
    /// Set `chunk_size`.
    pub fn with_chunk_size(mut self, v: usize) -> Self {
        self.chunk_size = v;
        self
    }
    /// Set `max_data_container_bytes`.
    pub fn with_max_data_container_bytes(mut self, v: u64) -> Self {
        self.max_data_container_bytes = v;
        self
    }
    /// Set `send_zlp`.
    pub fn with_send_zlp(mut self, v: bool) -> Self {
        self.send_zlp = v;
        self
    }
    /// Set the claim retry policy.
    pub fn with_open_retry(mut self, attempts: u32, backoff: Duration) -> Self {
        self.open_attempts = attempts.max(1);
        self.open_backoff = backoff;
        self
    }
}

/// The camera's USB mode, as far as it can be told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum UsbMode {
    /// PC Remote (PTP with Sony SDIO extensions). Known after probing.
    PcRemote,
    /// MTP. Known after probing.
    Mtp,
    /// Still Image class (PTP or MTP); not probed yet.
    StillImage,
    /// USB Mass Storage.
    MassStorage,
    /// Something else.
    Unknown,
}

impl UsbMode {
    /// A hint for the user when the mode can't be controlled.
    pub fn hint(self) -> Option<&'static str> {
        match self {
            UsbMode::MassStorage | UsbMode::Mtp => {
                Some("set the camera's USB Connection setting to PC Remote and reconnect")
            }
            _ => None,
        }
    }
}

/// A Sony USB device found by passive discovery (nothing was opened).
#[derive(Clone, Debug)]
pub struct CameraDevice {
    info: nusb::DeviceInfo,
    mode: UsbMode,
    interface: Option<u8>,
}

impl CameraDevice {
    /// USB product ID.
    pub fn product_id(&self) -> u16 {
        self.info.product_id()
    }
    /// USB bus identifier.
    pub fn bus_id(&self) -> &str {
        self.info.bus_id()
    }
    /// USB device address.
    pub fn address(&self) -> u8 {
        self.info.device_address()
    }
    /// The USB product string, if the OS reports it.
    pub fn product_string(&self) -> Option<&str> {
        self.info.product_string()
    }
    /// The USB serial number string, if the OS reports it.
    pub fn serial_number(&self) -> Option<&str> {
        self.info.serial_number()
    }
    /// The USB mode, from interface classes alone.
    pub fn mode(&self) -> UsbMode {
        self.mode
    }
    /// A model/mode label for known product IDs. Informational only.
    pub fn label(&self) -> Option<&'static str> {
        // Product IDs seen on our test bodies; the PID changes with the
        // camera's USB Connection setting.
        match self.product_id() {
            0x0A6D => Some("DSC-RX100M4 (PC Remote)"),
            0x09EB => Some("DSC-RX100M4 (MTP)"),
            0x07FD => Some("DSC-RX100M4 (Mass Storage)"),
            0x0C34 => Some("ILCE-7M3 (PC Remote)"),
            _ => None,
        }
    }
}

/// List Sony USB devices without opening them.
pub fn list_cameras() -> Result<Vec<CameraDevice>> {
    let devices = nusb::list_devices()
        .wait()
        .map_err(|e| Error::Usb(format!("listing USB devices: {e}")))?;
    Ok(devices
        .filter(|d| d.vendor_id() == SONY_VENDOR_ID)
        .map(|info| {
            let still = info
                .interfaces()
                .find(|i| (i.class(), i.subclass(), i.protocol()) == CLASS_STILL_IMAGE)
                .map(|i| i.interface_number());
            let mode = if still.is_some() {
                UsbMode::StillImage
            } else if info.interfaces().any(|i| i.class() == CLASS_MASS_STORAGE) {
                UsbMode::MassStorage
            } else {
                UsbMode::Unknown
            };
            CameraDevice {
                info,
                mode,
                interface: still,
            }
        })
        .collect())
}

fn busy_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "another process holds the camera (on macOS usually ptpcamerad: quit Image Capture/Photos or run `killall -9 ptpcamerad`, then retry)"
    } else {
        "another process holds the camera (e.g. gphoto2, a gvfs volume monitor or a streaming service); stop it and retry"
    }
}

fn permission_hint() -> &'static str {
    if cfg!(target_os = "linux") {
        "no access to the USB device; log in on a local seat (uaccess) or install a udev rule"
    } else {
        "the OS denied access to the USB device"
    }
}

fn map_open_err(e: nusb::Error) -> Error {
    match e.kind() {
        ErrorKind::Busy => Error::InterfaceBusy { hint: busy_hint() },
        ErrorKind::PermissionDenied => Error::PermissionDenied {
            hint: permission_hint(),
        },
        ErrorKind::Disconnected => Error::Disconnected,
        ErrorKind::NotFound => Error::NotFound,
        _ => Error::Usb(format!("opening the camera: {e}")),
    }
}

/// PTP over USB.
pub struct UsbTransport {
    session: UsbSession<NusbIo>,
}

impl UsbTransport {
    /// Open and claim a discovered camera.
    pub fn open(dev: &CameraDevice, opts: UsbOptions) -> Result<Self> {
        let Some(iface_num) = dev.interface else {
            return Err(Error::WrongUsbMode {
                found_vendor_ext: None,
                hint: dev
                    .mode
                    .hint()
                    .unwrap_or("the camera has no Still Image interface"),
            });
        };
        let mut attempt = 0;
        let interface = loop {
            attempt += 1;
            let r = dev
                .info
                .open()
                .wait()
                .and_then(|d| d.detach_and_claim_interface(iface_num).wait());
            match r {
                Ok(i) => break i,
                Err(e) if e.kind() == ErrorKind::Busy && attempt < opts.open_attempts => {
                    tracing::info!(attempt, "camera busy, retrying");
                    std::thread::sleep(opts.open_backoff);
                }
                Err(e) => return Err(map_open_err(e)),
            }
        };

        let desc = interface
            .descriptor()
            .ok_or_else(|| Error::Usb("no active interface descriptor".into()))?;
        let mut addr_in = None;
        let mut addr_out = None;
        let mut addr_int = None;
        for ep in desc.endpoints() {
            match (ep.transfer_type(), ep.direction()) {
                (TransferType::Bulk, Direction::In) => addr_in = addr_in.or(Some(ep.address())),
                (TransferType::Bulk, Direction::Out) => addr_out = addr_out.or(Some(ep.address())),
                (TransferType::Interrupt, Direction::In) => {
                    addr_int = addr_int.or(Some(ep.address()))
                }
                _ => {}
            }
        }
        let (Some(addr_in), Some(addr_out)) = (addr_in, addr_out) else {
            return Err(Error::Usb(
                "Still Image interface lacks bulk endpoints".into(),
            ));
        };
        let ep_err = |e: nusb::Error| Error::Usb(format!("opening endpoint: {e}"));
        let bulk_in = interface.endpoint(addr_in).map_err(ep_err)?;
        let bulk_out = interface.endpoint(addr_out).map_err(ep_err)?;
        let intr = match addr_int {
            Some(a) => Some(interface.endpoint(a).map_err(ep_err)?),
            None => {
                tracing::warn!("no interrupt endpoint; events are unavailable");
                None
            }
        };
        // A packet size of 0 would make every interrupt transfer empty.
        let (intr, addr_int) = match intr {
            Some(ep) if ep.max_packet_size() == 0 => {
                tracing::warn!(
                    "interrupt endpoint reports a max packet size of 0; events are unavailable"
                );
                (None, None)
            }
            other => (other, addr_int),
        };
        // Framing divides by the packet size; a zero from a malformed
        // descriptor would panic later.
        if bulk_in.max_packet_size() == 0 || bulk_out.max_packet_size() == 0 {
            return Err(Error::Usb(
                "a bulk endpoint reports a max packet size of 0".into(),
            ));
        }
        let io = NusbIo {
            bulk_in,
            bulk_out,
            intr,
            addr_in,
            addr_out,
            addr_int,
            interface,
            wire: None,
            t0: Instant::now(),
        };
        tracing::debug!(
            addr_in,
            addr_out,
            ?addr_int,
            mps_in = io::UsbIo::mps_in(&io),
            mps_out = io::UsbIo::mps_out(&io),
            "claimed camera interface"
        );
        Ok(Self {
            session: UsbSession::new(io, opts),
        })
    }

    /// Open the first Sony camera that has a Still Image interface.
    pub fn open_first(opts: UsbOptions) -> Result<Self> {
        let devs = list_cameras()?;
        let dev = devs
            .iter()
            .find(|d| d.mode == UsbMode::StillImage)
            .or_else(|| devs.first())
            .ok_or(Error::NotFound)?;
        Self::open(dev, opts)
    }

    /// Send the Still Image class request GetDeviceStatus (`0x67`) and
    /// return the raw reply. Normally used only inside recovery; exposed
    /// for diagnostics.
    pub fn device_status(&mut self) -> Result<Vec<u8>> {
        io::UsbIo::class_get_device_status(&mut self.session.io)
    }

    /// Send the Still Image class request DeviceReset (`0x66`). The PTP
    /// session and all Sony connect state are gone afterwards. Normally used
    /// only as the last step of recovery; exposed for diagnostics.
    pub fn device_reset(&mut self) -> Result<()> {
        io::UsbIo::cancel_interrupt(&mut self.session.io);
        io::UsbIo::class_device_reset(&mut self.session.io)?;
        self.session.ids.session_closed();
        Ok(())
    }

    /// Send DeviceReset (`0x66`) but keep the transaction-ID counter as if
    /// the session were still open. Diagnostics only: it tests whether the
    /// camera's session survives the reset, which [`device_reset`](Self::device_reset)
    /// can't show because it restarts IDs at 0.
    #[doc(hidden)]
    pub fn device_reset_keep_ids(&mut self) -> Result<()> {
        io::UsbIo::cancel_interrupt(&mut self.session.io);
        io::UsbIo::class_device_reset(&mut self.session.io)
    }

    /// Record every USB transfer (JSON lines with timestamps and hex) to `w`.
    pub fn set_wire_trace(&mut self, w: Option<Box<dyn Write + Send>>) {
        self.session.io.wire = w;
    }
}

impl PtpTransport for UsbTransport {
    fn open_session(&mut self, session_id: u32, opts: &TransactionOptions) -> Result<Response> {
        self.session.open_session(session_id, opts)
    }
    fn close_session(&mut self, opts: &TransactionOptions) -> Result<Response> {
        self.session.close_session(opts)
    }
    fn transaction(
        &mut self,
        cmd: &Command,
        data: DataPhase<'_>,
        opts: &TransactionOptions,
    ) -> Result<Response> {
        self.session.transaction(cmd, data, opts)
    }
    fn next_event(&mut self, timeout: Duration) -> Result<Option<Event>> {
        self.session.next_event(timeout)
    }
    fn recover(&mut self) -> Result<RecoveryOutcome> {
        self.session.recover()
    }
    fn capabilities(&self) -> TransportCapabilities {
        self.session.capabilities()
    }
}
