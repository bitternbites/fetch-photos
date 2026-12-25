//! PTP operation codes and datasets (DeviceInfo, ObjectInfo), declared with deku.

use deku::prelude::*;

pub mod op {
    pub const GET_DEVICE_INFO: u16 = 0x1001;
    pub const OPEN_SESSION: u16 = 0x1002;
    pub const CLOSE_SESSION: u16 = 0x1003;
    pub const GET_STORAGE_IDS: u16 = 0x1004;
    pub const GET_OBJECT_HANDLES: u16 = 0x1007;
    pub const GET_OBJECT_INFO: u16 = 0x1008;
    pub const GET_OBJECT: u16 = 0x1009;
    pub const GET_THUMB: u16 = 0x100A;
    pub const DELETE_OBJECT: u16 = 0x100B;
    pub const GET_PARTIAL_OBJECT: u16 = 0x101B;

    // Sony vendor extensions ("SDIO"), as seen on the ZV-E10.
    pub const SDIO_CONNECT: u16 = 0x9201;
    pub const SDIO_GET_EXT_DEVICE_INFO: u16 = 0x9202;
    pub const SDIO_CONTROL_DEVICE: u16 = 0x9207;
    pub const SDIO_OPEN_SESSION: u16 = 0x9210;
    pub const SDIO_SET_CONTENTS_TRANSFER_MODE: u16 = 0x9212;
    pub const SDIO_GET_PARTIAL_LARGE_OBJECT: u16 = 0x9219;
}

pub mod rc {
    pub const OK: u16 = 0x2001;
    pub const OPERATION_NOT_SUPPORTED: u16 = 0x2005;
    pub const SESSION_ALREADY_OPEN: u16 = 0x201E;
    pub const STORE_NOT_AVAILABLE: u16 = 0x2013;
    pub const DEVICE_BUSY: u16 = 0x2019;
    pub const STORE_READ_ONLY: u16 = 0x200E;
    pub const ACCESS_DENIED: u16 = 0x200F;
    pub const OBJECT_WRITE_PROTECTED: u16 = 0x200D;
}

pub const FORMAT_ASSOCIATION: u16 = 0x3001;

/// Parses a dataset, returning it and the bytes left after it.
fn parse_prefix<'a, T: DekuContainerRead<'a>>(b: &'a [u8]) -> Option<(&'a [u8], T)> {
    let ((rest, _bits), v) = T::from_bytes((b, 0)).ok()?;
    Some((rest, v))
}

/// PTP string: u8 count of UTF-16LE units including the terminator, then the units.
#[derive(Debug, Clone, Default, PartialEq, DekuRead, DekuWrite)]
#[deku(endian = "endian", ctx = "endian: deku::ctx::Endian", ctx_default = "deku::ctx::Endian::Little")]
pub struct PtpString {
    count: u8,
    #[deku(count = "count")]
    units: Vec<u16>,
}

impl PtpString {
    pub fn new(s: &str) -> PtpString {
        if s.is_empty() {
            return PtpString::default();
        }
        let units: Vec<u16> = s.encode_utf16().take(254).chain(std::iter::once(0)).collect();
        PtpString { count: units.len() as u8, units }
    }
}

impl std::fmt::Display for PtpString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let units: Vec<u16> = self.units.iter().copied().take_while(|&u| u != 0).collect();
        f.write_str(&String::from_utf16_lossy(&units))
    }
}

/// PTP array of u16: u32 count, then the elements.
#[derive(Debug, Clone, Default, PartialEq, DekuRead, DekuWrite)]
#[deku(endian = "endian", ctx = "endian: deku::ctx::Endian", ctx_default = "deku::ctx::Endian::Little")]
pub struct U16Array {
    #[deku(assert = "*count <= 100_000")]
    count: u32,
    #[deku(count = "count")]
    pub items: Vec<u16>,
}

impl U16Array {
    pub fn new(items: &[u16]) -> U16Array {
        U16Array { count: items.len() as u32, items: items.to_vec() }
    }
}

/// PTP array of u32: u32 count, then the elements.
#[derive(Debug, Clone, Default, PartialEq, DekuRead, DekuWrite)]
#[deku(endian = "endian", ctx = "endian: deku::ctx::Endian", ctx_default = "deku::ctx::Endian::Little")]
pub struct U32Array {
    #[deku(assert = "*count <= 1_000_000")]
    count: u32,
    #[deku(count = "count")]
    pub items: Vec<u32>,
}

impl U32Array {
    pub fn new(items: &[u32]) -> U32Array {
        U32Array { count: items.len() as u32, items: items.to_vec() }
    }
}

pub fn parse_u32_array(b: &[u8]) -> Vec<u32> {
    parse_prefix::<U32Array>(b).map(|(_, a)| a.items).unwrap_or_default()
}

/// DeviceInfo dataset (PTP 5.5.1) up to the model; the optional strings after it
/// (device version, serial number) are read separately.
#[derive(Debug, Clone, Default, PartialEq, DekuRead, DekuWrite)]
#[deku(endian = "little")]
pub struct DeviceInfoDataset {
    pub standard_version: u16,
    pub vendor_extension_id: u32,
    pub vendor_extension_version: u16,
    pub vendor_extension_desc: PtpString,
    pub functional_mode: u16,
    pub operations: U16Array,
    pub events: U16Array,
    pub device_properties: U16Array,
    pub capture_formats: U16Array,
    pub image_formats: U16Array,
    pub manufacturer: PtpString,
    pub model: PtpString,
}

#[derive(Debug, Clone, Default)]
pub struct DeviceInfo {
    pub vendor_extension_id: u32,
    pub operations: Vec<u16>,
    pub manufacturer: String,
    pub model: String,
    pub device_version: String,
}

impl DeviceInfo {
    pub fn parse(b: &[u8]) -> Option<DeviceInfo> {
        let (rest, d) = parse_prefix::<DeviceInfoDataset>(b)?;
        let device_version = parse_prefix::<PtpString>(rest).map(|(_, s)| s.to_string()).unwrap_or_default();
        Some(DeviceInfo {
            vendor_extension_id: d.vendor_extension_id,
            operations: d.operations.items,
            manufacturer: d.manufacturer.to_string(),
            model: d.model.to_string(),
            device_version,
        })
    }

    pub fn supports(&self, op: u16) -> bool {
        self.operations.contains(&op)
    }
}

/// ObjectInfo dataset (PTP 5.5.2) up to the filename; the dates after it are read
/// separately, since some cameras end the dataset early.
#[derive(Debug, Clone, Default, PartialEq, DekuRead, DekuWrite)]
#[deku(endian = "little")]
pub struct ObjectInfoDataset {
    pub storage_id: u32,
    pub format: u16,
    pub protection_status: u16,
    pub compressed_size: u32,
    pub thumb_format: u16,
    pub thumb_compressed_size: u32,
    pub thumb_width: u32,
    pub thumb_height: u32,
    pub image_width: u32,
    pub image_height: u32,
    pub image_bit_depth: u32,
    pub parent: u32,
    pub association_type: u16,
    pub association_desc: u32,
    pub sequence_number: u32,
    pub filename: PtpString,
}

#[derive(Debug, Clone, Default)]
pub struct ObjectInfo {
    pub storage_id: u32,
    pub format: u16,
    pub compressed_size: u32,
    pub thumb_format: u16,
    pub thumb_size: u32,
    pub image_width: u32,
    pub image_height: u32,
    pub parent: u32,
    pub filename: String,
    pub capture_date: String,
    pub modification_date: String,
}

impl ObjectInfo {
    pub fn parse(b: &[u8]) -> Option<ObjectInfo> {
        let (rest, d) = parse_prefix::<ObjectInfoDataset>(b)?;
        let (rest, capture_date) = match parse_prefix::<PtpString>(rest) {
            Some((r, s)) => (r, s.to_string()),
            None => (rest, String::new()),
        };
        let modification_date = parse_prefix::<PtpString>(rest).map(|(_, s)| s.to_string()).unwrap_or_default();
        Some(ObjectInfo {
            storage_id: d.storage_id,
            format: d.format,
            compressed_size: d.compressed_size,
            thumb_format: d.thumb_format,
            thumb_size: d.thumb_compressed_size,
            image_width: d.image_width,
            image_height: d.image_height,
            parent: d.parent,
            filename: d.filename.to_string(),
            capture_date,
            modification_date,
        })
    }

    pub fn is_folder(&self) -> bool {
        self.format == FORMAT_ASSOCIATION
    }

    /// Size is unknown when the camera reports 0xFFFFFFFF (files of 4 GB or more).
    pub fn size_known(&self) -> bool {
        self.compressed_size != u32::MAX
    }
}

fn json_escape(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

impl ObjectInfo {
    pub fn to_json(&self, handle: u32) -> String {
        let mut s = String::new();
        s.push_str(&format!("{{\"handle\":{handle},\"storage\":{},", self.storage_id));
        s.push_str(&format!("\"format\":{},\"size\":{},", self.format, self.compressed_size));
        s.push_str(&format!("\"sizeKnown\":{},\"thumbSize\":{},", self.size_known(), self.thumb_size));
        s.push_str(&format!("\"width\":{},\"height\":{},", self.image_width, self.image_height));
        s.push_str(&format!("\"folder\":{},\"filename\":", self.is_folder()));
        json_escape(&self.filename, &mut s);
        s.push_str(",\"captureDate\":");
        json_escape(&self.capture_date, &mut s);
        s.push('}');
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object_info_bytes() -> Vec<u8> {
        let mut b = ObjectInfoDataset {
            storage_id: 0x0001_0001,
            format: 0x3801,
            compressed_size: 123456,
            thumb_format: 0x3808,
            thumb_compressed_size: 5000,
            thumb_width: 160,
            thumb_height: 120,
            image_width: 6000,
            image_height: 4000,
            image_bit_depth: 24,
            parent: 7,
            filename: PtpString::new("DSC01234.JPG"),
            ..Default::default()
        }
        .to_bytes()
        .unwrap();
        b.extend(PtpString::new("20261225T101500").to_bytes().unwrap());
        b.extend(PtpString::new("").to_bytes().unwrap());
        b
    }

    #[test]
    fn parses_object_info() {
        let b = object_info_bytes();
        // Same layout as the spec: 52 fixed bytes, then the filename.
        assert_eq!(b[52], 13);
        let oi = ObjectInfo::parse(&b).unwrap();
        assert_eq!(oi.filename, "DSC01234.JPG");
        assert_eq!(oi.compressed_size, 123456);
        assert_eq!(oi.parent, 7);
        assert_eq!(oi.capture_date, "20261225T101500");
        assert!(oi.to_json(33).contains("\"filename\":\"DSC01234.JPG\""));
    }

    #[test]
    fn object_info_without_dates_still_parses() {
        let b = object_info_bytes();
        let oi = ObjectInfo::parse(&b[..52 + 1 + 26]).unwrap();
        assert_eq!(oi.filename, "DSC01234.JPG");
        assert_eq!(oi.capture_date, "");
    }

    #[test]
    fn rejects_huge_array_counts() {
        let mut b = u32::MAX.to_le_bytes().to_vec();
        b.extend([0; 8]);
        assert!(parse_u32_array(&b).is_empty());
        assert_eq!(parse_u32_array(&U32Array::new(&[33, 34]).to_bytes().unwrap()), vec![33, 34]);
    }
}
