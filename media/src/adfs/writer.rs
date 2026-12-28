//! Adds files to an existing old-map hard disc (the layout `format` and
//! `builder` make, and !HForm's old-map option), so software that came as
//! archives can join what is already on the drive.
//!
//! Files are contiguous, so each one takes the first free area big enough.
//! Missing directories are made, and a file of the same name is replaced
//! (its space freed first). A changed directory's master sequence number,
//! at its start and at &7FA, goes up by one as FileCore's own writes do.
//!
//! With `compact`, the drive is first compacted as *Compact does: every
//! file and directory slides down, in address order, to close the gaps
//! below it, the directories are pointed at the new places (a moved
//! directory's children at it as their parent), and the free space becomes
//! one area at the end. Each move goes to a lower address, so copying them
//! in that order never overwrites data still to be moved.
//!
//! Changes are made to a clone of the image that then takes its place, so
//! a failure part way leaves the drive as it was. The machine must not
//! have the drive open while this runs: RISC OS keeps the map and
//! directories in memory.

use super::builder::{self, Item, key};
use super::directory::{Directory, MAX_ENTRIES, PARENT, RawEntry, SIZE};
use super::format::{FIRST_FREE, checksum, is_valid_name, park_address};
use super::free_space::{self, Area, MAX_AREAS};
use super::store::reason;
use super::{le24, le32, put};
use crate::error::{BuildError, HardDiscError, Result, WriteError};
use crate::hard_disc::HardDiscGeometry;
use crate::{host, text};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    /// RISC OS paths below "$", e.g. "!NetUtils.!Run".
    pub added: Vec<String>,
    pub replaced: Vec<String>,
    pub directories_made: Vec<String>,
    pub bytes_free: i64,
    /// Moved while compacting (0 when not compacted).
    pub bytes_moved: i64,
}

/// What `add` would do, without changing the image.
pub fn plan(path: &str, items: &[Item], compact: bool) -> Result<Summary> {
    Drive::open(path, false)?.add_after(items, compact)
}

/// Adds `items` to the image at `path`.
pub fn add(path: &str, items: &[Item], compact: bool) -> Result<Summary> {
    on_clone(path, |d| d.add_after(items, compact))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub geometry: HardDiscGeometry,
    /// The drive's size, and the end of the highest file or directory on it.
    pub size: i64,
    pub used_end: i64,
    pub bytes_free: i64,
    /// The smallest size the drive could have once compacted.
    pub compacted_end: i64,
}

pub fn usage(path: &str) -> Result<Usage> {
    let mut d = Drive::open(path, false)?;
    let objects = d.objects()?;
    Ok(Usage {
        geometry: d.geometry,
        size: d.end,
        used_end: used_end(&objects),
        bytes_free: free_space::total(&d.free) * 256,
        compacted_end: d.compacted_end(&objects),
    })
}

/// Changes the drive's size to `geometry`'s, keeping its sector size.
/// Disc addresses are byte offsets whatever the shape, so files stay
/// where they are: the map's size and free space, the boot block's
/// disc record (and, for ST506, the park address) and the file's length
/// change. Shrinking needs everything to lie below the new end;
/// `compact` closes up the gaps first.
pub fn resize(path: &str, geometry: HardDiscGeometry, compact: bool) -> Result<Usage> {
    super::format::can_be_recorded(path, geometry)?;
    on_clone(path, |d| {
        if compact {
            d.compact()?;
        }
        d.resize(geometry)
    })?;
    usage(path)
}

/// A drive's contents: every file (with its addresses and attributes) and
/// every directory, and the disc's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveContents {
    pub name: String,
    pub files: Vec<Item>,
    pub directories: Vec<Vec<String>>,
}

pub fn contents(path: &str) -> Result<DriveContents> {
    fn walk(d: &mut Drive, at: i64, within: &[String], out: &mut DriveContents) -> Result<()> {
        if within.len() >= DEEPEST {
            return Err(too_deep(&within.join(".")).into());
        }
        let name = [&["$".to_string()], within].concat().join(".");
        for e in d.directory(at, &name)?.entries.clone() {
            let mut path = within.to_vec();
            path.push(e.string());
            let at = e.address as i64 * 256;
            if e.is_directory() {
                out.directories.push(path.clone());
                walk(d, at, &path, out)?;
            } else {
                if at + e.length as i64 > d.size {
                    return Err(WriteError::Damaged(format!("{} lies beyond the drive", path.join("."))).into());
                }
                let data = d.read(at, e.length as usize);
                out.files.push(Item { path, data, load: e.load, exec: e.exec, attributes: e.attributes & 0x37 });
            }
        }
        Ok(())
    }
    let mut d = Drive::open(path, false)?;
    let name = free_space::name(&d.map);
    let name: String = name.iter().take_while(|c| (0x21..0x7F).contains(*c)).map(|&c| c as char).collect();
    let mut out = DriveContents {
        name: if name.is_empty() { "HardDisc4".to_string() } else { name },
        files: vec![],
        directories: vec![],
    };
    walk(&mut d, ROOT, &[], &mut out)?;
    Ok(out)
}

/// A new drive of shape `geometry` at `destination`, holding what's on
/// the drive at `source`: to move an ST506 drive's files to an IDE one,
/// say, as the two have different sector sizes.
pub fn copy(source: &str, destination: &str, geometry: HardDiscGeometry) -> Result<()> {
    let c = contents(source)?;
    builder::create(destination, geometry, &c.name, &c.files, &c.directories, 0)
}

/// Runs `change` on a clone of the image, which then takes its place.
fn on_clone<T>(path: &str, change: impl FnOnce(&mut Drive) -> Result<T>) -> Result<T> {
    let work = host::join(host::parent(path), &format!(".{}.changing", host::last_component(path)));
    let _ = fs::remove_file(&work);
    let result = (|| {
        fs::copy(path, &work)?; // a clone on APFS
        let mut d = Drive::open(&work, true)?;
        let result = change(&mut d)?;
        d.commit()?;
        fs::rename(&work, path).map_err(|e| HardDiscError::Create(reason(&e)))?;
        Ok(result)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&work);
    }
    result
}

// MARK: -

/// Where the root directory is.
const ROOT: i64 = 0x400;
/// How deep directories may nest.
const DEEPEST: usize = 32;

fn too_deep(path: &str) -> WriteError {
    WriteError::Damaged(format!("directories nest too deeply under {path}"))
}

/// A file or directory on the drive: where it is, and which entry of which
/// directory it's from.
struct Object {
    address: i64,
    size: i64,
    owner: i64,
    index: usize,
    is_directory: bool,
}

fn used_end(objects: &[Object]) -> i64 {
    objects.iter().map(|o| o.address + o.size).max().unwrap_or(FIRST_FREE)
}

struct Drive {
    file: File,
    size: i64,
    /// The allocation unit, in 256-byte map units.
    unit: i64,
    map: Vec<u8>,
    /// By address.
    free: Vec<Area>,
    /// By byte address, where they were read from (or are to be written, if
    /// they're new).
    directories: BTreeMap<i64, Directory>,
    data: Vec<(i64, Vec<u8>)>,
    /// Compaction's copies (from, to and size), in the order they must be made.
    moves: Vec<(i64, i64, i64)>,
    boot: Vec<u8>,
    /// The end of the drive, from the map's size field.
    end: i64,
    geometry: HardDiscGeometry,
    /// After a resize: the file's new length, and the changed boot block.
    resized: Option<(i64, Vec<u8>)>,
}

fn read(file: &File, offset: i64, count: usize) -> Vec<u8> {
    let mut b = vec![0; count];
    let _ = host::read_at(file, &mut b, offset as u64);
    b
}

impl Drive {
    fn open(path: &str, writable: bool) -> Result<Drive> {
        let cannot = || HardDiscError::CannotOpen(path.to_string());
        let file = OpenOptions::new().read(true).write(writable).open(path).map_err(|_| cannot())?;
        let size = file.metadata().map_err(|_| cannot())?.len() as i64;
        if size < FIRST_FREE {
            return Err(WriteError::NotOldMap("the image is too small".to_string()).into());
        }
        let (map, boot, root) = (read(&file, 0, 0x200), read(&file, 0xC00, 0x200), read(&file, ROOT, SIZE));
        if &root[1..5] != b"Hugo" || &root[2043..2047] != b"Hugo" {
            return Err(WriteError::NotOldMap(
                "there is no 2048-byte \"Hugo\" root directory at &400 (a new-map \"E\" disc, perhaps)".to_string(),
            )
            .into());
        }
        let damaged = |s: &str| WriteError::Damaged(s.to_string());
        if !free_space::checks(&map) {
            return Err(damaged("the free space map's check bytes are wrong").into());
        }
        let mut free = free_space::parse(&map).ok_or_else(|| damaged("the free space map's length is wrong"))?;
        if free.iter().any(|a| a.length <= 0 || a.end() * 256 > size) {
            return Err(damaged("a free area lies beyond the drive").into());
        }
        free.sort_by_key(|a| a.start);
        // The disc record's log2 sector size: IDE drives allocate in 512-byte sectors.
        let log2 = boot[0x1C0];
        let sector_size = if (8..=12).contains(&log2) { 1i64 << log2 } else { 256 };
        let sectors = le24(&map, 0x0FC) as i64;
        Ok(Drive {
            size,
            unit: sector_size / 256,
            free,
            directories: BTreeMap::new(),
            data: vec![],
            moves: vec![],
            end: if sectors > 0 { size.min(sectors * 256) } else { size },
            geometry: HardDiscGeometry::infer(size, Some(&boot), sector_size).unwrap_or(HardDiscGeometry::new(
                1,
                1,
                size / sector_size,
                sector_size,
            )),
            map,
            boot,
            file,
            resized: None,
        })
    }

    fn read(&self, offset: i64, count: usize) -> Vec<u8> {
        read(&self.file, offset, count)
    }

    fn directory(&mut self, at: i64, path: &str) -> Result<&mut Directory> {
        if !self.directories.contains_key(&at) {
            if at + SIZE as i64 > self.size {
                return Err(WriteError::Damaged(format!("{path} lies beyond the drive")).into());
            }
            let d = Directory::parse((at >> 8) as u32, self.read(at, SIZE), path)
                .ok()
                .filter(|d| &d.bytes[1..5] == b"Hugo")
                .ok_or_else(|| WriteError::Damaged(format!("{path} is not a valid directory")))?;
            self.directories.insert(at, d);
        }
        Ok(self.at(at))
    }

    /// A directory that has been read.
    fn at(&mut self, at: i64) -> &mut Directory {
        self.directories.get_mut(&at).expect("the directory has been read")
    }

    fn round_up(&self, n: i64) -> i64 {
        let u = self.unit * 256;
        (n.max(1) + u - 1) / u * u
    }

    /// First fit, aligned to the sector size. Returns a byte address.
    fn allocate(&mut self, bytes: usize, path: &str) -> Result<i64> {
        let need = self.round_up(bytes as i64) / 256;
        let place = |a: &Area| (a.start + self.unit - 1) / self.unit * self.unit;
        let Some(i) = self.free.iter().position(|a| place(a) + need <= a.end()) else {
            return Err(WriteError::NoRoom {
                path: path.to_string(),
                needed: need * 256,
                largest_free: self.free.iter().map(|a| a.length).max().unwrap_or(0) * 256,
                total_free: free_space::total(&self.free) * 256,
            }
            .into());
        };
        let start = place(&self.free[i]);
        free_space::take(&mut self.free, i, start, need);
        self.check_free()?;
        Ok(start * 256)
    }

    fn check_free(&self) -> Result<()> {
        if self.free.len() > MAX_AREAS { Err(WriteError::MapFull.into()) } else { Ok(()) }
    }

    fn release(&mut self, address: i64, length: u32) -> Result<()> {
        // An empty file may have been given no space (RISC OS's own),
        // so freeing one could free someone else's.
        if length == 0 {
            return Ok(());
        }
        self.free.push(Area { start: address / 256, length: self.round_up(length as i64) / 256 });
        self.free = free_space::merged(std::mem::take(&mut self.free));
        self.check_free()
    }

    /// Every file and directory below the root, by address.
    fn objects(&mut self) -> Result<Vec<Object>> {
        fn walk(d: &mut Drive, at: i64, path: &str, depth: usize, out: &mut Vec<Object>) -> Result<()> {
            let entries = d.directory(at, path)?.entries.clone();
            if depth >= DEEPEST {
                return Err(too_deep(path).into());
            }
            for (index, e) in entries.iter().enumerate() {
                let address = e.address as i64 * 256;
                let is_directory = e.is_directory();
                let size = if is_directory { SIZE as i64 } else { d.round_up(e.length as i64) };
                if is_directory || e.length > 0 {
                    out.push(Object { address, size, owner: at, index, is_directory });
                }
                if is_directory {
                    walk(d, address, &format!("{path}.{}", String::from_utf8_lossy(&e.name)), depth + 1, out)?;
                }
            }
            Ok(())
        }
        let mut out = vec![];
        walk(self, ROOT, "$", 0, &mut out)?;
        out.sort_by_key(|o| o.address);
        Ok(out)
    }

    fn compacted_end(&self, objects: &[Object]) -> i64 {
        self.round_up(FIRST_FREE) + objects.iter().map(|o| o.size).sum::<i64>()
    }

    /// See `resize`.
    fn resize(&mut self, g: HardDiscGeometry) -> Result<()> {
        if g.sector_size != self.geometry.sector_size {
            return Err(WriteError::WrongSectorSize.into());
        }
        let new_end = g.byte_count();
        let objects = self.objects()?;
        let used_end = used_end(&objects);
        if used_end > new_end {
            return Err(WriteError::TooSmall { needed: used_end, compacted: self.compacted_end(&objects) }.into());
        }
        // Free space: clipped to the new end, or extended to it.
        let clip = |a: &Area| Area { start: a.start, length: a.end().min(new_end / 256) - a.start };
        let mut areas: Vec<Area> = self.free.iter().map(clip).filter(|a| a.length > 0).collect();
        if new_end > self.end {
            areas.push(Area { start: self.end / 256, length: (new_end - self.end) / 256 });
        }
        self.free = free_space::merged(areas);
        self.check_free()?;
        put(&mut self.map, 0x0FC, 3, new_end / 256);
        // The disc record (and the ST506 park address), as `format::layout` writes them.
        let mut b = self.boot.clone();
        b[0x1C1] = g.sectors_per_track as u8;
        b[0x1C2] = g.heads as u8;
        put(&mut b, 0x1D0, 4, new_end);
        if g.sector_size == 256 {
            put(&mut b, 0x1BC, 4, park_address(g));
        }
        b[0x1FF] = checksum(&b);
        self.resized = Some((new_end, b));
        self.end = new_end;
        self.geometry = g;
        Ok(())
    }

    /// Closes up the gaps between files and directories (see the module's
    /// notes). Returns the number of bytes to be moved.
    fn compact(&mut self) -> Result<i64> {
        // A real drive's boot block can list defective sectors, which
        // must stay out of use; only drives without any are compacted.
        if le32(&self.boot, 0) & 0x2000_0000 == 0 {
            return Err(WriteError::Damaged(
                "its boot block lists defective sectors, so it can't be compacted safely".to_string(),
            )
            .into());
        }
        let objects = self.objects()?;
        let mut cursor = self.round_up(FIRST_FREE);
        let mut previous_end = FIRST_FREE;
        let mut moved = 0;
        // Where each directory is to be.
        let mut places = BTreeMap::from([(ROOT, ROOT)]);
        for o in &objects {
            if o.address < previous_end || o.address + o.size > self.end {
                let path = self.at(if o.is_directory { o.address } else { o.owner }).path.clone();
                return Err(
                    WriteError::Damaged(format!("{path} overlaps another object or lies beyond the drive")).into()
                );
            }
            previous_end = o.address + o.size;
            if o.address != cursor {
                self.moves.push((o.address, cursor, o.size));
                moved += o.size;
                let owner = self.at(o.owner);
                owner.entries[o.index].address = (cursor >> 8) as u32;
                owner.changed = true;
                if o.is_directory {
                    self.at(o.address).changed = true;
                }
            }
            if o.is_directory {
                places.insert(o.address, cursor);
            }
            cursor += o.size;
        }
        for o in objects.iter().filter(|o| o.is_directory) {
            let parent = (places[&o.owner] >> 8) as u32;
            let child = self.at(o.address);
            if le24(&child.bytes, PARENT) != parent {
                child.set_parent(parent);
            }
        }
        for (from, mut d) in std::mem::take(&mut self.directories) {
            let to = places[&from];
            d.address = (to >> 8) as u32;
            self.directories.insert(to, d);
        }
        self.free.clear();
        if cursor < self.end {
            self.free.push(Area { start: cursor / 256, length: (self.end - cursor) / 256 });
        }
        Ok(moved)
    }

    fn add_after(&mut self, items: &[Item], compact: bool) -> Result<Summary> {
        let bytes_moved = if compact { self.compact()? } else { 0 };
        Ok(Summary { bytes_moved, ..self.add(items)? })
    }

    fn add(&mut self, items: &[Item]) -> Result<Summary> {
        let mut s = Summary::default();
        let mut added_here = HashSet::new();
        for item in items {
            let mut at = ROOT;
            for (i, component) in item.path.iter().enumerate() {
                if !is_valid_name(component) {
                    return Err(BuildError::BadName(component.clone()).into());
                }
                let name = text::latin1(component);
                let path = item.path[..=i].join(".");
                let dir = self.directory(at, "$")?;
                let existing = dir.index(&name, key).map(|i| dir.entries[i].clone());
                let is_last = i == item.path.len() - 1;
                if let Some(e) = &existing {
                    let address = e.address as i64 * 256;
                    if e.is_directory() == is_last {
                        return Err(BuildError::Conflict(path).into());
                    }
                    if !is_last {
                        self.directory(address, &path)?;
                        at = address;
                        continue;
                    }
                    self.release(address, e.length)?;
                    self.data.retain(|(offset, _)| *offset != address);
                    if !added_here.contains(&path) {
                        s.replaced.push(path.clone());
                    }
                } else if dir.entries.len() >= MAX_ENTRIES {
                    let count = dir.entries.len() as i64 + 1;
                    return Err(BuildError::TooManyEntries { directory: dir.path.clone(), count }.into());
                }
                let mut e = RawEntry {
                    name,
                    load: item.load,
                    exec: item.exec,
                    length: item.data.len() as u32,
                    address: 0,
                    attributes: item.attributes & 0x37,
                    sequence: 0,
                };
                if is_last {
                    let address = self.allocate(item.data.len(), &path)?;
                    e.address = (address >> 8) as u32;
                    self.data.push((address, item.data.clone()));
                    self.at(at).insert(e, key);
                    if existing.is_none() && !added_here.contains(&path) {
                        s.added.push(path.clone());
                    }
                    added_here.insert(path);
                    continue;
                }
                // A new directory, stamped as the file is (and written with
                // the others at the end).
                let address = self.allocate(SIZE, &path)?;
                e.address = (address >> 8) as u32;
                e.length = SIZE as u32;
                e.attributes = 0x08;
                (e.load, e.exec) = if item.load & 0xFFF0_0000 == 0xFFF0_0000 {
                    (0xFFFF_FD00 | item.load & 0xFF, item.exec)
                } else {
                    (0xFFFF_FD00, 0)
                };
                let mut d = Directory::empty(e.address, SIZE, (at >> 8) as u32, &e.name, b"Hugo", path.clone());
                d.bytes[0] = 0xFF; // the first write makes it 0
                self.directories.insert(address, d);
                self.at(at).insert(e, key);
                s.directories_made.push(path);
                at = address;
            }
        }
        s.bytes_free = free_space::total(&self.free) * 256;
        Ok(s)
    }

    /// Makes compaction's moves, then writes the files, the directories
    /// and the map.
    fn commit(&mut self) -> Result<()> {
        const CHUNK: i64 = 1 << 20;
        let failed = |e: std::io::Error| HardDiscError::Create(reason(&e));
        let file = &self.file;
        let write = |offset: i64, bytes: &[u8]| host::write_at(file, bytes, offset as u64).map_err(failed);
        for &(from, to, count) in &self.moves {
            // Forwards, a chunk at a time: the destination is lower.
            for o in (0..count).step_by(CHUNK as usize) {
                write(to + o, &read(file, from + o, CHUNK.min(count - o) as usize))?;
            }
        }
        for (offset, bytes) in &self.data {
            write(*offset, bytes)?;
        }
        for (&at, d) in self.directories.iter_mut().filter(|(_, d)| d.changed) {
            write(at, d.encode())?;
        }
        free_space::encode(&mut self.map, &self.free);
        write(0, &self.map)?;
        if let Some((length, boot)) = &self.resized {
            write(0xC00, boot)?;
            file.set_len(*length as u64).map_err(failed)?;
        }
        let _ = file.sync_data();
        Ok(())
    }
}
