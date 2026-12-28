//! Where an ADFS filing system lives.

use crate::error::{AdfsError, HardDiscError, Result};
use crate::floppy::{DiscGeometry, FloppyImage, SharedFloppy};
use crate::host;
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::ops::Range;

/// Bytes by disc address, as FileCore sees them (a floppy's sectors side by
/// side for each track, a hard disc's from its first sector).
///
/// Addresses are signed, and wider than a disc's, so that nonsense from a
/// damaged one can be reckoned with before it's refused.
pub trait Store {
    fn size(&self) -> i64;
    /// Objects start on sector boundaries and are read and written in whole sectors.
    fn sector_size(&self) -> i64;
    fn read(&self, address: i64, count: i64) -> Result<Vec<u8>>;
    fn write(&mut self, address: i64, bytes: &[u8]) -> Result<()>;
    /// Byte ranges new objects keep clear of, even where the map says
    /// they're free: a copy protected floppy's odd tracks (all of each, as
    /// its protection may check the ordinary sectors on them too), or those
    /// an image is short of.
    fn unusable_areas(&self) -> Vec<Range<i64>> {
        vec![]
    }
}

macro_rules! forward_store {
    ($($generics:tt)*) => {
        impl<$($generics)* {
            fn size(&self) -> i64 {
                (**self).size()
            }
            fn sector_size(&self) -> i64 {
                (**self).sector_size()
            }
            fn read(&self, address: i64, count: i64) -> Result<Vec<u8>> {
                (**self).read(address, count)
            }
            fn write(&mut self, address: i64, bytes: &[u8]) -> Result<()> {
                (**self).write(address, bytes)
            }
            fn unusable_areas(&self) -> Vec<Range<i64>> {
                (**self).unusable_areas()
            }
        }
    };
}
forward_store!(S: Store + ?Sized> Store for &mut S);
forward_store!(S: Store + ?Sized> Store for Box<S>);

/// Refuses an access that isn't all on the disc.
fn on_disc(size: i64, address: i64, count: i64) -> Result<()> {
    if address < 0 || count < 0 || address.checked_add(count).is_none_or(|end| end > size) {
        return Err(AdfsError::Damaged("an address lies beyond the disc".to_string()).into());
    }
    Ok(())
}

pub(crate) fn overlaps(a: &Range<i64>, b: &Range<i64>) -> bool {
    a.start < b.end && b.start < a.end && !a.is_empty() && !b.is_empty()
}

/// A disc held in memory, such as a whole floppy image (with the parts
/// that couldn't be read from it, which stay unreadable here).
#[derive(Debug, Clone)]
pub struct MemoryStore {
    bytes: Vec<u8>,
    sector_size: i64,
    unreadable: Vec<Range<i64>>,
}

impl MemoryStore {
    pub fn new(bytes: Vec<u8>, sector_size: i64) -> Self {
        Self::with_unreadable(bytes, sector_size, vec![])
    }

    pub fn with_unreadable(bytes: Vec<u8>, sector_size: i64, unreadable: Vec<Range<i64>>) -> Self {
        MemoryStore { bytes, sector_size, unreadable }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

impl Store for MemoryStore {
    fn size(&self) -> i64 {
        self.bytes.len() as i64
    }
    fn sector_size(&self) -> i64 {
        self.sector_size
    }
    fn unusable_areas(&self) -> Vec<Range<i64>> {
        self.unreadable.clone()
    }
    fn read(&self, address: i64, count: i64) -> Result<Vec<u8>> {
        on_disc(self.size(), address, count)?;
        let wanted = address..address + count;
        if self.unreadable.iter().any(|r| overlaps(r, &wanted)) {
            return Err(AdfsError::Unreadable(
                "part of it is on sectors that aren't standard ADFS ones (the disc may be copy protected)".to_string(),
            )
            .into());
        }
        Ok(self.bytes[address as usize..(address + count) as usize].to_vec())
    }
    fn write(&mut self, address: i64, data: &[u8]) -> Result<()> {
        on_disc(self.size(), address, data.len() as i64)?;
        self.bytes[address as usize..][..data.len()].copy_from_slice(data);
        Ok(())
    }
}

/// How a `FloppyStore` gets at its disc: its own, a borrowed one, or one
/// shared with a drive (locked for each access).
pub trait FloppyAccess {
    fn image<R>(&self, f: impl FnOnce(&FloppyImage) -> R) -> R;
    fn image_mut<R>(&mut self, f: impl FnOnce(&mut FloppyImage) -> R) -> R;
}

impl FloppyAccess for FloppyImage {
    fn image<R>(&self, f: impl FnOnce(&FloppyImage) -> R) -> R {
        f(self)
    }
    fn image_mut<R>(&mut self, f: impl FnOnce(&mut FloppyImage) -> R) -> R {
        f(self)
    }
}

impl FloppyAccess for &mut FloppyImage {
    fn image<R>(&self, f: impl FnOnce(&FloppyImage) -> R) -> R {
        f(self)
    }
    fn image_mut<R>(&mut self, f: impl FnOnce(&mut FloppyImage) -> R) -> R {
        f(self)
    }
}

impl FloppyAccess for SharedFloppy {
    fn image<R>(&self, f: impl FnOnce(&FloppyImage) -> R) -> R {
        f(&self.lock().unwrap_or_else(|e| e.into_inner()))
    }
    fn image_mut<R>(&mut self, f: impl FnOnce(&mut FloppyImage) -> R) -> R {
        f(&mut self.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

/// A floppy in a drive, through its sectors: writes go into the image's
/// changes, as the machine's own do, so they're kept or discarded with them.
pub struct FloppyStore<I: FloppyAccess> {
    image: I,
    g: DiscGeometry,
}

/// Where a logical sector is.
#[derive(Clone, Copy)]
struct Place {
    side: usize,
    track: usize,
    id: usize,
}

impl<I: FloppyAccess> FloppyStore<I> {
    pub fn new(image: I) -> Self {
        let g = image.image(|i| i.geometry().clone());
        FloppyStore { image, g }
    }

    /// Logical sector `n`'s place. D, E and F formats alternate sides track
    /// by track; L format (256-byte sectors) has all of side 0, then side 1,
    /// as RISC OS's *Format and *Save lay it out.
    fn place(&self, n: usize) -> Place {
        let g = &self.g;
        let (id, t) = (g.first_sector_id + n % g.sectors_per_track, n / g.sectors_per_track);
        if g.sector_size == 256 {
            Place { side: t / g.tracks, track: t % g.tracks, id }
        } else {
            Place { side: t % g.sides, track: t / g.sides, id }
        }
    }

    /// Whether logical sector `n` is an ordinary one: there, once on its
    /// track, the right size, and without CRC errors.
    fn is_standard(&self, n: usize) -> bool {
        let p = self.place(n);
        let layout = self.image.image(|i| i.layout(p.side, p.track));
        let mut matches = layout.iter().filter(|h| h.id as usize == p.id);
        let (Some(h), None) = (matches.next(), matches.next()) else { return false };
        h.size() == self.g.sector_size && !h.id_crc_error && !h.data_crc_error && h.cylinder as usize == p.track
    }

    fn sector(&self, n: usize) -> Result<Vec<u8>> {
        let p = self.place(n);
        let data = if self.is_standard(n) { self.image.image(|i| i.read_sector(p.side, p.track, p.id)) } else { None };
        data.filter(|d| d.len() == self.g.sector_size).ok_or_else(|| {
            AdfsError::Unreadable(format!(
                "track {}, side {}, sector {} isn't a standard sector (the disc may be copy protected)",
                p.track, p.side, p.id
            ))
            .into()
        })
    }

    /// Whether logical track `t` is just the ordinary sectors, once each.
    fn is_standard_track(&self, t: usize) -> bool {
        let n = self.g.sectors_per_track;
        let p = self.place(t * n);
        self.image.image(|i| i.layout(p.side, p.track)).len() == n && (t * n..(t + 1) * n).all(|n| self.is_standard(n))
    }

    /// The sectors that can't be read: fewer than `unusable_areas`, as odd
    /// tracks can hold ordinary sectors too.
    pub fn unreadable_areas(&self) -> Vec<Range<i64>> {
        self.areas(self.g.sector_size, |n| !self.is_standard(n))
    }

    /// The units of `size` bytes that `odd` picks, neighbours joined.
    fn areas(&self, size: usize, odd: impl Fn(usize) -> bool) -> Vec<Range<i64>> {
        let mut out: Vec<Range<i64>> = vec![];
        for n in (0..self.g.total_bytes() / size).filter(|&n| odd(n)) {
            let r = (n * size) as i64..((n + 1) * size) as i64;
            match out.last_mut().filter(|last| last.end == r.start) {
                Some(last) => last.end = r.end,
                None => out.push(r),
            }
        }
        out
    }

    /// All of it that can be read, to look at (and hold open) without the
    /// disc itself.
    pub fn snapshot(&self) -> MemoryStore {
        let bytes = (0..self.g.total_bytes() / self.g.sector_size)
            .flat_map(|n| self.sector(n).unwrap_or_else(|_| vec![0; self.g.sector_size]))
            .collect();
        MemoryStore::with_unreadable(bytes, self.g.sector_size as i64, self.unreadable_areas())
    }
}

impl<I: FloppyAccess> Store for FloppyStore<I> {
    fn size(&self) -> i64 {
        self.g.total_bytes() as i64
    }
    fn sector_size(&self) -> i64 {
        self.g.sector_size as i64
    }
    fn unusable_areas(&self) -> Vec<Range<i64>> {
        self.areas(self.g.sectors_per_track * self.g.sector_size, |t| !self.is_standard_track(t))
    }
    fn read(&self, address: i64, count: i64) -> Result<Vec<u8>> {
        on_disc(self.size(), address, count)?;
        let (mut a, count) = (address as usize, count as usize);
        let mut out = Vec::with_capacity(count);
        while out.len() < count {
            let o = a % self.g.sector_size;
            let take = (self.g.sector_size - o).min(count - out.len());
            out.extend_from_slice(&self.sector(a / self.g.sector_size)?[o..o + take]);
            a += take;
        }
        Ok(out)
    }
    fn write(&mut self, address: i64, data: &[u8]) -> Result<()> {
        on_disc(self.size(), address, data.len() as i64)?;
        if self.image.image(|i| i.write_protected) {
            return Err(AdfsError::WriteProtected.into());
        }
        let (mut a, mut rest) = (address as usize, data);
        while !rest.is_empty() {
            let (n, o) = (a / self.g.sector_size, a % self.g.sector_size);
            let (now, later) = rest.split_at((self.g.sector_size - o).min(rest.len()));
            let mut s = self.sector(n)?;
            s[o..o + now.len()].copy_from_slice(now);
            let p = self.place(n);
            if !self.image.image_mut(|i| i.write_sector(p.side, p.track, p.id, &s)) {
                return Err(AdfsError::WriteProtected.into());
            }
            a += now.len();
            rest = later;
        }
        Ok(())
    }
}

/// A hard disc image file. Opened for itself: the machine's is left alone.
#[derive(Debug)]
pub struct FileStore {
    file: File,
    size: i64,
    sector_size: i64,
}

impl FileStore {
    pub fn open(path: &str, sector_size: i64, writable: bool) -> Result<Self> {
        let cannot = || HardDiscError::CannotOpen(path.to_string());
        let file = OpenOptions::new().read(true).write(writable).open(path).map_err(|_| cannot())?;
        let size = file.metadata().map_err(|_| cannot())?.len() as i64;
        Ok(FileStore { file, size, sector_size })
    }

    pub fn synchronize(&self) {
        let _ = self.file.sync_data();
    }
}

/// An I/O error in the system's words, without its number.
pub(crate) fn reason(e: &std::io::Error) -> String {
    let s = e.to_string();
    s.split(" (os error").next().unwrap_or("").to_string()
}

impl Store for FileStore {
    fn size(&self) -> i64 {
        self.size
    }
    fn sector_size(&self) -> i64 {
        self.sector_size
    }
    fn read(&self, address: i64, count: i64) -> Result<Vec<u8>> {
        on_disc(self.size, address, count)?;
        let mut b = vec![0; count as usize];
        match host::read_at(&self.file, &mut b, address as u64) {
            Ok(n) if n == b.len() => Ok(b),
            Ok(_) => Err(AdfsError::Unreadable("the file ends early".to_string()).into()),
            Err(e) => Err(AdfsError::Unreadable(reason(&e)).into()),
        }
    }
    fn write(&mut self, address: i64, bytes: &[u8]) -> Result<()> {
        on_disc(self.size, address, bytes.len() as i64)?;
        host::write_at(&self.file, bytes, address as u64).map_err(|e| AdfsError::Unreadable(reason(&e)).into())
    }
}

/// Holds a change's writes back until `commit`, so one that fails part way
/// leaves the disc as it was, and records what each changed block held
/// before (for undo).
pub struct BufferedStore<S: Store> {
    base: S,
    pending: BTreeMap<i64, Vec<u8>>,
}

const BLOCK: i64 = 256;

impl<S: Store> BufferedStore<S> {
    pub fn new(base: S) -> Self {
        BufferedStore { base, pending: BTreeMap::new() }
    }

    /// The store underneath, dropping any changes held.
    pub fn into_base(self) -> S {
        self.base
    }

    /// Writes the held changes to the store underneath.
    pub fn commit(&mut self) -> Result<Change> {
        let mut blocks = vec![];
        for (&n, after) in &self.pending {
            let before = self.base.read(n * BLOCK, after.len() as i64)?;
            if before != *after {
                blocks.push(Block { address: n * BLOCK, before, after: after.clone() });
            }
        }
        // Runs of neighbouring blocks go in one write.
        for run in blocks.chunk_by(|a, b| b.address == a.address + a.after.len() as i64) {
            let bytes: Vec<u8> = run.iter().flat_map(|b| &b.after).copied().collect();
            self.base.write(run[0].address, &bytes)?;
        }
        self.pending.clear();
        Ok(Change { blocks })
    }
}

impl<S: Store> Store for BufferedStore<S> {
    fn size(&self) -> i64 {
        self.base.size()
    }
    fn sector_size(&self) -> i64 {
        self.base.sector_size()
    }
    fn unusable_areas(&self) -> Vec<Range<i64>> {
        self.base.unusable_areas()
    }
    fn read(&self, address: i64, count: i64) -> Result<Vec<u8>> {
        let mut out = self.base.read(address, count)?;
        if count == 0 {
            return Ok(out);
        }
        for (&n, p) in self.pending.range(address / BLOCK..=(address + count - 1) / BLOCK) {
            let start = n * BLOCK;
            let (from, to) = (address.max(start), (address + count).min(start + BLOCK));
            out[(from - address) as usize..(to - address) as usize]
                .copy_from_slice(&p[(from - start) as usize..(to - start) as usize]);
        }
        Ok(out)
    }
    fn write(&mut self, address: i64, data: &[u8]) -> Result<()> {
        let count = data.len() as i64;
        on_disc(self.size(), address, count)?;
        if count == 0 {
            return Ok(());
        }
        // Whole blocks are taken as they come; partial ones are read first.
        for n in address / BLOCK..=(address + count - 1) / BLOCK {
            let start = n * BLOCK;
            let (from, to) = (address.max(start), (address + count).min(start + BLOCK));
            let part = &data[(from - address) as usize..(to - address) as usize];
            if to - from == BLOCK {
                self.pending.insert(n, part.to_vec());
                continue;
            }
            let mut block = match self.pending.remove(&n) {
                Some(b) => b,
                None => self.base.read(start, BLOCK.min(self.size() - start))?,
            };
            block[(from - start) as usize..(to - start) as usize].copy_from_slice(part);
            self.pending.insert(n, block);
        }
        Ok(())
    }
}

/// Part of a disc that a change wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub address: i64,
    pub before: Vec<u8>,
    pub after: Vec<u8>,
}

/// What a change to a disc replaced, block by block, so it can be undone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change {
    pub blocks: Vec<Block>,
}

impl Change {
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Puts back what the change replaced, provided nothing has written
    /// over it since, with a new disc ID (as any change gets). Returns the
    /// change that undoes this one.
    pub fn revert<S: Store>(&self, store: S) -> Result<Change> {
        self.revert_with_id(store, super::volume::random_disc_id())
    }

    pub fn revert_with_id<S: Store>(&self, store: S, disc_id: u16) -> Result<Change> {
        for b in &self.blocks {
            if store.read(b.address, b.after.len() as i64)? != b.after {
                return Err(AdfsError::ChangedSince.into());
            }
        }
        let mut buffered = BufferedStore::new(store);
        for b in &self.blocks {
            buffered.write(b.address, &b.before)?;
        }
        super::volume::Edit::of(buffered)?.commit_with_id(disc_id)
    }
}
