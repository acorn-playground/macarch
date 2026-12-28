//! The new map, of E and F format floppies and new-map hard discs (from
//! the PRM's FileCore chapter). The disc record (in the boot block at &DC0
//! when there is one, and always in zone 0 after its header) gives the
//! shape. The map is a sector per zone, and a copy straight after; each
//! zone has a four-byte header (a check byte, the free link, a cross
//! check), and zone 0 the disc record's 60 bytes after it. Each map bit
//! after those stands for 2^log2bpmb bytes of disc.
//!
//! The bits are runs: a fragment is `idlen` bits of id, then zeros, ended
//! by a set bit. An object is the fragments with its id, in order from the
//! zone its id belongs to (ids are shared out among the zones), and is
//! addressed by its id above bits 0-7, which hold one more than a sector
//! offset when small objects share a fragment. Free runs are chained from
//! the free link at bit 8 of the zone, each holding the distance to the
//! next instead of an id. The map's own fragment and the root directory
//! have id 2.

use super::directory::SIZE;
use super::format::checksum;
use super::store::Store;
use super::volume::{Extent, Mapping};
use super::{free_space, le16, le32, put};
use crate::error::{AdfsError, Result};
use std::collections::{BTreeSet, HashSet};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Run {
    start: i64,
    length: i64,
    /// None for free space.
    id: Option<i64>,
}

impl Run {
    fn end(&self) -> i64 {
        self.start + self.length
    }
    fn is_free(&self) -> bool {
        self.id.is_none()
    }
}

/// Part of a free run to be used: the bits before it, and how many.
#[derive(Clone, Copy)]
struct Pick {
    zone: usize,
    index: usize,
    front: i64,
    bits: i64,
}

/// The boot block's place, and the disc record's in it.
const BOOT: i64 = 0xC00;
const RECORD: usize = 0x1C0;
/// Zone headers, and the disc record after zone 0's, in bits.
const HEADER_BITS: i64 = 32;
const RECORD_BITS: i64 = 480;

pub(crate) struct NewMap {
    sector_size: i64,
    id_length: i64,
    log2bpmb: i64,
    log2share: i64,
    root_address: u32,
    disc_size: i64,
    map_address: i64,
    zone_bits: i64,
    format_name: &'static str,
    zones: Vec<Vec<u8>>,
    runs: Vec<Vec<Run>>,
    dirty: BTreeSet<usize>,
    /// The boot block (hard discs and F format), to keep its disc record in step.
    boot: Option<Vec<u8>>,
    boot_changed: bool,
}

/// Where the map is, if `r` is a sensible new-map disc record.
fn map_address(r: &[u8]) -> Option<i64> {
    let (log2sec, id_length, log2bpmb) = (r[0], r[4], r[5]);
    let (zones, spare) = (r[9] as i64 | (r[42] as i64) << 8, le16(r, 10));
    if !(8..=12).contains(&log2sec)
        || !(8..=21).contains(&id_length)
        || log2bpmb > 16
        || !(1..=256).contains(&zones)
        || spare >= (8 << log2sec) - 512
    {
        return None;
    }
    let zone_bits = (8 << log2sec) - spare;
    Some(((zones >> 1) * zone_bits - if zones > 1 { RECORD_BITS } else { 0 }) << log2bpmb)
}

/// FileCore's zone check byte: the zone summed a word at a time from
/// the end with carries between the bytes, the header's own bytes
/// (but the check itself) last, folded to a byte.
pub(crate) fn zone_check(m: &[u8]) -> u8 {
    let mut v = [0u32; 4];
    for w in m[4..].rchunks_exact(4) {
        for k in 0..4 {
            let before = (k + 3) % 4;
            v[k] += w[k] as u32 + (v[before] >> 8);
            v[before] &= 0xFF;
        }
    }
    v[0] += v[3] >> 8;
    for k in 1..4 {
        v[k] += m[k] as u32 + (v[k - 1] >> 8);
    }
    (v[0] ^ v[1] ^ v[2] ^ v[3]) as u8
}

fn damaged(s: String) -> AdfsError {
    AdfsError::Damaged(s)
}

impl NewMap {
    /// None if the disc has no new map.
    pub fn read(store: &dyn Store) -> Result<Option<NewMap>> {
        // A boot block whose disc record matches the one in the map it
        // points to; or, without one (E format), the map at the start.
        let size = store.size();
        let mut found = None;
        if size >= 0xE00 {
            let b = store.read(BOOT, 0x200)?;
            let r = &b[RECORD..RECORD + 60];
            if checksum(&b) == b[0x1FF]
                && let Some(at) = map_address(r).filter(|&at| at > 0 && at + (1 << r[0]) <= size)
                && store.read(at, 64)?[4..16] == r[..12]
            {
                found = Some((r.to_vec(), at, Some(b)));
            }
        }
        if found.is_none() && size >= 1024 {
            let r = store.read(4, 60)?;
            if map_address(&r) == Some(0) {
                found = Some((r, 0, None));
            }
        }
        let Some((r, map_address, boot)) = found else { return Ok(None) };
        if r[41] != 0 || le32(&r, 36) != 0 {
            return Err(AdfsError::Unsupported("Discs over 512 MB".to_string()).into());
        }
        let sector_size = 1i64 << r[0];
        let zone_count = r[9] as i64 | (r[42] as i64) << 8;
        let disc_size = (le32(&r, 16) as i64).min(size);
        let zone_bits = sector_size * 8 - le16(&r, 10);
        if map_address + 2 * zone_count * sector_size > size {
            return Err(damaged("the map lies beyond the disc".to_string()).into());
        }
        if HEADER_BITS + zone_bits > sector_size * 8 {
            return Err(damaged("the map's zones are longer than its sectors".to_string()).into());
        }
        let mut map = NewMap {
            sector_size,
            id_length: r[4] as i64,
            log2bpmb: r[5] as i64,
            log2share: (r[40] as i64).min(16),
            root_address: le32(&r, 12),
            disc_size,
            map_address,
            zone_bits,
            format_name: match (zone_count, disc_size) {
                (1, ..=819_200) => "ADFS E",
                (_, ..=1_638_400) => "ADFS F",
                _ => "New-map hard disc",
            },
            zones: vec![],
            runs: vec![],
            dirty: BTreeSet::new(),
            boot,
            boot_changed: false,
        };
        let mut cross_check = 0;
        for z in 0..zone_count {
            let bytes = store.read(map_address + z * sector_size, sector_size)?;
            if zone_check(&bytes) != bytes[0] {
                return Err(damaged(format!("the map's check bytes are wrong (zone {z})")).into());
            }
            cross_check ^= bytes[3];
            map.zones.push(bytes);
        }
        if cross_check != 0xFF {
            return Err(damaged("the map's zones don't agree with each other".to_string()).into());
        }
        for z in 0..map.zones.len() {
            let runs = map.parse(z)?;
            map.runs.push(runs);
        }
        Ok(Some(map))
    }

    // MARK: Bits

    fn ids_per_zone(&self) -> i64 {
        self.zone_bits / (self.id_length + 1)
    }

    /// Map bits to a sector, so objects start and end on sector boundaries.
    fn sector_bits(&self) -> i64 {
        (self.sector_size >> self.log2bpmb).max(1)
    }

    fn first_bit(&self, z: usize) -> i64 {
        if z == 0 { HEADER_BITS + RECORD_BITS } else { HEADER_BITS }
    }

    fn end_bit(&self) -> i64 {
        HEADER_BITS + self.zone_bits
    }

    /// The map block (2^log2bpmb bytes of disc) of zone `z`'s first bit.
    fn first_block(&self, z: usize) -> i64 {
        if z == 0 { 0 } else { z as i64 * self.zone_bits - RECORD_BITS }
    }

    /// The map block of a zone's bit `b`.
    fn block(&self, z: usize, b: i64) -> i64 {
        b - self.first_bit(z) + self.first_block(z)
    }

    fn bit(&self, z: usize, i: i64) -> bool {
        self.zones[z].get(i as usize >> 3).is_some_and(|b| b >> (i & 7) & 1 != 0)
    }

    /// `n` bits as a number, the lowest first.
    fn bits(&self, z: usize, i: i64, n: i64) -> i64 {
        (0..n).fold(0, |v, k| v | (self.bit(z, i + k) as i64) << k)
    }

    fn set_bit(&mut self, z: usize, i: i64, on: bool) {
        let (b, mask) = (&mut self.zones[z][i as usize >> 3], 1u8 << (i & 7));
        *b = if on { *b | mask } else { *b & !mask };
    }

    fn parse(&self, z: usize) -> Result<Vec<Run>> {
        let broken = || damaged(format!("the map's free chain is broken (zone {z})"));
        let mut free = HashSet::new();
        let mut link = le16(&self.zones[z], 1) & 0x7FFF;
        let mut at = 8;
        while link != 0 {
            at += link;
            if at < self.first_bit(z) || at >= self.end_bit() || !free.insert(at) {
                return Err(broken().into());
            }
            link = self.bits(z, at, self.id_length);
        }
        let mut out = vec![];
        let mut b = self.first_bit(z);
        while b < self.end_bit() {
            let Some(e) = (b + self.id_length..self.end_bit()).find(|&e| self.bit(z, e)) else {
                return Err(damaged(format!("a fragment runs past the end of zone {z}")).into());
            };
            let id = if free.remove(&b) { None } else { Some(self.bits(z, b, self.id_length)) };
            out.push(Run { start: b, length: e + 1 - b, id });
            b = e + 1;
        }
        if !free.is_empty() {
            return Err(broken().into());
        }
        Ok(out)
    }

    // MARK: The disc record

    fn record(&self, o: usize, n: usize) -> &[u8] {
        &self.zones[0][4 + o..][..n]
    }

    fn set_record(&mut self, o: usize, bytes: &[u8]) {
        self.zones[0][4 + o..][..bytes.len()].copy_from_slice(bytes);
        if let Some(b) = &mut self.boot {
            b[RECORD + o..][..bytes.len()].copy_from_slice(bytes);
            self.boot_changed = true;
        }
        self.dirty.insert(0);
    }

    // MARK: Space

    /// The zone an id belongs to; the map and root's fragment starts in the
    /// middle one, with the map.
    fn zone_of(&self, id: i64) -> usize {
        let last = self.zones.len() - 1;
        if id == 2 { self.zones.len() / 2 } else { ((id / self.ids_per_zone().max(1)) as usize).min(last) }
    }

    /// The zones in the order an object with this id is looked for.
    fn zones_from(&self, z: usize) -> impl Iterator<Item = usize> + use<> {
        let n = self.zones.len();
        (0..n).map(move |i| (z + i) % n)
    }

    /// An unused id belonging to zone `z` (0 to 2 are FileCore's own).
    fn free_id(&self, z: usize, used: &HashSet<i64>) -> Option<i64> {
        let (z, n) = (z as i64, self.ids_per_zone());
        (3.max(z * n)..((z + 1) * n).min(1 << self.id_length)).find(|id| !used.contains(id))
    }

    fn round_up(&self, bits: i64) -> i64 {
        let s = self.sector_bits();
        (bits + s - 1) / s * s
    }

    /// The least a run can be: an id and its stop bit.
    fn least(&self) -> i64 {
        self.id_length + 1
    }

    fn blocks(&self, bytes: i64) -> i64 {
        (bytes + (1 << self.log2bpmb) - 1) >> self.log2bpmb
    }

    /// Where in the free run `r` an object can go: the bits before it and
    /// how many it can have, keeping clear of unusable areas. The first
    /// stretch with `need` bits, else the longest.
    fn room(&self, z: usize, r: Run, need: i64, unusable: &[Range<i64>]) -> (i64, i64) {
        // The unusable areas as bits of this run.
        let to_bit = |block: i64| block - self.first_block(z) + self.first_bit(z);
        let mut bad: Vec<Range<i64>> = unusable
            .iter()
            .map(|a| to_bit(a.start >> self.log2bpmb).max(r.start)..to_bit(self.blocks(a.end)).min(r.end()))
            .filter(|b| !b.is_empty())
            .collect();
        bad.sort_by_key(|b| b.start);
        bad.push(r.end()..r.end());
        let mut from = r.start;
        let mut best = (0, 0);
        for b in bad {
            if b.start > from {
                // Onto a sector boundary, leaving any free bits before it a
                // run of their own.
                let s = self.sector_bits();
                let mut front = from - r.start + (s - self.block(z, from) % s) % s;
                while front > 0 && front < self.least() {
                    front += s;
                }
                let available = b.start - r.start - front;
                if available >= need {
                    return (front, available);
                }
                if available > best.1 {
                    best = (front, available);
                }
            }
            from = from.max(b.end);
        }
        best
    }

    /// The free runs of a zone, with the room in each (see `room`).
    fn rooms(&self, zone: usize, need: i64, unusable: &[Range<i64>]) -> impl Iterator<Item = Pick> {
        let free = self.runs[zone].iter().enumerate().filter(|(_, r)| r.is_free());
        free.map(move |(index, &r)| {
            let (front, bits) = self.room(zone, r, need, unusable);
            Pick { zone, index, front, bits }
        })
    }

    /// Marks the picked parts of free runs as fragments of `id`.
    fn take(&mut self, mut picks: Vec<Pick>, id: i64) {
        // From the last, so earlier indices stay put.
        picks.sort_by_key(|p| std::cmp::Reverse((p.zone, p.index)));
        for p in picks {
            let r = self.runs[p.zone][p.index];
            let start = r.start + p.front;
            let rest = r.end() - start - p.bits;
            // Too few bits left over for a run of their own go with it.
            let bits = if rest < self.least() { p.bits + rest } else { p.bits };
            let pieces = [
                Run { start: r.start, length: p.front, id: None },
                Run { start, length: bits, id: Some(id) },
                Run { start: start + bits, length: r.end() - start - bits, id: None },
            ];
            self.runs[p.zone].splice(p.index..=p.index, pieces.into_iter().filter(|r| r.length > 0));
            self.dirty.insert(p.zone);
        }
    }

    fn encode(&mut self, z: usize) -> Result<()> {
        let runs = self.runs[z].clone();
        let mut free = runs.iter().filter(|r| r.is_free()).map(|r| r.start).peekable();
        let link = free.peek().map_or(0, |s| s - 8);
        for r in runs.iter() {
            let value = match r.id {
                Some(id) => id,
                None => {
                    free.next();
                    free.peek().map_or(0, |next| next - r.start)
                }
            };
            if value >= 1 << self.id_length {
                return Err(AdfsError::MapFull.into());
            }
            for i in 0..r.length {
                let on = i == r.length - 1 || (i < self.id_length && value >> i & 1 != 0);
                self.set_bit(z, r.start + i, on);
            }
        }
        let b = &mut self.zones[z];
        b[1] = link as u8;
        b[2] = (link >> 8) as u8 & 0x7F | b[2] & 0x80;
        b[0] = zone_check(b);
        Ok(())
    }
}

impl Mapping for NewMap {
    fn format_name(&self) -> &'static str {
        self.format_name
    }
    fn is_new(&self) -> bool {
        true
    }
    fn root_address(&self) -> u32 {
        self.root_address
    }
    fn disc_size(&self) -> i64 {
        self.disc_size
    }
    fn free_areas(&self) -> Vec<Range<i64>> {
        let mut out = vec![];
        for (z, runs) in self.runs.iter().enumerate() {
            for r in runs.iter().filter(|r| r.is_free()) {
                let a = self.block(z, r.start) << self.log2bpmb;
                out.push(a..a + (r.length << self.log2bpmb));
            }
        }
        out
    }
    fn directory_signature(&self) -> &'static [u8; 4] {
        b"Nick"
    }
    fn directory_size(&self) -> usize {
        SIZE
    }

    fn disc_name(&self) -> Vec<u8> {
        self.record(22, 10).to_vec()
    }
    fn set_disc_name(&mut self, name: &[u8]) {
        self.set_record(22, &free_space::padded(name));
    }
    fn boot_option(&self) -> u8 {
        self.record(7, 1)[0]
    }
    fn set_boot_option(&mut self, n: u8) {
        self.set_record(7, &[n]);
    }
    fn set_disc_id(&mut self, id: u16) {
        self.set_record(20, &id.to_le_bytes());
    }

    fn extents(&self, object: u32, length: i64) -> Result<Vec<Extent>> {
        let (id, offset) = (object as i64 >> 8, object as i64 & 0xFF);
        let mut skip = if offset > 0 { (offset - 1) * (self.sector_size << self.log2share) } else { 0 };
        let mut out = vec![];
        let mut remaining = length;
        if remaining <= 0 {
            return Ok(out);
        }
        for z in self.zones_from(self.zone_of(id)) {
            for r in self.runs[z].iter().filter(|r| r.id == Some(id)) {
                let (start, size) = (self.block(z, r.start) << self.log2bpmb, r.length << self.log2bpmb);
                if skip >= size {
                    skip -= size;
                    continue;
                }
                let take = (size - skip).min(remaining);
                out.push(Extent { start: start + skip, count: take });
                skip = 0;
                remaining -= take;
                if remaining == 0 {
                    return Ok(out);
                }
            }
        }
        Err(damaged(format!("an object's fragments are missing from the map (id {id})")).into())
    }

    fn allocate(&mut self, length: i64, unusable: &[Range<i64>]) -> Result<Option<u32>> {
        let least = self.least();
        let need = self.round_up(least.max(self.blocks(length)));
        let used: HashSet<i64> = self.runs.iter().flatten().filter_map(|r| r.id).collect();
        // One fragment, first fit.
        let one = (0..self.zones.len())
            .find_map(|z| Some((self.rooms(z, need, unusable).find(|p| p.bits >= need)?, self.free_id(z, &used)?)));
        if let Some((p, id)) = one {
            self.take(vec![Pick { bits: need, ..p }], id);
            return Ok(Some((id << 8) as u32));
        }
        // Several, all with one id, in the order they'll be looked for.
        let first = (0..self.zones.len()).find(|&z| self.rooms(z, need, unusable).any(|p| p.bits >= least));
        let Some((first, id)) = first.and_then(|z| Some((z, self.free_id(z, &used)?))) else { return Ok(None) };
        let mut picks = vec![];
        let mut remaining = need;
        'zones: for z in self.zones_from(first) {
            for (index, &r) in self.runs[z].iter().enumerate().filter(|(_, r)| r.is_free()) {
                let (front, available) = self.room(z, r, remaining, unusable);
                if available < least {
                    continue;
                }
                let mut bits = available.min(self.round_up(remaining.max(least)));
                if available - bits < least {
                    bits = available;
                }
                picks.push(Pick { zone: z, index, front, bits });
                remaining -= bits;
                if remaining <= 0 {
                    break 'zones;
                }
            }
        }
        if remaining > 0 {
            return Ok(None);
        }
        self.take(picks, id);
        Ok(Some((id << 8) as u32))
    }

    fn space_for(&self, length: i64) -> i64 {
        self.round_up(self.least().max(self.blocks(length))) << self.log2bpmb
    }

    // Id 2 is the map's own fragment, which small objects in the root can share.
    fn may_be_shared(&self, address: u32) -> bool {
        address >> 8 > 2
    }

    fn release(&mut self, address: u32, _: i64) -> Result<()> {
        let id = address as i64 >> 8;
        if id <= 2 {
            return Ok(());
        }
        for (z, runs) in self.runs.iter_mut().enumerate() {
            if !runs.iter().any(|r| r.id == Some(id)) {
                continue;
            }
            let mut merged: Vec<Run> = vec![];
            for mut r in runs.drain(..) {
                if r.id == Some(id) {
                    r.id = None;
                }
                match merged.last_mut().filter(|last| last.is_free() && r.is_free() && last.end() == r.start) {
                    Some(last) => last.length += r.length,
                    None => merged.push(r),
                }
            }
            *runs = merged;
            self.dirty.insert(z);
        }
        Ok(())
    }

    fn flush(&mut self, store: &mut dyn Store) -> Result<()> {
        let n = self.zones.len() as i64;
        for z in std::mem::take(&mut self.dirty) {
            self.encode(z)?;
            for copy in [0, n] {
                store.write(self.map_address + (copy + z as i64) * self.sector_size, &self.zones[z])?;
            }
        }
        if self.boot_changed
            && let Some(b) = &mut self.boot
        {
            let check = checksum(b);
            put(b, 0x1FF, 1, check as i64);
            store.write(BOOT, b)?;
            self.boot_changed = false;
        }
        Ok(())
    }
}
