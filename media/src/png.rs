//! A minimal PNG writer (8-bit RGB), so captures work without a host's
//! graphics.

use crate::zlib;

/// A picture of `width` pixels a row, each &00RRGGBB, enlarged by whole
/// numbers. Pixels a short picture lacks are black.
pub fn encode(width: usize, height: usize, pixels: &[u32], scale_x: usize, scale_y: usize) -> Vec<u8> {
    let (w, h) = (width * scale_x, height * scale_y);
    let mut raw = Vec::with_capacity((w * 3 + 1) * h);
    for y in 0..height {
        let start = raw.len();
        raw.push(0);
        for x in 0..width {
            let p = pixels.get(y * width + x).copied().unwrap_or(0);
            for _ in 0..scale_x {
                raw.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
            }
        }
        let end = raw.len();
        for _ in 1..scale_y {
            raw.extend_from_within(start..end);
        }
    }
    raw.truncate((w * 3 + 1) * h);
    let mut png = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    let mut header = vec![];
    header.extend_from_slice(&(w as u32).to_be_bytes());
    header.extend_from_slice(&(h as u32).to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut png, b"IHDR", &header);
    chunk(&mut png, b"IDAT", &zlib::compress(&raw, 6));
    chunk(&mut png, b"IEND", &[]);
    png
}

fn chunk(png: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
    png.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = png.len();
    png.extend_from_slice(name);
    png.extend_from_slice(data);
    let check = zlib::crc32(&png[start..]);
    png.extend_from_slice(&check.to_be_bytes());
}
