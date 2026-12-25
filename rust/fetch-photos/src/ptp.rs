//! PTP operation codes and dataset parsing (DeviceInfo, ObjectInfo).

pub mod op {
    pub const GET_DEVICE_INFO: u16 = 0x1001;
    pub const OPEN_SESSION: u16 = 0x1002;
    pub const CLOSE_SESSION: u16 = 0x1003;
    pub const GET_STORAGE_IDS: u16 = 0x1004;
    pub const GET_OBJECT_HANDLES: u16 = 0x1007;
    pub const GET_OBJECT_INFO: u16 = 0x1008;
    pub const GET_OBJECT: u16 = 0x1009;
    pub const GET_THUMB: u16 = 0x100A;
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
}

pub const FORMAT_ASSOCIATION: u16 = 0x3001;

/// Cursor over a little-endian PTP dataset.
pub struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(b: &'a [u8]) -> Self {
        Reader { b, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.b.get(self.pos..self.pos + n)?;
        self.pos += n;
        Some(s)
    }

    pub fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|s| s[0])
    }
    pub fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|s| u16::from_le_bytes([s[0], s[1]]))
    }
    pub fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }

    /// PTP string: u8 count of UTF-16 units including the terminator, then the units.
    pub fn string(&mut self) -> Option<String> {
        let n = self.u8()? as usize;
        if n == 0 {
            return Some(String::new());
        }
        let raw = self.take(n * 2)?;
        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        Some(String::from_utf16_lossy(&units))
    }

    pub fn array_u16(&mut self) -> Option<Vec<u16>> {
        let n = self.u32()? as usize;
        if n > 100_000 {
            return None;
        }
        (0..n).map(|_| self.u16()).collect()
    }

    pub fn array_u32(&mut self) -> Option<Vec<u32>> {
        let n = self.u32()? as usize;
        if n > 1_000_000 {
            return None;
        }
        (0..n).map(|_| self.u32()).collect()
    }
}

pub fn parse_u32_array(b: &[u8]) -> Vec<u32> {
    Reader::new(b).array_u32().unwrap_or_default()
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
        let mut r = Reader::new(b);
        let _standard_version = r.u16()?;
        let vendor_extension_id = r.u32()?;
        let _vendor_ext_version = r.u16()?;
        let _vendor_ext_desc = r.string()?;
        let _functional_mode = r.u16()?;
        let operations = r.array_u16()?;
        let _events = r.array_u16()?;
        let _props = r.array_u16()?;
        let _capture_formats = r.array_u16()?;
        let _image_formats = r.array_u16()?;
        let manufacturer = r.string()?;
        let model = r.string()?;
        let device_version = r.string().unwrap_or_default();
        Some(DeviceInfo { vendor_extension_id, operations, manufacturer, model, device_version })
    }

    pub fn supports(&self, op: u16) -> bool {
        self.operations.contains(&op)
    }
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
        let mut r = Reader::new(b);
        let storage_id = r.u32()?;
        let format = r.u16()?;
        let _protection = r.u16()?;
        let compressed_size = r.u32()?;
        let thumb_format = r.u16()?;
        let thumb_size = r.u32()?;
        let _thumb_w = r.u32()?;
        let _thumb_h = r.u32()?;
        let image_width = r.u32()?;
        let image_height = r.u32()?;
        let _bit_depth = r.u32()?;
        let parent = r.u32()?;
        let _assoc_type = r.u16()?;
        let _assoc_desc = r.u32()?;
        let _seq = r.u32()?;
        let filename = r.string()?;
        let capture_date = r.string().unwrap_or_default();
        let modification_date = r.string().unwrap_or_default();
        Some(ObjectInfo {
            storage_id,
            format,
            compressed_size,
            thumb_format,
            thumb_size,
            image_width,
            image_height,
            parent,
            filename,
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

    fn ptp_string(s: &str) -> Vec<u8> {
        let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
        let mut v = vec![units.len() as u8];
        for u in units {
            v.extend_from_slice(&u.to_le_bytes());
        }
        v
    }

    #[test]
    fn parses_object_info() {
        let mut b = Vec::new();
        b.extend_from_slice(&0x0001_0001u32.to_le_bytes());
        b.extend_from_slice(&0x3801u16.to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        b.extend_from_slice(&123456u32.to_le_bytes());
        b.extend_from_slice(&0x3808u16.to_le_bytes());
        b.extend_from_slice(&5000u32.to_le_bytes());
        for v in [160u32, 120, 6000, 4000, 24, 7] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&0u16.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend(ptp_string("DSC01234.JPG"));
        b.extend(ptp_string("20261225T101500"));
        b.extend(ptp_string(""));
        let oi = ObjectInfo::parse(&b).unwrap();
        assert_eq!(oi.filename, "DSC01234.JPG");
        assert_eq!(oi.compressed_size, 123456);
        assert_eq!(oi.parent, 7);
        assert!(oi.to_json(33).contains("\"filename\":\"DSC01234.JPG\""));
    }
}
