//! Still capture and downloading shots from camera memory.
//!
//! Per the references: a shot taken in PC Remote mode waits in camera
//! memory. Shooting File Info (`0xD215`) counts the waiting shots; while its
//! top bit is set, `GetObjectInfo`/`GetObject` on handle `0xFFFFC001`
//! return the oldest file. Repeat until the count reaches zero. RAW+JPEG
//! gives the JPEG first, then the RAW, under one count.

use core::time::Duration;
use std::time::Instant;

use super::SonyCamera;
use super::values::{FocusIndication, SaveDestination, ShootingFileInfo, ShutterSpeed};
use crate::codes::{ObjectHandle, OpCode, PropCode};
use crate::error::{Error, Result, UnsupportedReason};
use crate::ptp::ObjectInfo;
use crate::transport::{Command, DataPhase, PtpTransport};

/// Options for capture and download.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct CaptureOptions {
    /// How long to wait for real settings after connect (bodies with
    /// [`Quirks::placeholder_settings_after_connect`](super::Quirks)).
    pub ready_timeout: Duration,
    /// How long to hold S1 waiting for autofocus (skipped in MF).
    pub focus_timeout: Duration,
    /// Interval between property polls while waiting.
    pub poll_interval: Duration,
    /// Deadline for the shot to become ready after the release; derived
    /// from the shutter speed when `None`.
    pub timeout: Option<Duration>,
    /// Download shots already waiting before pressing the shutter
    /// (returned with `taken_before_capture`). If off, waiting shots fail
    /// the capture with [`Error::ShotsWaiting`].
    pub pre_drain: bool,
    /// Most files downloaded by one call.
    pub max_objects: usize,
    /// How long to wait for a processing shot to become ready while
    /// draining.
    pub processing_timeout: Duration,
    /// How long to hold S2 after pressing it. With the drive mode set to a
    /// continuous mode, the camera shoots a burst for this long; every shot
    /// is downloaded. Zero (the default) releases at once.
    pub hold: Duration,
}

impl Default for CaptureOptions {
    fn default() -> Self {
        Self {
            ready_timeout: Duration::from_secs(5),
            focus_timeout: Duration::from_secs(2),
            poll_interval: Duration::from_millis(20),
            timeout: None,
            pre_drain: true,
            max_objects: 64,
            processing_timeout: Duration::from_secs(10),
            hold: Duration::ZERO,
        }
    }
}

impl CaptureOptions {
    /// Set the shot deadline.
    pub fn with_timeout(mut self, t: Option<Duration>) -> Self {
        self.timeout = t;
        self
    }
    /// Enable or disable pre-draining.
    pub fn with_pre_drain(mut self, v: bool) -> Self {
        self.pre_drain = v;
        self
    }
    /// Set how long to wait for autofocus.
    pub fn with_focus_timeout(mut self, t: Duration) -> Self {
        self.focus_timeout = t;
        self
    }
    /// Set the poll interval.
    pub fn with_poll_interval(mut self, t: Duration) -> Self {
        self.poll_interval = t;
        self
    }
    /// Set how long S2 is held (a burst in continuous drive).
    pub fn with_hold(mut self, t: Duration) -> Self {
        self.hold = t;
        self
    }
    /// Set the most files one call downloads.
    pub fn with_max_objects(mut self, n: usize) -> Self {
        self.max_objects = n;
        self
    }
}

/// One downloaded file.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct CapturedObject {
    /// Its `ObjectInfo` (format, size, filename).
    pub info: ObjectInfo,
    /// The file bytes.
    pub data: Vec<u8>,
    /// It was already waiting before this capture pressed the shutter.
    pub taken_before_capture: bool,
}

/// Largest object accepted when the transport sets no limit.
const MAX_OBJECT_BYTES: u64 = 1 << 31;
/// Initial buffer for a download; it grows as data arrives.
const INITIAL_OBJECT_CAPACITY: u64 = 32 << 20;
/// Focus modes without autofocus: MF, MF reverse (`0x8007`), preset focus
/// (`0x8009`).
const MANUAL_FOCUS_MODES: [i128; 3] = [0x0001, 0x8007, 0x8009];

impl<T: PtpTransport> SonyCamera<T> {
    /// Shooting File Info from the last snapshot (`None` if the camera
    /// doesn't report it).
    pub fn shooting_file_info(&self) -> Option<ShootingFileInfo> {
        self.props
            .current(PropCode::SHOOTING_FILE_INFO)
            .map(|v| ShootingFileInfo::from_raw(v as u16))
    }

    /// Focus Indication from the last snapshot.
    pub fn focus_indication(&self) -> Option<FocusIndication> {
        self.props
            .current(PropCode::FOCUS_INDICATION)
            .map(|v| FocusIndication::from_raw(v as u8))
    }

    /// Still Image Save Destination from the last snapshot (not every body
    /// has it).
    pub fn save_destination(&self) -> Option<SaveDestination> {
        self.props
            .current(PropCode::STILL_IMAGE_SAVE_DESTINATION)
            .map(|v| SaveDestination::from_raw(v as u16))
    }

    /// Whether the last snapshot holds real settings: white balance and
    /// drive mode (when present) hold values from their own lists. Right
    /// after some bodies appear on the bus, settings are placeholders
    /// outside those lists for up to ~2 s.
    pub fn settings_ready(&self) -> bool {
        [PropCode::WHITE_BALANCE, PropCode::STILL_CAPTURE_MODE]
            .iter()
            .all(|&code| match self.props.get(code) {
                Some(d) => d.form.can_report(&d.current),
                None => true,
            })
    }

    /// Poll until [`settings_ready`](Self::settings_ready), or fail with
    /// [`Error::NotReady`] after `timeout`.
    pub fn wait_settings_ready(&mut self, timeout: Duration) -> Result<()> {
        let end = Instant::now() + timeout;
        loop {
            if self.settings_ready() {
                return Ok(());
            }
            if Instant::now() >= end {
                return Err(Error::NotReady {
                    hint: "the camera's settings stayed placeholders; unplug and replug the cable",
                });
            }
            self.wait_event_then_refresh(super::poll_wait(end))?;
        }
    }

    fn object_info(&mut self, handle: ObjectHandle) -> Result<ObjectInfo> {
        let topts = self
            .opts
            .transaction
            .clone()
            .with_max_in_bytes(Some(64 << 10));
        let mut buf = Vec::new();
        self.transport
            .transaction(
                &Command::new(OpCode::GET_OBJECT_INFO).with_params(&[handle.0])?,
                DataPhase::In(&mut buf),
                &topts,
            )?
            .ok_or_error(OpCode::GET_OBJECT_INFO)?;
        ObjectInfo::parse(&buf)
    }

    /// `GetObject` for an object whose `ObjectInfo` was just read. The
    /// announced size is checked against the limits before allocating.
    fn get_object(&mut self, handle: ObjectHandle, info: ObjectInfo) -> Result<CapturedObject> {
        let expected = u64::from(info.object_compressed_size);
        let limit = self
            .transport
            .capabilities()
            .max_data_len
            .unwrap_or(u64::MAX)
            .min(MAX_OBJECT_BYTES);
        if expected > limit {
            return Err(Error::DataTooLarge {
                announced: expected,
                limit,
            });
        }
        let mut data = Vec::with_capacity(expected.min(INITIAL_OBJECT_CAPACITY) as usize);
        let topts = self
            .opts
            .transaction
            .clone()
            .with_max_in_bytes(Some(expected));
        self.transport
            .transaction(
                &Command::new(OpCode::GET_OBJECT).with_params(&[handle.0])?,
                DataPhase::In(&mut data),
                &topts,
            )?
            .ok_or_error(OpCode::GET_OBJECT)?;
        if data.len() as u64 != expected {
            return Err(Error::ObjectSizeMismatch {
                expected,
                got: data.len() as u64,
            });
        }
        tracing::info!(filename = %info.filename, bytes = expected, format = info.object_format, "downloaded");
        Ok(CapturedObject {
            info,
            data,
            taken_before_capture: false,
        })
    }

    /// Poll until Shooting File Info leaves 0 (a shot started or is
    /// ready), up to `timeout`. Returns whether it did.
    pub fn wait_for_shot_start(&mut self, timeout: Duration) -> Result<bool> {
        let end = Instant::now() + timeout;
        loop {
            self.refresh_properties()?;
            if self
                .shooting_file_info()
                .is_some_and(|s| s != ShootingFileInfo::None)
            {
                return Ok(true);
            }
            if Instant::now() >= end {
                return Ok(false);
            }
            self.drain_events(Duration::from_millis(50))?;
        }
    }

    /// Read the `ObjectInfo` of the oldest waiting shot without
    /// downloading it.
    pub fn waiting_object_info(&mut self) -> Result<ObjectInfo> {
        self.refresh_properties()?;
        match self.shooting_file_info() {
            Some(s) if s.is_ready() => self.object_info(ObjectHandle::SONY_SHOT),
            Some(_) => Err(Error::InvalidArgument("no shot is ready in camera memory")),
            None => Err(Error::PropertyUnavailable {
                prop: PropCode::SHOOTING_FILE_INFO,
            }),
        }
    }

    /// Download every waiting shot (up to `max_objects` files). Waits
    /// while shots are still processing. On an error, files already
    /// downloaded are lost; [`drain_into`](Self::drain_into) keeps them.
    pub fn drain(&mut self, opts: &CaptureOptions) -> Result<Vec<CapturedObject>> {
        let mut out = Vec::new();
        self.drain_into(opts, &mut out)?;
        Ok(out)
    }

    /// [`drain`](Self::drain), appending each file to `out` as soon as it
    /// is downloaded, so a later failure doesn't lose earlier files.
    pub fn drain_into(
        &mut self,
        opts: &CaptureOptions,
        out: &mut Vec<CapturedObject>,
    ) -> Result<()> {
        let start = out.len();
        self.refresh_properties()?;
        let mut wait_end = Instant::now() + opts.processing_timeout;
        // The previous download and the Shooting File Info it left: the
        // same file offered again under an unchanged value means the
        // camera hasn't caught up (or is stuck).
        let mut last: Option<(String, u32, u16)> = None;
        while out.len() - start < opts.max_objects {
            let raw = self
                .props
                .current(PropCode::SHOOTING_FILE_INFO)
                .map(|v| v as u16);
            match raw.map(ShootingFileInfo::from_raw) {
                None => {
                    return Err(Error::PropertyUnavailable {
                        prop: PropCode::SHOOTING_FILE_INFO,
                    });
                }
                Some(ShootingFileInfo::None) => break,
                Some(ShootingFileInfo::Processing(n)) => {
                    if Instant::now() >= wait_end {
                        return Err(Error::CaptureTimeout {
                            hint: if n == 1 {
                                "a shot is still processing in camera memory; drain again later"
                            } else {
                                "shots are still processing in camera memory; drain again later"
                            },
                        });
                    }
                    self.wait_event_then_refresh(opts.poll_interval)?;
                }
                Some(ShootingFileInfo::Ready(_)) => {
                    let raw = raw.unwrap_or_default();
                    let info = self.object_info(ObjectHandle::SONY_SHOT)?;
                    let key = (info.filename.clone(), info.object_compressed_size, raw);
                    if last.as_ref() == Some(&key) {
                        // Give the camera a moment to update, then re-check.
                        if Instant::now() >= wait_end {
                            return Err(Error::DrainStalled { raw });
                        }
                        self.wait_event_then_refresh(
                            opts.poll_interval.max(Duration::from_millis(100)),
                        )?;
                        continue;
                    }
                    let obj = self.get_object(ObjectHandle::SONY_SHOT, info)?;
                    out.push(obj);
                    last = Some(key);
                    self.refresh_properties()?;
                    wait_end = Instant::now() + opts.processing_timeout;
                }
            }
        }
        Ok(())
    }

    /// The deadline for a shot after the release: `max(10 s, 2.5 ×
    /// exposure + 15 s)` (long-exposure noise reduction takes about as long
    /// as the exposure), or 35 s when the exposure isn't known.
    fn shot_deadline(&self) -> Duration {
        let exposure = self
            .props
            .current(PropCode::SHUTTER_SPEED)
            .and_then(|v| ShutterSpeed::from_raw(v as u32).duration());
        let base = match exposure {
            Some(s) => Duration::from_secs_f64((2.5 * s.as_secs_f64() + 15.0).max(10.0)),
            None => Duration::from_secs(35),
        };
        base + self.quirks.extra_shot_time
    }

    /// Checks shared by the capture functions: the shutter controls and
    /// Shooting File Info exist, shots can reach the host, settings are
    /// real, and nothing is waiting (or it was downloaded into `out`).
    fn prepare_capture(
        &mut self,
        opts: &CaptureOptions,
        out: &mut Vec<CapturedObject>,
    ) -> Result<()> {
        for c in [PropCode::S1_BUTTON, PropCode::S2_BUTTON] {
            if !self.has_control(c) {
                return Err(Error::Unsupported(UnsupportedReason::Control(c)));
            }
        }
        self.refresh_properties()?;
        if self.shooting_file_info().is_none() {
            return Err(Error::PropertyUnavailable {
                prop: PropCode::SHOOTING_FILE_INFO,
            });
        }
        if self.quirks.placeholder_settings_after_connect {
            self.wait_settings_ready(opts.ready_timeout)?;
        }
        if let Some(d) = self.save_destination() {
            if !d.includes_host() {
                return Err(Error::InvalidArgument(
                    "the camera saves to its card only; set Still Image Save Destination to include the PC",
                ));
            }
        }
        match self.shooting_file_info() {
            Some(ShootingFileInfo::None) | None => {}
            Some(s) if !opts.pre_drain => return Err(Error::ShotsWaiting { count: s.count() }),
            Some(_) => {
                let first = out.len();
                let r = self.drain_into(opts, out);
                for o in &mut out[first..] {
                    o.taken_before_capture = true;
                }
                r?;
                if self.shooting_file_info() != Some(ShootingFileInfo::None) {
                    return Err(Error::CaptureTimeout {
                        hint: "shots already in camera memory didn't clear",
                    });
                }
            }
        }
        // Last, so a capture refused above never touches the shutter: a
        // focus lock left by an earlier shot would read as "focused" right
        // after S1, ending the focus wait before the camera has focused;
        // the release then comes too early and no shot is taken.
        self.release_focus_lock()
    }

    /// After the release: poll until a shot is ready (or the deadline),
    /// then download everything waiting.
    fn finish_capture(
        &mut self,
        deadline: Duration,
        focus_failed: bool,
        opts: &CaptureOptions,
        out: &mut Vec<CapturedObject>,
    ) -> Result<()> {
        let start = Instant::now();
        loop {
            self.refresh_properties()?;
            if self
                .shooting_file_info()
                .is_some_and(ShootingFileInfo::is_ready)
            {
                break;
            }
            if start.elapsed() >= deadline {
                return Err(
                    if focus_failed && self.shooting_file_info() == Some(ShootingFileInfo::None) {
                        Error::NoFocus
                    } else {
                        Error::CaptureTimeout {
                            hint: "no shot became ready; check the camera's screen for a message",
                        }
                    },
                );
            }
            // Long exposures keep the count at 0 for a while: after 2 s,
            // poll at most every 250 ms (an event still wakes the loop).
            let poll = if start.elapsed() > Duration::from_secs(2) {
                opts.poll_interval.max(Duration::from_millis(250))
            } else {
                opts.poll_interval
            };
            self.drain_events(poll)?;
        }
        self.drain_into(opts, out)
    }

    /// Take one still and download what it produced.
    ///
    /// 1. Check the camera can deliver to the host; download (or refuse)
    ///    shots already waiting.
    /// 2. Press S1 and, unless in MF, wait until autofocus settles, a shot
    ///    starts, or `focus_timeout`. Press S2, release S2, release S1.
    /// 3. Wait for the shot and download every file it produced.
    ///
    /// Whether the camera fires without focus depends on its settings (on
    /// the RX100 IV it always fires); `NoFocus` is returned only when
    /// focus failed and no shot appeared.
    pub fn capture(&mut self, opts: &CaptureOptions) -> Result<Vec<CapturedObject>> {
        let mut out = Vec::new();
        self.capture_into(opts, &mut out)?;
        Ok(out)
    }

    /// [`capture`](Self::capture), appending files to `out` as they are
    /// downloaded.
    pub fn capture_into(
        &mut self,
        opts: &CaptureOptions,
        out: &mut Vec<CapturedObject>,
    ) -> Result<()> {
        self.prepare_capture(opts, out)?;
        // Wait for autofocus only in an AF mode, and only if the camera
        // reports Focus Indication (some bodies, e.g. cinema models with
        // Focus Mode Setting 0xD007 instead of 0x500A, don't).
        let af = self
            .props
            .current(PropCode::FOCUS_MODE)
            .is_some_and(|m| !MANUAL_FOCUS_MODES.contains(&m))
            && self.props.get(PropCode::FOCUS_INDICATION).is_some();
        // The derived deadline allows for a burst's buffer to flush; an
        // explicit timeout means what it says (from the release).
        let deadline = opts
            .timeout
            .unwrap_or_else(|| self.shot_deadline() + opts.hold);
        let mut focus_failed = false;
        let r = (|| {
            self.shutter_half(super::ButtonState::Down)?;
            if af {
                let end = Instant::now() + opts.focus_timeout;
                loop {
                    self.wait_event_then_refresh(opts.poll_interval)?;
                    if self.shooting_file_info() != Some(ShootingFileInfo::None) {
                        break;
                    }
                    if let Some(f) = self.focus_indication().filter(|f| f.is_settled()) {
                        focus_failed = f.is_failed();
                        break;
                    }
                    if Instant::now() >= end {
                        focus_failed = true;
                        break;
                    }
                }
            }
            self.shutter_full(super::ButtonState::Down)?;
            // Burst: keep S2 down, staying responsive to events.
            let end = Instant::now() + opts.hold;
            while Instant::now() < end {
                self.drain_events(super::poll_wait(end))?;
            }
            Ok(())
        })();
        let released = self.release_shutter();
        r.and(released)?;
        self.finish_capture(deadline, focus_failed, opts, out)
    }

    /// Bulb exposure of `duration` (the camera's shutter speed must be
    /// BULB): hold S1 and S2 for `duration`, release, then wait for the
    /// shot and download it. The shot deadline is `opts.timeout` or
    /// `1.5 × duration + 15 s`.
    pub fn capture_bulb(
        &mut self,
        duration: Duration,
        opts: &CaptureOptions,
    ) -> Result<Vec<CapturedObject>> {
        let mut out = Vec::new();
        self.prepare_capture(opts, &mut out)?;
        if self.props.current(PropCode::SHUTTER_SPEED) != Some(0) {
            return Err(Error::InvalidArgument(
                "the camera's shutter speed isn't BULB (set it on the body, in M mode)",
            ));
        }
        let deadline = opts
            .timeout
            .unwrap_or_else(|| duration.mul_f64(1.5) + Duration::from_secs(15));
        self.with_shutter_held(|cam| {
            let end = Instant::now() + duration;
            while Instant::now() < end {
                let left = end.saturating_duration_since(Instant::now());
                cam.drain_events(left.min(Duration::from_millis(500)))?;
            }
            Ok(())
        })?;
        self.finish_capture(deadline, false, opts, &mut out)?;
        Ok(out)
    }
}
