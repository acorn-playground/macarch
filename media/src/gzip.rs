//! Gzipped disc images.

use crate::zlib;
use flate2::{Decompress, FlushDecompress, Status};

pub const MAGIC: [u8; 2] = [0x1F, 0x8B];

/// The most a gzipped image may inflate to.
pub const LIMIT: usize = 64 << 20;

/// Where the raw deflate stream starts inside a gzip member.
fn deflate_offset(d: &[u8]) -> Option<usize> {
    let flags = *d.get(3)?;
    if d[..3] != [MAGIC[0], MAGIC[1], 8] || flags & 0xE0 != 0 {
        return None;
    }
    let mut p = 10;
    if flags & 4 != 0 {
        p += 2 + (*d.get(p)? as usize | (*d.get(p + 1)? as usize) << 8);
    }
    for bit in [8, 16] {
        // The original name, then a comment.
        if flags & bit != 0 {
            p += d.get(p..)?.iter().position(|&b| b == 0)? + 1;
        }
    }
    if flags & 2 != 0 {
        p += 2;
    }
    (p < d.len()).then_some(p)
}

/// Fully decompresses a gzip file, all its members one after another (RISC
/// OS tools often write a JFD as several). A file cut short gives what
/// there is of it; None is no gzip file, or more than `limit` bytes.
pub fn inflate(d: &[u8], limit: usize) -> Option<Vec<u8>> {
    if d.len() <= 18 {
        return None;
    }
    let mut out = vec![];
    let mut at = d;
    loop {
        let Some(offset) = deflate_offset(at) else { return (!out.is_empty()).then_some(out) };
        let start = out.len();
        let mut z = Decompress::new(false);
        let mut chunk = vec![0; 1 << 16];
        loop {
            let (from, had) = (offset + z.total_in() as usize, z.total_out());
            let r = z.decompress(&at[from..], &mut chunk, FlushDecompress::None);
            let got = (z.total_out() - had) as usize;
            out.extend_from_slice(&chunk[..got]);
            if out.len() > limit {
                return None;
            }
            match r {
                Ok(Status::StreamEnd) => break,
                Err(_) => return (!out.is_empty()).then_some(out),
                // Cut short: keep what there is.
                Ok(_) if got == 0 && offset + z.total_in() as usize >= at.len() => return Some(out),
                Ok(Status::BufError) if got == 0 => return Some(out),
                Ok(_) => {}
            }
        }
        // The member's check and size; another follows only if its magic does.
        let end = offset + z.total_in() as usize;
        let Some(crc) = at.get(end..end + 4) else { return Some(out) };
        if crc != zlib::crc32(&out[start..]).to_le_bytes() {
            return (!out.is_empty()).then_some(out);
        }
        match at.get(end + 8..) {
            Some(rest) if rest.starts_with(&MAGIC) => at = rest,
            _ => return Some(out),
        }
    }
}
