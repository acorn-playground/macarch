//! The old map's free space list: up to 82 free areas, three-byte start
//! addresses from &000 and lengths from &100, in 256-byte units, with the
//! list's end (three bytes an entry) at &1FE. Each half of the map ends with
//! a check byte.

use super::format::checksum;
use super::{le24, put};

pub(crate) const MAX_AREAS: usize = 82;

/// Free space, in 256-byte units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Area {
    pub start: i64,
    pub length: i64,
}

impl Area {
    pub fn end(&self) -> i64 {
        self.start + self.length
    }
}

pub(crate) fn checks(map: &[u8]) -> bool {
    checksum(&map[..0x100]) == map[0xFF] && checksum(&map[0x100..0x200]) == map[0x1FF]
}

/// The list as it's written, or None if its length is wrong.
pub(crate) fn parse(map: &[u8]) -> Option<Vec<Area>> {
    let end = map[0x1FE] as usize;
    (end.is_multiple_of(3) && end / 3 <= MAX_AREAS).then(|| {
        let at = |o| le24(map, o) as i64;
        (0..end).step_by(3).map(|i| Area { start: at(i), length: at(0x100 + i) }).collect()
    })
}

/// The areas by address, those that touch joined.
pub(crate) fn merged(mut areas: Vec<Area>) -> Vec<Area> {
    areas.sort_by_key(|a| a.start);
    let mut out: Vec<Area> = vec![];
    for a in areas {
        match out.last_mut().filter(|last| last.end() >= a.start) {
            Some(last) => last.length = last.length.max(a.end() - last.start),
            None => out.push(a),
        }
    }
    out
}

/// Takes `need` units at `start` out of area `i`.
pub(crate) fn take(areas: &mut Vec<Area>, i: usize, start: i64, need: i64) {
    let a = areas[i];
    let pieces = [
        Area { start: a.start, length: start - a.start },
        Area { start: start + need, length: a.end() - start - need },
    ];
    areas.splice(i..=i, pieces.into_iter().filter(|p| p.length > 0));
}

pub(crate) fn total(areas: &[Area]) -> i64 {
    areas.iter().map(|a| a.length).sum()
}

/// Puts the list in a map, and its check bytes.
pub(crate) fn encode(map: &mut [u8], areas: &[Area]) {
    map[..0xF6].fill(0);
    map[0x100..0x1F6].fill(0);
    for (i, a) in areas.iter().enumerate() {
        put(map, 3 * i, 3, a.start);
        put(map, 0x100 + 3 * i, 3, a.length);
    }
    map[0x1FE] = (3 * areas.len()) as u8;
    seal(map);
}

/// Works out the map's two check bytes.
pub(crate) fn seal(map: &mut [u8]) {
    map[0x0FF] = checksum(&map[..0x100]);
    map[0x1FF] = checksum(&map[0x100..0x200]);
}

/// The disc's name, which the map interleaves: even characters at &F7, odd
/// ones at &1F6.
pub(crate) fn name(map: &[u8]) -> Vec<u8> {
    (0..5).flat_map(|k| [map[0xF7 + k], map[0x1F6 + k]]).collect()
}

pub(crate) fn set_name(map: &mut [u8], name: &[u8]) {
    let padded = padded(name);
    for k in 0..5 {
        map[0xF7 + k] = padded[2 * k];
        map[0x1F6 + k] = padded[2 * k + 1];
    }
}

/// A disc's name in ten characters, spaces after it.
pub(crate) fn padded(name: &[u8]) -> [u8; 10] {
    let mut b = [0x20; 10];
    for (to, from) in b.iter_mut().zip(name) {
        *to = *from;
    }
    b
}
