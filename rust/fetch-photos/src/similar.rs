//! Picture fingerprints for grouping: a 64-bit difference hash (dHash) of the
//! camera's small thumbnail. Near-identical frames differ in a few bits; a new scene
//! differs in many.

/// Hamming distance between two fingerprints (0 = same picture).
pub fn distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// dHash of a grayscale image: shrink to 9×8 by box averaging, then one bit per pair
/// of horizontal neighbours (is the left one brighter?).
pub fn dhash_gray(pixels: &[u8], width: usize, height: usize) -> Option<u64> {
    if width < 9 || height < 8 || pixels.len() < width * height {
        return None;
    }
    let mut small = [[0u32; 9]; 8];
    for (row, cells) in small.iter_mut().enumerate() {
        let (y0, y1) = (row * height / 8, ((row + 1) * height / 8).max(row * height / 8 + 1));
        for (col, cell) in cells.iter_mut().enumerate() {
            let (x0, x1) = (col * width / 9, ((col + 1) * width / 9).max(col * width / 9 + 1));
            let mut sum = 0u32;
            for y in y0..y1 {
                sum += pixels[y * width + x0..y * width + x1].iter().map(|&p| p as u32).sum::<u32>();
            }
            *cell = sum / ((y1 - y0) * (x1 - x0)) as u32;
        }
    }
    let mut hash = 0u64;
    for row in &small {
        for col in 0..8 {
            hash = (hash << 1) | (row[col] > row[col + 1]) as u64;
        }
    }
    Some(hash)
}

/// Fingerprint of a JPEG thumbnail; None if it cannot be decoded.
pub fn thumb_hash(jpeg: &[u8]) -> Option<u64> {
    let img = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).ok()?.to_luma8();
    dhash_gray(img.as_raw(), img.width() as usize, img.height() as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(w: usize, h: usize, f: impl Fn(usize, usize) -> u8) -> Vec<u8> {
        (0..w * h).map(|i| f(i % w, i / w)).collect()
    }

    #[test]
    fn near_identical_frames_are_close_and_new_scenes_far() {
        let (w, h) = (160, 120);
        let bird = |x: usize, y: usize| -> u8 {
            let dx = x as i32 - 80;
            let dy = y as i32 - 60;
            if dx * dx + dy * dy < 900 { 40 } else { (120 + x / 4) as u8 }
        };
        let a = dhash_gray(&picture(w, h, bird), w, h).unwrap();
        // Next frame of the burst: the bird moved two pixels, a little noise.
        let b = dhash_gray(&picture(w, h, |x, y| bird(x.saturating_sub(2), y).saturating_add(((x * 7 + y) % 3) as u8)), w, h).unwrap();
        // A different scene: a gradient the other way.
        let c = dhash_gray(&picture(w, h, |x, y| (255 - x - y / 2) as u8), w, h).unwrap();
        assert!(distance(a, b) <= 6, "burst frames: {}", distance(a, b));
        assert!(distance(a, c) >= 20, "new scene: {}", distance(a, c));
    }

    #[test]
    fn hashes_real_jpeg_thumbnails() {
        let a = thumb_hash(include_bytes!("../tests/fixtures/bird-a.jpg")).unwrap();
        let b = thumb_hash(include_bytes!("../tests/fixtures/bird-b.jpg")).unwrap();
        let c = thumb_hash(include_bytes!("../tests/fixtures/flower.jpg")).unwrap();
        assert!(distance(a, b) <= 7, "same bird: {}", distance(a, b));
        assert!(distance(a, c) > 16, "other scene: {}", distance(a, c));
    }

    #[test]
    fn bad_thumbnails_have_no_hash() {
        assert_eq!(thumb_hash(&[0xFF, 0xD8, 0xFF, 0xD9]), None);
        assert_eq!(dhash_gray(&[0; 10], 5, 2), None);
    }
}
