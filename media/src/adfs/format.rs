//! Lays out an empty ADFS filing system on a new hard disc image, as
//! !HForm's old-map option does, so RISC OS 2 and 3.1 can use the drive
//! without the Apps disc. The layout ("D" format, from the PRM's FileCore
//! chapter and RISC OS Open's documentation):
//!
//! ```text
//! &000  old free space map (two 256-byte halves, each with a check byte)
//! &400  root directory "$" (new 2048-byte directory, "Hugo")
//! &C00  boot block: defect list, ST506 parameters, disc record, checksum
//! &E00  free space to the end of the drive
//! ```

use super::builder::{self, Item};
use super::directory::{SIZE, tail};
use super::{free_space, le32, put};
use crate::date::Timestamp;
use crate::error::{HardDiscError, Result};
use crate::hard_disc::{HardDiscGeometry, HardDiscImage};
use crate::{system_apps, text};
use std::collections::HashSet;

/// Where an old-map hard disc's files start.
pub(crate) const FIRST_FREE: i64 = 0xE00;

/// `system`: with !System and !Scrap on it (see `with_system`).
pub fn create_formatted_image(
    path: &str,
    geometry: HardDiscGeometry,
    name: &str,
    system: Option<Timestamp>,
) -> Result<()> {
    if let Some(date) = system {
        let (items, directories) = with_system(vec![], date);
        return builder::create(path, geometry, name, &items, &directories, 0);
    }
    can_be_recorded(path, geometry)?;
    HardDiscImage::create(path, geometry)?.fill(&layout(geometry, name, disc_id(name)))
}

/// Refuses a shape the disc record has no room for.
pub(crate) fn can_be_recorded(path: &str, g: HardDiscGeometry) -> Result<()> {
    let fits = (1..=255).contains(&g.heads)
        && (1..=255).contains(&g.sectors_per_track)
        && matches!(g.sector_size, 256 | 512 | 1024 | 2048 | 4096)
        && (1..=65535).contains(&g.cylinders)
        && g.byte_count() >= FIRST_FREE;
    if fits { Ok(()) } else { Err(HardDiscError::Create(format!("{path} (a drive can't have that shape)")).into()) }
}

/// `items` with !System and !Scrap added, set up as Acorn's RISC OS 3.1
/// hard discs had them (see `system_apps`), and an empty Library
/// directory, leaving out any that `items` already has. Installers such
/// as Acorn C/C++'s put their modules in System:Modules, so need a
/// !System they can write to, and their tools in the library: RISC OS
/// makes $.Library the library when it starts on the disc (a machine
/// with a hard disc starts on drive 4).
pub fn with_system(mut items: Vec<Item>, date: Timestamp) -> (Vec<Item>, Vec<Vec<String>>) {
    let present: HashSet<String> = items.iter().filter_map(|i| i.path.first()).map(|n| n.to_uppercase()).collect();
    let wanted = |path: &Vec<String>| !present.contains(&path[0].to_uppercase());
    let (apps, mut directories) = system_apps::items(date);
    directories.push(vec!["Library".to_string()]);
    directories.retain(wanted);
    items.extend(apps.into_iter().filter(|i| wanted(&i.path)));
    (items, directories)
}

/// A stable disc id from the name (HForm picks one at random; any value will do).
pub(crate) fn disc_id(name: &str) -> u16 {
    name.bytes().fold(0x4D41, |h: u16, b| h.wrapping_mul(31).wrapping_add(b as u16))
}

/// Letters, digits and underscores only (a disc name cannot hold spaces
/// or path characters), at most ten.
pub(crate) fn disc_name(s: &str) -> Vec<u8> {
    s.bytes().filter(|b| b.is_ascii_alphanumeric() || *b == b'_').take(10).collect()
}

/// The first &E00 bytes of the disc.
pub fn layout(g: HardDiscGeometry, name: &str, id: u16) -> Vec<u8> {
    let mut d = vec![0; FIRST_FREE as usize];
    // The old map counts in 256-byte units whatever the sector size.
    let sectors = g.byte_count() / 256;

    // Free space map: one free area from &E00 to the end.
    put(&mut d, 0x000, 3, FIRST_FREE >> 8);
    put(&mut d, 0x100, 3, sectors - (FIRST_FREE >> 8));
    put(&mut d, 0x0FC, 3, sectors);
    let n = disc_name(name);
    if !n.is_empty() {
        free_space::set_name(&mut d, &n);
    }
    put(&mut d, 0x1FB, 2, id as i64);
    d[0x1FD] = 0; // boot option
    d[0x1FE] = 3; // one free-list entry
    free_space::seal(&mut d);

    // Root directory at &400 (its own parent).
    let root = &mut d[0x400..0x400 + SIZE];
    root[1..5].copy_from_slice(b"Hugo");
    root[2043..2047].copy_from_slice(b"Hugo");
    put(root, 2010, 3, 0x400 >> 8);
    root[2013] = b'$'; // title
    root[2032] = b'$'; // name
    root[2047] = directory_check_byte(root);

    // Boot block at &C00.
    let b = &mut d[0xC00..0xE00];
    put(b, 0, 4, 0x2000_0000); // empty defect list
    put(b, 0x1AC, 4, -1); // end of defect space
    if g.sector_size == 256 {
        // HD63463 parameters: step rate, gaps, step-pulse width, low-current
        // and precompensation cylinders, then the park address. (IDE
        // drives need none.)
        b[0x1B3..0x1B8].copy_from_slice(&[0x00, 0x0A, 0x20, 0x0C, 0x0D]);
        put(b, 0x1B8, 3, 0x3FF);
        b[0x1BA] = 128;
        b[0x1BB] = 0;
        put(b, 0x1BC, 4, park_address(g));
    }
    // Disc record (old map: zones 0, root &400, whole-drive size).
    b[0x1C0] = g.sector_size.trailing_zeros() as u8;
    b[0x1C1] = g.sectors_per_track as u8;
    b[0x1C2] = g.heads as u8;
    put(b, 0x1CC, 4, 0x400);
    put(b, 0x1D0, 4, g.byte_count());
    b[0x1FF] = checksum(b);
    d
}

/// Where an ST506 drive's heads rest: its last cylinder.
pub(crate) fn park_address(g: HardDiscGeometry) -> i64 {
    (g.cylinders - 1) * g.heads * g.sectors_per_track * 256
}

/// FileCore's check byte for a map half or boot block: an 8-bit add
/// with carry over every byte but the last, from the top down.
pub(crate) fn checksum(d: &[u8]) -> u8 {
    let (mut sum, mut carry) = (0u32, 0);
    for &b in d[..d.len() - 1].iter().rev() {
        let t = sum + b as u32 + carry;
        carry = t >> 8;
        sum = t & 0xFF;
    }
    sum as u8
}

/// The directory check byte: words and bytes of the used entries and of
/// the tail (after its first byte, before the closing name), accumulated
/// with a 13-bit rotate, then folded to a byte. A 2048-byte directory's
/// tail is its last 41 bytes; an old 1280-byte one's (L format) its last 53.
pub(crate) fn directory_check_byte(dir: &[u8]) -> u8 {
    let tail = tail(dir.len());
    let mut acc = 0u32;
    let mut step = |v: u32| acc = v ^ acc.rotate_right(13);
    let mut entries = 5;
    while entries + 26 <= tail && dir[entries] != 0 {
        entries += 26;
    }
    let words = entries & !3;
    (0..words).step_by(4).for_each(|o| step(le32(dir, o)));
    (words..entries).for_each(|o| step(dir[o] as u32));
    (tail + 1..dir.len() - 4).step_by(4).for_each(|o| step(le32(dir, o)));
    acc ^= acc >> 16;
    acc ^= acc >> 8;
    acc as u8
}

/// Whether an ADFS directory can hold `s` as a name.
pub fn is_valid_name(s: &str) -> bool {
    let b = text::latin1(s);
    s.chars().all(|c| c as u32 <= 0xFF)
        && (1..=10).contains(&b.len())
        && b.iter().all(|b| *b > 0x20 && *b != 0x7F && !b"$&@^%\\:.#*\"|".contains(b))
}
