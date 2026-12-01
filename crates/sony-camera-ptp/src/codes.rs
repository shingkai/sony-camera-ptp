//! PTP code newtypes: operations, responses, events, properties, object handles.
//!
//! These are newtypes rather than enums: the set of codes is open-ended,
//! unknown codes must round-trip losslessly, and adding a constant is never a
//! breaking change. Only the codes this crate uses get constants; every Sony
//! property, control and event has a name in [`crate::sony::names`].
//!
//! Standard codes are from ISO 15740. Sony codes are from Sony's Camera
//! Control PTP 2 and PTP 3 references.

use core::fmt;

macro_rules! code_newtype {
    (
        $(#[$meta:meta])*
        $name:ident($inner:ty), width = $w:literal;
        $( $(#[$cmeta:meta])* $const:ident = $val:literal => $label:literal; )*
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
        #[cfg_attr(feature = "serde", serde(transparent))]
        pub struct $name(pub $inner);

        impl $name {
            $( $(#[$cmeta])* pub const $const: Self = Self($val); )*

            /// Wrap a raw code.
            pub const fn new(raw: $inner) -> Self {
                Self(raw)
            }

            /// The raw code.
            pub const fn get(self) -> $inner {
                self.0
            }

            /// A human-readable name, when the code is known to this crate.
            pub fn name(self) -> Option<&'static str> {
                match self.0 {
                    $( $val => Some($label), )*
                    _ => None,
                }
            }
        }

        impl From<$inner> for $name {
            fn from(raw: $inner) -> Self {
                Self(raw)
            }
        }

        impl From<$name> for $inner {
            fn from(code: $name) -> Self {
                code.0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                match self.name() {
                    Some(n) => write!(f, "{}(0x{:0w$X} {})", stringify!($name), self.0, n, w = $w),
                    None => write!(f, "{}(0x{:0w$X})", stringify!($name), self.0, w = $w),
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                match self.name() {
                    Some(n) => write!(f, "0x{:0w$X} ({})", self.0, n, w = $w),
                    None => write!(f, "0x{:0w$X}", self.0, w = $w),
                }
            }
        }
    };
}

code_newtype! {
    /// A PTP operation code.
    OpCode(u16), width = 4;
    /// ISO 15740 GetDeviceInfo.
    GET_DEVICE_INFO = 0x1001 => "GetDeviceInfo";
    /// ISO 15740 OpenSession.
    OPEN_SESSION = 0x1002 => "OpenSession";
    /// ISO 15740 CloseSession.
    CLOSE_SESSION = 0x1003 => "CloseSession";
    /// ISO 15740 GetStorageIDs.
    GET_STORAGE_IDS = 0x1004 => "GetStorageIDs";
    /// ISO 15740 GetObjectInfo.
    GET_OBJECT_INFO = 0x1008 => "GetObjectInfo";
    /// ISO 15740 GetObject.
    GET_OBJECT = 0x1009 => "GetObject";
    /// ISO 15740 GetThumb (Sony cameras never have thumbnails in remote mode).
    GET_THUMB = 0x100A => "GetThumb";
    /// ISO 15740 GetPartialObject.
    GET_PARTIAL_OBJECT = 0x101B => "GetPartialObject";
    /// Sony SDIO_Connect: authentication handshake (params: phase, 0, 0;
    /// data: 8 bytes).
    SDIO_CONNECT = 0x9201 => "SDIO_Connect";
    /// Sony SDIO_GetExtDeviceInfo: protocol version, property and control
    /// lists (param 1: initiator version; v3 param 2: extended-code flag).
    SDIO_GET_EXT_DEVICE_INFO = 0x9202 => "SDIO_GetExtDeviceInfo";
    /// Sony SDIO_SetExtDevicePropValue (param: property code; data: value).
    SDIO_SET_EXT_DEVICE_PROP_VALUE = 0x9205 => "SDIO_SetExtDevicePropValue";
    /// Sony SDIO_ControlDevice (param: control code; data: control value).
    SDIO_CONTROL_DEVICE = 0x9207 => "SDIO_ControlDevice";
    /// Sony SDIO_GetAllExtDevicePropInfo: every property and control
    /// descriptor (v3 param 1: differences only; param 2: extended codes).
    SDIO_GET_ALL_EXT_DEVICE_PROP_INFO = 0x9209 => "SDIO_GetAllExtDevicePropInfo";
    /// Sony (v3) SDIO_GetVendorCodeVersion.
    SDIO_GET_VENDOR_CODE_VERSION = 0x9216 => "SDIO_GetVendorCodeVersion";
}

code_newtype! {
    /// A PTP response code.
    ResponseCode(u16), width = 4;
    /// Operation completed.
    OK = 0x2001 => "OK";
    /// General error.
    GENERAL_ERROR = 0x2002 => "GeneralError";
    /// Session not open.
    SESSION_NOT_OPEN = 0x2003 => "SessionNotOpen";
    /// Invalid transaction ID.
    INVALID_TRANSACTION_ID = 0x2004 => "InvalidTransactionID";
    /// Operation not supported.
    OPERATION_NOT_SUPPORTED = 0x2005 => "OperationNotSupported";
    /// Parameter not supported.
    PARAMETER_NOT_SUPPORTED = 0x2006 => "ParameterNotSupported";
    /// Incomplete transfer.
    INCOMPLETE_TRANSFER = 0x2007 => "IncompleteTransfer";
    /// Invalid storage ID.
    INVALID_STORAGE_ID = 0x2008 => "InvalidStorageID";
    /// Invalid object handle.
    INVALID_OBJECT_HANDLE = 0x2009 => "InvalidObjectHandle";
    /// Device property not supported.
    DEVICE_PROP_NOT_SUPPORTED = 0x200A => "DevicePropNotSupported";
    /// Invalid object format code.
    INVALID_OBJECT_FORMAT_CODE = 0x200B => "InvalidObjectFormatCode";
    /// Store full.
    STORE_FULL = 0x200C => "StoreFull";
    /// Object write-protected.
    OBJECT_WRITE_PROTECTED = 0x200D => "ObjectWriteProtected";
    /// Store read-only.
    STORE_READ_ONLY = 0x200E => "StoreReadOnly";
    /// Access denied.
    ACCESS_DENIED = 0x200F => "AccessDenied";
    /// No thumbnail present.
    NO_THUMBNAIL_PRESENT = 0x2010 => "NoThumbnailPresent";
    /// Self test failed.
    SELF_TEST_FAILED = 0x2011 => "SelfTestFailed";
    /// Partial deletion.
    PARTIAL_DELETION = 0x2012 => "PartialDeletion";
    /// Store not available.
    STORE_NOT_AVAILABLE = 0x2013 => "StoreNotAvailable";
    /// Specification by format unsupported.
    SPECIFICATION_BY_FORMAT_UNSUPPORTED = 0x2014 => "SpecificationByFormatUnsupported";
    /// No valid ObjectInfo.
    NO_VALID_OBJECT_INFO = 0x2015 => "NoValidObjectInfo";
    /// Invalid code format.
    INVALID_CODE_FORMAT = 0x2016 => "InvalidCodeFormat";
    /// Unknown vendor code.
    UNKNOWN_VENDOR_CODE = 0x2017 => "UnknownVendorCode";
    /// Capture already terminated.
    CAPTURE_ALREADY_TERMINATED = 0x2018 => "CaptureAlreadyTerminated";
    /// Device busy.
    DEVICE_BUSY = 0x2019 => "DeviceBusy";
    /// Invalid parent object.
    INVALID_PARENT_OBJECT = 0x201A => "InvalidParentObject";
    /// Invalid device property format.
    INVALID_DEVICE_PROP_FORMAT = 0x201B => "InvalidDevicePropFormat";
    /// Invalid device property value.
    INVALID_DEVICE_PROP_VALUE = 0x201C => "InvalidDevicePropValue";
    /// Invalid parameter.
    INVALID_PARAMETER = 0x201D => "InvalidParameter";
    /// Session already open.
    SESSION_ALREADY_OPEN = 0x201E => "SessionAlreadyOpen";
    /// Transaction cancelled.
    TRANSACTION_CANCELLED = 0x201F => "TransactionCancelled";
    /// Specification of destination unsupported.
    SPECIFICATION_OF_DESTINATION_UNSUPPORTED = 0x2020 => "SpecificationOfDestinationUnsupported";
    /// Sony: the initiator's protocol major version is lower than the
    /// camera's, or authentication failed for another reason.
    SONY_AUTHENTICATION_FAILED = 0xA101 => "SonyAuthenticationFailed";
    /// Sony: password too long.
    SONY_PASSWORD_LENGTH_OVER_MAX = 0xA102 => "SonyPasswordLengthOverMax";
    /// Sony: password has an invalid character.
    SONY_PASSWORD_INVALID_CHARACTER = 0xA103 => "SonyPasswordInvalidCharacter";
    /// Sony: invalid feature version.
    SONY_FEATURE_VERSION_INVALID = 0xA104 => "SonyFeatureVersionInvalid";
    /// Sony: the camera's temporary storage is full.
    SONY_TEMPORARY_STORAGE_FULL = 0xA105 => "SonyTemporaryStorageFull";
    /// Sony: camera status error.
    SONY_CAMERA_STATUS_ERROR = 0xA106 => "SonyCameraStatusError";
}

impl ResponseCode {
    /// Whether this is `OK`.
    pub const fn is_ok(self) -> bool {
        self.0 == Self::OK.0
    }
}

code_newtype! {
    /// A PTP event code.
    EventCode(u16), width = 4;
    /// Sony SDIE_ObjectAdded: a shot is ready to transfer (param 1: object
    /// handle). Older bodies don't send it for every shot: poll
    /// [`PropCode::SHOOTING_FILE_INFO`] instead.
    SONY_OBJECT_ADDED = 0xC201 => "SDIE_ObjectAdded";
    /// Sony SDIE_ObjectRemoved: a shot was transferred and is gone.
    SONY_OBJECT_REMOVED = 0xC202 => "SDIE_ObjectRemoved";
    /// Sony SDIE_DevicePropChanged: some property changed. It doesn't say
    /// which (the camera may still put a stale parameter in): re-read all.
    SONY_DEVICE_PROP_CHANGED = 0xC203 => "SDIE_DevicePropChanged";
}

code_newtype! {
    /// A device property or SDIO control code. Sony's properties and
    /// controls share one code space and both appear in
    /// `SDIO_GetAllExtDevicePropInfo`.
    PropCode(u16), width = 4;
    /// Compression setting / image quality (v2 only; v3 splits it up).
    COMPRESSION_SETTING = 0x5004 => "Compression Setting";
    /// White balance.
    WHITE_BALANCE = 0x5005 => "White Balance";
    /// F-number × 100. v2: read-only, set by stepping the control of the same code.
    F_NUMBER = 0x5007 => "F-Number";
    /// Focus mode.
    FOCUS_MODE = 0x500A => "Focus Mode";
    /// Exposure metering mode.
    EXPOSURE_METERING_MODE = 0x500B => "Exposure Metering Mode";
    /// Flash mode.
    FLASH_MODE = 0x500C => "Flash Mode";
    /// Exposure program mode (mode dial).
    EXPOSURE_PROGRAM_MODE = 0x500E => "Exposure Program Mode";
    /// Exposure compensation, EV × 1000. v2: read-only, stepped.
    EXPOSURE_BIAS_COMPENSATION = 0x5010 => "Exposure Bias Compensation";
    /// Drive mode.
    STILL_CAPTURE_MODE = 0x5013 => "Still Capture Mode";
    /// Flash compensation, EV × 1000. v2: read-only, stepped.
    FLASH_COMPENSATION = 0xD200 => "Flash Compensation";
    /// Shutter speed: `numerator << 16 | denominator`, `0` = bulb,
    /// `0xFFFFFFFF` = nothing to display. v2: read-only, stepped.
    SHUTTER_SPEED = 0xD20D => "Shutter Speed";
    /// Battery level indicator.
    BATTERY_LEVEL_INDICATOR = 0xD20E => "Battery Level Indicator";
    /// Focus indication.
    FOCUS_INDICATION = 0xD213 => "Focus Indication";
    /// Predicted maximum file size of the next shot.
    PREDICTED_MAX_FILE_SIZE = 0xD214 => "Predicted Maximum File Size";
    /// Shooting file info: shots waiting in camera memory.
    SHOOTING_FILE_INFO = 0xD215 => "Shooting File Info";
    /// Battery remaining, percent (`-1` unknown).
    BATTERY_REMAINING = 0xD218 => "Battery Remaining";
    /// ISO: bits 0-23 value (`0xFFFFFF` auto), bits 24-27 mode, bits 28-31
    /// extension. v2: read-only, stepped.
    ISO_SENSITIVITY = 0xD21E => "ISO Sensitivity";
    /// Live view status.
    LIVE_VIEW_STATUS = 0xD221 => "Live View Status";
    /// v3 Position Key Setting: `0` camera dial priority, `1` PC Remote
    /// setting priority (reset to `0` when the session closes).
    POSITION_KEY_SETTING = 0xD25A => "Position Key Setting";
    /// Still image save destination.
    STILL_IMAGE_SAVE_DESTINATION = 0xD222 => "Still Image Save Destination";
    /// Near/Far (focus drive) enable status.
    NEAR_FAR_ENABLE_STATUS = 0xD235 => "Near/Far Enable Status";
    /// Control: shutter half-release (S1) button.
    S1_BUTTON = 0xD2C1 => "Shutter Half-Release (S1) Button";
    /// Control: shutter release (S2) button.
    S2_BUTTON = 0xD2C2 => "Shutter Release (S2) Button";
    /// Control: AEL button.
    AEL_BUTTON = 0xD2C3 => "AEL Button";
    /// Control (v2): AFL button.
    AFL_BUTTON = 0xD2C4 => "AFL Button";
    /// Control: release lock.
    RELEASE_LOCK = 0xD2C5 => "Release Lock";
    /// Control (v2): request one shot (single drive mode).
    REQUEST_ONE_SHOOTING = 0xD2C7 => "RequestOneShooting";
    /// Control: movie record button (hold).
    MOVIE_REC_BUTTON = 0xD2C8 => "Movie Rec Button (Hold)";
    /// Control: Near/Far focus drive, signed step −7..7.
    NEAR_FAR = 0xD2D1 => "Near/Far";
    /// Control (v3): S1 and S2 together (one shot).
    S1_AND_S2_BUTTON = 0xD2E6 => "S1 & S2 Button";
}

code_newtype! {
    /// A PTP object handle.
    ObjectHandle(u32), width = 8;
    /// Sony: the oldest shot waiting in camera memory. Valid while
    /// Shooting File Info has its top bit set.
    SONY_SHOT = 0xFFFF_C001 => "SonyShot";
    /// Sony: the current live-view frame. Valid while Live View Status is
    /// enabled.
    SONY_LIVE_VIEW = 0xFFFF_C002 => "SonyLiveView";
}
