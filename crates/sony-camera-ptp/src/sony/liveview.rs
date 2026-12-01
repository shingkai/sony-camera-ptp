//! Live-view frames (`GetObject` on handle `0xFFFFC002`).
//!
//! Per the references: frames are available while Live View Status
//! (`0xD221`) is enabled. `GetObjectInfo` on the handle is read once (its
//! size is a worst-case estimate). Each `GetObject` returns a dataset that
//! starts with a `u32` offset and `u32` size of the JPEG; v3 adds a `u32`
//! offset and size of focal-frame info. At most 30 frames per second: no
//! two requests within 33 ms. A frame that isn't ready yet comes back with
//! size 0 and `AccessDenied`: retry. A dataset with an empty image is
//! treated the same way.

use core::time::Duration;
use std::time::Instant;

use super::SonyCamera;
use super::values::LiveViewStatus;
use crate::codes::{ObjectHandle, OpCode, PropCode, ResponseCode};
use crate::error::{Error, Result};
use crate::ptp::Reader;
use crate::transport::{Command, DataPhase, PtpTransport};

/// Minimum interval between live-view requests.
const MIN_FRAME_INTERVAL: Duration = Duration::from_millis(33);
/// How long to keep retrying while the camera answers "no frame yet".
/// Right after a shot, while the camera shows its review image, frames
/// stop for a second or more (RX100 IV).
const NOT_READY_BUDGET: Duration = Duration::from_secs(3);
/// How long `live_view_frame` waits for Live View Status to turn enabled.
/// Right after connecting, some bodies report it disabled for up to ~2 s
/// (RX100 IV, while its settings are still placeholders).
const STATUS_WAIT: Duration = Duration::from_secs(3);

/// One live-view frame.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct LiveViewFrame {
    /// The JPEG image.
    pub jpeg: Vec<u8>,
    /// The raw focal-frame info (v3 only; empty otherwise).
    pub focal_frame_info: Vec<u8>,
}

impl LiveViewFrame {
    /// Parse a live-view dataset. `v3` datasets also carry focal-frame
    /// info; in v2 the bytes after the image size are reserved.
    pub fn parse(data: &[u8], v3: bool) -> Result<Self> {
        let mut r = Reader::new(data);
        let img_off = r.u32()? as usize;
        let img_len = r.u32()? as usize;
        let slice = |off: usize, len: usize, what: &str| -> Result<Vec<u8>> {
            off.checked_add(len)
                .and_then(|end| data.get(off..end))
                .map(<[u8]>::to_vec)
                .ok_or_else(|| Error::Parse {
                    prop: None,
                    offset: off,
                    reason: format!(
                        "{what} ({len} bytes at {off}) is outside the {}-byte dataset",
                        data.len()
                    ),
                })
        };
        // The image can't overlap the offset/size header (8 bytes; 16 in
        // v3). An empty image (no frame) has nothing to check.
        let header = if v3 { 16 } else { 8 };
        if img_len > 0 && img_off < header {
            return Err(Error::Parse {
                prop: None,
                offset: 0,
                reason: format!(
                    "live-view image offset {img_off} overlaps the {header}-byte header"
                ),
            });
        }
        let jpeg = slice(img_off, img_len, "live-view image")?;
        let focal_frame_info = if v3 {
            match (r.u32(), r.u32()) {
                (Ok(off), Ok(len)) if len > 0 => {
                    slice(off as usize, len as usize, "focal-frame info").unwrap_or_else(|e| {
                        tracing::warn!(error = %e, "ignoring focal-frame info");
                        Vec::new()
                    })
                }
                _ => Vec::new(),
            }
        } else {
            Vec::new()
        };
        Ok(Self {
            jpeg,
            focal_frame_info,
        })
    }
}

impl<T: PtpTransport> SonyCamera<T> {
    /// Live View Status from the last snapshot.
    pub fn live_view_status(&self) -> Option<LiveViewStatus> {
        self.props
            .current(PropCode::LIVE_VIEW_STATUS)
            .map(|v| LiveViewStatus::from_raw(v as u8))
    }

    /// Poll until Live View Status is enabled, or fail with
    /// [`Error::LiveViewUnavailable`] after `timeout`. Re-reads the
    /// properties first, so a stale snapshot doesn't cost a wait. Fails at
    /// once when the camera reports live view as not supported.
    pub fn wait_live_view_ready(&mut self, timeout: Duration) -> Result<()> {
        let end = Instant::now() + timeout;
        self.refresh_properties()?;
        loop {
            match self.live_view_status() {
                Some(LiveViewStatus::Enabled) => return Ok(()),
                Some(LiveViewStatus::NotSupported) => break,
                _ if Instant::now() >= end => break,
                other => tracing::debug!(?other, "waiting for live view"),
            }
            self.wait_event_then_refresh(super::poll_wait(end))?;
        }
        let status = self
            .props
            .current(PropCode::LIVE_VIEW_STATUS)
            .map_or(0xFF, |v| v as u8);
        Err(Error::LiveViewUnavailable { status })
    }

    /// Get one live-view frame. Paces requests to at most 30 per second and
    /// retries for up to 3 s while the camera has no frame ready (it
    /// answers `AccessDenied`, or sends an empty image). If live view turned
    /// off meanwhile, fails with [`Error::LiveViewUnavailable`]; otherwise
    /// with the `AccessDenied` response, or [`Error::NotReady`] if every
    /// answer was an empty image. When Live View
    /// Status (from the last snapshot) isn't enabled, waits up to 3 s for
    /// it (see [`wait_live_view_ready`](Self::wait_live_view_ready)), then
    /// fails with [`Error::LiveViewUnavailable`].
    pub fn live_view_frame(&mut self) -> Result<LiveViewFrame> {
        if self.live_view_status() != Some(LiveViewStatus::Enabled) {
            self.wait_live_view_ready(STATUS_WAIT)?;
        }
        let topts = self.opts.transaction.clone();
        if !self.live_view_info_read {
            let mut sink = std::io::sink();
            self.transport
                .transaction(
                    &Command::new(OpCode::GET_OBJECT_INFO)
                        .with_params(&[ObjectHandle::SONY_LIVE_VIEW.0])?,
                    DataPhase::In(&mut sink),
                    &topts.clone().with_max_in_bytes(Some(64 << 10)),
                )?
                .ok_or_error(OpCode::GET_OBJECT_INFO)?;
            self.live_view_info_read = true;
        }
        let give_up = Instant::now() + NOT_READY_BUDGET;
        let mut denied = false;
        while Instant::now() < give_up {
            if let Some(t) = self.last_live_view {
                let wait = MIN_FRAME_INTERVAL.saturating_sub(t.elapsed());
                if !wait.is_zero() {
                    std::thread::sleep(wait);
                }
            }
            self.last_live_view = Some(Instant::now());
            let mut buf = Vec::new();
            let r = self.transport.transaction(
                &Command::new(OpCode::GET_OBJECT).with_params(&[ObjectHandle::SONY_LIVE_VIEW.0])?,
                DataPhase::In(&mut buf),
                &topts.clone().with_max_in_bytes(Some(16 << 20)),
            )?;
            if r.code() == ResponseCode::ACCESS_DENIED {
                denied = true;
                continue;
            }
            r.ok_or_error(OpCode::GET_OBJECT)?;
            let frame = LiveViewFrame::parse(&buf, self.protocol_version().is_v3())?;
            // An empty image is no frame yet either.
            if frame.jpeg.is_empty() {
                continue;
            }
            return Ok(frame);
        }
        // No frame for the whole budget: live view may have been turned off
        // since the last snapshot (playback, a menu). Say so if it was.
        self.refresh_properties()?;
        if let Some(raw) = self
            .props
            .current(PropCode::LIVE_VIEW_STATUS)
            .filter(|&v| LiveViewStatus::from_raw(v as u8) != LiveViewStatus::Enabled)
        {
            return Err(Error::LiveViewUnavailable { status: raw as u8 });
        }
        if denied {
            Err(Error::Response {
                op: OpCode::GET_OBJECT,
                code: ResponseCode::ACCESS_DENIED,
            })
        } else {
            // Only empty images: the camera never said AccessDenied.
            Err(Error::NotReady {
                hint: "the camera sent only empty live-view frames; try again",
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_v2_dataset() {
        let mut d = vec![0u8; 8];
        d[0..4].copy_from_slice(&11u32.to_le_bytes());
        d[4..8].copy_from_slice(&3u32.to_le_bytes());
        d.extend_from_slice(&[0, 0, 0, 0xFF, 0xD8, 0xFF]);
        let f = LiveViewFrame::parse(&d, false).unwrap();
        assert_eq!(f.jpeg, vec![0xFF, 0xD8, 0xFF]);
        assert!(f.focal_frame_info.is_empty());
    }

    #[test]
    fn parses_v3_dataset_with_focal_frames() {
        let mut d = Vec::new();
        for v in [16u32, 2, 18, 4] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        d.extend_from_slice(&[0xFF, 0xD8, 1, 2, 3, 4]);
        let f = LiveViewFrame::parse(&d, true).unwrap();
        assert_eq!(f.jpeg, vec![0xFF, 0xD8]);
        assert_eq!(f.focal_frame_info, vec![1, 2, 3, 4]);
    }

    #[test]
    fn rejects_image_overlapping_the_header() {
        let mut d = Vec::new();
        for v in [4u32, 2] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        assert!(LiveViewFrame::parse(&d, false).is_err());
    }

    #[test]
    fn rejects_out_of_range_image() {
        let mut d = Vec::new();
        for v in [8u32, 100] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        assert!(LiveViewFrame::parse(&d, false).is_err());
    }
}
