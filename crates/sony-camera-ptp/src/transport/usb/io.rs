//! The raw USB operations the PTP session needs. Implemented by the nusb
//! backend, and by a scripted fake in tests.

use core::time::Duration;

use crate::error::{EndpointKind, Result};

pub(crate) trait UsbIo: Send {
    /// Bulk-IN max packet size.
    fn mps_in(&self) -> usize;
    /// Bulk-OUT max packet size.
    fn mps_out(&self) -> usize;
    /// One Bulk-IN transfer. `len` is a non-zero multiple of `mps_in()`.
    /// Returns the bytes received (fewer on a short packet, none on a ZLP).
    fn bulk_in(&mut self, len: usize, timeout: Duration) -> Result<Vec<u8>>;
    /// One Bulk-OUT transfer. Empty `data` sends a zero-length packet.
    fn bulk_out(&mut self, data: &[u8], timeout: Duration) -> Result<()>;
    /// Wait for the next Interrupt-IN transfer, keeping one transfer pending
    /// at all times. `Ok(None)` on timeout (nothing is cancelled).
    fn interrupt_in(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>>;
    /// Cancel and reap the pending interrupt transfer (before clear_halt,
    /// reset or close).
    fn cancel_interrupt(&mut self);
    /// Clear a halt condition on an endpoint.
    fn clear_halt(&mut self, ep: EndpointKind) -> Result<()>;
    /// Map an endpoint address reported by the device to our endpoint kind.
    fn endpoint_kind(&self, address: u8) -> Option<EndpointKind>;
    /// USB Still Image class request Get Device Status (0x67).
    fn class_get_device_status(&mut self) -> Result<Vec<u8>>;
    /// USB Still Image class request Device Reset (0x66).
    fn class_device_reset(&mut self) -> Result<()>;
}

#[cfg(test)]
pub(crate) mod fake {
    //! A scripted UsbIo for unit tests.
    use std::collections::VecDeque;

    use super::*;
    use crate::error::Error;

    #[derive(Debug)]
    pub(crate) enum InStep {
        /// Bytes the device sends for the next IN transfer. The fake asserts
        /// that the request is a multiple of MPS and returns at most `len`.
        Data(Vec<u8>),
    }

    #[derive(Default, Debug)]
    pub(crate) struct FakeIo {
        pub(crate) mps: usize,
        /// What the device would put on the wire, as a byte stream split into
        /// device-side transfers (each ends with a short packet or ZLP as the
        /// device decides).
        pub(crate) bulk_in: VecDeque<InStep>,
        pub(crate) in_requests: Vec<usize>,
        pub(crate) bulk_out: Vec<Vec<u8>>,
        pub(crate) interrupts: VecDeque<Vec<u8>>,
        pub(crate) halts_cleared: Vec<EndpointKind>,
        pub(crate) resets: usize,
        /// Leftover of a device transfer that was larger than the request.
        partial: Vec<u8>,
    }

    impl FakeIo {
        pub(crate) fn new(mps: usize) -> Self {
            Self {
                mps,
                ..Default::default()
            }
        }

        /// Queue one device-side transfer.
        pub(crate) fn push_in(&mut self, bytes: Vec<u8>) {
            self.bulk_in.push_back(InStep::Data(bytes));
        }
    }

    impl UsbIo for FakeIo {
        fn mps_in(&self) -> usize {
            self.mps
        }
        fn mps_out(&self) -> usize {
            self.mps
        }
        fn bulk_in(&mut self, len: usize, _t: Duration) -> Result<Vec<u8>> {
            assert!(
                len > 0 && len % self.mps == 0,
                "IN request {len} not a multiple of MPS"
            );
            self.in_requests.push(len);
            // Emulate host semantics: one host transfer collects packets until
            // it's full or a short packet / ZLP ends it. A device transfer
            // longer than the request continues in the next host transfer.
            if self.partial.is_empty() {
                match self.bulk_in.pop_front() {
                    Some(InStep::Data(b)) => {
                        if b.is_empty() {
                            return Ok(Vec::new());
                        }
                        self.partial = b;
                    }
                    None => return Err(Error::Timeout),
                }
            }
            let n = self.partial.len().min(len);
            let out: Vec<u8> = self.partial.drain(..n).collect();
            Ok(out)
        }
        fn bulk_out(&mut self, data: &[u8], _t: Duration) -> Result<()> {
            self.bulk_out.push(data.to_vec());
            Ok(())
        }
        fn interrupt_in(&mut self, _t: Duration) -> Result<Option<Vec<u8>>> {
            Ok(self.interrupts.pop_front())
        }
        fn cancel_interrupt(&mut self) {}
        fn clear_halt(&mut self, ep: EndpointKind) -> Result<()> {
            self.halts_cleared.push(ep);
            Ok(())
        }
        fn endpoint_kind(&self, address: u8) -> Option<EndpointKind> {
            match address {
                0x81 => Some(EndpointKind::BulkIn),
                0x02 => Some(EndpointKind::BulkOut),
                0x83 => Some(EndpointKind::InterruptIn),
                _ => None,
            }
        }
        fn class_get_device_status(&mut self) -> Result<Vec<u8>> {
            Ok(vec![4, 0, 0x01, 0x20])
        }
        fn class_device_reset(&mut self) -> Result<()> {
            self.resets += 1;
            Ok(())
        }
    }
}
