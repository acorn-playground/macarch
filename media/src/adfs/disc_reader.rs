//! Reads the files off an ADFS floppy image (ADF, or JFD or HFE), D format
//! (old map, "Hugo" directories, disc addresses in 256-byte units) or E
//! format (new map, "Nick" directories, fragment addresses), for copying
//! onto a hard disc. It's less strict than `Volume`: files can be got off a
//! disc whose map isn't quite right.
//!
//! The E format's map (from the PRM's FileCore chapter): one zone per
//! sector, each starting with a four-byte header; zone 0 also holds the
//! disc record in the 60 bytes after it, and its map bits start after that.
//! Each map bit stands for 2^log2bpmb bytes of disc. A fragment is `idlen`
//! bits of fragment id, then zero bits, ended by a set bit. A directory
//! entry's indirect address is the fragment id above bits 0-7, and in bits
//! 0-7 one more than the sector offset into the fragment (0 for none).
//! Free fragments are chained from the zone header's free link, each id
//! field holding the distance to the next.

use super::builder::Item;
use super::directory::SIZE;
use super::{inspector, le16, le24, le32};
use crate::error::{MediaError, ReadError, Result};
use crate::{floppy, hfe, host, jfd};
use std::borrow::Cow;
use std::collections::HashSet;

/// What's on a disc: its files, and its directories (which may be empty).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Contents {
    pub items: Vec<Item>,
    pub directories: Vec<Vec<String>>,
}

/// The files on a disc image, as items for `create` and `add`.
pub fn read_disc(raw: &[u8]) -> Result<Contents> {
    // JFD and HFE images: their standard sectors, in ADF order.
    let d = match floppy::detect(raw).format.as_str() {
        "JFD" => Cow::Owned(jfd::load(raw, None, true)?.merged_image()),
        "HFE" => Cow::Owned(hfe::load(raw, None, true)?.merged_image()),
        _ => Cow::Borrowed(raw),
    };
    let d = if matches!(d, Cow::Owned(_)) { &d[..d.len().min(819_200)] } else { &d[..] };
    let mut out = Contents::default();
    if d.len() >= 0x400 + SIZE && &d[0x401..0x405] == b"Hugo" {
        let fetch = |address: u32, length: usize| {
            let start = address as usize * 256;
            d.get(start..start.checked_add(length)?).map(<[u8]>::to_vec)
        };
        walk(&d[0x400..0x400 + SIZE], &[], &fetch, &mut out)?;
    } else {
        let map = NewMap::read(d).ok_or(ReadError::NotADFS)?;
        let root = map.fetch(map.root, SIZE).filter(|r| &r[1..5] == b"Nick").ok_or(ReadError::NotADFS)?;
        walk(&root, &[], &|address, length| map.fetch(address, length), &mut out)?;
    }
    Ok(out)
}

pub fn read_disc_file(path: &str) -> Result<Contents> {
    read_disc(&host::contents(path).ok_or_else(|| MediaError::Unreadable(path.to_string()))?)
}

type Fetch<'a> = dyn Fn(u32, usize) -> Option<Vec<u8>> + 'a;

fn walk(dir: &[u8], path: &[String], fetch: &Fetch, out: &mut Contents) -> Result<()> {
    for e in dir[5..SIZE - 41].chunks_exact(26).take_while(|e| e[0] != 0) {
        let mut here = path.to_vec();
        here.push(inspector::string(e, 0, 10));
        let bad = || ReadError::BadAddress(here.join("."));
        let (address, length, attributes) = (le24(e, 22), le32(e, 18) as usize, e[25]);
        if attributes & 0x08 != 0 {
            // (No floppy holds so many: a damaged one's are inside each other.)
            if path.len() >= 16 || out.directories.len() > 4096 {
                return Err(bad().into());
            }
            let sub = fetch(address, SIZE).ok_or_else(bad)?;
            out.directories.push(here.clone());
            walk(&sub, &here, fetch, out)?;
        } else {
            let data = fetch(address, length).ok_or_else(bad)?;
            let attributes = if attributes & 0x37 == 0 { 3 } else { attributes & 0x37 };
            out.items.push(Item { path: here, data, load: le32(e, 10), exec: le32(e, 14), attributes });
        }
    }
    Ok(())
}

/// Part of an object: its id, map-bit address and length in bits.
struct Fragment {
    id: i64,
    address: i64,
    bits: i64,
}

/// An E (or F) format disc's map.
struct NewMap<'a> {
    d: &'a [u8],
    sector_size: i64,
    /// Bytes to a map bit.
    unit: i64,
    root: u32,
    fragments: Vec<Fragment>,
}

impl<'a> NewMap<'a> {
    fn read(d: &'a [u8]) -> Option<Self> {
        if d.len() < 1024 {
            return None;
        }
        let r = &d[4..64];
        if !(8..=12).contains(&r[0]) {
            return None;
        }
        let sector_size = 1i64 << r[0];
        let (id_length, zones) = (r[4] as i64, r[9] as i64);
        let (root, disc_size) = (le32(r, 12), le32(r, 16) as i64);
        let size = d.len() as i64;
        if !(8..=21).contains(&id_length)
            || zones < 1
            || zones * sector_size > size
            || disc_size <= 0
            || disc_size > size + sector_size * 2
        {
            return None;
        }
        const HEADER_BITS: i64 = 32;
        const RECORD_BITS: i64 = 480;
        let sector_bits = sector_size * 8;
        let zone_bits = sector_bits - le16(r, 10);
        let bit = |z: i64, b: i64| {
            d.get((z * sector_size + b / 8) as usize).is_some_and(|byte| byte >> (b % 8) & 1 != 0)
        };
        let bits = |z: i64, b: i64| (0..id_length).fold(0, |v, i| v | (bit(z, b + i) as i64) << i);
        let mut fragments = vec![];
        for z in 0..zones {
            // The free chain: from bit 8 (the free link's own place).
            let mut free = HashSet::new();
            let mut link = le16(d, (z * sector_size) as usize + 1) & 0x7FFF;
            let mut at = 8;
            while link != 0 && at + link < sector_bits {
                at += link;
                free.insert(at);
                link = bits(z, at);
            }
            let mut b = if z == 0 { HEADER_BITS + RECORD_BITS } else { HEADER_BITS };
            let end = sector_bits.min(HEADER_BITS + zone_bits);
            while b + id_length < end {
                let e = (b + id_length..end).find(|&e| bit(z, e)).unwrap_or(end);
                if !free.contains(&b) {
                    let address = z * zone_bits + (b - HEADER_BITS) - RECORD_BITS;
                    fragments.push(Fragment { id: bits(z, b), address, bits: e + 1 - b });
                }
                b = e + 1;
            }
        }
        // (More than 4 GB to a bit is nonsense, but no more so than other sizes.)
        Some(NewMap { d, sector_size, unit: 1 << r[5].min(32), root, fragments })
    }

    /// `length` bytes from the object at indirect address `address`.
    fn fetch(&self, address: u32, length: usize) -> Option<Vec<u8>> {
        let (id, shared) = (address as i64 >> 8, address as i64 & 0xFF);
        let mut skip = if shared > 0 { (shared - 1) * self.sector_size } else { 0 };
        let mut out: Vec<u8> = vec![];
        for f in self.fragments.iter().filter(|f| f.id == id) {
            let (start, size) = (f.address * self.unit, f.bits * self.unit);
            if skip >= size {
                skip -= size;
                continue;
            }
            let from = start + skip;
            let take = (size - skip).min((length - out.len()) as i64);
            skip = 0;
            out.extend_from_slice(self.d.get(usize::try_from(from).ok()?..usize::try_from(from + take).ok()?)?);
            if out.len() == length {
                return Some(out);
            }
        }
        (out.len() == length).then_some(out)
    }
}
