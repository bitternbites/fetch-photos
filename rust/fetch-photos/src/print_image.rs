//! Turns a photo into the exact JPEG a SELPHY QX20 prints, upright and laid
//! out at the size the printer expects. A Sony ARW prints from the largest
//! JPEG preview embedded in it.

use crate::text;
use crate::text::Text;
use deku::prelude::*;
use image::{codecs::jpeg::JpegEncoder, imageops::FilterType, DynamicImage, ImageDecoder};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::{self, Cursor};

/// Long edge the source is reduced to before layout. The printer's largest
/// image is 848 px wide, so this keeps all the detail and keeps previews quick.
const SOURCE_EDGE: u32 = 1800;

const TAG_SUB_IFDS: u16 = 0x014A;
const TAG_EXIF_IFD: u16 = 0x8769;
const TAG_JPEG_OFFSET: u16 = 0x0201;
const TAG_JPEG_LENGTH: u16 = 0x0202;
const TAG_STRIP_OFFSETS: u16 = 0x0111;
const TAG_STRIP_BYTES: u16 = 0x0117;
const TYPE_LONG: u16 = 4;
const TYPE_IFD: u16 = 13;

/// Paper sizes of the QX20, each with the printer's code and the pixel size
/// it prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Paper {
    /// Borderless portrait card on 54 by 85 mm sticker paper.
    #[default]
    Card,
    /// Borderless square on 72 by 85 mm sticker paper.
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

#[derive(Debug, thiserror::Error)]
pub enum PrepareError {
    /// The file is neither a JPEG nor a TIFF-based RAW.
    #[error("not a JPEG or ARW file")]
    Unsupported,
    #[error("the RAW file has no preview to print")]
    NoPreview,
    #[error("failed to decode the photo: {0}")]
    Decode(String),
    #[error("failed to read the file: {0}")]
    Read(#[from] io::Error),
}

impl PrepareError {
    /// Says what went wrong in words the app shows.
    pub fn text(&self) -> Text {
        match self {
            PrepareError::Unsupported => text!("prepare_unsupported"),
            PrepareError::NoPreview => text!("prepare_no_preview"),
            PrepareError::Decode(e) => text!("prepare_decode_failed", e),
            PrepareError::Read(e) => text!("prepare_read_failed", e.to_string()),
        }
    }
}

type Result<T> = std::result::Result<T, PrepareError>;

/// How the photo goes on the paper.
#[derive(Debug, Clone, Copy, PartialEq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", tag = "mode")]
pub enum Layout {
    /// Places the whole photo as large as it fits, centered on white, so a 3:2
    /// photo keeps 3:2.
    #[default]
    Fit,
    /// Fills the paper edge to edge and crops what overflows. `focus_x` and
    /// `focus_y` place the crop from 0 at the left or top edge to 1 at the
    /// right or bottom edge.
    #[serde(rename_all = "camelCase")]
    Fill {
        #[serde(default = "half")]
        focus_x: f32,
        #[serde(default = "half")]
        focus_y: f32,
    },
}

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

/// Returns the bytes to decode, which are the file itself for a JPEG and the
/// largest JPEG referenced from any IFD for a TIFF-based RAW.
pub fn printable_jpeg(file: &[u8]) -> Result<&[u8]> {
    if file.starts_with(&[0xFF, 0xD8]) {
        return Ok(file);
    }
    let endian = if file.starts_with(b"II*\0") {
        deku::ctx::Endian::Little
    } else if file.starts_with(b"MM\0*") {
        deku::ctx::Endian::Big
    } else {
        return Err(PrepareError::Unsupported);
    };
    let read_u32 = |at: usize| -> Option<u32> {
        let b: [u8; 4] = file.get(at..at + 4)?.try_into().ok()?;
        Some(if endian == deku::ctx::Endian::Little {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    };
    let mut todo = vec![read_u32(4).ok_or(PrepareError::NoPreview)?];
    let mut seen = BTreeSet::new();
    let mut best: Option<&[u8]> = None;
    while let Some(off) = todo.pop() {
        // A loop of IFD offsets in a broken file must not run forever.
        if off == 0 || !seen.insert(off) || seen.len() > 64 {
            continue;
        }
        let Some(bytes) = file.get(off as usize..) else {
            continue;
        };
        let mut cursor = Cursor::new(bytes);
        let mut reader = deku::reader::Reader::new(&mut cursor);
        let Ok(ifd) = Ifd::from_reader_with_ctx(&mut reader, endian) else {
            continue;
        };
        let find = |tag: u16| ifd.entries.iter().find(|e| e.tag == tag);
        for (o, l) in [
            (TAG_JPEG_OFFSET, TAG_JPEG_LENGTH),
            (TAG_STRIP_OFFSETS, TAG_STRIP_BYTES),
        ] {
            if let (Some(o), Some(l)) = (find(o), find(l)) {
                if o.count != 1 || l.count != 1 {
                    continue;
                }
                let (o, l) = (o.value as usize, l.value as usize);
                if let Some(jpeg) = file.get(o..o.saturating_add(l)) {
                    if jpeg.starts_with(&[0xFF, 0xD8]) && best.is_none_or(|b| jpeg.len() > b.len())
                    {
                        best = Some(jpeg);
                    }
                }
            }
        }
        for e in &ifd.entries {
            match e.tag {
                TAG_EXIF_IFD => todo.push(e.value),
                TAG_SUB_IFDS if e.kind == TYPE_LONG || e.kind == TYPE_IFD => {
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
    best.ok_or(PrepareError::NoPreview)
}

fn half() -> f32 {
    0.5
}

/// Decodes a JPEG or an ARW's preview, turns it upright from EXIF and shrinks
/// it for layout.
pub fn load(file: &[u8]) -> Result<DynamicImage> {
    let jpeg = printable_jpeg(file)?;
    let mut decoder = image::codecs::jpeg::JpegDecoder::new(Cursor::new(jpeg))
        .map_err(|e| PrepareError::Decode(e.to_string()))?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img =
        DynamicImage::from_decoder(decoder).map_err(|e| PrepareError::Decode(e.to_string()))?;
    img.apply_orientation(orientation);
    if img.width().max(img.height()) > SOURCE_EDGE {
        img = img.resize(SOURCE_EDGE, SOURCE_EDGE, FilterType::Triangle);
    }
    Ok(img)
}

/// Lays the photo out on `paper` exactly as it will print. A landscape photo
/// is turned sideways on portrait card paper, so it uses the whole card.
pub fn render(src: &DynamicImage, paper: Paper, layout: Layout) -> image::RgbImage {
    let (w, h) = paper.pixels();
    let rotated;
    let img = if h > w && src.width() > src.height() {
        rotated = src.rotate270();
        &rotated
    } else {
        src
    };
    let (iw, ih) = (img.width().max(1) as f32, img.height().max(1) as f32);
    match layout {
        Layout::Fit => {
            let scale = (w as f32 / iw).min(h as f32 / ih);
            let (rw, rh) = (
                ((iw * scale).round() as u32).clamp(1, w),
                ((ih * scale).round() as u32).clamp(1, h),
            );
            let small = img.resize_exact(rw, rh, FilterType::Lanczos3).to_rgb8();
            let mut canvas = image::RgbImage::from_pixel(w, h, image::Rgb([255, 255, 255]));
            image::imageops::overlay(
                &mut canvas,
                &small,
                ((w - rw) / 2) as i64,
                ((h - rh) / 2) as i64,
            );
            canvas
        }
        Layout::Fill { focus_x, focus_y } => {
            let scale = (w as f32 / iw).max(h as f32 / ih);
            let (rw, rh) = (
                ((iw * scale).ceil() as u32).max(w),
                ((ih * scale).ceil() as u32).max(h),
            );
            let big = img.resize_exact(rw, rh, FilterType::Lanczos3);
            let x = ((rw - w) as f32 * focus_x.clamp(0.0, 1.0)).round() as u32;
            let y = ((rh - h) as f32 * focus_y.clamp(0.0, 1.0)).round() as u32;
            big.crop_imm(x, y, w, h).to_rgb8()
        }
    }
}

pub fn encode(img: &image::RgbImage) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, 95)
        .encode_image(img)
        .map_err(|e| PrepareError::Decode(e.to_string()))?;
    Ok(bytes)
}

/// Returns the JPEG to print, which is `file` laid out on `paper`.
pub fn prepare(file: &[u8], paper: Paper, layout: Layout) -> Result<Vec<u8>> {
    encode(&render(&load(file)?, paper, layout))
}

/// Previews for the print screen. Decoding a large photo takes a moment, so
/// the last few decoded photos are kept while the user adjusts the layout.
pub mod preview {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    /// Photos kept decoded, enough to step back and forth through a few.
    const KEPT_SOURCES: usize = 3;

    static CACHE: Mutex<Vec<(PathBuf, Arc<DynamicImage>)>> = Mutex::new(Vec::new());

    /// Returns the JPEG that would print for this file, paper and layout.
    pub fn render_file(path: impl AsRef<Path>, paper: Paper, layout: Layout) -> Result<Vec<u8>> {
        let path = path.as_ref();
        let cached = CACHE
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, img)| img.clone());
        let img = match cached {
            Some(img) => img,
            None => {
                let img = Arc::new(load(&std::fs::read(path)?)?);
                let mut cache = CACHE.lock().unwrap_or_else(|p| p.into_inner());
                cache.retain(|(p, _)| p != path);
                cache.push((path.to_path_buf(), img.clone()));
                if cache.len() > KEPT_SOURCES {
                    cache.remove(0);
                }
                img
            }
        };
        encode(&render(&img, paper, layout))
    }
}

/// Reads the width and height from a JPEG's start-of-frame marker.
pub fn jpeg_size(data: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    while i + 9 < data.len() {
        if data[i] != 0xFF {
            return None;
        }
        let marker = data[i + 1];
        let len = u16::from_be_bytes([data[i + 2], data[i + 3]]) as usize;
        if matches!(marker, 0xC0..=0xC2) {
            let h = u16::from_be_bytes([data[i + 5], data[i + 6]]) as u32;
            let w = u16::from_be_bytes([data[i + 7], data[i + 8]]) as u32;
            return Some((w, h));
        }
        i += 2 + len;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn photo(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        });
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, 90)
            .encode_image(&img)
            .unwrap();
        out
    }

    /// Builds a minimal little-endian TIFF whose IFD0 points at `jpeg`, like an
    /// ARW preview.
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

    const FILL: Layout = Layout::Fill {
        focus_x: 0.5,
        focus_y: 0.5,
    };

    fn is_white(p: &image::Rgb<u8>) -> bool {
        p.0.iter().all(|&c| c > 245)
    }

    #[test]
    fn landscape_photo_turned_to_fill_card() {
        let out = prepare(&photo(1600, 1067), Paper::Card, FILL).unwrap();
        assert_eq!(jpeg_size(&out), Some((644, 826)));
    }

    #[test]
    fn square_paper_printed_at_its_size() {
        let out = prepare(&photo(1067, 1600), Paper::Square, FILL).unwrap();
        assert_eq!(jpeg_size(&out), Some((848, 826)));
    }

    /// A 3:2 photo printed whole keeps 3:2 inside white margins.
    #[test]
    fn photo_kept_whole_when_fit() {
        let src = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            1500,
            1000,
            image::Rgb([20, 30, 40]),
        ));
        // On card paper the photo turns sideways to 1000 by 1500 and fits by
        // height at 551 by 826, with margins left and right.
        let card = render(&src, Paper::Card, Layout::Fit);
        assert_eq!(card.dimensions(), (644, 826));
        assert!(is_white(card.get_pixel(10, 400)) && is_white(card.get_pixel(633, 400)));
        assert!(
            !is_white(card.get_pixel(322, 2)) && !is_white(card.get_pixel(322, 823)),
            "touches top and bottom"
        );
        let photo_cols = (0..644)
            .filter(|&x| !is_white(card.get_pixel(x, 400)))
            .count();
        assert!(
            (549..=553).contains(&photo_cols),
            "{photo_cols} columns of photo"
        );
        // On square paper it fits at 848 by 565, with margins top and bottom.
        let sq = render(&src, Paper::Square, Layout::Fit);
        assert!(is_white(sq.get_pixel(424, 20)) && !is_white(sq.get_pixel(424, 413)));
        let photo_rows = (0..826)
            .filter(|&y| !is_white(sq.get_pixel(424, y)))
            .count();
        assert!(
            (563..=567).contains(&photo_rows),
            "{photo_rows} rows of photo"
        );
    }

    /// The fill crop follows the focus point.
    #[test]
    fn photo_cropped_at_focus_when_filled() {
        // The left half is black and the right half white, and square paper
        // crops the sides.
        let src = DynamicImage::ImageRgb8(image::RgbImage::from_fn(1500, 1000, |x, _| {
            if x < 750 {
                image::Rgb([0, 0, 0])
            } else {
                image::Rgb([255, 255, 255])
            }
        }));
        let left = render(
            &src,
            Paper::Square,
            Layout::Fill {
                focus_x: 0.0,
                focus_y: 0.5,
            },
        );
        let right = render(
            &src,
            Paper::Square,
            Layout::Fill {
                focus_x: 1.0,
                focus_y: 0.5,
            },
        );
        let dark = |img: &image::RgbImage| {
            (0..848)
                .filter(|&x| img.get_pixel(x, 400).0[0] < 128)
                .count()
        };
        assert!(
            dark(&left) > 500 && dark(&right) < 350,
            "{} {}",
            dark(&left),
            dark(&right)
        );
    }

    #[test]
    fn layout_parsed_from_json() {
        assert_eq!(
            serde_json::from_str::<Layout>(r#"{"mode":"fit"}"#).unwrap(),
            Layout::Fit
        );
        assert_eq!(
            serde_json::from_str::<Layout>(r#"{"mode":"fill","focusX":0.2}"#).unwrap(),
            Layout::Fill {
                focus_x: 0.2,
                focus_y: 0.5
            }
        );
    }

    #[test]
    fn raw_printed_from_largest_preview() {
        let big = photo(1616, 1080);
        let small = photo(160, 120);
        let raw = tiff_with_preview(&big, &small);
        assert_eq!(printable_jpeg(&raw).unwrap(), &big[..]);
        assert_eq!(
            jpeg_size(&prepare(&raw, Paper::Card, Layout::Fit).unwrap()),
            Some((644, 826))
        );
    }

    #[test]
    fn other_files_rejected() {
        assert!(matches!(
            printable_jpeg(b"\x89PNG...."),
            Err(PrepareError::Unsupported)
        ));
        assert!(matches!(
            printable_jpeg(b"II*\0\x08\0\0\0\0\0\0\0\0\0"),
            Err(PrepareError::NoPreview)
        ));
    }
}
