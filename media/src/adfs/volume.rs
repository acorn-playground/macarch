//! An ADFS filing system to read and change: files and directories, their
//! names, addresses, types and access, the disc's name and boot option.
//!
//! Old-map discs (D format floppies and old-map hard discs: a free space
//! list at &000, and 2048-byte "Hugo" directories at sector addresses),
//! L, M and S format floppies (the same map, with the old 1280-byte
//! directories) and new-map discs (E and F format floppies and new-map hard
//! discs: a zoned allocation map, "Nick" directories at fragment addresses)
//! are all handled; see `old_map` and `new_map`. Big directories (E+
//! and F+ formats) aren't.

use super::directory::{Directory, Entry, OLD_SIZE, RawEntry, ascii_key};
use super::format::is_valid_name;
use super::new_map::NewMap;
use super::old_map::OldMap;
use super::store::{BufferedStore, Change, Store};
use crate::date::{self, Timestamp};
use crate::error::{AdfsError, Error, Result};
use crate::{host, text};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;

/// Part of an object on the disc, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extent {
    pub start: i64,
    pub count: i64,
}

/// How a disc's space is mapped: where objects are, and what's free.
pub(crate) trait Mapping: Send {
    fn format_name(&self) -> &'static str;
    fn is_new(&self) -> bool;
    fn root_address(&self) -> u32;
    fn disc_size(&self) -> i64;
    fn free_areas(&self) -> Vec<Range<i64>>;
    fn directory_signature(&self) -> &'static [u8; 4];
    /// 2048, or 1280 for the old directories of L, M and S format.
    fn directory_size(&self) -> usize;
    fn disc_name(&self) -> Vec<u8>;
    fn set_disc_name(&mut self, name: &[u8]);
    fn boot_option(&self) -> u8;
    fn set_boot_option(&mut self, n: u8);
    fn set_disc_id(&mut self, id: u16);
    /// The disc's byte ranges holding `length` bytes of the object at `address`.
    fn extents(&self, address: u32, length: i64) -> Result<Vec<Extent>>;
    /// Makes room for `length` bytes and gives the new object's address, or
    /// None if there isn't any. `unusable` are byte ranges it mustn't use,
    /// though the map may say they're free (a copy protected disc's odd
    /// tracks).
    fn allocate(&mut self, length: i64, unusable: &[Range<i64>]) -> Result<Option<u32>>;
    /// The bytes an object of `length` takes up.
    fn space_for(&self, length: i64) -> i64;
    /// Whether something else on the disc could be using the space of the
    /// object at `address`, so that's to be looked into before freeing it.
    fn may_be_shared(&self, address: u32) -> bool;
    /// Frees an object's space.
    fn release(&mut self, address: u32, length: i64) -> Result<()>;
    fn flush(&mut self, store: &mut dyn Store) -> Result<()>;
}

/// How deep directories are followed when looking for something.
const DEEPEST: usize = 32;

/// What to change about a file or directory; None leaves it as it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SetInfo {
    pub load: Option<u32>,
    pub exec: Option<u32>,
    pub attributes: Option<u8>,
}

/// See the module's notes. Paths are the names below the root, "$".
///
/// Changes are made in memory and written by `flush`; `edit` and `Edit` hold
/// the writing back too, to make a change all or nothing.
pub struct Volume<S: Store> {
    store: S,
    map: Box<dyn Mapping>,
    /// Byte ranges new objects keep clear of (see `Store::unusable_areas`).
    unusable: Vec<Range<i64>>,
    /// The directories read so far, by address.
    directories: BTreeMap<u32, Directory>,
}

/// Letters, digits and a few others, at most ten (as *NameDisc takes).
pub fn is_valid_disc_name(s: &str) -> bool {
    s.len() <= 10 && s.bytes().all(|b| b > 0x20 && b < 0x7F && !b"$&@^%\\:.#*\"|".contains(&b))
}

/// A name in capitals: two that come out the same are the same to ADFS.
pub fn name_key(name: &str) -> String {
    text::from_latin1(&ascii_key(&text::latin1(name)))
}

pub(crate) fn random_disc_id() -> u16 {
    (host::random_u64() % 0xFFFE) as u16 + 1
}

/// Makes a change, all or nothing, with a new disc ID so RISC OS reads
/// the disc afresh rather than trusting what it remembers of it.
pub fn edit<S: Store>(store: S, change: impl FnOnce(&mut Volume<BufferedStore<S>>) -> Result<()>) -> Result<Change> {
    let mut e = Edit::begin(store)?;
    change(e.volume())?;
    e.commit()
}

/// A change being made, step by step: nothing is written to the disc until
/// `commit`, and dropping it leaves the disc as it was.
pub struct Edit<S: Store> {
    volume: Volume<BufferedStore<S>>,
}

impl<S: Store> Edit<S> {
    pub fn begin(store: S) -> Result<Self> {
        Self::of(BufferedStore::new(store))
    }

    pub(crate) fn of(store: BufferedStore<S>) -> Result<Self> {
        Ok(Edit { volume: Volume::open(store)? })
    }

    pub fn volume(&mut self) -> &mut Volume<BufferedStore<S>> {
        &mut self.volume
    }

    pub fn commit(self) -> Result<Change> {
        self.commit_with_id(random_disc_id())
    }

    pub fn commit_with_id(mut self, disc_id: u16) -> Result<Change> {
        self.volume.map.set_disc_id(disc_id);
        self.volume.flush()?;
        self.volume.store.commit()
    }
}

impl<S: Store> Volume<S> {
    pub fn open(store: S) -> Result<Self> {
        let map: Box<dyn Mapping> = if let Some(m) = OldMap::read(&store)? {
            Box::new(m)
        } else if let Some(m) = NewMap::read(&store)? {
            Box::new(m)
        } else {
            return Err(AdfsError::NotADFS.into());
        };
        let unusable = store.unusable_areas();
        let mut v = Volume { store, map, unusable, directories: BTreeMap::new() };
        v.root()?;
        Ok(v)
    }

    pub fn store(&self) -> &S {
        &self.store
    }

    pub fn into_store(self) -> S {
        self.store
    }

    // MARK: The disc

    /// "ADFS E", "Old-map hard disc" and so on.
    pub fn format_name(&self) -> &'static str {
        self.map.format_name()
    }

    pub fn is_new_map(&self) -> bool {
        self.map.is_new()
    }

    /// L, M and S format: names are plain ASCII, and only R, W, L and D are kept.
    pub fn has_old_directories(&self) -> bool {
        self.map.directory_size() == OLD_SIZE
    }

    pub fn size(&self) -> i64 {
        self.map.disc_size()
    }

    /// Free space that can be used: not counting a protected disc's odd tracks.
    pub fn free_bytes(&self) -> i64 {
        let within = |a: &Range<i64>, f: &Range<i64>| (a.end.min(f.end) - a.start.max(f.start)).max(0);
        let areas = self.map.free_areas();
        areas.iter().map(|f| f.end - f.start - self.unusable.iter().map(|a| within(a, f)).sum::<i64>()).sum()
    }

    /// The free areas the map lists, in bytes.
    pub fn free_areas(&self) -> Vec<Range<i64>> {
        self.map.free_areas()
    }

    /// Where a file or directory at `address` (an `Entry`'s) is on the disc.
    pub fn extents(&self, address: u32, length: i64) -> Result<Vec<Extent>> {
        self.map.extents(address, length)
    }

    pub fn disc_name(&self) -> String {
        self.map.disc_name().iter().take_while(|&&c| c > 0x20 && c != 0x7F).map(|&c| c as char).collect()
    }

    pub fn set_disc_name(&mut self, s: &str) -> Result<()> {
        if !is_valid_disc_name(s) {
            return Err(AdfsError::BadName(s.to_string()).into());
        }
        self.map.set_disc_name(s.as_bytes());
        Ok(())
    }

    /// 0 none, 1 *Load, 2 *Run, 3 *Exec the root's !Boot.
    pub fn boot_option(&self) -> u8 {
        self.map.boot_option() & 3
    }

    pub fn set_boot_option(&mut self, n: u8) {
        self.map.set_boot_option(n & 3);
    }

    /// Gives the disc a new ID, so RISC OS takes it for another.
    pub fn change_disc_id(&mut self) {
        self.map.set_disc_id(random_disc_id());
    }

    // MARK: Reading

    pub fn entries(&mut self, path: &[String]) -> Result<Vec<Entry>> {
        Ok(self.resolve(path)?.entries.iter().map(RawEntry::to_entry).collect())
    }

    pub fn entry(&mut self, name: &str, path: &[String]) -> Result<Entry> {
        self.find(name, path).map(|(_, _, e)| e.to_entry())
    }

    /// The title of the directory at `path` (the root's is the disc's title).
    pub fn title(&mut self, path: &[String]) -> Result<String> {
        let d = self.resolve(path)?;
        let title = &d.bytes[d.title_offset()..][..19];
        Ok(title.iter().take_while(|&&c| c >= 0x20 && c != 0x7F).map(|&c| c as char).collect())
    }

    pub fn contents(&mut self, name: &str, path: &[String]) -> Result<Vec<u8>> {
        let e = self.entry(name, path)?;
        if e.is_directory() {
            return Err(AdfsError::NotFound(name.to_string()).into());
        }
        self.read(e.address, e.length)
    }

    fn read(&self, address: u32, length: i64) -> Result<Vec<u8>> {
        let mut out = vec![];
        for x in self.map.extents(address, length)? {
            out.extend(self.store.read(x.start, x.count)?);
        }
        Ok(out)
    }

    fn write(&mut self, address: u32, mut bytes: &[u8]) -> Result<()> {
        for x in self.map.extents(address, bytes.len() as i64)? {
            let (now, later) = bytes.split_at(x.count as usize);
            self.store.write(x.start, now)?;
            bytes = later;
        }
        Ok(())
    }

    // MARK: Changing

    fn allocate(&mut self, length: i64) -> Result<u32> {
        match self.map.allocate(length, &self.unusable)? {
            Some(a) => Ok(a),
            None => Err(AdfsError::DiscFull { needed: self.map.space_for(length), free: self.free_bytes() }.into()),
        }
    }

    /// Saves a file, replacing an unlocked file of the same name.
    pub fn save(
        &mut self,
        data: &[u8],
        name: &str,
        path: &[String],
        load: u32,
        exec: u32,
        attributes: u8,
    ) -> Result<()> {
        let at = self.resolve(path)?.address;
        let raw = self.valid_name(name)?;
        let d = self.at(at);
        if let Some(i) = d.index(&raw, ascii_key) {
            if d.entries[i].is_directory() {
                return Err(AdfsError::Exists(name.to_string()).into());
            }
            if d.entries[i].is_locked() {
                return Err(AdfsError::Locked(name.to_string()).into());
            }
            let old = d.remove(i);
            self.release(&old, false)?;
        } else if d.entries.len() >= d.max_entries() {
            return Err(AdfsError::DirectoryFull(d.path.clone()).into());
        }
        let address = self.allocate(data.len() as i64)?;
        self.write(address, data)?;
        let e = RawEntry {
            name: raw,
            load,
            exec,
            length: data.len() as u32,
            address,
            attributes: attributes & 0x37,
            sequence: 0,
        };
        self.at(at).insert(e, ascii_key);
        Ok(())
    }

    /// Makes an empty directory, or does nothing if there is one of that name.
    pub fn make_directory(&mut self, name: &str, path: &[String], date: Timestamp) -> Result<()> {
        let at = self.resolve(path)?.address;
        let raw = self.valid_name(name)?;
        let d = self.at(at);
        if let Some(i) = d.index(&raw, ascii_key) {
            return if d.entries[i].is_directory() { Ok(()) } else { Err(AdfsError::Exists(name.to_string()).into()) };
        }
        if d.entries.len() >= d.max_entries() {
            return Err(AdfsError::DirectoryFull(d.path.clone()).into());
        }
        let child_path = format!("{}.{name}", d.path);
        let size = self.map.directory_size();
        let address = self.allocate(size as i64)?;
        let child = Directory::empty(address, size, at, &raw, self.map.directory_signature(), child_path);
        self.directories.insert(address, child);
        // Directories are stamped as type &FFD would be (load &FFFFFDxx).
        let (load, exec) = date::stamp(0xFFD, date);
        let e = RawEntry { name: raw, load, exec, length: size as u32, address, attributes: 0x08, sequence: 0 };
        self.at(at).insert(e, ascii_key);
        Ok(())
    }

    /// Deletes a file, or a directory (with everything in it when `recursive`).
    pub fn delete(&mut self, name: &str, path: &[String], recursive: bool) -> Result<()> {
        let (at, i, e) = self.find(name, path)?;
        let within = self.at(at).path.clone();
        self.check_deletable(&e, &within, recursive, &mut HashSet::new())?;
        self.at(at).remove(i);
        self.release(&e, true)
    }

    /// `seen`: the directories come to so far. A damaged disc's could hold
    /// one another.
    fn check_deletable(&mut self, e: &RawEntry, within: &str, recursive: bool, seen: &mut HashSet<u32>) -> Result<()> {
        if e.is_locked() {
            return Err(AdfsError::Locked(e.string()).into());
        }
        if !e.is_directory() {
            return Ok(());
        }
        let path = format!("{within}.{}", e.string());
        if !seen.insert(e.address) {
            return Err(AdfsError::Damaged(format!("{path} is in two places")).into());
        }
        let children = self.directory(e.address, &path)?.entries.clone();
        if !children.is_empty() && !recursive {
            return Err(AdfsError::NotEmpty(e.string()).into());
        }
        children.iter().try_for_each(|c| self.check_deletable(c, &path, true, seen))
    }

    /// Frees an object's space (and, for a directory, everything in it when
    /// `recursive`), once nothing else on the disc refers to it.
    fn release(&mut self, e: &RawEntry, recursive: bool) -> Result<()> {
        let mut length = e.length as i64;
        if e.is_directory() {
            length = self.map.directory_size() as i64;
            let children = self.directory(e.address, &e.string())?.entries.clone();
            if recursive {
                children.iter().try_for_each(|c| self.release(c, true))?;
            }
            self.directories.remove(&e.address);
        }
        if self.map.may_be_shared(e.address) && self.is_referenced(e.address)? {
            return Ok(());
        }
        self.map.release(e.address, length)
    }

    /// Whether any entry on the disc uses the fragment `address` is in
    /// (new-map objects can share one).
    fn is_referenced(&mut self, address: u32) -> Result<bool> {
        let root = self.root()?;
        let mut seen = HashSet::from([root.address]);
        let mut level = vec![(root.address, root.path.clone())];
        for _ in 0..DEEPEST {
            let mut next = vec![];
            for (at, path) in level {
                let mut children = vec![];
                for e in &self.directory(at, &path)?.entries {
                    if e.address >> 8 == address >> 8 {
                        return Ok(true);
                    }
                    if e.is_directory() && seen.insert(e.address) {
                        children.push((e.address, format!("{path}.{}", e.string())));
                    }
                }
                next.append(&mut children);
            }
            level = next;
        }
        Ok(false)
    }

    pub fn rename(&mut self, name: &str, path: &[String], new_name: &str) -> Result<()> {
        let (at, i, mut e) = self.find(name, path)?;
        let raw = self.valid_name(new_name)?;
        let d = self.at(at);
        if d.index(&raw, ascii_key).is_some_and(|j| j != i) {
            return Err(AdfsError::Exists(new_name.to_string()).into());
        }
        d.remove(i);
        e.name = raw.clone();
        let (address, is_directory) = (e.address, e.is_directory());
        d.insert(e, ascii_key);
        if is_directory {
            let child_path = format!("{}.{new_name}", d.path);
            self.directory(address, &child_path)?.set_name(&raw);
        }
        Ok(())
    }

    /// Changes a file's load and execution addresses (so its type and date)
    /// and an object's access (a directory keeps its D).
    pub fn set_info(&mut self, name: &str, path: &[String], info: SetInfo) -> Result<()> {
        let (at, i, mut e) = self.find(name, path)?;
        e.load = info.load.unwrap_or(e.load);
        e.exec = info.exec.unwrap_or(e.exec);
        if let Some(a) = info.attributes {
            e.attributes = a & 0x37 | e.attributes & 0x08;
        }
        self.at(at).replace(i, e);
        Ok(())
    }

    /// Writes the changed directories and the map.
    pub fn flush(&mut self) -> Result<()> {
        let changed: Vec<u32> = self.directories.values().filter(|d| d.changed).map(|d| d.address).collect();
        for at in changed {
            let bytes = self.at(at).encode().to_vec();
            self.write(at, &bytes)?;
            self.at(at).changed = false;
        }
        self.map.flush(&mut self.store)
    }

    // MARK: Checking

    /// Problems with the disc's structure: objects outside it, overlapping
    /// each other or free space. Empty when all is well.
    pub fn check(&mut self) -> Result<Vec<String>> {
        let root = self.root()?.address;
        let mut c = Check::default();
        self.check_directory(root, "$", 0, &mut c)?;
        let Check { mut problems, mut used, .. } = c;
        let free = self.map.free_areas();
        if !self.is_new_map() {
            // Old map: objects (whole sectors) and free areas mustn't overlap.
            let unit = self.store.sector_size();
            for (r, _) in &mut used {
                r.end = (r.end + unit - 1) / unit * unit;
            }
            used.sort_by_key(|(r, _)| r.start);
            for ((a, x), (b, y)) in used.iter().zip(used.iter().skip(1)) {
                if b.start < a.end && !(a.start == b.start && x == y) {
                    problems.push(format!("{x} overlaps {y}"));
                }
            }
            for f in &free {
                for (_, what) in used.iter().filter(|(o, _)| o.start < f.end && f.start < o.end) {
                    problems.push(format!("free space at &{:X} overlaps {what}", f.start));
                }
            }
        } else {
            for (x, what) in &used {
                for f in free.iter().filter(|f| x.start < f.end && f.start < x.end) {
                    problems.push(format!("free space at &{:X} overlaps {what}", f.start));
                }
            }
        }
        Ok(problems)
    }

    fn check_directory(&mut self, at: u32, path: &str, depth: usize, c: &mut Check) -> Result<()> {
        let d = self.directory(at, path)?;
        if depth >= DEEPEST || c.used.len() > 100_000 {
            c.problems.push(format!("{} nests too deeply", d.path));
            return Ok(());
        }
        let (path, entries) = (d.path.clone(), d.entries.clone());
        for e in entries {
            let what = format!("{path}.{}", e.string());
            let length = if e.is_directory() { self.map.directory_size() as i64 } else { e.length as i64 };
            let id = e.address >> 8;
            if self.is_new_map() && e.address & 0xFF == 0 && length > 0 {
                if let Some(other) = c.ids.get(&id) {
                    c.problems.push(format!("{what} and {other} share fragment {id}"));
                }
                c.ids.insert(id, what.clone());
            }
            match self.map.extents(e.address, length) {
                Err(error) => c.problems.push(format!("{what}: {error}")),
                Ok(extents) => {
                    for x in extents.iter().filter(|x| x.count > 0) {
                        if x.start + x.count > self.size() {
                            c.problems.push(format!("{what} lies beyond the disc"));
                        } else {
                            c.used.push((x.start..x.start + x.count, what.clone()));
                        }
                    }
                }
            }
            if e.is_directory()
                && let Err(error) = self.check_directory(e.address, &what, depth + 1, c)
            {
                c.problems.push(format!("{what}: {error}"));
            }
        }
        Ok(())
    }

    // MARK: Names

    /// A name for this disc, as its bytes: old directories keep access in
    /// the names' top bits, so their names are ASCII.
    fn valid_name(&self, s: &str) -> Result<Vec<u8>> {
        if !is_valid_name(s) || (self.has_old_directories() && !s.is_ascii()) {
            return Err(AdfsError::BadName(s.to_string()).into());
        }
        Ok(text::latin1(s))
    }

    /// `s` made storable here: on an L, M or S disc, hard spaces and other
    /// characters beyond ASCII become "_".
    pub fn storable_name(&self, s: &str) -> String {
        if !self.has_old_directories() {
            return s.to_string();
        }
        s.chars().map(|c| if c.is_ascii() { c } else { '_' }).collect()
    }

    // MARK: Directories

    fn root(&mut self) -> Result<&mut Directory> {
        self.directory(self.map.root_address(), "$")
    }

    fn directory(&mut self, address: u32, path: &str) -> Result<&mut Directory> {
        if !self.directories.contains_key(&address) {
            let bytes = self.read(address, self.map.directory_size() as i64)?;
            let d = Directory::parse(address, bytes, path).map_err(|f| Error::from(f.error(path)))?;
            self.directories.insert(address, d);
        }
        Ok(self.at(address))
    }

    /// A directory that has been read.
    fn at(&mut self, address: u32) -> &mut Directory {
        self.directories.get_mut(&address).expect("the directory has been read")
    }

    fn resolve(&mut self, path: &[String]) -> Result<&mut Directory> {
        let mut at = self.root()?.address;
        for name in path {
            let d = self.at(at);
            let i = d.index(&text::latin1(name), ascii_key).filter(|&i| d.entries[i].is_directory());
            let Some(i) = i else { return Err(AdfsError::NotFound(name.clone()).into()) };
            let (next, child_path) = (d.entries[i].address, format!("{}.{name}", d.path));
            at = self.directory(next, &child_path)?.address;
        }
        Ok(self.at(at))
    }

    /// The directory at `path`'s address, and an entry of it with its place.
    fn find(&mut self, name: &str, path: &[String]) -> Result<(u32, usize, RawEntry)> {
        let d = self.resolve(path)?;
        match d.index(&text::latin1(name), ascii_key) {
            Some(i) => Ok((d.address, i, d.entries[i].clone())),
            None => Err(AdfsError::NotFound(name.to_string()).into()),
        }
    }
}

/// What `Volume::check` has found so far.
#[derive(Default)]
struct Check {
    problems: Vec<String>,
    /// What's where, in bytes.
    used: Vec<(Range<i64>, String)>,
    /// New-map fragments, and what's in them.
    ids: HashMap<u32, String>,
}
