//! ISO 15740 datasets: DeviceInfo and ObjectInfo.

use super::reader::Reader;
use crate::codes::{EventCode, OpCode, PropCode};
use crate::error::Result;

/// The PTP `DeviceInfo` dataset (ISO 15740).
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct DeviceInfo {
    /// PTP standard version (e.g. 100 = 1.00).
    pub standard_version: u16,
    /// Vendor extension ID (Sony = `0x00000011`).
    pub vendor_extension_id: u32,
    /// Vendor extension version.
    pub vendor_extension_version: u16,
    /// Vendor extension description.
    pub vendor_extension_desc: String,
    /// Functional mode.
    pub functional_mode: u16,
    /// Operations the device supports.
    pub operations_supported: Vec<OpCode>,
    /// Events the device supports.
    pub events_supported: Vec<EventCode>,
    /// Device properties the device supports.
    pub device_properties_supported: Vec<PropCode>,
    /// Capture formats.
    pub capture_formats: Vec<u16>,
    /// Image formats.
    pub image_formats: Vec<u16>,
    /// Manufacturer.
    pub manufacturer: String,
    /// Model, e.g. `DSC-RX100M4`.
    pub model: String,
    /// Device (firmware) version string.
    pub device_version: String,
    /// Serial number.
    pub serial_number: String,
}

impl DeviceInfo {
    /// Parse from a GetDeviceInfo data phase.
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut r = Reader::new(data);
        Ok(Self {
            standard_version: r.u16()?,
            vendor_extension_id: r.u32()?,
            vendor_extension_version: r.u16()?,
            vendor_extension_desc: r.ptp_string()?,
            functional_mode: r.u16()?,
            operations_supported: r.u16_array()?.into_iter().map(OpCode).collect(),
            events_supported: r.u16_array()?.into_iter().map(EventCode).collect(),
            device_properties_supported: r.u16_array()?.into_iter().map(PropCode).collect(),
            capture_formats: r.u16_array()?,
            image_formats: r.u16_array()?,
            manufacturer: r.ptp_string()?,
            model: r.ptp_string()?,
            device_version: r.ptp_string()?,
            serial_number: r.ptp_string()?,
        })
    }

    /// Whether the device reports support for `op`.
    pub fn supports_operation(&self, op: OpCode) -> bool {
        self.operations_supported.contains(&op)
    }

    /// Encode back into a GetDeviceInfo data phase (used by tests and trace
    /// redaction).
    #[cfg_attr(not(any(test, feature = "trace")), allow(dead_code))]
    pub(crate) fn encode(&self) -> Vec<u8> {
        use super::reader::{Writer, write_ptp_string};
        let mut w = Writer::default();
        w.u16(self.standard_version)
            .u32(self.vendor_extension_id)
            .u16(self.vendor_extension_version);
        write_ptp_string(&mut w, &self.vendor_extension_desc);
        w.u16(self.functional_mode);
        w.u16_array(
            &self
                .operations_supported
                .iter()
                .map(|c| c.0)
                .collect::<Vec<_>>(),
        );
        w.u16_array(
            &self
                .events_supported
                .iter()
                .map(|c| c.0)
                .collect::<Vec<_>>(),
        );
        w.u16_array(
            &self
                .device_properties_supported
                .iter()
                .map(|c| c.0)
                .collect::<Vec<_>>(),
        );
        w.u16_array(&self.capture_formats);
        w.u16_array(&self.image_formats);
        for s in [
            &self.manufacturer,
            &self.model,
            &self.device_version,
            &self.serial_number,
        ] {
            write_ptp_string(&mut w, s);
        }
        w.buf
    }
}

/// The PTP `ObjectInfo` dataset (ISO 15740).
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
#[allow(missing_docs)]
pub struct ObjectInfo {
    pub storage_id: u32,
    pub object_format: u16,
    pub protection_status: u16,
    pub object_compressed_size: u32,
    pub thumb_format: u16,
    pub thumb_compressed_size: u32,
    pub thumb_pix_width: u32,
    pub thumb_pix_height: u32,
    pub image_pix_width: u32,
    pub image_pix_height: u32,
    pub image_bit_depth: u32,
    pub parent_object: u32,
    pub association_type: u16,
    pub association_desc: u32,
    pub sequence_number: u32,
    pub filename: String,
    pub capture_date: String,
    pub modification_date: String,
    pub keywords: String,
}

impl ObjectInfo {
    /// Parse from a GetObjectInfo data phase.
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut r = Reader::new(data);
        Ok(Self {
            storage_id: r.u32()?,
            object_format: r.u16()?,
            protection_status: r.u16()?,
            object_compressed_size: r.u32()?,
            thumb_format: r.u16()?,
            thumb_compressed_size: r.u32()?,
            thumb_pix_width: r.u32()?,
            thumb_pix_height: r.u32()?,
            image_pix_width: r.u32()?,
            image_pix_height: r.u32()?,
            image_bit_depth: r.u32()?,
            parent_object: r.u32()?,
            association_type: r.u16()?,
            association_desc: r.u32()?,
            sequence_number: r.u32()?,
            filename: r.ptp_string()?,
            capture_date: r.ptp_string()?,
            modification_date: r.ptp_string()?,
            keywords: r.ptp_string()?,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn sample_device_info() -> DeviceInfo {
        DeviceInfo {
            standard_version: 100,
            vendor_extension_id: 0x11,
            vendor_extension_version: 100,
            vendor_extension_desc: "Sony PTP Extensions".into(),
            functional_mode: 0,
            operations_supported: vec![
                OpCode::GET_DEVICE_INFO,
                OpCode::OPEN_SESSION,
                OpCode::CLOSE_SESSION,
                OpCode::SDIO_CONNECT,
                OpCode::SDIO_GET_EXT_DEVICE_INFO,
            ],
            events_supported: vec![],
            device_properties_supported: vec![],
            capture_formats: vec![],
            image_formats: vec![],
            manufacturer: "Sony Corporation".into(),
            model: "DSC-RX100M4".into(),
            device_version: "1.0".into(),
            serial_number: "0000000000000000TESTSERIAL000000".into(),
        }
    }

    #[test]
    fn device_info_round_trip() {
        let di = sample_device_info();
        assert_eq!(DeviceInfo::parse(&di.encode()).unwrap(), di);
    }

    #[test]
    fn truncated_device_info_is_an_error() {
        let bytes = sample_device_info().encode();
        for cut in 0..bytes.len() {
            assert!(DeviceInfo::parse(&bytes[..cut]).is_err(), "cut at {cut}");
        }
    }
}
