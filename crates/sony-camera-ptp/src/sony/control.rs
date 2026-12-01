//! SDIO controls: buttons, notches (steps) and locks.

use core::time::Duration;

use super::SonyCamera;
use super::property::ControlType;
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
        if exposure_order(code, 0x0001_0001).is_none() {
            return Err(Error::InvalidArgument("not an exposure property"));
        }
        if exposure_order(code, target).is_none() {
            return Err(Error::InvalidArgument(
                "the target value has no place in the step order (e.g. shutter speed \"--\")",
            ));
        }
        self.set_by_steps(code, target, |v| exposure_order(code, v).unwrap_or(0.0), 64)
    }

    /// Bring a property to `target`: on v3 a direct write; on v2 by
    /// stepping its control one notch at a time and re-reading, which
    /// takes a fraction of a second per step. `order` maps a raw value to
    /// a number that grows in the camera's step order (e.g. the exposure
    /// time for shutter speed); the direction of a step is learned from
    /// the first one. A first step with no effect is retried the other way
    /// (the camera may be at the end of its range). Fails with
    /// [`Error::SetNotApplied`] if the target is skipped over, a step has
    /// no effect, or the target sits at the same place in the order as a
    /// different current value.
    pub fn set_by_steps(
        &mut self,
        code: PropCode,
        target: i128,
        order: impl Fn(i128) -> f64,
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
        let goal = order(target);
        let mut sign: i16 = 1; // +1 step moves the order up, until shown otherwise
        let mut learned = false;
        for _ in 0..max_steps {
            let Some(now) = self.props.current(code) else {
                return Err(Error::PropertyUnavailable { prop: code });
            };
            if now == target {
                return Ok(());
            }
            let here = order(now);
            if here == goal {
                // Same place in the order but a different value: stepping
                // can't tell which way to go.
                return Err(not_applied(self));
            }
            let want_up = goal > here;
            self.step(code, if want_up { sign } else { -sign })?;
            match self.wait_for_value(code, Duration::from_secs(2), |v| v != Some(now)) {
                Ok(()) => {}
                Err(Error::SetNotApplied { .. }) if !learned => {
                    // Ignored: maybe the camera is at the end of its range
                    // in the direction this step went. Try the other way.
                    learned = true;
                    sign = -sign;
                    continue;
                }
                Err(e) => return Err(e),
            }
            let after = order(self.props.current(code).unwrap_or(now));
            let moved_up = after > here;
            if !learned {
                learned = true;
                if moved_up != want_up {
                    sign = -sign;
                    continue;
                }
            }
            if (want_up && after > goal) || (!want_up && after < goal) {
                return Err(not_applied(self));
            }
        }
        if self.props.current(code) == Some(target) {
            Ok(())
        } else {
            Err(not_applied(self))
        }
    }
}

/// The position of an exposure value in the camera's step order, for
/// [`SonyCamera::set_exposure`]: f-number, exposure time, ISO (AUTO first)
/// and compensation all grow with the order.
pub fn exposure_order(code: PropCode, raw: i128) -> Option<f64> {
    use super::values::{Iso, ShutterSpeed};
    Some(match code {
        PropCode::F_NUMBER => raw as f64,
        PropCode::EXPOSURE_BIAS_COMPENSATION | PropCode::FLASH_COMPENSATION => raw as f64,
        PropCode::SHUTTER_SPEED => match ShutterSpeed::from_raw(raw as u32) {
            ShutterSpeed::Bulb => f64::MAX,
            s => s.duration()?.as_secs_f64(),
        },
        PropCode::ISO_SENSITIVITY => {
            let iso = Iso::from_raw(raw as u32);
            f64::from(iso.mode) * 1e9 + iso.value.map_or(-1.0, f64::from)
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
    fn control_values_are_little_endian() {
        assert_eq!(DOWN.to_le_bytes(), vec![2, 0]);
        assert_eq!(ControlValue::I8(-1).to_le_bytes(), vec![0xFF]);
        assert_eq!(
            ControlValue::I32(-2).to_le_bytes(),
            vec![0xFE, 0xFF, 0xFF, 0xFF]
        );
    }
}
