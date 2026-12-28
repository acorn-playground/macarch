//! Loader for HxC Floppy Emulator ("HXCPICFE", HFE version 1) images: the
//! raw cell stream of each track, as a drive head would see it. The tracks
//! are decoded here into ID fields and sectors, so protection (odd sector
//! IDs, missing sectors, CRC errors) survives as it does for JFD.
//!
//! Layout (little-endian):
//!
//! ```text
//! +0  "HXCPICFE"       +8  format revision (0)
//! +9  tracks           +10 sides
//! +11 track encoding (0 = ISO/IBM MFM, 2 = ISO/IBM FM, ...)
//! +12 bit rate (kbit/s)  +14 RPM  +16 interface mode
//! +18 track list offset, in 512-byte blocks
//! +20 write allowed (0xFF = yes)
//! ```
//!
//! The track list has one 4-byte entry per track: the offset of its data
//! in 512-byte blocks and its length in bytes. A track's data runs in
//! 512-byte blocks, the first 256 bytes for side 0 and the next 256 for
//! side 1. Cells are stored least significant bit first; at 250 kbit/s a
//! revolution is about 100,000 cells (two per data bit).

use crate::error::{MediaError, Result};
use crate::floppy::{DiscGeometry, FloppyImage, Layouts, SectorHeader};
use crate::{crc16, sha256};

pub const MAGIC: &[u8] = b"HXCPICFE";
pub(crate) const MAGIC_V3: &[u8] = b"HXCHFEV3";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    pub tracks: usize,
    pub sides: usize,
    pub bit_rate: usize,
    pub encoding: String,
    pub formatted_tracks: usize,
    pub sectors: usize,
    pub crc_errors: usize,
}

pub fn load(file: &[u8], source_path: Option<String>, write_protected: bool) -> Result<FloppyImage> {
    let (layouts, store, info) = parse(file)?;
    let g = DiscGeometry::track_level(layouts.len() / 2, format!("HFE ({})", info.encoding));
    Ok(FloppyImage::with_layouts(store, Some(layouts), g, sha256::hex(file), source_path, write_protected))
}

pub fn info(file: &[u8]) -> Result<Info> {
    parse(file).map(|p| p.2)
}

fn parse(file: &[u8]) -> Result<(Layouts, Vec<u8>, Info)> {
    let unsupported = |s: String| Err(MediaError::UnsupportedFormat(s).into());
    if file.len() < 512 || !file.starts_with(MAGIC) {
        return unsupported(if file.starts_with(MAGIC_V3) {
            "HFE version 3 images are not supported (save it as version 1 from the HxC software)".to_string()
        } else {
            "not an HFE image".to_string()
        });
    }
    let half = |o: usize| file[o] as usize | (file[o + 1] as usize) << 8;
    let (tracks, sides, encoding) = (file[9] as usize, file[10] as usize, file[11]);
    let (bit_rate, list_offset) = (half(12), half(18) * 512);
    if !(1..=90).contains(&tracks) || !(1..=2).contains(&sides) {
        return unsupported(format!("HFE: {tracks} tracks, {sides} sides"));
    }
    if encoding != 0 {
        // FM and the Amiga/Apple encodings carry no ADFS D/E discs.
        return unsupported(format!("HFE: track encoding {encoding} (only ISO/IBM MFM is supported)"));
    }
    if list_offset + tracks * 4 > file.len() {
        return unsupported("HFE: truncated track list".to_string());
    }

    let mut store = vec![];
    let mut layouts: Layouts = vec![];
    for t in 0..tracks {
        let entry = list_offset + t * 4;
        let (offset, length) = (half(entry) * 512, half(entry + 2));
        if offset + length > file.len() {
            return unsupported(format!("HFE: track {t} data out of range"));
        }
        for side in 0..2 {
            if side >= sides {
                layouts.push(vec![]);
                continue;
            }
            // Gather this side's bytes: 256 of every 512.
            let mut bytes = Vec::with_capacity(length / 2);
            for block in (0..length).step_by(512) {
                let start = offset + block + side * 256;
                let n = ((length - block) / 2).min(256);
                let Some(part) = file.get(start..start + n) else {
                    return unsupported(format!("HFE: track {t} data out of range"));
                };
                bytes.extend_from_slice(part);
            }
            layouts.push(decode_mfm_track(&cells(&bytes), &mut store));
        }
    }
    let sectors = || layouts.iter().flatten();
    let info = Info {
        tracks,
        sides,
        bit_rate,
        encoding: format!("MFM, {bit_rate} kbit/s"),
        formatted_tracks: layouts.iter().filter(|l| !l.is_empty()).count(),
        sectors: sectors().count(),
        crc_errors: sectors().filter(|s| s.id_crc_error || s.data_crc_error).count(),
    };
    Ok((layouts, store, info))
}

/// The cell stream, least significant bit of each byte first.
fn cells(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().flat_map(|b| (0..8).map(move |k| b >> k & 1)).collect()
}

/// Finds the address marks on one revolution of MFM cells and returns
/// the sectors in rotational order; their data is appended to `store`.
fn decode_mfm_track(cells: &[u8], store: &mut Vec<u8>) -> Vec<SectorHeader> {
    let n = cells.len();
    if n <= 64 {
        return vec![];
    }
    // Fields can run past the index; read them around the end.
    let byte = |i: usize| (0..8).fold(0u8, |v, k| v << 1 | cells[(i + k * 2 + 1) % n]);
    let half = |i: usize| (byte(i) as u16) << 8 | byte(i + 16) as u16;

    // Three A1 bytes with a missing clock (cells 0x4489) precede every mark.
    #[derive(Clone, Copy)]
    struct Mark {
        start: usize,
        after: usize,
        mark: u8,
    }
    let mut marks: Vec<Mark> = vec![];
    let mut window = 0u64;
    for i in 0..n + 48 {
        window = (window << 1 | cells[i % n] as u64) & 0xFFFF_FFFF_FFFF;
        if window == 0x4489_4489_4489 {
            let start = i - 47;
            if start >= n {
                break;
            }
            marks.push(Mark { start, after: i + 1, mark: byte(i + 1) });
        }
    }
    let mut sectors = vec![];
    for (k, m) in marks.iter().enumerate().filter(|(_, m)| m.mark == 0xFE) {
        let p = m.after + 16;
        let (c, h, r, size_code) = (byte(p), byte(p + 16), byte(p + 32), byte(p + 48));
        let mut s = SectorHeader::new(c, h, r, size_code & 3, m.start as f64 / n as f64, store.len() as i64);
        s.id_crc_error = crc16::ccitt(&[0xA1, 0xA1, 0xA1, 0xFE, c, h, r, size_code]) != half(p + 64);
        // The data mark follows within the gap (about 43 bytes in MFM);
        // a later ID mark first means the sector has no data field.
        let next = marks.get(k + 1).copied().unwrap_or(Mark {
            start: marks[0].start + n,
            after: marks[0].after + n,
            mark: marks[0].mark,
        });
        if matches!(next.mark, 0xFB | 0xF8) && next.start.saturating_sub(m.after) < 60 * 16 {
            let d = next.after + 16;
            let from = store.len();
            store.extend((0..s.size()).map(|i| byte(d + i * 16)));
            let check = crc16::ccitt_from(crc16::ccitt(&[0xA1, 0xA1, 0xA1, next.mark]), &store[from..]);
            s.data_crc_error = check != half(d + s.size() * 16);
        } else {
            s.data_crc_error = true;
            store.resize(store.len() + s.size(), 0);
        }
        sectors.push(s);
    }
    sectors
}
