//! `SDIO_GetExtDeviceInfo` (0x9202) reply.
//!
//! Layout: `u16` extension version, then two PTP `u16` arrays (each a `u32`
//! count followed by the codes): device properties, then controls.

use super::model::ProtocolVersion;
use crate::codes::PropCode;
use crate::error::Result;
use crate::ptp::Reader;

/// The camera's extended device info.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct ExtDeviceInfo {
    /// The protocol version the camera speaks.
    pub version: ProtocolVersion,
    /// Property codes the camera lists.
    pub properties: Vec<PropCode>,
    /// Control codes the camera lists.
    pub controls: Vec<PropCode>,
}

impl ExtDeviceInfo {
    /// Parse the data phase. Missing lists are treated as empty.
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut r = Reader::new(data);
        let version = ProtocolVersion::from_raw(r.u16()?);
        let properties = if r.is_empty() {
            Vec::new()
        } else {
            r.u16_array()?
        };
        let controls = if r.is_empty() {
            Vec::new()
        } else {
            r.u16_array()?
        };
        if !r.is_empty() {
            tracing::warn!(
                bytes = r.remaining(),
                "trailing bytes in SDIO_GetExtDeviceInfo reply"
            );
        }
        Ok(Self {
            version,
            properties: properties.into_iter().map(PropCode).collect(),
            controls: controls.into_iter().map(PropCode).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The data phase observed from the RX100 IV (fw 1.30).
    pub(crate) const RX100M4_9202: &[u8] = &[
        0xc8, 0x00, 0x1e, 0x00, 0x00, 0x00, 0x04, 0x50, 0x05, 0x50, 0x07, 0x50, 0x0a, 0x50, 0x0b,
        0x50, 0x0c, 0x50, 0x0e, 0x50, 0x10, 0x50, 0x13, 0x50, 0x00, 0xd2, 0x01, 0xd2, 0x03, 0xd2,
        0x0d, 0xd2, 0x0e, 0xd2, 0x0f, 0xd2, 0x10, 0xd2, 0x1c, 0xd2, 0x11, 0xd2, 0x13, 0xd2, 0x1e,
        0xd2, 0x1b, 0xd2, 0x1d, 0xd2, 0x1f, 0xd2, 0x17, 0xd2, 0x19, 0xd2, 0x12, 0xd2, 0x21, 0xd2,
        0x14, 0xd2, 0x15, 0xd2, 0x20, 0xd2, 0x06, 0x00, 0x00, 0x00, 0xc1, 0xd2, 0xc2, 0xd2, 0xc3,
        0xd2, 0xc8, 0xd2, 0xc5, 0xd2, 0xc7, 0xd2,
    ];

    #[test]
    fn parses_observed_rx100m4_reply() {
        let e = ExtDeviceInfo::parse(RX100M4_9202).unwrap();
        assert_eq!(e.version, ProtocolVersion::V2);
        assert_eq!(e.properties.len(), 30);
        assert_eq!(e.properties[0], PropCode(0x5004));
        assert_eq!(
            e.controls,
            [0xd2c1, 0xd2c2, 0xd2c3, 0xd2c8, 0xd2c5, 0xd2c7].map(PropCode)
        );
    }

    #[test]
    fn version_only_reply_is_accepted() {
        let e = ExtDeviceInfo::parse(&[0x2c, 0x01]).unwrap();
        assert_eq!(e.version, ProtocolVersion::V3);
        assert!(e.properties.is_empty());
    }
}
