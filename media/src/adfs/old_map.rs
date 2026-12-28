//! The old free space map, of L, M, S and D format floppies and old-map
//! hard discs: a list of free areas (see `free_space`), in 256-byte units.
//! The disc's size is at &FC, its name interleaved at &F7 and &1F6, its ID
//! at &1FB and its boot option at &1FD. The root directory is at &400 (D
//! format: 2048-byte directories) or &200 (L, M and S: the old 1280-byte
//! ones). Objects are contiguous, and start on sector boundaries.

use super::directory::{OLD_SIZE, SIZE};
use super::free_space::{self, Area, MAX_AREAS};
use super::store::{Store, overlaps};
use super::volume::{Extent, Mapping};
use super::{le24, put};
use crate::error::{AdfsError, Result};
use std::ops::Range;

pub(crate) struct OldMap {
    map: Vec<u8>,
    /// Free areas, by address.
    free: Vec<Area>,
    /// The sector size in 256-byte units.
    unit: i64,
    disc_size: i64,
    format_name: &'static str,
    root_address: u32,
    directory_size: usize,
    changed: bool,
}

impl OldMap {
    /// None if the disc has no old map.
    pub fn read(store: &dyn Store) -> Result<Option<OldMap>> {
        let damaged = |s: &str| AdfsError::Damaged(s.to_string());
        let size = store.size();
        if size < 0x700 {
            return Ok(None);
        }
        let map = store.read(0, 0x200)?;
        let (root, directory_size) = if size >= 0xC00 && &store.read(0x400, 8)?[1..5] == b"Hugo" {
            (0x400, SIZE)
        } else if &store.read(0x200, 8)?[1..5] == b"Hugo" {
            (0x200, OLD_SIZE)
        } else {
            return Ok(None);
        };
        if !free_space::checks(&map) {
            return Err(damaged("the free space map's check bytes are wrong").into());
        }
        let mut free =
            free_space::parse(&map).ok_or_else(|| damaged("the free space map's length is wrong"))?;
        let sectors = le24(&map, 0x0FC) as i64;
        let disc_size = if sectors > 0 { (sectors * 256).min(size) } else { size };
        // Empty entries (Repton 3 has one, at the disc's end) are dropped.
        free.retain(|a| a.length > 0);
        if free.iter().any(|a| a.end() * 256 > disc_size) {
            return Err(damaged("a free area lies beyond the disc").into());
        }
        free.sort_by_key(|a| a.start);
        const KB: i64 = 1024;
        let format_name = if directory_size == OLD_SIZE {
            match disc_size {
                n if n <= 160 * KB => "ADFS S",
                n if n <= 320 * KB => "ADFS M",
                n if n <= 640 * KB => "ADFS L",
                _ => "Old-map hard disc",
            }
        } else if size <= 1024 * KB {
            "ADFS D"
        } else {
            "Old-map hard disc"
        };
        Ok(Some(OldMap {
            map,
            free,
            unit: (store.sector_size() / 256).max(1),
            disc_size,
            format_name,
            root_address: root >> 8,
            directory_size,
            changed: false,
        }))
    }

    fn round_up(&self, n: i64) -> i64 {
        let u = self.unit * 256;
        (n.max(1) + u - 1) / u * u
    }
}

impl Mapping for OldMap {
    fn format_name(&self) -> &'static str {
        self.format_name
    }
    fn is_new(&self) -> bool {
        false
    }
    fn root_address(&self) -> u32 {
        self.root_address
    }
    fn disc_size(&self) -> i64 {
        self.disc_size
    }
    fn free_areas(&self) -> Vec<Range<i64>> {
        self.free.iter().map(|a| a.start * 256..a.end() * 256).collect()
    }
    fn directory_signature(&self) -> &'static [u8; 4] {
        b"Hugo"
    }
    fn directory_size(&self) -> usize {
        self.directory_size
    }

    fn disc_name(&self) -> Vec<u8> {
        free_space::name(&self.map)
    }
    fn set_disc_name(&mut self, name: &[u8]) {
        free_space::set_name(&mut self.map, name);
        self.changed = true;
    }
    fn boot_option(&self) -> u8 {
        self.map[0x1FD]
    }
    fn set_boot_option(&mut self, n: u8) {
        self.map[0x1FD] = n;
        self.changed = true;
    }
    fn set_disc_id(&mut self, id: u16) {
        put(&mut self.map, 0x1FB, 2, id as i64);
        self.changed = true;
    }

    fn extents(&self, address: u32, length: i64) -> Result<Vec<Extent>> {
        let start = address as i64 * 256;
        if start + length > self.disc_size {
            return Err(AdfsError::Damaged("an object lies beyond the disc".to_string()).into());
        }
        Ok(vec![Extent { start, count: length }])
    }

    /// First fit, on a sector boundary, clear of unusable areas.
    fn allocate(&mut self, length: i64, unusable: &[Range<i64>]) -> Result<Option<u32>> {
        let need = self.round_up(length) / 256;
        let aligned = |n: i64| (n + self.unit - 1) / self.unit * self.unit;
        for (i, a) in self.free.iter().enumerate() {
            let mut start = aligned(a.start);
            while start + need <= a.end()
                && let Some(bad) = unusable.iter().find(|r| overlaps(r, &(start * 256..(start + need) * 256)))
            {
                start = aligned((bad.end + 255) / 256);
            }
            if start + need > a.end() {
                continue;
            }
            free_space::take(&mut self.free, i, start, need);
            if self.free.len() > MAX_AREAS {
                return Err(AdfsError::MapFull.into());
            }
            self.changed = true;
            return Ok(Some(start as u32));
        }
        Ok(None)
    }

    fn space_for(&self, length: i64) -> i64 {
        self.round_up(length)
    }

    fn may_be_shared(&self, _: u32) -> bool {
        false
    }

    fn release(&mut self, address: u32, length: i64) -> Result<()> {
        if length <= 0 {
            return Ok(());
        }
        let mut areas = std::mem::take(&mut self.free);
        areas.push(Area { start: address as i64, length: self.round_up(length) / 256 });
        self.free = free_space::merged(areas);
        if self.free.len() > MAX_AREAS {
            return Err(AdfsError::MapFull.into());
        }
        self.changed = true;
        Ok(())
    }

    fn flush(&mut self, store: &mut dyn Store) -> Result<()> {
        if self.changed {
            free_space::encode(&mut self.map, &self.free);
            store.write(0, &self.map)?;
            self.changed = false;
        }
        Ok(())
    }
}
