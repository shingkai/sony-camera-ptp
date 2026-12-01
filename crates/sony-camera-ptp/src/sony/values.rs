//! Typed views of the property values this crate acts on. Every other
//! property is available raw through the snapshot.

use core::fmt;
use core::time::Duration;

/// Shooting File Info (`0xD215`): shots waiting in camera memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShootingFileInfo {
    /// `0`: nothing to transfer.
    None,
    /// `0x0001..=0x7FFF`: shots exist but are still being processed. The
    /// value is the count; the shot can't be transferred yet.
    Processing(u16),
    /// Top bit set and a count of at least 1: `count` shots can be
    /// transferred now.
    Ready(u16),
}

impl ShootingFileInfo {
    /// Decode the raw value.
    pub fn from_raw(raw: u16) -> Self {
        match raw {
            // 0x8000 (top bit, no count) isn't a valid "files ready" value:
            // transferable starts at 0x8001.
            0 | 0x8000 => Self::None,
            r if r & 0x8000 == 0 => Self::Processing(r),
            r => Self::Ready(r & 0x7FFF),
        }
    }

    /// Whether `GetObjectInfo`/`GetObject` on the shot handle are allowed.
    pub fn is_ready(self) -> bool {
        matches!(self, Self::Ready(_))
    }

    /// Shots waiting, ready or not.
    pub fn count(self) -> u16 {
        match self {
            Self::None => 0,
            Self::Processing(n) | Self::Ready(n) => n,
        }
    }
}

/// Live View Status (`0xD221`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveViewStatus {
    /// Supported but not available now.
    Disabled,
    /// Frames can be read.
    Enabled,
    /// Not supported by the camera.
    NotSupported,
    /// Another value.
    Other(u8),
}

impl LiveViewStatus {
    /// Decode the raw value.
    pub fn from_raw(raw: u8) -> Self {
        match raw {
            0 => Self::Disabled,
            1 => Self::Enabled,
            2 => Self::NotSupported,
            v => Self::Other(v),
        }
    }
}

/// Focus Indication (`0xD213`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusIndication {
    /// Not focusing (also MF).
    Unlocked,
    /// AF-S: focused and locked.
    FocusedAfS,
    /// AF-S: no focus (low contrast).
    NotFocusedAfS,
    /// AF-C: tracking a moving subject.
    TrackingAfC,
    /// AF-C: focused.
    FocusedAfC,
    /// AF-C: no focus (low contrast).
    NotFocusedAfC,
    /// Unpause.
    Unpause,
    /// Pause.
    Pause,
    /// Another value.
    Other(u8),
}

impl FocusIndication {
    /// Decode the raw value.
    pub fn from_raw(raw: u8) -> Self {
        match raw {
            1 => Self::Unlocked,
            2 => Self::FocusedAfS,
            3 => Self::NotFocusedAfS,
            5 => Self::TrackingAfC,
            6 => Self::FocusedAfC,
            7 => Self::NotFocusedAfC,
            8 => Self::Unpause,
            9 => Self::Pause,
            v => Self::Other(v),
        }
    }

    /// Autofocus has reached a verdict (found or failed).
    pub fn is_settled(self) -> bool {
        matches!(
            self,
            Self::FocusedAfS | Self::NotFocusedAfS | Self::FocusedAfC | Self::NotFocusedAfC
        )
    }

    /// Autofocus failed.
    pub fn is_failed(self) -> bool {
        matches!(self, Self::NotFocusedAfS | Self::NotFocusedAfC)
    }
}

/// Shutter Speed (`0xD20D`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShutterSpeed {
    /// Bulb.
    Bulb,
    /// `numerator / denominator` seconds. Fractions use numerator 1;
    /// speeds shown as decimals use denominator 10.
    Seconds {
        /// Numerator.
        numerator: u16,
        /// Denominator.
        denominator: u16,
    },
    /// `0xFFFFFFFF`: nothing to display.
    Nothing,
}

impl ShutterSpeed {
    /// Decode the raw value.
    pub fn from_raw(raw: u32) -> Self {
        match raw {
            0 => Self::Bulb,
            u32::MAX => Self::Nothing,
            r => Self::Seconds {
                numerator: (r >> 16) as u16,
                denominator: r as u16,
            },
        }
    }

    /// The exposure time, if known.
    pub fn duration(self) -> Option<Duration> {
        match self {
            Self::Seconds {
                numerator,
                denominator,
            } if denominator != 0 => Some(Duration::from_secs_f64(
                f64::from(numerator) / f64::from(denominator),
            )),
            _ => None,
        }
    }
}

impl fmt::Display for ShutterSpeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Bulb => f.write_str("BULB"),
            Self::Nothing => f.write_str("--"),
            Self::Seconds {
                numerator: 1,
                denominator,
            } if denominator > 1 => write!(f, "1/{denominator}"),
            Self::Seconds {
                numerator,
                denominator: 10,
            } => write!(f, "{}.{}\"", numerator / 10, numerator % 10),
            Self::Seconds {
                numerator,
                denominator,
            } => write!(f, "{numerator}/{denominator}\""),
        }
    }
}

/// F-Number (`0x5007`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FNumber {
    /// f-number × 100.
    Value(u16),
    /// Iris closed.
    IrisClose,
    /// Unknown ("--").
    Unknown,
    /// Nothing to display.
    Nothing,
}

impl FNumber {
    /// Decode the raw value.
    pub fn from_raw(raw: u16) -> Self {
        match raw {
            0xFFFD => Self::IrisClose,
            0xFFFE => Self::Unknown,
            0xFFFF => Self::Nothing,
            v => Self::Value(v),
        }
    }
}

impl fmt::Display for FNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Value(v) if v % 100 == 0 => write!(f, "f/{}", v / 100),
            Self::Value(v) if v % 10 == 0 => write!(f, "f/{}.{}", v / 100, (v % 100) / 10),
            Self::Value(v) => write!(f, "f/{}.{:02}", v / 100, v % 100),
            Self::IrisClose => f.write_str("closed"),
            Self::Unknown | Self::Nothing => f.write_str("--"),
        }
    }
}

/// ISO Sensitivity (`0xD21E`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Iso {
    /// The ISO value, or `None` for AUTO.
    pub value: Option<u32>,
    /// Bits 24-27: `0` normal, `1` Multi Frame NR, `2` Multi Frame NR High.
    pub mode: u8,
    /// Bits 28-31: extension flags (`1` = extended range).
    pub extension: u8,
}

impl Iso {
    /// Decode the raw value.
    pub fn from_raw(raw: u32) -> Self {
        let v = raw & 0x00FF_FFFF;
        Self {
            value: (v != 0x00FF_FFFF).then_some(v),
            mode: ((raw >> 24) & 0x0F) as u8,
            extension: (raw >> 28) as u8,
        }
    }
}

impl fmt::Display for Iso {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.value {
            Some(v) => write!(f, "ISO {v}")?,
            None => f.write_str("ISO AUTO")?,
        }
        match self.mode {
            0 => Ok(()),
            1 => f.write_str(" (Multi Frame NR)"),
            2 => f.write_str(" (Multi Frame NR High)"),
            m => write!(f, " (mode {m})"),
        }
    }
}

/// Still Image Save Destination (`0xD222`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveDestination {
    /// The host only (shots wait in camera memory for download).
    Host,
    /// The memory card only (nothing to download).
    Card,
    /// Both.
    HostAndCard,
    /// Another value.
    Other(u16),
}

impl SaveDestination {
    /// Decode the raw value.
    pub fn from_raw(raw: u16) -> Self {
        match raw {
            0x0001 => Self::Host,
            0x0010 => Self::Card,
            0x0011 => Self::HostAndCard,
            v => Self::Other(v),
        }
    }

    /// Whether shots reach the host.
    pub fn includes_host(self) -> bool {
        matches!(self, Self::Host | Self::HostAndCard)
    }
}

/// An exposure or flash compensation value (EV × 1000).
pub fn ev_from_raw(raw: i16) -> f32 {
    f32::from(raw) / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shooting_file_info() {
        assert_eq!(ShootingFileInfo::from_raw(0), ShootingFileInfo::None);
        assert_eq!(
            ShootingFileInfo::from_raw(3),
            ShootingFileInfo::Processing(3)
        );
        assert_eq!(
            ShootingFileInfo::from_raw(0x8004),
            ShootingFileInfo::Ready(4)
        );
        assert!(!ShootingFileInfo::from_raw(1).is_ready());
        assert_eq!(ShootingFileInfo::from_raw(0x8000), ShootingFileInfo::None);
    }

    #[test]
    fn shutter_speed_display_and_duration() {
        assert_eq!(ShutterSpeed::from_raw(0x0001_03E8).to_string(), "1/1000");
        assert_eq!(ShutterSpeed::from_raw(0x000F_000A).to_string(), "1.5\"");
        assert_eq!(ShutterSpeed::from_raw(0x012C_000A).to_string(), "30.0\"");
        assert_eq!(ShutterSpeed::from_raw(0), ShutterSpeed::Bulb);
        assert_eq!(
            ShutterSpeed::from_raw(0x0019_000A).duration(),
            Some(Duration::from_millis(2500))
        );
        assert_eq!(ShutterSpeed::from_raw(u32::MAX).duration(), None);
    }

    #[test]
    fn iso_and_f_number() {
        assert_eq!(Iso::from_raw(0x0000_0640).to_string(), "ISO 1600");
        assert_eq!(Iso::from_raw(0x00FF_FFFF).to_string(), "ISO AUTO");
        assert_eq!(
            Iso::from_raw(0x0200_0064).to_string(),
            "ISO 100 (Multi Frame NR High)"
        );
        assert_eq!(FNumber::from_raw(280).to_string(), "f/2.8");
        assert_eq!(FNumber::from_raw(1100).to_string(), "f/11");
        assert_eq!(FNumber::from_raw(0xFFFE).to_string(), "--");
    }

    #[test]
    fn focus() {
        assert!(FocusIndication::from_raw(7).is_failed());
        assert!(FocusIndication::from_raw(6).is_settled());
        assert!(!FocusIndication::from_raw(5).is_settled());
    }
}
