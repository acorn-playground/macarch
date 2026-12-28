//! Deflate and its check, for save states, zip archives and gzipped discs.

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};

pub fn crc32(b: &[u8]) -> u32 {
    let mut c = flate2::Crc::new();
    c.update(b);
    c.sum()
}

/// A zlib-wrapped deflate stream.
pub fn compress(b: &[u8], level: u32) -> Vec<u8> {
    let mut z = Compress::new(Compression::new(level.min(9)), true);
    let mut out = Vec::with_capacity(b.len() / 2 + 64);
    loop {
        let from = z.total_in() as usize;
        match z.compress_vec(&b[from..], &mut out, FlushCompress::Finish) {
            Ok(Status::StreamEnd) => return out,
            _ => out.reserve(out.capacity().max(4096)),
        }
    }
}

/// Decompresses into at most `size` bytes; None unless the stream ends there.
fn whole(mut z: Decompress, b: &[u8], size: usize) -> (Vec<u8>, bool) {
    // (Deflate gives at most 1032 bytes for one: a size beyond that is wrong,
    // and mustn't be made room for.)
    let mut out = vec![0; size.min(b.len().saturating_mul(1032) + 1).max(1)];
    let r = z.decompress(b, &mut out, FlushDecompress::Finish);
    out.truncate(z.total_out() as usize);
    (out, matches!(r, Ok(Status::StreamEnd)))
}

/// Decompresses a zlib-wrapped stream whose decompressed size is known.
pub fn uncompress(b: &[u8], size: usize) -> Option<Vec<u8>> {
    let (out, ended) = whole(Decompress::new(true), b, size);
    ended.then_some(out)
}

/// Decompresses a raw (headerless) deflate stream.
pub fn inflate_raw(b: &[u8], expected: usize) -> Option<Vec<u8>> {
    let (out, ended) = whole(Decompress::new(false), b, expected);
    (ended || expected == 0).then_some(out)
}
