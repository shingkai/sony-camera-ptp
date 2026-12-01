//! SDIO controls: buttons, notches (steps) and locks.

use core::time::Duration;

use super::SonyCamera;
use super::property::{ControlType, PropertyForm};
use super::values::FocusIndication;
use crate::codes::{OpCode, PropCode};
use crate::error::{Error, Result, UnsupportedReason};
use crate::ptp::DataType;
use crate::transport::{Command, DataPhase, PtpTransport, TransactionOptions};

/// A value sent with `SDIO_ControlDevice`, with an explicit width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlValue {
    /// 8-bit unsigned.
    U8(u8),
    /// 16-bit unsigned.
    U16(u16),
    /// 32-bit unsigned.
    U32(u32),
    /// 8-bit signed.
    I8(i8),
    /// 16-bit signed.
    I16(i16),
    /// 32-bit signed.
    I32(i32),
}

impl ControlValue {
    /// Little-endian bytes at the value's width.
    pub fn to_le_bytes(self) -> Vec<u8> {
        match self {
            Self::U8(v) => v.to_le_bytes().to_vec(),
            Self::U16(v) => v.to_le_bytes().to_vec(),
            Self::U32(v) => v.to_le_bytes().to_vec(),
            Self::I8(v) => v.to_le_bytes().to_vec(),
            Self::I16(v) => v.to_le_bytes().to_vec(),
            Self::I32(v) => v.to_le_bytes().to_vec(),
        }
    }
}

/// Button control values (16-bit): `1` up, `2` down.
const UP: ControlValue = ControlValue::U16(1);
const DOWN: ControlValue = ControlValue::U16(2);

/// A button's state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonState {
    /// Released.
    #[default]
    Up,
    /// Held down.
    Down,
}

/// Which shutter stages this crate is holding down.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShutterState {
    /// Half-press (S1).
    pub half: ButtonState,
    /// Full press (S2).
    pub full: ButtonState,
}

/// Codes that are read-only properties on v2 and stepped as notch controls
/// of the same code (signed 8-bit steps).
const V2_STEPPED: [PropCode; 5] = [
    PropCode::F_NUMBER,
    PropCode::EXPOSURE_BIAS_COMPENSATION,
    PropCode::FLASH_COMPENSATION,
    PropCode::SHUTTER_SPEED,
    PropCode::ISO_SENSITIVITY,
];

impl<T: PtpTransport> SonyCamera<T> {
    /// Send `SDIO_ControlDevice(code)` with `value`. Ungated escape hatch.
    /// The camera answers OK even when the control has no effect.
    pub fn control_device(&mut self, code: PropCode, value: ControlValue) -> Result<()> {
        let topts = self.opts.transaction.clone();
        self.control_device_with(code, value, &topts)
    }

    pub(super) fn control_device_with(
        &mut self,
        code: PropCode,
        value: ControlValue,
        topts: &TransactionOptions,
    ) -> Result<()> {
        self.control_device_bytes(code, &value.to_le_bytes(), topts)
    }

    fn control_device_bytes(
        &mut self,
        code: PropCode,
        data: &[u8],
        topts: &TransactionOptions,
    ) -> Result<()> {
        let params = self.code_params(code);
        self.transport
            .transaction(
                &Command::new(OpCode::SDIO_CONTROL_DEVICE).with_params(&params)?,
                DataPhase::Out(data),
                topts,
            )?
            .ok_or_error(OpCode::SDIO_CONTROL_DEVICE)?;
        Ok(())
    }

    fn require_control(&self, code: PropCode) -> Result<()> {
        if self.has_control(code) {
            Ok(())
        } else {
            Err(Error::Unsupported(UnsupportedReason::Control(code)))
        }
    }

    /// Press or release a button control the camera lists.
    pub fn button(&mut self, code: PropCode, state: ButtonState) -> Result<()> {
        self.require_control(code)?;
        self.control_device(code, if state == ButtonState::Down { DOWN } else { UP })?;
        if code == PropCode::S1_BUTTON {
            self.shutter.half = state;
        } else if code == PropCode::S2_BUTTON {
            self.shutter.full = state;
        }
        Ok(())
    }

    /// Which shutter stages this crate is holding.
    pub fn shutter_state(&self) -> ShutterState {
        self.shutter
    }

    /// Press or release the half-press stage (S1).
    pub fn shutter_half(&mut self, state: ButtonState) -> Result<()> {
        self.button(PropCode::S1_BUTTON, state)
    }

    /// Press or release the full-press stage (S2).
    pub fn shutter_full(&mut self, state: ButtonState) -> Result<()> {
        self.button(PropCode::S2_BUTTON, state)
    }

    /// Release whatever this crate holds: full press first, then half.
    /// Both are attempted; the first error is returned. A stage whose
    /// release fails stays marked as held, so `recover` or `close` tries
    /// again.
    pub fn release_shutter(&mut self) -> Result<()> {
        let topts = self.opts.transaction.clone();
        self.release_shutter_with(&topts)
    }

    pub(super) fn release_shutter_with(&mut self, topts: &TransactionOptions) -> Result<()> {
        let mut first = None;
        for code in [PropCode::S2_BUTTON, PropCode::S1_BUTTON] {
            let held = if code == PropCode::S2_BUTTON {
                &mut self.shutter.full
            } else {
                &mut self.shutter.half
            };
            if *held != ButtonState::Down {
                continue;
            }
            match self.control_device_with(code, UP, topts) {
                Ok(()) => {
                    if code == PropCode::S2_BUTTON {
                        self.shutter.full = ButtonState::Up;
                    } else {
                        self.shutter.half = ButtonState::Up;
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, %code, "releasing the shutter failed");
                    first.get_or_insert(e);
                }
            }
        }
        first.map_or(Ok(()), Err)
    }

    /// Hold S1 and S2 while `f` runs, then release them in the order the
    /// references require (S1 on, S2 on, S2 off, S1 off), also when `f`
    /// fails. On a panic, `close`/drop releases them.
    pub fn with_shutter_held<R>(&mut self, f: impl FnOnce(&mut Self) -> Result<R>) -> Result<R> {
        let r = (|| {
            self.shutter_half(ButtonState::Down)?;
            self.shutter_full(ButtonState::Down)?;
            f(self)
        })();
        match (r, self.release_shutter()) {
            (Ok(v), Ok(())) => Ok(v),
            (Err(e), _) | (Ok(_), Err(e)) => Err(e),
        }
    }

    /// Fire the shutter (S1, S2, release) without waiting for focus or a
    /// download. With AF-S set to focus priority, the camera won't shoot
    /// without focus, and releasing at once gives it no time to find it
    /// (a7 III); [`capture`](Self::capture) waits for focus. As with
    /// [`request_one_shot`](Self::request_one_shot), keep the session open
    /// until the shot starts.
    pub fn trigger(&mut self) -> Result<()> {
        self.with_shutter_held(|_| Ok(()))
    }

    /// Press and release the one-shot release control:
    /// `RequestOneShooting` on v2, `S1 & S2 Button` on v3. Single drive
    /// mode only. The camera focuses and shoots on its own after the
    /// release. Doesn't download.
    ///
    /// Keep the session open until the shot starts
    /// ([`wait_for_shot_start`](Self::wait_for_shot_start)): closing it
    /// while the camera is still focusing cancels the shot (RX100 IV, a7 III).
    pub fn request_one_shot(&mut self) -> Result<()> {
        let code = if self.has_control(PropCode::S1_AND_S2_BUTTON) {
            PropCode::S1_AND_S2_BUTTON
        } else {
            PropCode::REQUEST_ONE_SHOOTING
        };
        self.button(code, ButtonState::Down)?;
        self.button(code, ButtonState::Up)
    }

    /// Step a notch control by `steps` (negative steps go the other way).
    ///
    /// On v2 this is how F-number, exposure compensation, flash
    /// compensation, shutter speed and ISO are changed: their controls
    /// share the property's code and take a signed 8-bit step. Other notch
    /// controls (e.g. Near/Far) use the width their descriptor declares.
    pub fn step(&mut self, code: PropCode, steps: i16) -> Result<()> {
        let narrow = |e| Error::InvalidArgument(e);
        let value = match self.props.get(code) {
            Some(d) if d.control_type() == Some(ControlType::Notch) => match d.data_type {
                DataType::I8 => ControlValue::I8(step_i8(steps)?),
                DataType::I16 => ControlValue::I16(steps),
                DataType::I32 => ControlValue::I32(steps.into()),
                DataType::U8 => ControlValue::U8(
                    u8::try_from(steps)
                        .map_err(|_| narrow("step out of range for this control"))?,
                ),
                DataType::U16 => ControlValue::U16(
                    u16::try_from(steps)
                        .map_err(|_| narrow("step out of range for this control"))?,
                ),
                DataType::U32 => ControlValue::U32(
                    u32::try_from(steps)
                        .map_err(|_| narrow("step out of range for this control"))?,
                ),
                _ => {
                    return Err(narrow(
                        "this notch control's data type isn't supported; use control_device_value",
                    ));
                }
            },
            _ if V2_STEPPED.contains(&code) => {
                if self.protocol_version().is_v3() {
                    return Err(Error::Unsupported(UnsupportedReason::ProtocolVersion));
                }
                ControlValue::I8(step_i8(steps)?)
            }
            _ => return Err(Error::Unsupported(UnsupportedReason::Control(code))),
        };
        self.control_device(code, value)
    }

    /// Send `SDIO_ControlDevice(code)` with any value, encoded as PTP data
    /// (for controls taking strings or 64-bit values, e.g. v3 Create New
    /// Folder). Ungated escape hatch.
    pub fn control_device_value(
        &mut self,
        code: PropCode,
        value: &crate::ptp::PtpValue,
    ) -> Result<()> {
        let topts = self.opts.transaction.clone();
        self.control_device_bytes(code, &value.encode(), &topts)
    }

    /// Set an exposure value (F-number, exposure or flash compensation,
    /// shutter speed, ISO) to `target`: a direct write on v3, stepping on v2
    /// (see [`set_by_steps`](Self::set_by_steps)).
    pub fn set_exposure(&mut self, code: PropCode, target: i128) -> Result<()> {
        if !EXPOSURE_PROPERTIES.contains(&code) {
            return Err(Error::InvalidArgument("not an exposure property"));
        }
        if exposure_order(code, target).is_none() {
            return Err(Error::InvalidArgument(
                "the target value has no place in the step order (e.g. shutter speed \"--\")",
            ));
        }
        self.set_by_steps(
            code,
            target,
            |v| exposure_order(code, v).unwrap_or(0.0),
            128,
        )
    }

    /// Bring a property to `target`: on v3 a direct write; on v2 by
    /// stepping its notch control and re-reading.
    ///
    /// `position` maps a raw value to its approximate position in the
    /// camera's step order, in notches (e.g. three per stop for shutter
    /// speed in third stops). The first step is a single one, to learn which
    /// way a step goes; one with no effect is retried the other way (the
    /// camera may be at the end of its range). After that, each round sends
    /// the estimated remaining number of steps, spaced so the camera can
    /// take them, waits for the value to settle and corrects from where it
    /// landed. Batches aim a few notches short; the last notches, and every
    /// step after an overshoot, go one at a time.
    /// The estimate uses the property's enum list when it has both values,
    /// `position` otherwise.
    ///
    /// The camera takes 0.5-0.8 s to apply a step, drops steps that come
    /// too close together (how close depends on the body; the spacing
    /// adapts and is kept for later calls), and ignores a step's size (any
    /// positive value is one notch). Hence the rounds.
    ///
    /// Fails with [`Error::SetNotApplied`] if a round has no effect, the
    /// camera steps around the target (it comes back to a value it already
    /// passed, e.g. because a range limit set on the body excludes the
    /// target), the target sits at the same position as a different current
    /// value, or `max_steps` steps didn't get there.
    pub fn set_by_steps(
        &mut self,
        code: PropCode,
        target: i128,
        position: impl Fn(i128) -> f64,
        max_steps: u32,
    ) -> Result<()> {
        if self.protocol_version().is_v3() {
            return self.set_property_and_wait(code, target, Duration::from_secs(3));
        }
        self.refresh_properties()?;
        self.release_focus_lock()?;
        let not_applied = |cam: &Self| Error::SetNotApplied {
            prop: code,
            current: cam
                .props
                .get(code)
                .map_or_else(|| "missing".into(), |d| d.current.to_string()),
        };
        let goal = position(target);
        let mut sign: i16 = 1; // +1 step moves the position up, until shown otherwise
        let mut learned = false;
        let mut sent = 0u32;
        // Once a round crosses the target, the estimate can't be trusted
        // (enum lists can hold values the camera never steps to): finish
        // with single steps, which always converge.
        let mut single = false;
        let mut last_up: Option<bool> = None;
        // Values seen at the start of a round: seeing one again means the
        // camera skips the target (e.g. a range limit set on the body).
        let mut seen = std::collections::HashSet::new();
        let mut idle_rounds = 0;
        loop {
            let Some(now) = self.props.current(code) else {
                return Err(Error::PropertyUnavailable { prop: code });
            };
            if now == target {
                return Ok(());
            }
            let here = position(now);
            if here == goal || sent >= max_steps || !seen.insert(now) {
                return Err(not_applied(self));
            }
            let want_up = goal > here;
            if last_up.is_some_and(|u| u != want_up) {
                single = true;
            }
            last_up = Some(want_up);
            // Batches aim short of the target and the last notches go one
            // at a time: estimates run high (enum lists hold values the
            // camera never steps to), and stepping past either end of the
            // range wraps around (below ISO AUTO to the top of the list).
            let estimate = self.notch_distance(code, now, target, &position);
            let n = if learned && !single && estimate > SINGLE_STEP_BELOW {
                (estimate - BATCH_MARGIN)
                    .clamp(1, MAX_BATCH)
                    .min(max_steps - sent)
            } else {
                1
            };
            tracing::debug!(now, target, n, up = want_up, sign, learned, "stepping");
            for i in 0..n {
                if i > 0 {
                    std::thread::sleep(self.step_spacing);
                }
                self.step(code, if want_up { sign } else { -sign })?;
            }
            sent += n;
            // The camera may merge queued steps into one change, so what
            // counts is how far the value moved, not how often it changed.
            let moved = self.wait_settled(code, now, target, n, &position)?;
            if n > 1 {
                // Adapt the spacing to this camera: wider when steps were
                // dropped (unless the round stopped at the target), slowly
                // narrower when none were.
                let reached = self.props.current(code) == Some(target);
                // Only an exact match narrows it: an estimate that crosses
                // values the camera never steps to overcounts what landed.
                self.step_spacing = if moved < n && !reached {
                    self.step_spacing.mul_f32(1.5).min(MAX_STEP_SPACING)
                } else if moved == n {
                    self.step_spacing.mul_f32(0.9).max(MIN_STEP_SPACING)
                } else {
                    self.step_spacing
                };
                tracing::debug!(
                    sent = n,
                    moved,
                    spacing_ms = self.step_spacing.as_millis(),
                    "round done"
                );
            }
            if moved == 0 {
                if !learned {
                    // Ignored: maybe the camera is at the end of its range
                    // in the direction this step went. Try the other way.
                    learned = true;
                    sign = -sign;
                    seen.remove(&now);
                    continue;
                }
                // One round may be lost to dropped steps; two in a row means
                // the camera isn't taking them.
                idle_rounds += 1;
                if idle_rounds >= 2 {
                    return Err(not_applied(self));
                }
                seen.remove(&now);
                continue;
            }
            idle_rounds = 0;
            if !learned {
                learned = true;
                let after = self.props.current(code).unwrap_or(now);
                let mut moved_up = position(after) > here;
                // A step past an end of the range wraps around to the other
                // end, so it really moved the other way. (A big jump alone
                // isn't a wrap: from ISO AUTO the a7 III steps to the last
                // manual ISO used.)
                if self.wrapped(code, now, after, &position) {
                    moved_up = !moved_up;
                }
                if moved_up != want_up {
                    sign = -sign;
                    // The next step heads back through the start value.
                    seen.remove(&now);
                }
            }
        }
    }

    /// Estimated number of notches between `from` and `to`: their distance
    /// in the enum list sorted by position when the list has both,
    /// otherwise the difference in position.
    fn notch_distance(
        &self,
        code: PropCode,
        from: i128,
        to: i128,
        position: &impl Fn(i128) -> f64,
    ) -> u32 {
        if let Some(PropertyForm::Enum { readable, .. }) = self.props.get(code).map(|d| &d.form) {
            let mut values: Vec<i128> = readable.iter().filter_map(|v| v.as_i128()).collect();
            values.sort_by(|a, b| position(*a).total_cmp(&position(*b)));
            values.dedup();
            if let (Some(i), Some(j)) = (
                values.iter().position(|&v| v == from),
                values.iter().position(|&v| v == to),
            ) {
                return i.abs_diff(j) as u32;
            }
        }
        (position(to) - position(from)).abs().round() as u32
    }

    /// Whether a single step from `from` to `to` wrapped around: one is
    /// near one end of the enum list (sorted by position) and the other
    /// near the opposite end.
    fn wrapped(
        &self,
        code: PropCode,
        from: i128,
        to: i128,
        position: &impl Fn(i128) -> f64,
    ) -> bool {
        let Some(PropertyForm::Enum { readable, .. }) = self.props.get(code).map(|d| &d.form)
        else {
            return false;
        };
        let mut values: Vec<i128> = readable.iter().filter_map(|v| v.as_i128()).collect();
        values.sort_by(|a, b| position(*a).total_cmp(&position(*b)));
        values.dedup();
        let last = values.len().saturating_sub(1);
        let (Some(i), Some(j)) = (
            values.iter().position(|&v| v == from),
            values.iter().position(|&v| v == to),
        ) else {
            return false;
        };
        let near_bottom = |k: usize| k <= WRAP_EDGE;
        let near_top = |k: usize| last - k <= WRAP_EDGE;
        last > 2 * WRAP_EDGE + 1
            && ((near_bottom(i) && near_top(j)) || (near_top(i) && near_bottom(j)))
    }

    /// After `steps` steps away from `from`: wait for the value to change
    /// (up to 2 s), then until it has moved `steps` notches, reached
    /// `target`, or stopped changing (some steps were dropped). Returns how
    /// many notches it moved (0 if it never changed).
    fn wait_settled(
        &mut self,
        code: PropCode,
        from: i128,
        target: i128,
        steps: u32,
        position: &impl Fn(i128) -> f64,
    ) -> Result<u32> {
        let first = std::time::Instant::now() + Duration::from_secs(2);
        let mut last = from;
        let mut last_change: Option<std::time::Instant> = None;
        loop {
            let moved = if last == from {
                0
            } else {
                self.notch_distance(code, from, last, position).max(1)
            };
            if moved >= steps || (moved > 0 && last == target) {
                return Ok(moved);
            }
            let end = match last_change {
                Some(t) => t + SETTLE_QUIET,
                None => first,
            };
            if std::time::Instant::now() >= end {
                return Ok(moved);
            }
            self.wait_event_then_refresh(super::poll_wait(end))?;
            if let Some(now) = self.props.current(code) {
                if now != last {
                    last = now;
                    last_change = Some(std::time::Instant::now());
                }
            }
        }
    }
}

/// The properties [`SonyCamera::set_exposure`] handles.
const EXPOSURE_PROPERTIES: [PropCode; 5] = V2_STEPPED;

/// Spacing between steps of one round: starts at the default and adapts
/// per camera between the bounds (the a7 III takes steps 200 ms apart; the
/// RX100 IV drops about half of them at that spacing).
pub(super) const DEFAULT_STEP_SPACING: Duration = Duration::from_millis(200);
const MIN_STEP_SPACING: Duration = Duration::from_millis(150);
const MAX_STEP_SPACING: Duration = Duration::from_millis(600);
/// Most steps sent in one round.
const MAX_BATCH: u32 = 12;
/// Within this many estimated notches of the target, step one at a time.
const SINGLE_STEP_BELOW: u32 = 6;
/// How far short of the estimate a batch aims.
const BATCH_MARGIN: u32 = 4;
/// How near (in list entries) an end of the range a value must be to count
/// as being at that end, when telling a wrap-around from a normal step.
const WRAP_EDGE: usize = 3;
/// A value unchanged this long after the last change has settled (the
/// camera applies queued steps 0.5-0.8 s apart).
const SETTLE_QUIET: Duration = Duration::from_millis(900);

/// The approximate position of an exposure value in the camera's step
/// order, in notches (third stops), for [`SonyCamera::set_exposure`]:
/// f-number, exposure time and ISO on a log scale, compensation in EV/3.
/// Bulb sits one notch past 30"; ISO AUTO below every ISO value; the Multi
/// Frame NR bands above the normal one.
pub fn exposure_order(code: PropCode, raw: i128) -> Option<f64> {
    use super::values::{Iso, ShutterSpeed};
    Some(match code {
        PropCode::F_NUMBER => match super::values::FNumber::from_raw(u16::try_from(raw).ok()?) {
            super::values::FNumber::Value(v) if v > 0 => 6.0 * (f64::from(v) / 100.0).log2(),
            _ => return None,
        },
        PropCode::EXPOSURE_BIAS_COMPENSATION | PropCode::FLASH_COMPENSATION => {
            raw as f64 * 3.0 / 1000.0
        }
        PropCode::SHUTTER_SPEED => match ShutterSpeed::from_raw(raw as u32) {
            ShutterSpeed::Bulb => 3.0 * 30f64.log2() + 1.0,
            s => 3.0 * s.duration().filter(|d| !d.is_zero())?.as_secs_f64().log2(),
        },
        PropCode::ISO_SENSITIVITY => {
            let iso = Iso::from_raw(raw as u32);
            f64::from(iso.mode) * 1000.0
                + iso.value.map_or(0.0, |v| 3.0 * f64::from(v.max(1)).log2())
        }
        _ => return None,
    })
}

impl<T: PtpTransport> SonyCamera<T> {
    /// After a shot, the camera keeps focus (and exposure) locked until the
    /// next half-press without a shot, and ignores exposure steps meanwhile
    /// (seen on the RX100 IV and a7 III; not in the references). If Focus
    /// Indication shows a lock and this crate isn't holding the shutter,
    /// press and release S1 to clear it.
    pub fn release_focus_lock(&mut self) -> Result<()> {
        let locked = self
            .focus_indication()
            .is_some_and(|f| !matches!(f, FocusIndication::Unlocked | FocusIndication::Other(_)));
        if !locked
            || self.shutter != ShutterState::default()
            || !self.has_control(PropCode::S1_BUTTON)
        {
            return Ok(());
        }
        tracing::debug!("focus is locked from an earlier shot; half-pressing to release it");
        self.shutter_half(ButtonState::Down)?;
        self.shutter_half(ButtonState::Up)?;
        let end = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < end {
            self.wait_event_then_refresh(super::poll_wait(end))?;
            if self.focus_indication() == Some(FocusIndication::Unlocked) {
                break;
            }
        }
        Ok(())
    }
}

fn step_i8(steps: i16) -> Result<i8> {
    i8::try_from(steps).map_err(|_| Error::InvalidArgument("step out of range for this control"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_exposure_property_has_positions() {
        let sample = [
            (PropCode::F_NUMBER, 280),
            (PropCode::EXPOSURE_BIAS_COMPENSATION, 0),
            (PropCode::FLASH_COMPENSATION, 0),
            (PropCode::SHUTTER_SPEED, 0x0001_003C),
            (PropCode::ISO_SENSITIVITY, 400),
        ];
        assert_eq!(sample.len(), EXPOSURE_PROPERTIES.len());
        for (code, v) in sample {
            assert!(EXPOSURE_PROPERTIES.contains(&code));
            assert!(exposure_order(code, v).is_some(), "{code}");
        }
    }

    #[test]
    fn exposure_positions_are_in_third_stop_notches() {
        let pos = |c, v| exposure_order(c, v).unwrap();
        let notch = |c, a, b| (pos(c, b) - pos(c, a)).round() as i32;
        // Shutter: 1/1000 -> 1/800 is one notch slower; BULB is one past 30".
        assert_eq!(notch(PropCode::SHUTTER_SPEED, 0x0001_03E8, 0x0001_0320), 1);
        assert_eq!(notch(PropCode::SHUTTER_SPEED, 0x012C_000A, 0), 1);
        assert_eq!(notch(PropCode::SHUTTER_SPEED, 0x0001_0008, 0x000A_000A), 9);
        // F-number: f/2.8 -> f/4 is three notches.
        assert_eq!(notch(PropCode::F_NUMBER, 280, 400), 3);
        // Compensation: 0 -> +1.0 EV is three notches.
        assert_eq!(notch(PropCode::EXPOSURE_BIAS_COMPENSATION, 0, 1000), 3);
        // ISO: 100 -> 200 is three notches; AUTO is below every value; the
        // Multi Frame NR band is above the normal one.
        assert_eq!(notch(PropCode::ISO_SENSITIVITY, 100, 200), 3);
        assert!(pos(PropCode::ISO_SENSITIVITY, 0x00FF_FFFF) < pos(PropCode::ISO_SENSITIVITY, 25));
        assert!(
            pos(PropCode::ISO_SENSITIVITY, 0x0100_0064) > pos(PropCode::ISO_SENSITIVITY, 819_200)
        );
        assert_eq!(exposure_order(PropCode::SHUTTER_SPEED, 0xFFFF_FFFF), None);
        for special in [0, 0xFFFD, 0xFFFE, 0xFFFF, -1, 0x1_0000] {
            assert_eq!(
                exposure_order(PropCode::F_NUMBER, special),
                None,
                "{special}"
            );
        }
    }

    #[test]
    fn control_values_are_little_endian() {
        assert_eq!(DOWN.to_le_bytes(), vec![2, 0]);
        assert_eq!(ControlValue::I8(-1).to_le_bytes(), vec![0xFF]);
        assert_eq!(
            ControlValue::I32(-2).to_le_bytes(),
            vec![0xFE, 0xFF, 0xFF, 0xFF]
        );
    }
}
