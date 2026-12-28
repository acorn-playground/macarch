//! Loader for JFD ("JFDI") track-level floppy images, the format ADFFS uses
//! for copy-protected Archimedes software. Usually gzip-compressed.
//!
//! Layout (little-endian words):
//!
//! ```text
//! +0  "JFDI"            +4  minimum reader version   +8  image size
//! +12 sequence number   +16 game ID                  +20 image version
//! +24 track table       +28 sector table base        +32 data base
//! +36..+44 delta (written-data) tables, 0 when absent
//! +48 title (256 bytes, CR or NUL terminated), then flags/fps/obey length
//! ```
//!
//! The track table holds one word per physical track and side
//! (`track * 2 + side`): 0xFFFFFFFF for an unformatted track, otherwise an
//! offset from the sector table base to a list of 8-byte entries
//! (header word, data offset from the data base) ending with 0xFFFFFFFF.
//!
//! Sector header word: bits 0-1 size code (128 << n), bit 4 ID CRC error,
//! bit 5 data CRC error, bits 8-15 sector ID, bits 16-19 density
//! (2 = double), bits 24-31 ID position in ms after index (0xFF = unknown).

use crate::error::{MediaError, Result};
use crate::floppy::{DiscGeometry, FloppyImage, Layouts, SectorHeader};
use crate::{gzip, sha256};
use std::borrow::Cow;

pub const MAGIC: &[u8] = b"JFDI";
const REVOLUTION_MS: f64 = 200.0;
/// Raw MFM bytes per revolution at 250 kbit/s and 300 rpm.
const TRACK_BYTES: f64 = 6250.0;
/// Approximate ID field + gaps + data mark overhead per sector, in bytes.
const SECTOR_OVERHEAD: f64 = 62.0;
/// Marks an unformatted track, a list's end and a sector without data.
const NONE: u32 = 0xFFFF_FFFF;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    pub title: String,
    pub tracks: usize,
    pub formatted_tracks: usize,
    pub sectors: usize,
    pub has_delta_data: bool,
}

pub fn load(file: &[u8], source_path: Option<String>, write_protected: bool) -> Result<FloppyImage> {
    let (layouts, store, info) = parse(file)?;
    let g = DiscGeometry::track_level(layouts.len() / 2, format!("JFD \"{}\"", info.title));
    Ok(FloppyImage::with_layouts(store, Some(layouts), g, sha256::hex(file), source_path, write_protected))
}

pub fn info(file: &[u8]) -> Result<Info> {
    parse(file).map(|p| p.2)
}

fn parse(file: &[u8]) -> Result<(Layouts, Vec<u8>, Info)> {
    let bad = |s: &str| MediaError::UnsupportedFormat(format!("JFD: {s}"));
    let raw = if file.starts_with(&gzip::MAGIC) {
        Cow::Owned(
            gzip::inflate(file, gzip::LIMIT)
                .ok_or_else(|| MediaError::Unreadable("JFD: gzip stream is corrupt".to_string()))?,
        )
    } else {
        Cow::Borrowed(file)
    };
    if raw.len() < 48 + 256 || !raw.starts_with(MAGIC) {
        return Err(MediaError::UnsupportedFormat("not a JFD image".to_string()).into());
    }
    let word = |o: usize| raw.get(o..)?.first_chunk().map(|w| u32::from_le_bytes(*w));
    let header = |o: usize| word(o).unwrap_or(0);
    let (track_table, sector_base, data_base) = (header(24) as usize, header(28) as usize, header(32));
    let has_delta_data = [36, 40, 44].iter().any(|&o| header(o) != 0);
    if track_table >= sector_base || sector_base > raw.len() {
        return Err(bad("bad table offsets").into());
    }
    let title = raw[48..48 + 256].split(|&b| b == 0 || b == 13).next().unwrap_or(&[]);
    let title = String::from_utf8_lossy(title).into_owned();

    let entries = (sector_base - track_table) / 4;
    if entries > 2 * 90 {
        return Err(bad(&format!("{} tracks", entries / 2)).into());
    }
    let mut store = raw.to_vec();
    // Sectors recorded without data read back as 0xFF fill.
    let mut fill_offset = None;
    let mut layouts: Layouts = vec![];
    for i in 0..entries {
        let t = word(track_table + i * 4).ok_or_else(|| bad("truncated track table"))?;
        let mut list = vec![];
        if t == NONE {
            layouts.push(list);
            continue;
        }
        let mut p = sector_base.saturating_add(t as usize);
        let mut byte_position = 0.0;
        loop {
            let h = word(p).ok_or_else(|| bad("truncated sector table"))?;
            if h == NONE {
                break;
            }
            let offset = word(p + 4).ok_or_else(|| bad("truncated sector table"))?;
            p += 8;
            let ms = h >> 24;
            let position = if ms == 0xFF { byte_position / TRACK_BYTES } else { ms as f64 / REVOLUTION_MS };
            let mut s = SectorHeader::new((i / 2) as u8, (i % 2) as u8, (h >> 8) as u8, (h & 3) as u8, position, 0);
            s.double_density = h >> 16 & 0xF == 2;
            s.id_crc_error = h & 0x10 != 0;
            s.data_crc_error = h & 0x20 != 0;
            byte_position = s.position * TRACK_BYTES + s.size() as f64 + SECTOR_OVERHEAD;
            s.data_offset = if data_base == NONE || offset == NONE {
                *fill_offset.get_or_insert_with(|| {
                    store.resize(store.len() + 1024, 0xFF);
                    store.len() as i64 - 1024
                })
            } else {
                let o = data_base as i64 + offset as i64;
                if o + s.size() as i64 > raw.len() as i64 {
                    return Err(bad("sector data out of range").into());
                }
                o
            };
            list.push(s);
        }
        list.sort_by(|a, b| a.position.total_cmp(&b.position));
        layouts.push(list);
    }
    if !entries.is_multiple_of(2) {
        layouts.push(vec![]);
    }
    let info = Info {
        title,
        tracks: layouts.len() / 2,
        formatted_tracks: layouts.iter().filter(|l| !l.is_empty()).count(),
        sectors: layouts.iter().map(Vec::len).sum(),
        has_delta_data,
    };
    Ok((layouts, store, info))
}
