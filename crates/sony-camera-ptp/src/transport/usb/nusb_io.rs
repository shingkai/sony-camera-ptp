//! The `UsbIo` implementation on top of nusb.

use core::time::Duration;
use std::io::Write;
use std::time::Instant;

use nusb::transfer::{
    Buffer, Bulk, ControlIn, ControlOut, ControlType, In, Interrupt, Out, Recipient, TransferError,
};
use nusb::{Endpoint, Interface, MaybeFuture};

use super::io::UsbIo;
use crate::error::{EndpointKind, Error, Result};

const CLASS_REQ_TIMEOUT: Duration = Duration::from_secs(2);

/// Still Image class request codes (USB Still Image Capture Device class).
const REQ_DEVICE_RESET: u8 = 0x66;
const REQ_GET_DEVICE_STATUS: u8 = 0x67;

pub(crate) struct NusbIo {
    // Endpoints are declared before the interface so they're dropped first.
    pub(crate) bulk_in: Endpoint<Bulk, In>,
    pub(crate) bulk_out: Endpoint<Bulk, Out>,
    pub(crate) intr: Option<Endpoint<Interrupt, In>>,
    pub(crate) addr_in: u8,
    pub(crate) addr_out: u8,
    pub(crate) addr_int: Option<u8>,
    pub(crate) interface: Interface,
    pub(crate) wire: Option<Box<dyn Write + Send>>,
    pub(crate) t0: Instant,
}

fn map_transfer_err(e: TransferError, ep: EndpointKind) -> Error {
    match e {
        TransferError::Cancelled => Error::Timeout,
        TransferError::Stall => Error::Stall { endpoint: ep },
        TransferError::Disconnected => Error::Disconnected,
        other => Error::Usb(format!("{ep:?}: {other}")),
    }
}

fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{x:02x}"));
    }
    s
}

impl NusbIo {
    /// Map a failed transfer. An unplug doesn't always fail the in-flight
    /// transfer with `Disconnected`: on Linux it's often `Fault` (EPROTO:
    /// the host controller sees a transaction error before the hub reports
    /// the port change; more likely behind hubs), and on macOS the next
    /// transfer fails with `kIOReturnNotReady`, which nusb reports as
    /// `Unknown`. So either is followed by a standard GET_STATUS on the
    /// control pipe: if that fails too, the camera is gone.
    fn transfer_err(&self, e: TransferError, ep: EndpointKind) -> Error {
        if matches!(e, TransferError::Fault | TransferError::Unknown(_)) && !self.device_answers() {
            tracing::debug!(
                ?ep,
                error = %e,
                "transfer failed and the control pipe is dead: disconnected"
            );
            return Error::Disconnected;
        }
        map_transfer_err(e, ep)
    }

    fn device_answers(&self) -> bool {
        self.interface
            .control_in(
                ControlIn {
                    control_type: ControlType::Standard,
                    recipient: Recipient::Device,
                    request: 0x00, // GET_STATUS
                    value: 0,
                    index: 0,
                    length: 2,
                },
                Duration::from_millis(500),
            )
            .wait()
            .is_ok()
    }

    fn wire_log(&mut self, dir: &str, ep: EndpointKind, bytes: &[u8], status: &str) {
        if let Some(w) = &mut self.wire {
            let t = self.t0.elapsed().as_secs_f64();
            let _ = writeln!(
                w,
                r#"{{"t":{t:.6},"dir":"{dir}","ep":"{ep:?}","len":{},"status":"{status}","hex":"{}"}}"#,
                bytes.len(),
                hex(bytes)
            );
        }
    }
}

impl UsbIo for NusbIo {
    fn mps_in(&self) -> usize {
        self.bulk_in.max_packet_size()
    }

    fn mps_out(&self) -> usize {
        self.bulk_out.max_packet_size()
    }

    fn bulk_in(&mut self, len: usize, timeout: Duration) -> Result<Vec<u8>> {
        let c = self.bulk_in.transfer_blocking(Buffer::new(len), timeout);
        let mut v = c.buffer.into_vec();
        v.truncate(c.actual_len);
        match c.status {
            Ok(()) => {
                self.wire_log("in", EndpointKind::BulkIn, &v, "ok");
                Ok(v)
            }
            Err(e) => {
                self.wire_log("in", EndpointKind::BulkIn, &v, &format!("{e:?}"));
                Err(self.transfer_err(e, EndpointKind::BulkIn))
            }
        }
    }

    fn bulk_out(&mut self, data: &[u8], timeout: Duration) -> Result<()> {
        let c = self
            .bulk_out
            .transfer_blocking(Buffer::from(data.to_vec()), timeout);
        let status = match &c.status {
            Ok(()) => "ok".to_string(),
            Err(e) => format!("{e:?}"),
        };
        self.wire_log("out", EndpointKind::BulkOut, data, &status);
        c.status
            .map_err(|e| self.transfer_err(e, EndpointKind::BulkOut))
    }

    fn interrupt_in(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>> {
        let Some(ep) = self.intr.as_mut() else {
            std::thread::sleep(timeout);
            return Ok(None);
        };
        if ep.pending() == 0 {
            let mps = ep.max_packet_size();
            ep.submit(Buffer::new(mps));
        }
        let Some(c) = ep.wait_next_complete(timeout) else {
            return Ok(None);
        };
        let mut v = c.buffer.into_vec();
        v.truncate(c.actual_len);
        let mps = ep.max_packet_size();
        match c.status {
            Ok(()) => {
                ep.submit(Buffer::new(mps));
                self.wire_log("in", EndpointKind::InterruptIn, &v, "ok");
                Ok(Some(v))
            }
            Err(TransferError::Cancelled) => Ok(None),
            Err(e) => Err(self.transfer_err(e, EndpointKind::InterruptIn)),
        }
    }

    fn cancel_interrupt(&mut self) {
        if let Some(ep) = self.intr.as_mut() {
            ep.cancel_all();
            while ep.pending() > 0 {
                if ep.wait_next_complete(Duration::from_secs(1)).is_none() {
                    tracing::warn!("interrupt transfer did not complete after cancel");
                    break;
                }
            }
        }
    }

    fn clear_halt(&mut self, ep: EndpointKind) -> Result<()> {
        let r = match ep {
            EndpointKind::BulkIn => self.bulk_in.clear_halt().wait(),
            EndpointKind::BulkOut => self.bulk_out.clear_halt().wait(),
            EndpointKind::InterruptIn => match self.intr.as_mut() {
                Some(e) => e.clear_halt().wait(),
                None => return Ok(()),
            },
            // A control-pipe stall clears itself with the next request.
            _ => return Ok(()),
        };
        r.map_err(|e| Error::Usb(format!("clear_halt({ep:?}): {e}")))
    }

    fn endpoint_kind(&self, address: u8) -> Option<EndpointKind> {
        if address == self.addr_in {
            Some(EndpointKind::BulkIn)
        } else if address == self.addr_out {
            Some(EndpointKind::BulkOut)
        } else if Some(address) == self.addr_int {
            Some(EndpointKind::InterruptIn)
        } else {
            None
        }
    }

    fn class_get_device_status(&mut self) -> Result<Vec<u8>> {
        self.interface
            .control_in(
                ControlIn {
                    control_type: ControlType::Class,
                    recipient: Recipient::Interface,
                    request: REQ_GET_DEVICE_STATUS,
                    value: 0,
                    index: u16::from(self.interface.interface_number()),
                    length: 64,
                },
                CLASS_REQ_TIMEOUT,
            )
            .wait()
            .map_err(|e| self.transfer_err(e, EndpointKind::Control))
    }

    fn class_device_reset(&mut self) -> Result<()> {
        self.interface
            .control_out(
                ControlOut {
                    control_type: ControlType::Class,
                    recipient: Recipient::Interface,
                    request: REQ_DEVICE_RESET,
                    value: 0,
                    index: u16::from(self.interface.interface_number()),
                    data: &[],
                },
                CLASS_REQ_TIMEOUT,
            )
            .wait()
            .map_err(|e| self.transfer_err(e, EndpointKind::Control))
    }
}

impl Drop for NusbIo {
    fn drop(&mut self) {
        self.cancel_interrupt();
    }
}
