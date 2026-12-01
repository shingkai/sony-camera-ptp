//! Protocol versions, camera models, support tiers and per-model quirks.

use core::time::Duration;

/// Sony's PTP vendor extension ID (`DeviceInfo.VendorExtensionID`).
pub const SONY_VENDOR_EXTENSION_ID: u32 = 0x0000_0011;

/// The Sony Camera Control PTP protocol version.
///
/// The initiator announces the version it speaks in
/// `SDIO_GetExtDeviceInfo`, and the camera answers with the version it
/// will use. Bodies from before 2020 only speak v2. Many later bodies speak
/// both and use the version they are asked for; some newer ones only v3.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum ProtocolVersion {
    /// Camera Control PTP 2 (`0x00C8`, "2.00").
    V2,
    /// Camera Control PTP 3 (`0x012C`, "3.00").
    V3,
    /// A version this crate doesn't know. Treated like the nearest known
    /// major version.
    Unknown(u16),
}

impl ProtocolVersion {
    /// Decode the wire value.
    pub fn from_raw(v: u16) -> Self {
        match v {
            0x00C8 => Self::V2,
            0x012C => Self::V3,
            v => Self::Unknown(v),
        }
    }

    /// The wire value.
    pub fn raw(self) -> u16 {
        match self {
            Self::V2 => 0x00C8,
            Self::V3 => 0x012C,
            Self::Unknown(v) => v,
        }
    }

    /// Whether this version uses the v3 wire formats (two enum lists per
    /// property descriptor, settable exposure properties). Unknown versions
    /// of major 3 and up count as v3.
    pub fn is_v3(self) -> bool {
        self.raw() >= 0x012C
    }
}

/// Which protocol version to ask the camera for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProtocolRequest {
    /// Ask for v3. A v2-only camera answers v2 and is driven as v2.
    #[default]
    PreferV3,
    /// Ask for v2. For bodies that speak both, to force the v2 behaviour.
    /// A v3-only camera refuses (`SonyAuthenticationFailed`).
    V2,
}

impl ProtocolRequest {
    pub(crate) fn initiator_version(self) -> u16 {
        match self {
            Self::PreferV3 => ProtocolVersion::V3.raw(),
            Self::V2 => ProtocolVersion::V2.raw(),
        }
    }
}

/// A camera model this crate knows by name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum CameraModel {
    /// Sony DSC-RX100M4 (RX100 IV). Speaks v2. Not on Sony's
    /// compatibility lists but tested in-house.
    DscRx100M4,
    /// Sony ILCE-7M3 (a7 III). Speaks v2.
    Ilce7M3,
    /// Any other model (the `DeviceInfo` model string).
    Other(String),
}

impl CameraModel {
    /// From the `DeviceInfo` model string.
    pub fn from_model_string(s: &str) -> Self {
        match s {
            "DSC-RX100M4" => Self::DscRx100M4,
            "ILCE-7M3" => Self::Ilce7M3,
            other => Self::Other(other.to_string()),
        }
    }

    /// The quirks known for this model.
    pub fn quirks(&self) -> Quirks {
        match self {
            // Both bodies report placeholder settings for up to ~2 s after
            // they appear on the bus (RX100 IV traces; the a7 III is
            // assumed to match until traced).
            Self::DscRx100M4 | Self::Ilce7M3 => Quirks {
                placeholder_settings_after_connect: true,
                ..Quirks::default()
            },
            Self::Other(_) => Quirks::default(),
        }
    }
}

/// How much testing backs support for a camera.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum SupportTier {
    /// Tested in-house on real hardware, with replay fixtures in the repo.
    Tested,
    /// Not tested: behaviour follows Sony's protocol references.
    Reference,
}

impl SupportTier {
    /// The tier for a model.
    pub fn for_model(model: &CameraModel) -> Self {
        match model {
            CameraModel::DscRx100M4 | CameraModel::Ilce7M3 => Self::Tested,
            CameraModel::Other(_) => Self::Reference,
        }
    }
}

/// Where a camera differs from Sony's references, as data. A model without
/// an entry gets the defaults, which follow the references.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Quirks {
    /// Right after the camera appears, settings read as placeholders
    /// (values outside their own enum lists) until the camera has settled.
    /// Capture waits for real values first.
    pub placeholder_settings_after_connect: bool,
    /// Extra time to allow for a shot to become ready, on top of the
    /// exposure-based deadline.
    pub extra_shot_time: Duration,
}

impl Default for Quirks {
    fn default() -> Self {
        Self {
            placeholder_settings_after_connect: false,
            extra_shot_time: Duration::ZERO,
        }
    }
}
