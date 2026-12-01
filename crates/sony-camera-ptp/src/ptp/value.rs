//! PTP data types and values (ISO 15740).

use super::reader::{MAX_ARRAY_LEN, Reader};
use crate::error::{Error, Result};

/// A PTP data type code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum DataType {
    /// `0x0000`
    Undefined,
    /// `0x0001`
    I8,
    /// `0x0002`
    U8,
    /// `0x0003`
    I16,
    /// `0x0004`
    U16,
    /// `0x0005`
    I32,
    /// `0x0006`
    U32,
    /// `0x0007`
    I64,
    /// `0x0008`
    U64,
    /// `0x0009`
    I128,
    /// `0x000A`
    U128,
    /// `0x4000 | element`: an array of the element type.
    Array(ScalarType),
    /// `0xFFFF`
    Str,
    /// Anything else.
    Unknown(u16),
}

/// The element type of a PTP array.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[allow(missing_docs)]
pub enum ScalarType {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    I64,
    U64,
    I128,
    U128,
}

impl ScalarType {
    fn from_code(c: u16) -> Option<Self> {
        Some(match c {
            0x0001 => Self::I8,
            0x0002 => Self::U8,
            0x0003 => Self::I16,
            0x0004 => Self::U16,
            0x0005 => Self::I32,
            0x0006 => Self::U32,
            0x0007 => Self::I64,
            0x0008 => Self::U64,
            0x0009 => Self::I128,
            0x000A => Self::U128,
            _ => return None,
        })
    }

    fn code(self) -> u16 {
        match self {
            Self::I8 => 0x0001,
            Self::U8 => 0x0002,
            Self::I16 => 0x0003,
            Self::U16 => 0x0004,
            Self::I32 => 0x0005,
            Self::U32 => 0x0006,
            Self::I64 => 0x0007,
            Self::U64 => 0x0008,
            Self::I128 => 0x0009,
            Self::U128 => 0x000A,
        }
    }

    fn size(self) -> usize {
        match self {
            Self::I8 | Self::U8 => 1,
            Self::I16 | Self::U16 => 2,
            Self::I32 | Self::U32 => 4,
            Self::I64 | Self::U64 => 8,
            Self::I128 | Self::U128 => 16,
        }
    }

    fn read(self, r: &mut Reader<'_>) -> Result<PtpValue> {
        Ok(match self {
            Self::I8 => PtpValue::I8(r.i8()?),
            Self::U8 => PtpValue::U8(r.u8()?),
            Self::I16 => PtpValue::I16(r.i16()?),
            Self::U16 => PtpValue::U16(r.u16()?),
            Self::I32 => PtpValue::I32(r.i32()?),
            Self::U32 => PtpValue::U32(r.u32()?),
            Self::I64 => PtpValue::I64(r.i64()?),
            Self::U64 => PtpValue::U64(r.u64()?),
            Self::I128 => PtpValue::I128(r.i128()?),
            Self::U128 => PtpValue::U128(r.u128()?),
        })
    }
}

impl DataType {
    /// Decode a data type code.
    pub fn from_code(c: u16) -> Self {
        match c {
            0x0000 => Self::Undefined,
            0xFFFF => Self::Str,
            c if c & 0xF000 == 0x4000 => match ScalarType::from_code(c & 0x0FFF) {
                Some(s) => Self::Array(s),
                None => Self::Unknown(c),
            },
            c => match ScalarType::from_code(c) {
                Some(s) => s.into(),
                None => Self::Unknown(c),
            },
        }
    }

    /// The raw code.
    pub fn code(self) -> u16 {
        match self {
            Self::Undefined => 0x0000,
            Self::Str => 0xFFFF,
            Self::Array(s) => 0x4000 | s.code(),
            Self::Unknown(c) => c,
            other => other.scalar().expect("scalar").code(),
        }
    }

    fn scalar(self) -> Option<ScalarType> {
        Some(match self {
            Self::I8 => ScalarType::I8,
            Self::U8 => ScalarType::U8,
            Self::I16 => ScalarType::I16,
            Self::U16 => ScalarType::U16,
            Self::I32 => ScalarType::I32,
            Self::U32 => ScalarType::U32,
            Self::I64 => ScalarType::I64,
            Self::U64 => ScalarType::U64,
            Self::I128 => ScalarType::I128,
            Self::U128 => ScalarType::U128,
            _ => return None,
        })
    }

    /// Encode `v` little-endian at this type's width. `None` for
    /// non-scalar types or when `v` is out of the type's range.
    pub fn encode_scalar(self, v: i128) -> Option<Vec<u8>> {
        let s = self.scalar()?;
        let n = s.size();
        let signed = matches!(
            s,
            ScalarType::I8 | ScalarType::I16 | ScalarType::I32 | ScalarType::I64 | ScalarType::I128
        );
        let fits = match (n, signed) {
            (16, true) => true,
            (16, false) => v >= 0,
            (_, true) => {
                let half = 1i128 << (n * 8 - 1);
                (-half..half).contains(&v)
            }
            (_, false) => (0..(1i128 << (n * 8))).contains(&v),
        };
        fits.then(|| v.to_le_bytes()[..n].to_vec())
    }

    /// Read one value of this type. Fails for `Undefined` and `Unknown`
    /// types, whose size can't be known.
    pub fn read_value(self, r: &mut Reader<'_>) -> Result<PtpValue> {
        if let Some(s) = self.scalar() {
            return s.read(r);
        }
        match self {
            Self::Str => Ok(PtpValue::Str(r.ptp_string()?)),
            Self::Array(s) => {
                let n = r.array_len(s.size(), MAX_ARRAY_LEN)?;
                let v = (0..n).map(|_| s.read(r)).collect::<Result<Vec<_>>>()?;
                Ok(PtpValue::Array(v))
            }
            _ => Err(Error::Parse {
                prop: None,
                offset: r.position(),
                reason: format!("cannot read a value of data type 0x{:04X}", self.code()),
            }),
        }
    }
}

impl From<ScalarType> for DataType {
    fn from(s: ScalarType) -> Self {
        match s {
            ScalarType::I8 => Self::I8,
            ScalarType::U8 => Self::U8,
            ScalarType::I16 => Self::I16,
            ScalarType::U16 => Self::U16,
            ScalarType::I32 => Self::I32,
            ScalarType::U32 => Self::U32,
            ScalarType::I64 => Self::I64,
            ScalarType::U64 => Self::U64,
            ScalarType::I128 => Self::I128,
            ScalarType::U128 => Self::U128,
        }
    }
}

/// A PTP value.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
#[allow(missing_docs)]
pub enum PtpValue {
    I8(i8),
    U8(u8),
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    I128(i128),
    U128(u128),
    Array(Vec<PtpValue>),
    Str(String),
    /// Bytes of a value whose type this crate can't decode.
    Raw(Vec<u8>),
}

impl PtpValue {
    /// Encode as PTP wire bytes: little-endian integers, PTP strings (a
    /// `u8` count of UTF-16 units including the NUL, then the units),
    /// arrays as a `u32` count then the elements.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.encode_into(&mut out);
        out
    }

    fn encode_into(&self, out: &mut Vec<u8>) {
        match self {
            Self::I8(v) => out.extend_from_slice(&v.to_le_bytes()),
            Self::U8(v) => out.extend_from_slice(&v.to_le_bytes()),
            Self::I16(v) => out.extend_from_slice(&v.to_le_bytes()),
            Self::U16(v) => out.extend_from_slice(&v.to_le_bytes()),
            Self::I32(v) => out.extend_from_slice(&v.to_le_bytes()),
            Self::U32(v) => out.extend_from_slice(&v.to_le_bytes()),
            Self::I64(v) => out.extend_from_slice(&v.to_le_bytes()),
            Self::U64(v) => out.extend_from_slice(&v.to_le_bytes()),
            Self::I128(v) => out.extend_from_slice(&v.to_le_bytes()),
            Self::U128(v) => out.extend_from_slice(&v.to_le_bytes()),
            Self::Str(s) => {
                let mut w = super::reader::Writer::default();
                super::reader::write_ptp_string(&mut w, s);
                out.extend_from_slice(&w.buf);
            }
            Self::Array(v) => {
                out.extend_from_slice(&(v.len() as u32).to_le_bytes());
                for x in v {
                    x.encode_into(out);
                }
            }
            Self::Raw(b) => out.extend_from_slice(b),
        }
    }

    /// The value as an `i128`, for integer variants.
    pub fn as_i128(&self) -> Option<i128> {
        Some(match *self {
            Self::I8(v) => v.into(),
            Self::U8(v) => v.into(),
            Self::I16(v) => v.into(),
            Self::U16(v) => v.into(),
            Self::I32(v) => v.into(),
            Self::U32(v) => v.into(),
            Self::I64(v) => v.into(),
            Self::U64(v) => v.into(),
            Self::I128(v) => v,
            Self::U128(v) => i128::try_from(v).ok()?,
            _ => return None,
        })
    }
}

impl core::fmt::Display for PtpValue {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Str(s) => write!(f, "{s:?}"),
            Self::Array(v) => {
                write!(f, "[")?;
                for (i, x) in v.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{x}")?;
                }
                write!(f, "]")
            }
            Self::Raw(b) => write!(f, "raw({} bytes)", b.len()),
            Self::U128(v) => write!(f, "{v} (0x{v:X})"),
            other => match other.as_i128() {
                Some(v) if v >= 0 => write!(f, "{v} (0x{v:X})"),
                Some(v) => write!(f, "{v}"),
                None => write!(f, "?"),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn large_u128_displays_its_value() {
        assert_eq!(
            PtpValue::U128(u128::MAX).to_string(),
            format!("{} (0x{:X})", u128::MAX, u128::MAX)
        );
    }

    use super::*;

    #[test]
    fn data_type_codes_round_trip() {
        for c in [0x0000u16, 0x0002, 0x0006, 0x4004, 0xFFFF, 0x1234, 0x400F] {
            assert_eq!(DataType::from_code(c).code(), c);
        }
        assert_eq!(
            DataType::from_code(0x4004),
            DataType::Array(ScalarType::U16)
        );
    }

    #[test]
    fn unknown_type_cannot_be_read() {
        let mut r = Reader::new(&[0; 8]);
        assert!(DataType::Unknown(0x1234).read_value(&mut r).is_err());
    }

    #[test]
    fn values_encode_and_read_back() {
        for (t, v) in [
            (DataType::U16, PtpValue::U16(0x8013)),
            (DataType::I8, PtpValue::I8(-2)),
            (DataType::Str, PtpValue::Str("Ann".into())),
            (DataType::Str, PtpValue::Str(String::new())),
            (
                DataType::Array(ScalarType::U16),
                PtpValue::Array(vec![PtpValue::U16(1), PtpValue::U16(2)]),
            ),
        ] {
            let b = v.encode();
            let mut r = Reader::new(&b);
            assert_eq!(t.read_value(&mut r).unwrap(), v);
            assert!(r.is_empty());
        }
    }

    #[test]
    fn encode_scalar_widths_and_ranges() {
        assert_eq!(DataType::U8.encode_scalar(0x13), Some(vec![0x13]));
        assert_eq!(DataType::U16.encode_scalar(0x8013), Some(vec![0x13, 0x80]));
        assert_eq!(DataType::I16.encode_scalar(-1), Some(vec![0xFF, 0xFF]));
        assert_eq!(DataType::U32.encode_scalar(1), Some(vec![1, 0, 0, 0]));
        assert_eq!(DataType::U8.encode_scalar(256), None);
        assert_eq!(DataType::U8.encode_scalar(-1), None);
        assert_eq!(DataType::I8.encode_scalar(128), None);
        assert_eq!(DataType::I8.encode_scalar(-128), Some(vec![0x80]));
        assert_eq!(DataType::Str.encode_scalar(1), None);
    }
}
