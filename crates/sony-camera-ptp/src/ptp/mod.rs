//! Generic PTP (ISO 15740) data: a bounds-checked reader, values and datasets.

mod dataset;
mod reader;
mod value;

pub use dataset::{DeviceInfo, ObjectInfo};
pub use reader::{MAX_ARRAY_LEN, Reader};
pub use value::{DataType, PtpValue, ScalarType};

#[cfg(test)]
pub(crate) use reader::Writer;

#[cfg(all(test, feature = "trace"))]
pub(crate) use dataset::tests::sample_device_info;
