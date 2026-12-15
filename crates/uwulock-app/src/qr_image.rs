//! The QR codes in a picture: a screenshot or photo from the phone's photo
//! picker, for setting up two-step login on the same phone
//! (`uwulock_core::otp_scan` reads what they say). Only the Tauri app has
//! this (feature `qr-image`); the native Apple app asks Vision.
//!
//! The picture is anybody's file: its size and its pixels are bounded before
//! anything is decoded, and a large one is scaled down first.

use std::io::Cursor;

use crate::vault::{Failure, Result};

/// Bigger than any screenshot or phone photo.
const MAX_FILE: usize = 30 * 1024 * 1024;
/// Width and height a decoder may claim (a 100-megapixel camera is ~12000).
const MAX_SIDE: u32 = 16_000;
/// What decoding one picture may allocate: a 50-megapixel photo (~150 MB as
/// RGB) fits, and a phone isn't pushed out of memory.
const MAX_ALLOC: u64 = 256 * 1024 * 1024;
/// The longer side the QR search runs on: plenty for a code that fills a
/// fair part of the picture, and quick on a phone.
const SEARCH_SIDE: u32 = 2048;

/// The text of every QR code found in `bytes` (PNG, JPEG, WebP or GIF), in
/// the order found, each once. Empty if there is none.
pub fn decode(bytes: &[u8]) -> Result<Vec<String>> {
    let unreadable = || Failure::new("invalid", "The picture couldn't be read.");
    let too_large = || Failure::new("too-large", "The picture is too large.");
    if bytes.len() > MAX_FILE {
        return Err(too_large());
    }
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| unreadable())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let mut picture = reader.decode().map_err(|e| match e {
        image::ImageError::Limits(_) => too_large(),
        _ => unreadable(),
    })?;
    if picture.width().max(picture.height()) > SEARCH_SIDE {
        picture = picture.thumbnail(SEARCH_SIDE, SEARCH_SIDE);
    }
    let luma = picture.into_luma8();
    let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(
        luma.width() as usize,
        luma.height() as usize,
        |x, y| luma.get_pixel(x as u32, y as u32).0[0],
    );
    let mut found = Vec::new();
    for grid in prepared.detect_grids() {
        if let Ok((_, text)) = grid.decode() {
            if !found.contains(&text) {
                found.push(text);
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` as a PNG QR code: `scale` pixels a module, a quiet zone of four.
    fn qr_png(text: &str, scale: u32) -> Vec<u8> {
        let code = qrcode::QrCode::new(text.as_bytes()).unwrap();
        let width = code.width() as u32;
        let colors = code.to_colors();
        let side = (width + 8) * scale;
        let picture = image::GrayImage::from_fn(side, side, |x, y| {
            let (mx, my) = ((x / scale) as i64 - 4, (y / scale) as i64 - 4);
            let dark = mx >= 0
                && my >= 0
                && (mx as u32) < width
                && (my as u32) < width
                && colors[(my as u32 * width + mx as u32) as usize] == qrcode::Color::Dark;
            image::Luma([if dark { 0 } else { 255 }])
        });
        let mut png = Vec::new();
        picture
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        png
    }

    #[test]
    fn reads_a_qr_code_in_a_png() {
        let text =
            "otpauth://totp/Example:alice@example.com?secret=JBSWY3DPEHPK3PXP&issuer=Example";
        assert_eq!(decode(&qr_png(text, 4)).unwrap(), vec![text.to_string()]);
        // Larger than the search size: scaled down, still found.
        assert_eq!(decode(&qr_png(text, 50)).unwrap(), vec![text.to_string()]);
    }

    #[test]
    fn no_code_and_no_picture() {
        let blank = image::GrayImage::from_pixel(64, 64, image::Luma([255]));
        let mut png = Vec::new();
        blank
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        assert!(decode(&png).unwrap().is_empty());
        assert_eq!(decode(b"not a picture").unwrap_err().kind(), "invalid");
        assert_eq!(decode(&[]).unwrap_err().kind(), "invalid");
        // A PNG header claiming 100000 × 100000 pixels is refused, not allocated.
        let mut huge = png.clone();
        huge[16..20].copy_from_slice(&100_000u32.to_be_bytes());
        huge[20..24].copy_from_slice(&100_000u32.to_be_bytes());
        // The IHDR chunk's CRC (type + data, bytes 12..29), so the header itself is valid.
        let crc = huge[12..29].iter().fold(!0u32, |mut crc, &byte| {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
            crc
        });
        huge[29..33].copy_from_slice(&(!crc).to_be_bytes());
        assert_eq!(decode(&huge).unwrap_err().kind(), "too-large");
    }
}
