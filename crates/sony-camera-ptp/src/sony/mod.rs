//! The Sony camera session: connect, properties, writes, events.
//!
//! Follows Sony's Camera Control PTP 2 and PTP 3 references; where our test
//! bodies differ, the difference is noted and kept as data in [`Quirks`].

mod capture;
mod control;
mod ext_info;
mod liveview;
mod model;
pub mod names;
pub(crate) mod property;
pub mod values;

use core::time::Duration;
use std::time::Instant;

pub use capture::{CaptureOptions, CapturedObject};
pub use control::{ButtonState, ControlValue, ShutterState, exposure_order};
pub use ext_info::ExtDeviceInfo;
pub use liveview::LiveViewFrame;
pub use model::{
    CameraModel, ProtocolRequest, ProtocolVersion, Quirks, SONY_VENDOR_EXTENSION_ID, SupportTier,
};
pub use property::{
    ControlType, Enabled, MAX_ENUM_VALUES, MAX_PROPERTIES, ParseFailure, PropertyDesc,
    PropertyForm, PropertySnapshot,
};

use crate::codes::{OpCode, PropCode, ResponseCode};
use crate::error::{Error, Result};
use crate::ptp::{DeviceInfo, PtpValue};
use crate::transport::{
    Command, DataPhase, Event, PtpTransport, RecoveryOutcome, Response, TransactionOptions,
};

/// Options for [`SonyCamera::connect`].
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct ConnectOptions {
    /// Options used for every transaction.
    pub transaction: TransactionOptions,
    /// Which protocol version to ask for.
    pub protocol: ProtocolRequest,
    /// Attempts at `SDIO_GetExtDeviceInfo` while the reply is empty.
    pub ext_info_attempts: u32,
    /// Delay between those attempts.
    pub ext_info_retry_delay: Duration,
    /// v3: after connecting, set Position Key Setting (`0xD25A`) to "PC
    /// Remote setting priority", as Sony's examples do, and re-read the
    /// properties. Otherwise, on bodies with physical dials, host writes to
    /// the mode, drive and focus properties are ignored. The camera resets
    /// it when the session closes.
    pub host_priority: bool,
}

impl Default for ConnectOptions {
    fn default() -> Self {
        Self {
            transaction: TransactionOptions::default(),
            protocol: ProtocolRequest::default(),
            ext_info_attempts: 20,
            ext_info_retry_delay: Duration::from_millis(50),
            host_priority: true,
        }
    }
}

impl ConnectOptions {
    /// Set the transaction options.
    pub fn with_transaction(mut self, t: TransactionOptions) -> Self {
        self.transaction = t;
        self
    }
    /// Set the protocol request.
    pub fn with_protocol(mut self, p: ProtocolRequest) -> Self {
        self.protocol = p;
        self
    }
    /// Enable or disable the v3 host-priority write.
    pub fn with_host_priority(mut self, v: bool) -> Self {
        self.host_priority = v;
        self
    }
}

/// A connected Sony camera.
pub struct SonyCamera<T: PtpTransport> {
    transport: T,
    opts: ConnectOptions,
    device_info: DeviceInfo,
    ext: ExtDeviceInfo,
    model: CameraModel,
    quirks: Quirks,
    props: PropertySnapshot,
    connected_at: Instant,
    open: bool,
    shutter: ShutterState,
    live_view_info_read: bool,
    last_live_view: Option<Instant>,
    vendor_code_version: Option<u32>,
    extended_codes: bool,
    step_spacing: Duration,
}

/// Read `DeviceInfo` without opening a session (e.g. to tell PC Remote
/// mode from MTP mode before connecting).
pub fn read_device_info<T: PtpTransport + ?Sized>(
    t: &mut T,
    topts: &TransactionOptions,
) -> Result<DeviceInfo> {
    let mut buf = Vec::new();
    t.transaction(
        &Command::new(OpCode::GET_DEVICE_INFO),
        DataPhase::In(&mut buf),
        &topts.clone().with_max_in_bytes(Some(1 << 20)),
    )?
    .ok_or_error(OpCode::GET_DEVICE_INFO)?;
    DeviceInfo::parse(&buf)
}

impl<T: PtpTransport> SonyCamera<T> {
    /// Connect: check the camera is in PC Remote mode, open a session, run
    /// the SDIO handshake, negotiate the protocol version and read the
    /// properties.
    pub fn connect(mut transport: T, opts: ConnectOptions) -> Result<Self> {
        let topts = opts.transaction.clone();
        // A client killed during a data phase leaves the rest queued on the
        // camera's side: the first read can be stale image data. Recover
        // the pipe and retry once.
        let info = match read_device_info(&mut transport, &topts) {
            Err(e) if e.needs_recovery() => {
                tracing::warn!(error = %e, "first transaction failed; recovering the pipe");
                transport.recover()?;
                read_device_info(&mut transport, &topts)?
            }
            r => r?,
        };
        if info.vendor_extension_id != SONY_VENDOR_EXTENSION_ID {
            return Err(Error::WrongUsbMode {
                found_vendor_ext: Some(info.vendor_extension_id),
                hint: "set the camera's USB Connection setting to PC Remote and reconnect",
            });
        }
        tracing::info!(model = %info.model, version = %info.device_version, "found Sony camera");
        let model = CameraModel::from_model_string(&info.model);
        let mut cam = Self {
            transport,
            opts,
            quirks: model.quirks(),
            model,
            device_info: info,
            ext: ExtDeviceInfo {
                version: ProtocolVersion::Unknown(0),
                properties: Vec::new(),
                controls: Vec::new(),
            },
            props: PropertySnapshot::empty(),
            connected_at: Instant::now(),
            open: false,
            shutter: ShutterState::default(),
            live_view_info_read: false,
            last_live_view: None,
            vendor_code_version: None,
            extended_codes: false,
            step_spacing: control::DEFAULT_STEP_SPACING,
        };
        cam.handshake()?;
        Ok(cam)
    }

    fn handshake(&mut self) -> Result<()> {
        let topts = self.opts.transaction.clone();

        // A session left open by a crashed client answers SessionAlreadyOpen.
        let r = self.transport.open_session(1, &topts)?;
        if r.code() == ResponseCode::SESSION_ALREADY_OPEN {
            tracing::warn!("a session is already open; closing and reopening");
            let _ = self.transport.close_session(&topts);
            self.transport
                .open_session(1, &topts)?
                .ok_or_error(OpCode::OPEN_SESSION)?;
        } else {
            r.ok_or_error(OpCode::OPEN_SESSION)?;
        }
        self.open = true;
        self.live_view_info_read = false;

        self.sdio_connect(1)?;
        self.sdio_connect(2)?;

        // The camera answers with the version it will speak. An empty reply
        // means it isn't ready yet: retry.
        let requested = self.opts.protocol.initiator_version();
        self.extended_codes = false;
        let (mut ext, vendor) = self.get_ext_device_info(requested, false)?;
        // v3: codes 0xE000-0xEFFF / 0xF000-0xFFFF exist only when the
        // camera's vendor code version is 3.10 or later, and only if the
        // host asks for them with the device-property-option flag, on
        // this and every later SDIO operation. The v3 reply carries the
        // vendor code version in response parameter 1, so the handshake
        // needs no extra operation; asking again with the flag is a repeat
        // of the same step.
        self.vendor_code_version = None;
        if ext.version.is_v3() {
            self.vendor_code_version = vendor;
            if vendor.is_some_and(|v| v >= EXTENDED_CODES_VERSION) {
                ext = self.get_ext_device_info(requested, true)?.0;
                self.extended_codes = true;
            }
            tracing::info!(vendor_code_version = ?vendor, extended = self.extended_codes, "v3 vendor code version");
        }
        if let ProtocolVersion::Unknown(v) = ext.version {
            tracing::warn!(
                version = v,
                "unknown protocol version; using the nearest known"
            );
        }
        tracing::info!(version = ?ext.version, properties = ext.properties.len(), controls = ext.controls.len(), "SDIO extended device info");
        self.ext = ext;

        self.sdio_connect(3)?;
        self.device_info = read_device_info(&mut self.transport, &topts)?;
        self.refresh_properties()?;
        if self.opts.host_priority
            && self.ext.version.is_v3()
            && self.props.get(PropCode::POSITION_KEY_SETTING).is_some()
        {
            let r = self.set_property_raw(PropCode::POSITION_KEY_SETTING, 1)?;
            if r.is_ok() {
                // Dial-governed properties change with it: re-read so the
                // snapshot doesn't show the camera-priority state.
                self.wait_for_value(
                    PropCode::POSITION_KEY_SETTING,
                    Duration::from_secs(1),
                    |v| v == Some(1),
                )
                .or_else(|e| match e {
                    Error::SetNotApplied { .. } => {
                        tracing::warn!("PC Remote priority didn't show in the properties");
                        Ok(())
                    }
                    e => Err(e),
                })?;
            } else {
                tracing::warn!(code = %r.code(), "setting PC Remote priority was refused");
            }
        }
        self.connected_at = Instant::now();
        Ok(())
    }

    /// `SDIO_GetExtDeviceInfo`, retried while the reply is empty (the
    /// camera isn't ready yet). Also returns response parameter 1, the
    /// vendor code version on v3.
    fn get_ext_device_info(
        &mut self,
        requested: u16,
        extended: bool,
    ) -> Result<(ExtDeviceInfo, Option<u32>)> {
        let topts = self.opts.transaction.clone();
        let mut params = vec![u32::from(requested)];
        if extended {
            params.push(1);
        }
        for attempt in 0..self.opts.ext_info_attempts.max(1) {
            let mut buf = Vec::new();
            let r = self
                .transport
                .transaction(
                    &Command::new(OpCode::SDIO_GET_EXT_DEVICE_INFO).with_params(&params)?,
                    DataPhase::In(&mut buf),
                    &topts,
                )?
                .ok_or_error(OpCode::SDIO_GET_EXT_DEVICE_INFO)?;
            if !buf.is_empty() {
                return Ok((ExtDeviceInfo::parse(&buf)?, r.params().first().copied()));
            }
            tracing::debug!(attempt, "empty SDIO_GetExtDeviceInfo reply; retrying");
            std::thread::sleep(self.opts.ext_info_retry_delay);
        }
        Err(Error::NotReady {
            hint: "the camera never returned its extended device info; reconnect",
        })
    }

    /// Parameters for an SDIO operation on `code`: the code, plus the
    /// extended-code flag when it was negotiated.
    pub(crate) fn code_params(&self, code: PropCode) -> Vec<u32> {
        if self.extended_codes {
            vec![u32::from(code.0), 1]
        } else {
            vec![u32::from(code.0)]
        }
    }

    fn sdio_connect(&mut self, phase: u32) -> Result<()> {
        let mut sink = std::io::sink();
        let topts = self.opts.transaction.clone();
        self.transport
            .transaction(
                &Command::new(OpCode::SDIO_CONNECT).with_params(&[phase, 0, 0])?,
                DataPhase::In(&mut sink),
                &topts,
            )?
            .ok_or_error(OpCode::SDIO_CONNECT)?;
        Ok(())
    }

    /// Fetch a fresh property snapshot.
    pub fn refresh_properties(&mut self) -> Result<&PropertySnapshot> {
        let mut buf = Vec::new();
        let topts = self
            .opts
            .transaction
            .clone()
            .with_max_in_bytes(Some(4 << 20));
        let cmd = if self.extended_codes {
            // Param 1: all data (not just differences); param 2: extended codes.
            Command::new(OpCode::SDIO_GET_ALL_EXT_DEVICE_PROP_INFO).with_params(&[0, 1])?
        } else {
            Command::new(OpCode::SDIO_GET_ALL_EXT_DEVICE_PROP_INFO)
        };
        self.transport
            .transaction(&cmd, DataPhase::In(&mut buf), &topts)?
            .ok_or_error(OpCode::SDIO_GET_ALL_EXT_DEVICE_PROP_INFO)?;
        self.props = PropertySnapshot::parse(&buf, self.ext.version);
        Ok(&self.props)
    }

    /// Write a property value (`SDIO_SetExtDevicePropValue`), encoded at
    /// the property's data type. The value must be allowed by the
    /// property's form. The camera answers OK even when it ignores the
    /// value, so use [`set_property_and_wait`](Self::set_property_and_wait)
    /// to know it took.
    ///
    /// On v2, F-number, exposure compensation, flash compensation, shutter
    /// speed and ISO are read-only: step them with [`step`](Self::step).
    pub fn set_property(&mut self, code: PropCode, value: i128) -> Result<()> {
        let desc = self.props.require(code)?;
        let v = desc
            .data_type
            .value_from_i128(value)
            .ok_or(Error::InvalidArgument(
                "value doesn't fit the property's data type",
            ))?;
        if !desc.form.allows(&v) {
            return Err(Error::InvalidArgument(
                "value isn't in the property's allowed values",
            ));
        }
        self.set_property_raw(code, value)?
            .ok_or_error(OpCode::SDIO_SET_EXT_DEVICE_PROP_VALUE)?;
        Ok(())
    }

    /// Write a property value with no checks; returns the camera's
    /// response as is.
    pub fn set_property_raw(&mut self, code: PropCode, value: i128) -> Result<Response> {
        let desc = self.props.require(code)?;
        let bytes = desc
            .data_type
            .encode_scalar(value)
            .ok_or(Error::InvalidArgument(
                "value doesn't fit the property's data type",
            ))?;
        self.send_property_bytes(code, &bytes)
    }

    /// Write any property value, including strings (v3 has string
    /// properties such as Date/Time Setting, Image ID, photographer and
    /// copyright). The value's type must match the property's data type
    /// and be allowed by its form.
    pub fn set_property_value(&mut self, code: PropCode, value: &PtpValue) -> Result<()> {
        let desc = self.props.require(code)?;
        if !value_matches(desc.data_type, value) {
            return Err(Error::InvalidArgument(
                "value doesn't match the property's data type",
            ));
        }
        if !desc.form.allows(value) {
            return Err(Error::InvalidArgument(
                "value isn't in the property's allowed values",
            ));
        }
        self.send_property_bytes(code, &value.encode())?
            .ok_or_error(OpCode::SDIO_SET_EXT_DEVICE_PROP_VALUE)?;
        Ok(())
    }

    fn send_property_bytes(&mut self, code: PropCode, bytes: &[u8]) -> Result<Response> {
        let topts = self.opts.transaction.clone();
        let params = self.code_params(code);
        self.transport.transaction(
            &Command::new(OpCode::SDIO_SET_EXT_DEVICE_PROP_VALUE).with_params(&params)?,
            DataPhase::Out(bytes),
            &topts,
        )
    }

    /// [`set_property`](Self::set_property), then re-read until the value
    /// shows, or fail with [`Error::SetNotApplied`] after `timeout`.
    pub fn set_property_and_wait(
        &mut self,
        code: PropCode,
        value: i128,
        timeout: Duration,
    ) -> Result<()> {
        self.set_property(code, value)?;
        self.wait_for_value(code, timeout, |v| v == Some(value))
    }

    /// Re-read properties (waking early on events) until `done` holds for
    /// the current value of `code`, or fail with `SetNotApplied`.
    fn wait_for_value(
        &mut self,
        code: PropCode,
        timeout: Duration,
        mut done: impl FnMut(Option<i128>) -> bool,
    ) -> Result<()> {
        let end = Instant::now() + timeout;
        loop {
            self.wait_event_then_refresh(poll_wait(end))?;
            let now = self.props.current(code);
            if done(now) {
                return Ok(());
            }
            if Instant::now() >= end {
                return Err(Error::SetNotApplied {
                    prop: code,
                    current: self
                        .props
                        .get(code)
                        .map_or_else(|| "missing".into(), |d| d.current.to_string()),
                });
            }
        }
    }

    /// Wait up to `max` for an event (draining all that are queued), then
    /// re-read properties. Events only wake the loop early: older bodies
    /// don't send every event, so the re-read always happens.
    pub(crate) fn wait_event_then_refresh(&mut self, max: Duration) -> Result<()> {
        self.drain_events(max)?;
        self.refresh_properties()?;
        Ok(())
    }

    /// Wait up to `max` for an event, then discard every queued event.
    pub(crate) fn drain_events(&mut self, max: Duration) -> Result<()> {
        if self.transport.next_event(max)?.is_some() {
            while self.transport.next_event(Duration::ZERO)?.is_some() {}
        }
        Ok(())
    }

    /// The `DeviceInfo` read after the handshake.
    pub fn device_info(&self) -> &DeviceInfo {
        &self.device_info
    }

    /// The extended device info from the handshake.
    pub fn ext_device_info(&self) -> &ExtDeviceInfo {
        &self.ext
    }

    /// The v3 vendor code version (×100, e.g. `0x136` = 3.10), when the
    /// camera reports one.
    pub fn vendor_code_version(&self) -> Option<u32> {
        self.vendor_code_version
    }

    /// Whether the v3 extended codes (`0xE000`-`0xFFFF`) are enabled.
    pub fn extended_codes(&self) -> bool {
        self.extended_codes
    }

    /// The negotiated protocol version.
    pub fn protocol_version(&self) -> ProtocolVersion {
        self.ext.version
    }

    /// The camera model.
    pub fn model(&self) -> &CameraModel {
        &self.model
    }

    /// The quirks in effect.
    pub fn quirks(&self) -> &Quirks {
        &self.quirks
    }

    /// How much testing backs support for this camera.
    pub fn support_tier(&self) -> SupportTier {
        SupportTier::for_model(&self.model)
    }

    /// The latest property snapshot.
    pub fn properties(&self) -> &PropertySnapshot {
        &self.props
    }

    /// Whether the camera lists `code` as a control.
    pub fn has_control(&self, code: PropCode) -> bool {
        self.ext.controls.contains(&code)
    }

    /// When the handshake finished.
    pub fn connected_at(&self) -> Instant {
        self.connected_at
    }

    /// Next event from the camera.
    pub fn next_event(&mut self, timeout: Duration) -> Result<Option<Event>> {
        self.transport.next_event(timeout)
    }

    /// Run a raw transaction (escape hatch).
    pub fn raw_transaction(&mut self, cmd: &Command, data: DataPhase<'_>) -> Result<Response> {
        let topts = self.opts.transaction.clone();
        self.transport.transaction(cmd, data, &topts)
    }

    /// Recover after a failed transaction: transport-level recovery, then a
    /// full handshake if the device was reset or the session didn't
    /// survive (a class DeviceReset leaves the pipe usable but ends the
    /// session).
    pub fn recover(&mut self) -> Result<RecoveryOutcome> {
        let mut outcome = self.transport.recover()?;
        if outcome == RecoveryOutcome::PipeRestored && self.open {
            if let Err(e) = self.refresh_properties() {
                tracing::warn!(error = %e, "the session didn't survive recovery; reconnecting");
                // Only a desynced pipe needs another transport recovery;
                // after a protocol answer (e.g. SessionNotOpen) the pipe is
                // fine and only the session needs redoing.
                if e.needs_recovery() {
                    self.transport.recover()?;
                }
                outcome = RecoveryOutcome::DeviceReset;
            }
        }
        if outcome == RecoveryOutcome::DeviceReset {
            self.open = false;
            // A reset drops held buttons; nothing to send.
            self.shutter = ShutterState::default();
            self.handshake()?;
        } else if let Err(e) = self.release_shutter() {
            tracing::warn!(error = %e, "releasing the shutter after recovery failed");
        }
        Ok(outcome)
    }

    /// Close the session. Also done (best effort) on drop.
    pub fn close(&mut self) -> Result<()> {
        if !self.open {
            return Ok(());
        }
        // Short timeouts: close also runs on drop, which mustn't hang.
        let release = self
            .opts
            .transaction
            .clone()
            .with_transfer_timeout(Duration::from_millis(500));
        if let Err(e) = self.release_shutter_with(&release) {
            tracing::warn!(error = %e, "releasing the shutter before closing failed");
        }
        self.open = false;
        let topts = self
            .opts
            .transaction
            .clone()
            .with_transfer_timeout(Duration::from_secs(2));
        self.transport
            .close_session(&topts)?
            .ok_or_error(OpCode::CLOSE_SESSION)?;
        Ok(())
    }

    /// The underlying transport.
    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }
}

impl<T: PtpTransport> Drop for SonyCamera<T> {
    fn drop(&mut self) {
        if let Err(e) = self.close() {
            tracing::debug!(error = %e, "closing the session on drop failed");
        }
    }
}

/// Vendor code version from which v3 cameras offer the extended codes (3.10).
const EXTENDED_CODES_VERSION: u32 = 0x0136;

/// How long to wait for an event before the next poll: 100 ms, or less if
/// `end` is sooner.
pub(crate) fn poll_wait(end: Instant) -> Duration {
    end.saturating_duration_since(Instant::now())
        .min(Duration::from_millis(100))
}

/// Whether `v` is a value of data type `t` (variant for variant; arrays
/// element by element).
fn value_matches(t: crate::ptp::DataType, v: &PtpValue) -> bool {
    use crate::ptp::{DataType as D, ScalarType as S};
    let scalar = |s: S, v: &PtpValue| {
        matches!(
            (s, v),
            (S::I8, PtpValue::I8(_))
                | (S::U8, PtpValue::U8(_))
                | (S::I16, PtpValue::I16(_))
                | (S::U16, PtpValue::U16(_))
                | (S::I32, PtpValue::I32(_))
                | (S::U32, PtpValue::U32(_))
                | (S::I64, PtpValue::I64(_))
                | (S::U64, PtpValue::U64(_))
                | (S::I128, PtpValue::I128(_))
                | (S::U128, PtpValue::U128(_))
        )
    };
    match (t, v) {
        (D::Str, PtpValue::Str(_)) => true,
        (D::Array(s), PtpValue::Array(items)) => items.iter().all(|x| scalar(s, x)),
        (D::I8, _) => scalar(S::I8, v),
        (D::U8, _) => scalar(S::U8, v),
        (D::I16, _) => scalar(S::I16, v),
        (D::U16, _) => scalar(S::U16, v),
        (D::I32, _) => scalar(S::I32, v),
        (D::U32, _) => scalar(S::U32, v),
        (D::I64, _) => scalar(S::I64, v),
        (D::U64, _) => scalar(S::U64, v),
        (D::I128, _) => scalar(S::I128, v),
        (D::U128, _) => scalar(S::U128, v),
        _ => false,
    }
}

/// `PtpValue` helpers used for writes.
trait ValueFromI128 {
    fn value_from_i128(self, v: i128) -> Option<PtpValue>;
}

impl ValueFromI128 for crate::ptp::DataType {
    fn value_from_i128(self, v: i128) -> Option<PtpValue> {
        use crate::ptp::DataType as D;
        Some(match self {
            D::I8 => PtpValue::I8(v.try_into().ok()?),
            D::U8 => PtpValue::U8(v.try_into().ok()?),
            D::I16 => PtpValue::I16(v.try_into().ok()?),
            D::U16 => PtpValue::U16(v.try_into().ok()?),
            D::I32 => PtpValue::I32(v.try_into().ok()?),
            D::U32 => PtpValue::U32(v.try_into().ok()?),
            D::I64 => PtpValue::I64(v.try_into().ok()?),
            D::U64 => PtpValue::U64(v.try_into().ok()?),
            D::I128 => PtpValue::I128(v),
            D::U128 => PtpValue::U128(v.try_into().ok()?),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ptp::{DataType, ScalarType};

    #[test]
    fn value_types_match_variant_for_variant() {
        assert!(value_matches(DataType::U16, &PtpValue::U16(2)));
        assert!(!value_matches(DataType::U16, &PtpValue::U32(2)));
        assert!(value_matches(DataType::U128, &PtpValue::U128(u128::MAX)));
        assert!(value_matches(DataType::Str, &PtpValue::Str("Ann".into())));
        assert!(value_matches(
            DataType::Array(ScalarType::U16),
            &PtpValue::Array(vec![PtpValue::U16(1), PtpValue::U16(2)])
        ));
        assert!(!value_matches(
            DataType::Array(ScalarType::U16),
            &PtpValue::Array(vec![PtpValue::U8(1)])
        ));
    }
}
