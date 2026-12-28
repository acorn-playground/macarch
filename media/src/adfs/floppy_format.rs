//! Blank floppies, as *Format makes them.

use super::directory::{OLD_SIZE, SIZE};
use super::format::{directory_check_byte, disc_id, disc_name};
use super::new_map::zone_check;
use super::store::{FloppyStore, Store};
use super::{free_space, put, put_name};
use crate::floppy::{self, FloppyImage};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FloppyFormat {
    /// 800K, new map: RISC OS 3's usual format.
    E,
    /// 800K, old map: what RISC OS 2 reads.
    D,
    /// 640K, old map and old directories: Arthur's, and the BBC Master's.
    L,
}

impl FloppyFormat {
    pub const ALL: [FloppyFormat; 3] = [FloppyFormat::E, FloppyFormat::D, FloppyFormat::L];

    /// "e", "d" or "l".
    pub fn id(self) -> &'static str {
        match self {
            FloppyFormat::E => "e",
            FloppyFormat::D => "d",
            FloppyFormat::L => "l",
        }
    }

    pub fn from_id(id: &str) -> Option<FloppyFormat> {
        Self::ALL.into_iter().find(|f| f.id() == id)
    }

    pub fn name(self) -> &'static str {
        match self {
            FloppyFormat::E => "ADFS E (800K, RISC OS 3)",
            FloppyFormat::D => "ADFS D (800K, RISC OS 2)",
            FloppyFormat::L => "ADFS L (640K, Arthur and BBC Master)",
        }
    }
}

/// An 819,200-byte image (2 sides, 80 tracks, 5 sectors of 1024 bytes),
/// or for L format 655,360 (2 sides, 80 tracks, 16 sectors of 256).
pub fn blank_floppy(format: FloppyFormat, name: &str) -> Vec<u8> {
    let mut d = vec![0; if format == FloppyFormat::L { 655_360 } else { 819_200 }];
    let (id, name) = (disc_id(name), disc_name(name));
    match format {
        FloppyFormat::D => {
            // The map, the root at &400, free space from &C00.
            old_map(&mut d, 3200, 0xC00 >> 8, &name, id);
            directory(&mut d[0x400..0x400 + SIZE], 0x400 >> 8, b"Hugo");
        }
        FloppyFormat::L => {
            // The map, the root at &200 (1280 bytes, its own parent, named
            // after the disc, as *Format makes it), free space from &700.
            old_map(&mut d, 2560, 0x700 >> 8, &name, id);
            let root = &mut d[0x200..0x200 + OLD_SIZE];
            root[1..5].copy_from_slice(b"Hugo");
            root[1275..1279].copy_from_slice(b"Hugo");
            put(root, 1238, 3, 0x200 >> 8);
            let name = if name.is_empty() { b"$" } else { &name[..] };
            put_name(root, 1228, 10, name);
            put_name(root, 1241, 19, name);
            if name.len() == 10 {
                root[1251] = 0;
            }
            root[1279] = directory_check_byte(root);
        }
        FloppyFormat::E => {
            // One zone at &000 and its copy at &400, the root at &800: all
            // fragment 2 (32 map bits of 128 bytes), then free space.
            let r = &mut d[4..64];
            r[..4].copy_from_slice(&[10, 5, 2, 2]); // sector size, sectors, heads, density
            r[4..7].copy_from_slice(&[15, 7, 1]); // idlen, log2bpmb, skew
            r[9] = 1; // zones
            put(r, 10, 2, 0x520); // zone spare
            put(r, 12, 4, 0x203); // root
            put(r, 16, 4, 819_200);
            put(r, 20, 2, id as i64);
            r[22..32].copy_from_slice(&free_space::padded(&name));
            // Fragment 2: bits 512-543, the id then a stop bit. Free: bits
            // 544-6911, the link (none) then a stop bit.
            for bit in [512 + 1, 543, 6911] {
                d[bit >> 3] |= 1 << (bit & 7);
            }
            put(&mut d, 1, 2, (544 - 8) | 0x8000);
            d[3] = 0xFF; // cross check (one zone)
            d[0] = zone_check(&d[..0x400]);
            d.copy_within(..0x400, 0x400);
            directory(&mut d[0x800..0x800 + SIZE], 0x203, b"Nick");
        }
    }
    d
}

fn old_map(d: &mut [u8], size: i64, free: i64, name: &[u8], id: u16) {
    put(d, 0x000, 3, free);
    put(d, 0x100, 3, size - free);
    put(d, 0x0FC, 3, size);
    free_space::set_name(d, name);
    put(d, 0x1FB, 2, id as i64);
    d[0x1FE] = 3;
    free_space::seal(d);
}

fn directory(d: &mut [u8], parent: i64, signature: &[u8; 4]) {
    d[1..5].copy_from_slice(signature);
    d[2043..2047].copy_from_slice(signature);
    put(d, 2010, 3, parent);
    put_name(d, 2013, 19, b"$"); // title
    put_name(d, 2032, 10, b"$"); // name
    d[2047] = directory_check_byte(d);
}

impl FloppyImage {
    /// A newly formatted disc with no file: everything on it counts as a
    /// change, to be saved somewhere.
    pub fn blank(format: FloppyFormat, name: &str) -> FloppyImage {
        let bytes = blank_floppy(format, name);
        let g = floppy::detect(&bytes).geometry.expect("a blank disc has a known format");
        let sector_size = g.sector_size;
        let mut image = FloppyImage::new(vec![0; bytes.len()], g, None, false);
        let mut store = FloppyStore::new(&mut image);
        for (i, s) in bytes.chunks(sector_size).enumerate().filter(|(_, s)| s.iter().any(|&b| b != 0)) {
            store.write((i * sector_size) as i64, s).expect("a blank disc takes every sector");
        }
        image
    }
}
