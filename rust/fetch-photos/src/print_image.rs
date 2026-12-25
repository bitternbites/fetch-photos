//! Turns a photo into the exact JPEG a SELPHY QX20 prints: upright, cropped to fill
//! the paper, at the size the printer expects. A Sony ARW is printed from the JPEG
//! preview embedded in it.

use deku::prelude::*;
use image::{codecs::jpeg::JpegEncoder, imageops::FilterType, DynamicImage, ImageDecoder};
use std::io::Cursor;

/// Paper sizes of the QX20, with the printer's code and the pixel size it prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Paper {
    /// Borderless card (54 × 85 mm sticker), portrait.
    #[default]
    Card,
    /// Borderless square (72 × 85 mm sticker).
    Square,
}

impl Paper {
    pub fn code(self) -> u16 {
        match self {
            Paper::Card => 18,
            Paper::Square => 17,
        }
    }

    pub fn pixels(self) -> (u32, u32) {
        match self {
            Paper::Card => (644, 826),
            Paper::Square => (848, 826),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum PrepareError {
    /// The file is neither a JPEG nor a TIFF-based RAW with a JPEG preview.
    Unsupported,
    NoPreview,
    Decode(String),
}

impl std::fmt::Display for PrepareError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PrepareError::Unsupported => f.write_str("不支援這種檔案，請選 JPEG 或 ARW"),
            PrepareError::NoPreview => f.write_str("這個 RAW 檔裡沒有可列印的預覽圖"),
            PrepareError::Decode(e) => write!(f, "讀不了這張照片：{e}"),
        }
    }
}

/// The bytes to decode: the file itself for a JPEG, the largest embedded JPEG for a RAW.
pub fn printable_jpeg(file: &[u8]) -> Result<&[u8], PrepareError> {
    if file.starts_with(&[0xFF, 0xD8]) {
        return Ok(file);
    }
    if file.starts_with(b"II*\0") || file.starts_with(b"MM\0*") {
        return largest_tiff_preview(file).ok_or(PrepareError::NoPreview);
    }
    Err(PrepareError::Unsupported)
}

/// Prepares `file` (JPEG or ARW) for `paper`: applies the EXIF orientation, turns a
/// landscape photo sideways for portrait paper, crops the middle to fill, resizes, and
/// encodes a JPEG.
pub fn prepare(file: &[u8], paper: Paper) -> Result<Vec<u8>, PrepareError> {
    let jpeg = printable_jpeg(file)?;
    let mut decoder = image::codecs::jpeg::JpegDecoder::new(Cursor::new(jpeg)).map_err(|e| PrepareError::Decode(e.to_string()))?;
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| PrepareError::Decode(e.to_string()))?;
    img.apply_orientation(orientation);
    let (w, h) = paper.pixels();
    let paper_portrait = h > w;
    if paper_portrait && img.width() > img.height() {
        img = img.rotate270();
    }
    let out = img.resize_to_fill(w, h, FilterType::Lanczos3).to_rgb8();
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, 95)
        .encode_image(&out)
        .map_err(|e| PrepareError::Decode(e.to_string()))?;
    Ok(bytes)
}

/// Width and height from a JPEG's start-of-frame marker.
pub fn jpeg_size(data: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    while i + 9 < data.len() {
        if data[i] != 0xFF {
            return None;
        }
        let marker = data[i + 1];
        let len = u16::from_be_bytes([data[i + 2], data[i + 3]]) as usize;
        if matches!(marker, 0xC0 | 0xC1 | 0xC2) {
            let h = u16::from_be_bytes([data[i + 5], data[i + 6]]) as u32;
            let w = u16::from_be_bytes([data[i + 7], data[i + 8]]) as u32;
            return Some((w, h));
        }
        i += 2 + len;
    }
    None
}

// ---------------------------------------------------------------- TIFF (ARW) previews

#[derive(Debug, DekuRead)]
#[deku(endian = "endian", ctx = "endian: deku::ctx::Endian")]
struct IfdEntry {
    tag: u16,
    kind: u16,
    count: u32,
    value: u32,
}

#[derive(Debug, DekuRead)]
#[deku(endian = "endian", ctx = "endian: deku::ctx::Endian")]
struct Ifd {
    #[allow(dead_code)]
    #[deku(assert = "*count <= 1000")]
    count: u16,
    #[deku(count = "count")]
    entries: Vec<IfdEntry>,
    next: u32,
}

const TAG_SUB_IFDS: u16 = 0x014A;
const TAG_EXIF_IFD: u16 = 0x8769;
const TAG_JPEG_OFFSET: u16 = 0x0201;
const TAG_JPEG_LENGTH: u16 = 0x0202;
const TAG_STRIP_OFFSETS: u16 = 0x0111;
const TAG_STRIP_BYTES: u16 = 0x0117;
const TYPE_LONG: u16 = 4;

/// The largest JPEG referenced from any IFD of a TIFF-based RAW file.
pub fn largest_tiff_preview(file: &[u8]) -> Option<&[u8]> {
    let endian = match &file[..2] {
        b"II" => deku::ctx::Endian::Little,
        b"MM" => deku::ctx::Endian::Big,
        _ => return None,
    };
    let read_u32 = |at: usize| -> Option<u32> {
        let b: [u8; 4] = file.get(at..at + 4)?.try_into().ok()?;
        Some(if endian == deku::ctx::Endian::Little { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    };
    let mut todo = vec![read_u32(4)?];
    let mut seen = std::collections::HashSet::new();
    let mut best: Option<&[u8]> = None;
    while let Some(off) = todo.pop() {
        if off == 0 || !seen.insert(off) || seen.len() > 64 {
            continue;
        }
        let Some(bytes) = file.get(off as usize..) else { continue };
        let mut cursor = Cursor::new(bytes);
        let mut reader = deku::reader::Reader::new(&mut cursor);
        let Ok(ifd) = Ifd::from_reader_with_ctx(&mut reader, endian) else { continue };
        let find = |tag: u16| ifd.entries.iter().find(|e| e.tag == tag);
        for (o, l) in [(TAG_JPEG_OFFSET, TAG_JPEG_LENGTH), (TAG_STRIP_OFFSETS, TAG_STRIP_BYTES)] {
            if let (Some(o), Some(l)) = (find(o), find(l)) {
                if o.count != 1 || l.count != 1 {
                    continue;
                }
                let (o, l) = (o.value as usize, l.value as usize);
                if let Some(jpeg) = file.get(o..o.saturating_add(l)) {
                    if jpeg.starts_with(&[0xFF, 0xD8]) && best.is_none_or(|b| jpeg.len() > b.len()) {
                        best = Some(jpeg);
                    }
                }
            }
        }
        for e in &ifd.entries {
            match e.tag {
                TAG_EXIF_IFD => todo.push(e.value),
                TAG_SUB_IFDS if e.kind == TYPE_LONG || e.kind == 13 => {
                    if e.count == 1 {
                        todo.push(e.value);
                    } else {
                        for i in 0..e.count.min(16) as usize {
                            if let Some(v) = read_u32(e.value as usize + 4 * i) {
                                todo.push(v);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        todo.push(ifd.next);
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn photo(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x % 256) as u8, (y % 256) as u8, 128]));
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, 90).encode_image(&img).unwrap();
        out
    }

    /// A minimal little-endian TIFF whose IFD0 points at `jpeg`, like an ARW preview.
    fn tiff_with_preview(jpeg: &[u8], decoy: &[u8]) -> Vec<u8> {
        let mut b = b"II*\0".to_vec();
        b.extend(8u32.to_le_bytes());
        let ifd_len = 2 + 4 * 12 + 4;
        let data = 8 + ifd_len as u32;
        let entries: [(u16, u16, u32, u32); 4] = [
            (TAG_STRIP_OFFSETS, 4, 1, data),
            (TAG_STRIP_BYTES, 4, 1, decoy.len() as u32),
            (TAG_JPEG_OFFSET, 4, 1, data + decoy.len() as u32),
            (TAG_JPEG_LENGTH, 4, 1, jpeg.len() as u32),
        ];
        b.extend((entries.len() as u16).to_le_bytes());
        for (tag, kind, count, value) in entries {
            b.extend(tag.to_le_bytes());
            b.extend(kind.to_le_bytes());
            b.extend(count.to_le_bytes());
            b.extend(value.to_le_bytes());
        }
        b.extend(0u32.to_le_bytes());
        b.extend(decoy);
        b.extend(jpeg);
        b
    }

    #[test]
    fn landscape_photo_fills_portrait_card() {
        let out = prepare(&photo(1600, 1067), Paper::Card).unwrap();
        assert_eq!(jpeg_size(&out), Some((644, 826)));
    }

    #[test]
    fn square_paper_size() {
        let out = prepare(&photo(1067, 1600), Paper::Square).unwrap();
        assert_eq!(jpeg_size(&out), Some((848, 826)));
    }

    #[test]
    fn raw_prints_its_largest_preview() {
        let big = photo(1616, 1080);
        let small = photo(160, 120);
        let raw = tiff_with_preview(&big, &small);
        assert_eq!(printable_jpeg(&raw).unwrap(), &big[..]);
        assert_eq!(jpeg_size(&prepare(&raw, Paper::Card).unwrap()), Some((644, 826)));
    }

    #[test]
    fn rejects_other_files() {
        assert_eq!(printable_jpeg(b"\x89PNG...."), Err(PrepareError::Unsupported));
        assert_eq!(printable_jpeg(b"II*\0\x08\0\0\0\0\0\0\0\0\0"), Err(PrepareError::NoPreview));
    }
}
