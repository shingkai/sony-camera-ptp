//! Property and control descriptors (`SDIO_GetAllExtDevicePropInfo`, 0x9209).
//!
//! The reply is a `u64` element count followed by concatenated descriptors
//! with no per-descriptor length:
//!
//! | field | type |
//! |---|---|
//! | code | `u16` |
//! | data type | `u16` (PTP data type) |
//! | get/set (properties) or control type (controls) | `u8` |
//! | is-enabled | `u8` |
//! | factory default | value |
//! | current value | value |
//! | form flag | `u8`: 0 none, 1 range (min, max, step), 2 enumeration |
//!
//! An enumeration is a `u16` count and values. In v3 it is followed by a
//! second list: the first holds the values the host may set, the second the
//! values the camera may report. v2 has a single list. (The PTP 2 reference
//! shows the v3 layout, but v2 cameras send one list.)
//!
//! An unknown data type or form flag stops the parse, since the length of
//! what follows can't be known; the snapshot keeps everything before it.

use std::collections::HashMap;

use super::model::ProtocolVersion;
use crate::codes::PropCode;
use crate::error::{Error, Result};
use crate::ptp::{DataType, PtpValue, Reader};

/// Largest enum accepted before allocating.
pub const MAX_ENUM_VALUES: usize = 4096;
/// Largest property count accepted.
pub const MAX_PROPERTIES: usize = 4096;

/// The allowed values of a property.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum PropertyForm {
    /// No constraint given.
    None,
    /// A range.
    Range {
        /// Minimum.
        min: PtpValue,
        /// Maximum.
        max: PtpValue,
        /// Step.
        step: PtpValue,
    },
    /// An enumeration.
    Enum {
        /// Values the host may set.
        settable: Vec<PtpValue>,
        /// Values the camera may report (v3; on v2 the same as `settable`).
        readable: Vec<PtpValue>,
    },
}

impl PropertyForm {
    /// Whether the camera may report `v`: it is in the readable enum list,
    /// or the form doesn't constrain it (ranges aren't checked, nor are
    /// empty lists). Used to spot placeholder values.
    pub fn can_report(&self, v: &PtpValue) -> bool {
        match self {
            Self::Enum { readable, .. } if !readable.is_empty() => readable.contains(v),
            _ => true,
        }
    }

    /// Whether `v` is allowed by this form for a write. A form without
    /// constraints allows everything.
    pub fn allows(&self, v: &PtpValue) -> bool {
        match self {
            Self::None => true,
            Self::Enum { settable, .. } => settable.contains(v),
            Self::Range { min, max, step } => {
                let (Some(v), Some(lo), Some(hi), Some(st)) =
                    (v.as_i128(), min.as_i128(), max.as_i128(), step.as_i128())
                else {
                    return true;
                };
                (lo..=hi).contains(&v) && (st <= 1 || (v - lo) % st == 0)
            }
        }
    }
}

/// What an SDIO control does with its value (the get/set byte of a control
/// descriptor).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ControlType {
    /// A button: `1` up, `2` down.
    Button,
    /// A notch: a signed number of steps.
    Notch,
    /// A lock: `1` unlock, `2` lock.
    Lock,
    /// A variable value (v3; e.g. Zoom Operation, Create New Folder).
    Variable,
    /// Another value.
    Other(u8),
}

impl ControlType {
    fn from_raw(v: u8) -> Self {
        match v {
            0x81 => Self::Button,
            0x82 => Self::Notch,
            0x83 => Self::Lock,
            0x84 => Self::Variable,
            v => Self::Other(v),
        }
    }
}

/// How the host may use a property right now (the is-enabled byte).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Enabled {
    /// Unavailable. The current value isn't meaningful.
    False,
    /// Available.
    True,
    /// Shown only. (Some v2 bodies still accept writes in this state.)
    DisplayOnly,
    /// Another value.
    Other(u8),
}

/// One property or control descriptor.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct PropertyDesc {
    /// Property or control code.
    pub code: PropCode,
    /// Data type of the values.
    pub data_type: DataType,
    /// Raw get/set byte (`0` read-only, `1` settable), or the control type
    /// for controls ([`control_type`](Self::control_type)).
    pub get_set: u8,
    /// Raw is-enabled byte ([`enabled`](Self::enabled)).
    pub is_enabled: u8,
    /// Factory default value.
    pub factory_default: PtpValue,
    /// Current value.
    pub current: PtpValue,
    /// Allowed values.
    pub form: PropertyForm,
}

impl PropertyDesc {
    /// The is-enabled byte, decoded.
    pub fn enabled(&self) -> Enabled {
        match self.is_enabled {
            0 => Enabled::False,
            1 => Enabled::True,
            2 => Enabled::DisplayOnly,
            v => Enabled::Other(v),
        }
    }

    /// The control type, if this descriptor is a control (get/set byte
    /// with the top bit set).
    pub fn control_type(&self) -> Option<ControlType> {
        (self.get_set & 0x80 != 0).then(|| ControlType::from_raw(self.get_set))
    }

    /// Whether the get/set byte says the host may set it. Advisory: some v2
    /// bodies accept writes to properties marked read-only.
    pub fn settable(&self) -> bool {
        self.get_set == 1
    }

    /// The current value as an integer.
    pub fn current_i128(&self) -> Option<i128> {
        self.current.as_i128()
    }

    fn parse(r: &mut Reader<'_>, version: ProtocolVersion) -> Result<Self> {
        let code = PropCode(r.u16()?);
        let err = |offset: usize, reason: String| Error::Parse {
            prop: Some(code),
            offset,
            reason,
        };
        let type_at = r.position();
        let data_type = DataType::from_code(r.u16()?);
        if matches!(data_type, DataType::Unknown(_) | DataType::Undefined) {
            return Err(err(
                type_at,
                format!("unknown data type 0x{:04X}", data_type.code()),
            ));
        }
        let get_set = r.u8()?;
        let is_enabled = r.u8()?;
        let factory_default = data_type.read_value(r)?;
        let current = data_type.read_value(r)?;
        let form_at = r.position();
        let read_list = |r: &mut Reader<'_>| -> Result<Vec<PtpValue>> {
            let n_at = r.position();
            let n = r.u16()? as usize;
            if n > MAX_ENUM_VALUES {
                return Err(err(
                    n_at,
                    format!("enum count {n} exceeds limit {MAX_ENUM_VALUES}"),
                ));
            }
            (0..n).map(|_| data_type.read_value(r)).collect()
        };
        let form = match r.u8()? {
            0 => PropertyForm::None,
            1 => PropertyForm::Range {
                min: data_type.read_value(r)?,
                max: data_type.read_value(r)?,
                step: data_type.read_value(r)?,
            },
            2 => {
                let settable = read_list(r)?;
                let readable = if version.is_v3() {
                    read_list(r)?
                } else {
                    settable.clone()
                };
                PropertyForm::Enum { settable, readable }
            }
            f => return Err(err(form_at, format!("unknown form flag 0x{f:02X}"))),
        };
        Ok(Self {
            code,
            data_type,
            get_set,
            is_enabled,
            factory_default,
            current,
            form,
        })
    }
}

/// Why a snapshot is partial.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ParseFailure {
    /// The property being parsed, if known.
    pub prop: Option<PropCode>,
    /// Byte offset in the data phase.
    pub offset: usize,
    /// What went wrong.
    pub reason: String,
}

/// All descriptors from one `0x9209` reply.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PropertySnapshot {
    props: Vec<PropertyDesc>,
    index: HashMap<PropCode, usize>,
    declared_count: Option<u64>,
    failure: Option<ParseFailure>,
}

impl PropertySnapshot {
    /// Parse a `0x9209` data phase for `version`. Never fails: a problem
    /// partway through gives a partial snapshot.
    pub fn parse(data: &[u8], version: ProtocolVersion) -> Self {
        let mut snap = Self::default();
        let mut r = Reader::new(data);
        match r.u64() {
            Ok(n) => snap.declared_count = Some(n),
            Err(_) => {
                snap.failure = Some(ParseFailure {
                    prop: None,
                    offset: 0,
                    reason: "reply shorter than the 8-byte header".into(),
                });
                return snap;
            }
        }
        while !r.is_empty() {
            if snap.props.len() >= MAX_PROPERTIES {
                snap.failure = Some(ParseFailure {
                    prop: None,
                    offset: r.position(),
                    reason: format!("more than {MAX_PROPERTIES} properties"),
                });
                break;
            }
            let at = r.position();
            match PropertyDesc::parse(&mut r, version) {
                Ok(p) => {
                    snap.index.insert(p.code, snap.props.len());
                    snap.props.push(p);
                }
                Err(e) => {
                    let (prop, offset, reason) = match e {
                        Error::Parse {
                            prop,
                            offset,
                            reason,
                        } => (prop, offset, reason),
                        Error::Truncated { offset, needed } => (
                            None,
                            offset,
                            format!("truncated (needed {needed} more bytes)"),
                        ),
                        other => (None, at, other.to_string()),
                    };
                    let prop = prop.or_else(|| {
                        data.get(at..at + 2)
                            .map(|b| PropCode(u16::from_le_bytes([b[0], b[1]])))
                    });
                    tracing::warn!(?prop, offset, %reason, "property list parse stopped; snapshot is partial");
                    snap.failure = Some(ParseFailure {
                        prop,
                        offset,
                        reason,
                    });
                    break;
                }
            }
        }
        if let (Some(n), None) = (snap.declared_count, &snap.failure) {
            if n != snap.props.len() as u64 {
                tracing::warn!(
                    declared = n,
                    parsed = snap.props.len(),
                    "property count mismatch"
                );
            }
        }
        snap
    }

    /// An empty snapshot.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Look up a descriptor.
    pub fn get(&self, code: PropCode) -> Option<&PropertyDesc> {
        self.index.get(&code).map(|&i| &self.props[i])
    }

    /// Look up a descriptor, or `Error::PropertyUnavailable`.
    pub fn require(&self, code: PropCode) -> Result<&PropertyDesc> {
        self.get(code)
            .ok_or(Error::PropertyUnavailable { prop: code })
    }

    /// The current value of `code` as an integer.
    pub fn current(&self, code: PropCode) -> Option<i128> {
        self.get(code).and_then(PropertyDesc::current_i128)
    }

    /// All descriptors, in the camera's order.
    pub fn iter(&self) -> impl Iterator<Item = &PropertyDesc> {
        self.props.iter()
    }

    /// Number of descriptors.
    pub fn len(&self) -> usize {
        self.props.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.props.is_empty()
    }

    /// Whether parsing stopped before the end.
    pub fn is_partial(&self) -> bool {
        self.failure.is_some()
    }

    /// Why parsing stopped, if it did.
    pub fn parse_failure(&self) -> Option<&ParseFailure> {
        self.failure.as_ref()
    }

    /// The element count in the reply header.
    pub fn declared_count(&self) -> Option<u64> {
        self.declared_count
    }
}

/// A copy of a `0x9209` data phase with every string value (factory
/// default and current) replaced by `X`s of the same length, for trace
/// redaction: v3 bodies report lens serial numbers, photographer and
/// copyright names and similar as strings. The layout (v2 or v3) is the
/// one that parses the whole reply. `None` if neither does.
#[cfg_attr(not(feature = "trace"), allow(dead_code))]
pub(crate) fn redact_strings(data: &[u8]) -> Option<Vec<u8>> {
    let spans = [ProtocolVersion::V2, ProtocolVersion::V3]
        .into_iter()
        .find_map(|v| string_spans(data, v))?;
    let mut out = data.to_vec();
    for (start, units) in spans {
        for i in 0..units {
            let at = start + 2 * i;
            out[at..at + 2].copy_from_slice(&u16::from(b'X').to_le_bytes());
        }
    }
    Some(out)
}

/// Byte offset and length (in UTF-16 units, without the terminator) of
/// every string value, if `data` parses completely as `version`.
fn string_spans(data: &[u8], version: ProtocolVersion) -> Option<Vec<(usize, usize)>> {
    let mut r = Reader::new(data);
    let declared = r.u64().ok()?;
    let mut spans = Vec::new();
    let mut n = 0u64;
    while !r.is_empty() {
        let start = r.position();
        let d = PropertyDesc::parse(&mut r, version).ok()?;
        n += 1;
        if d.data_type == DataType::Str {
            // Code, type, get/set and is-enabled take 6 bytes; then two
            // PTP strings: a u8 unit count (with the NUL), then the units.
            let mut at = start + 6;
            for _ in 0..2 {
                let count = usize::from(*data.get(at)?);
                spans.push((at + 1, count.saturating_sub(1)));
                at += 1 + 2 * count;
            }
        }
    }
    (n == declared).then_some(spans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ptp::Writer;

    fn header(n: u64) -> Writer {
        let mut w = Writer::default();
        w.u32(n as u32).u32((n >> 32) as u32);
        w
    }

    /// RX100 IV quality descriptor (0x5004): UINT8, one enum list (v2).
    const RX100M4_5004: &[u8] = &[
        0x04, 0x50, 0x02, 0x00, 0x01, 0x01, 0x02, 0x04, 0x02, 0x05, 0x00, 0x02, 0x03, 0x04, 0x10,
        0x13,
    ];
    /// RX100 IV shutter speed (0xD20D): UINT32 with a range form.
    const RX100M4_D20D: &[u8] = &[
        0x0d, 0xd2, 0x06, 0x00, 0x00, 0x02, 0xff, 0xff, 0xff, 0xff, 0x04, 0x00, 0x01, 0x00, 0x01,
        0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x01, 0x00, 0x00, 0x00,
    ];

    #[test]
    fn parses_v2_descriptors() {
        let mut w = header(2);
        w.bytes(RX100M4_5004).bytes(RX100M4_D20D);
        let s = PropertySnapshot::parse(&w.buf, ProtocolVersion::V2);
        assert!(!s.is_partial(), "{:?}", s.parse_failure());
        let p = s.get(PropCode::COMPRESSION_SETTING).unwrap();
        assert_eq!(p.data_type, DataType::U8);
        assert_eq!(p.current, PtpValue::U8(4));
        let list = [2, 3, 4, 0x10, 0x13].map(PtpValue::U8).to_vec();
        assert_eq!(
            p.form,
            PropertyForm::Enum {
                settable: list.clone(),
                readable: list
            }
        );
        assert_eq!(s.current(PropCode::SHUTTER_SPEED), Some(0x0001_0004));
    }

    #[test]
    fn parses_v3_two_enum_lists() {
        let mut w = header(2);
        // White balance, UINT16: set list [2, 4], get/set list [2, 4, 0x8011].
        w.u16(0x5005).u16(0x0004).u8(1).u8(1).u16(2).u16(4);
        w.u8(2)
            .u16(2)
            .u16(2)
            .u16(4)
            .u16(3)
            .u16(2)
            .u16(4)
            .u16(0x8011);
        w.bytes(RX100M4_D20D);
        let s = PropertySnapshot::parse(&w.buf, ProtocolVersion::V3);
        assert!(!s.is_partial(), "{:?}", s.parse_failure());
        let wb = s.get(PropCode::WHITE_BALANCE).unwrap();
        assert_eq!(
            wb.form,
            PropertyForm::Enum {
                settable: [2, 4].map(PtpValue::U16).to_vec(),
                readable: [2, 4, 0x8011].map(PtpValue::U16).to_vec(),
            }
        );
        assert!(!wb.form.allows(&PtpValue::U16(0x8011)));
        assert_eq!(s.current(PropCode::SHUTTER_SPEED), Some(0x0001_0004));
    }

    #[test]
    fn v3_data_parsed_as_v2_goes_partial_not_wrong() {
        let mut w = header(1);
        w.u16(0x5005).u16(0x0004).u8(1).u8(1).u16(2).u16(4);
        w.u8(2).u16(1).u16(2).u16(1).u16(2);
        let s = PropertySnapshot::parse(&w.buf, ProtocolVersion::V2);
        // The trailing second list is read as another descriptor and fails.
        assert!(s.is_partial());
    }

    #[test]
    fn control_type_and_enabled() {
        let mut w = header(1);
        w.u16(0xD2C1).u16(0x0004).u8(0x81).u8(2).u16(1).u16(1);
        w.u8(2).u16(2).u16(1).u16(2);
        let s = PropertySnapshot::parse(&w.buf, ProtocolVersion::V2);
        let c = s.get(PropCode::S1_BUTTON).unwrap();
        assert_eq!(c.control_type(), Some(ControlType::Button));
        assert_eq!(c.enabled(), Enabled::DisplayOnly);
        assert!(!c.settable());
    }

    #[test]
    fn range_allows() {
        let f = PropertyForm::Range {
            min: PtpValue::U16(2500),
            max: PtpValue::U16(9900),
            step: PtpValue::U16(100),
        };
        assert!(f.allows(&PtpValue::U16(5500)));
        assert!(!f.allows(&PtpValue::U16(5550)));
        assert!(!f.allows(&PtpValue::U16(10000)));
    }

    #[test]
    fn unknown_type_and_form_give_partial_snapshot() {
        let mut w = header(2);
        w.bytes(RX100M4_5004);
        w.u16(0xD299).u16(0x1234).u8(1).u8(1).bytes(&[0; 8]);
        let s = PropertySnapshot::parse(&w.buf, ProtocolVersion::V2);
        assert!(s.is_partial());
        assert_eq!(s.len(), 1);
        assert_eq!(s.parse_failure().unwrap().prop, Some(PropCode(0xD299)));

        let mut w = header(1);
        w.u16(0x5005).u16(0x0004).u8(1).u8(1).u16(2).u16(2).u8(7);
        let s = PropertySnapshot::parse(&w.buf, ProtocolVersion::V2);
        assert!(s.parse_failure().unwrap().reason.contains("form"));
    }

    #[test]
    fn string_values_are_redacted_in_place() {
        let mut w = header(2);
        w.bytes(RX100M4_5004);
        // A STR property (Set Photographer) with default "" and current "Ann".
        w.u16(0xD1CE).u16(0xFFFF).u8(1).u8(1).u8(0);
        w.u8(4)
            .u16(u16::from(b'A'))
            .u16(u16::from(b'n'))
            .u16(u16::from(b'n'))
            .u16(0);
        w.u8(0);
        let red = redact_strings(&w.buf).unwrap();
        assert_eq!(red.len(), w.buf.len());
        let s = PropertySnapshot::parse(&red, ProtocolVersion::V2);
        assert!(!s.is_partial());
        assert_eq!(
            s.get(PropCode(0xD1CE)).unwrap().current,
            PtpValue::Str("XXX".into())
        );
        assert_eq!(s.current(PropCode::COMPRESSION_SETTING), Some(4));
    }

    proptest::proptest! {
        #[test]
        fn never_panics(data in proptest::collection::vec(proptest::num::u8::ANY, 0..2048), v3 in proptest::bool::ANY) {
            let v = if v3 { ProtocolVersion::V3 } else { ProtocolVersion::V2 };
            let _ = PropertySnapshot::parse(&data, v);
        }
    }
}
