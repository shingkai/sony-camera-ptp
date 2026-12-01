//! Bounds-checked little-endian reader and writer.

use crate::error::{Error, Result};

/// Largest element count accepted for a PTP array before allocating.
pub const MAX_ARRAY_LEN: usize = 65_536;

/// A cursor over a byte slice. Every read checks the remaining length.
#[derive(Clone, Debug)]
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

macro_rules! read_int {
    ($name:ident, $t:ty) => {
        #[doc = concat!("Read a little-endian `", stringify!($t), "`.")]
        pub fn $name(&mut self) -> Result<$t> {
            let b = self.take(core::mem::size_of::<$t>())?;
            Ok(<$t>::from_le_bytes(b.try_into().expect("length checked")))
        }
    };
}

impl<'a> Reader<'a> {
    /// Start reading at the beginning of `buf`.
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    /// Current byte offset.
    pub fn position(&self) -> usize {
        self.pos
    }

    /// Bytes left.
    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    /// Whether everything has been read.
    pub fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    /// The unread bytes.
    pub fn rest(&self) -> &'a [u8] {
        &self.buf[self.pos..]
    }

    /// Take `n` bytes.
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.remaining() < n {
            return Err(Error::Truncated {
                offset: self.pos,
                needed: n - self.remaining(),
            });
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    /// Look at the next `n` bytes without consuming them.
    pub fn peek(&self, n: usize) -> Option<&'a [u8]> {
        self.buf.get(self.pos..self.pos + n)
    }

    read_int!(u8, u8);
    read_int!(i8, i8);
    read_int!(u16, u16);
    read_int!(i16, i16);
    read_int!(u32, u32);
    read_int!(i32, i32);
    read_int!(u64, u64);
    read_int!(i64, i64);
    read_int!(u128, u128);
    read_int!(i128, i128);

    /// Read a PTP array count (`u32`) and check it against `max` and the
    /// remaining bytes, given the size of one element.
    pub fn array_len(&mut self, elem_size: usize, max: usize) -> Result<usize> {
        let at = self.pos;
        let n = self.u32()? as usize;
        if n > max {
            return Err(Error::Parse {
                prop: None,
                offset: at,
                reason: format!("array count {n} exceeds limit {max}"),
            });
        }
        if n.saturating_mul(elem_size) > self.remaining() {
            return Err(Error::Truncated {
                offset: self.pos,
                needed: n.saturating_mul(elem_size) - self.remaining(),
            });
        }
        Ok(n)
    }

    /// Read a PTP `AUINT16` array.
    pub fn u16_array(&mut self) -> Result<Vec<u16>> {
        let n = self.array_len(2, MAX_ARRAY_LEN)?;
        (0..n).map(|_| self.u16()).collect()
    }

    /// Read a PTP string: `u8` character count (including the terminating
    /// NUL), then UTF-16LE code units. A count of 0 is the empty string.
    pub fn ptp_string(&mut self) -> Result<String> {
        let n = self.u8()? as usize;
        if n == 0 {
            return Ok(String::new());
        }
        let raw = self.take(n * 2)?;
        let mut units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        if units.last() == Some(&0) {
            units.pop();
        }
        Ok(String::from_utf16_lossy(&units))
    }
}

/// A little-endian writer.
#[derive(Default, Debug)]
#[cfg_attr(not(any(test, feature = "trace")), allow(dead_code))]
pub(crate) struct Writer {
    pub(crate) buf: Vec<u8>,
}

#[allow(dead_code)] // methods used by tests and trace redaction
impl Writer {
    pub(crate) fn u8(&mut self, v: u8) -> &mut Self {
        self.buf.push(v);
        self
    }
    pub(crate) fn u16(&mut self, v: u16) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub(crate) fn u32(&mut self, v: u32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub(crate) fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(v);
        self
    }
    pub(crate) fn u16_array(&mut self, v: &[u16]) -> &mut Self {
        self.u32(v.len() as u32);
        for x in v {
            self.u16(*x);
        }
        self
    }
}

/// Encode a PTP string (used by tests and redaction).
#[cfg_attr(not(any(test, feature = "trace")), allow(dead_code))]
pub(crate) fn write_ptp_string(w: &mut Writer, s: &str) {
    if s.is_empty() {
        w.u8(0);
        return;
    }
    // At most 255 code units including the terminating NUL.
    let mut units: Vec<u16> = s.encode_utf16().take(254).collect();
    units.push(0);
    w.u8(units.len() as u8);
    for u in &units {
        w.u16(*u);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_is_an_error_not_a_panic() {
        let mut r = Reader::new(&[1, 2, 3]);
        assert_eq!(r.u16().unwrap(), 0x0201);
        assert!(matches!(
            r.u16(),
            Err(Error::Truncated {
                offset: 2,
                needed: 1
            })
        ));
    }

    #[test]
    fn string_round_trip() {
        let mut w = Writer::default();
        write_ptp_string(&mut w, "DSC-RX100M4");
        write_ptp_string(&mut w, "");
        let mut r = Reader::new(&w.buf);
        assert_eq!(r.ptp_string().unwrap(), "DSC-RX100M4");
        assert_eq!(r.ptp_string().unwrap(), "");
        assert!(r.is_empty());
    }

    #[test]
    fn long_string_keeps_its_terminator() {
        let mut w = Writer::default();
        write_ptp_string(&mut w, &"x".repeat(300));
        assert_eq!(w.buf[0], 255);
        assert_eq!(&w.buf[w.buf.len() - 2..], &[0, 0]);
        let mut r = Reader::new(&w.buf);
        assert_eq!(r.ptp_string().unwrap().len(), 254);
    }

    #[test]
    fn huge_array_count_and_element_size_do_not_panic() {
        let mut r = Reader::new(&[0xFF, 0xFF, 0xFF, 0xFF]);
        assert!(r.array_len(usize::MAX, usize::MAX).is_err());
    }

    #[test]
    fn oversized_array_count_rejected_before_allocating() {
        let mut r = Reader::new(&[0xFF, 0xFF, 0xFF, 0x7F]);
        assert!(r.u16_array().is_err());
    }
}
