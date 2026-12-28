//! Builds a formatted hard disc image (old map, as `format` lays it
//! out) holding a tree of files: software that only ever came as files,
//! such as an archive of a hard-disc-only game, can then be used without
//! a RISC OS machine to copy it across.
//!
//! Directories are 2048-byte "Hugo" directories, as on ADFS D floppies and
//! old-map hard discs: up to 77 entries of 26 bytes, sorted by name without
//! regard to case. Files are placed one after another from &E00, and the
//! free space map gets the rest of the drive.

use super::directory::{Directory, MAX_ENTRIES, RawEntry, SIZE};
use super::format::{self, FIRST_FREE};
use super::free_space::{self, Area};
use super::read_disc;
use crate::date::{self, Timestamp};
use crate::error::{BuildError, MediaError, Result};
use crate::hard_disc::{HardDiscGeometry, HardDiscImage};
use crate::{host, text, zip};
use std::collections::BTreeMap;

/// A file to go on a disc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// RISC OS path components below "$", e.g. ["!SC2000", "!Run"].
    pub path: Vec<String>,
    pub data: Vec<u8>,
    pub load: u32,
    pub exec: u32,
    pub attributes: u8,
}

impl Item {
    pub fn new(path: Vec<String>, data: Vec<u8>, load: u32, exec: u32) -> Self {
        Item { path, data, load, exec, attributes: 0x03 }
    }

    /// A typed, date-stamped file (`file_type` is the 12-bit RISC OS filetype).
    pub fn typed(path: Vec<String>, data: Vec<u8>, file_type: u16, date: Timestamp) -> Self {
        let (load, exec) = date::stamp(file_type, date);
        Self::new(path, data, load, exec)
    }

    /// The time stamp (centiseconds since 1900) of a typed file.
    fn stamp(&self) -> u64 {
        if self.load & 0xFFF0_0000 == 0xFFF0_0000 { ((self.load & 0xFF) as u64) << 32 | self.exec as u64 } else { 0 }
    }
}

/// Names' order, and which are the same, when a tree is laid out: without
/// regard to case, accented letters' too.
pub(crate) fn key(name: &[u8]) -> Vec<u8> {
    text::latin1(&text::from_latin1(name).to_uppercase())
}

/// A file or directory being laid out.
#[derive(Default)]
struct Node<'a> {
    name: String,
    /// None for a directory.
    item: Option<&'a Item>,
    /// By their names in capitals: as the disc has them, then as they were.
    children: BTreeMap<(Vec<u8>, String), Node<'a>>,
    address: i64,
}

impl<'a> Node<'a> {
    fn add(&mut self, path: &[String], item: Option<&'a Item>) -> Result<()> {
        let mut dir = self;
        for (i, component) in path.iter().enumerate() {
            if !format::is_valid_name(component) {
                return Err(BuildError::BadName(component.clone()).into());
            }
            let item = item.filter(|_| i == path.len() - 1);
            let upper = component.to_uppercase();
            let mut new = false;
            let next = dir.children.entry((text::latin1(&upper), upper)).or_insert_with(|| {
                new = true;
                Node { name: component.clone(), item, ..Default::default() }
            });
            if !new && (item.is_some() || next.item.is_some()) {
                return Err(BuildError::Conflict(path[..=i].join(".")).into());
            }
            dir = next;
        }
        Ok(())
    }

    /// Gives everything below here its place, in tree order.
    fn place(&mut self, path: &str, next: &mut i64, round_up: &impl Fn(i64) -> i64) -> Result<()> {
        if self.children.len() > MAX_ENTRIES {
            return Err(
                BuildError::TooManyEntries { directory: path.to_string(), count: self.children.len() as i64 }.into()
            );
        }
        for k in self.children.values_mut() {
            k.address = *next;
            *next += round_up(k.item.map_or(SIZE, |i| i.data.len()) as i64);
        }
        for k in self.children.values_mut().filter(|k| k.item.is_none()) {
            let path = format!("{path}.{}", k.name);
            k.place(&path, next, round_up)?;
        }
        Ok(())
    }

    /// The newest typed file's time stamp.
    fn newest(&self) -> u64 {
        match self.item {
            Some(i) => i.stamp(),
            None => self.children.values().map(Node::newest).max().unwrap_or(0),
        }
    }

    fn entry(&self) -> RawEntry {
        let e = RawEntry {
            name: text::latin1(&self.name),
            load: 0,
            exec: 0,
            length: SIZE as u32,
            address: (self.address >> 8) as u32,
            attributes: 0x08,
            sequence: 0,
        };
        match self.item {
            Some(i) => RawEntry {
                load: i.load,
                exec: i.exec,
                length: i.data.len() as u32,
                attributes: i.attributes & 0x37,
                ..e
            },
            None => {
                // A directory is dated by the newest file inside it.
                let stamp = self.newest();
                RawEntry { load: 0xFFFF_FD00 | (stamp >> 32) as u32 & 0xFF, exec: stamp as u32, ..e }
            }
        }
    }

    fn write(&self, d: &mut [u8], parent: i64) {
        let sector = |a: i64| (a >> 8) as u32;
        let name = text::latin1(&self.name);
        let mut dir = Directory::empty(sector(self.address), SIZE, sector(parent), &name, b"Hugo", String::new());
        dir.entries = self.children.values().map(Node::entry).collect();
        // Writing it makes this 0.
        dir.bytes[0] = 0xFF;
        d[self.address as usize..][..SIZE].copy_from_slice(dir.encode());
        for k in self.children.values() {
            match k.item {
                Some(i) => d[k.address as usize..][..i.data.len()].copy_from_slice(&i.data),
                None => k.write(d, self.address),
            }
        }
    }
}

/// Creates `path` with the files in `items` on a freshly formatted drive.
/// (See `build` for the rest.)
pub fn create(
    path: &str,
    geometry: HardDiscGeometry,
    name: &str,
    items: &[Item],
    directories: &[Vec<String>],
    boot_option: u8,
) -> Result<()> {
    format::can_be_recorded(path, geometry)?;
    let image = build(geometry, name, items, directories, boot_option)?;
    HardDiscImage::create(path, geometry)?.fill(&image)
}

/// The used part of the drive (everything after it is zero).
/// `directories` adds directories that may be empty. `boot_option` is
/// *Opt 4's: 0 none, 1 load, 2 run, 3 exec $.!Boot at start-up.
pub fn build(
    g: HardDiscGeometry,
    name: &str,
    items: &[Item],
    directories: &[Vec<String>],
    boot_option: u8,
) -> Result<Vec<u8>> {
    let mut root = Node { name: "$".to_string(), address: 0x400, ..Default::default() };
    items.iter().try_for_each(|i| root.add(&i.path, Some(i)))?;
    directories.iter().try_for_each(|d| root.add(d, None))?;

    // Allocate: directories and files in tree order, aligned to sectors.
    let unit = g.sector_size.max(256);
    let mut next = FIRST_FREE;
    root.place("$", &mut next, &|n| (n.max(1) + unit - 1) / unit * unit)?;
    if next > g.byte_count() {
        return Err(BuildError::DoesNotFit { needed: next, available: g.byte_count() - FIRST_FREE }.into());
    }

    let mut d = format::layout(g, name, format::disc_id(name));
    d.resize(next as usize, 0);
    // Free space map: what's left after the files, if anything.
    let left = Area { start: next >> 8, length: g.byte_count() / 256 - (next >> 8) };
    d[0x1FD] = boot_option & 3;
    free_space::encode(&mut d, if next < g.byte_count() { std::slice::from_ref(&left) } else { &[] });
    root.write(&mut d, 0x400);
    Ok(d)
}

// MARK: Sources

/// The files in a ZIP archive, under a folder, or on an ADFS D or E
/// format floppy image.
pub fn items_from(path: &str) -> Result<Vec<Item>> {
    if host::is_directory(path) {
        return items_from_folder(path);
    }
    let bytes = host::contents(path).ok_or_else(|| MediaError::Unreadable(path.to_string()))?;
    items_from_zip_or_disc(&bytes, path)
}

/// As `items_from`, for the bytes of a file called `path`.
pub fn items_from_zip_or_disc(bytes: &[u8], path: &str) -> Result<Vec<Item>> {
    if zip::is_zip(bytes) {
        return items_from_zip(bytes);
    }
    match read_disc(bytes) {
        Ok(disc) => Ok(disc.items),
        Err(_) => {
            Err(MediaError::UnsupportedFormat(format!("{path} is not a folder, a ZIP archive or an ADFS floppy"))
                .into())
        }
    }
}

/// The files in a ZIP archive. Acorn extra fields give filetypes and
/// dates; other members are typed from their names (see `host_item`).
/// A top-level folder of the archive's own name is kept, so an archive
/// of "!App" gives "$.!App".
pub fn items_from_zip(bytes: &[u8]) -> Result<Vec<Item>> {
    let files = zip::read(bytes)?.into_iter().filter(|m| !m.is_directory);
    Ok(files
        .map(|m| {
            let path: Vec<&str> = m.path.split('/').filter(|c| !c.is_empty()).collect();
            match (m.load, m.exec) {
                (Some(load), Some(exec)) => {
                    let attributes = match m.attributes.unwrap_or(3) as u8 & 0x37 {
                        0 => 3,
                        a => a,
                    };
                    Item { attributes, ..Item::new(path.into_iter().map(risc_os_name).collect(), m.data, load, exec) }
                }
                _ => host_item(&path, m.data, m.modified),
            }
        })
        .collect())
}

/// The files under a folder on the host. A ",xxx" suffix on a name gives
/// the filetype (the convention RISC OS emulators and NFS servers use).
pub fn items_from_folder(path: &str) -> Result<Vec<Item>> {
    fn walk(folder: &str, within: &[&str], out: &mut Vec<Item>) -> Result<()> {
        for name in host::names(folder)?.iter().filter(|n| !n.starts_with('.')) {
            let file = host::join(folder, name);
            let info = host::info(&file)?;
            let path = [within, &[name.as_str()]].concat();
            if info.is_directory {
                walk(&file, &path, out)?;
            } else {
                out.push(host_item(&path, std::fs::read(&file)?, info.modified));
            }
        }
        Ok(())
    }
    let mut out = vec![];
    walk(path, &[], &mut out)?;
    out.sort_by_cached_key(|i| i.path.join("."));
    Ok(out)
}

/// A file from the host: its type from a ",xxx" suffix, else from the
/// usual names (!Run and !Boot are Obey, !Sprites a sprite file, !Help
/// text), else Data.
pub fn host_item(path: &[&str], data: Vec<u8>, date: Timestamp) -> Item {
    let mut path = path.to_vec();
    let mut file_type = None;
    if let Some(last) = path.last_mut()
        && let Some((stem, suffix)) = last.rsplit_once(',')
        && text::characters(suffix).count() == 3
        && let Some(t) = text::hex16(suffix)
    {
        file_type = Some(t);
        *last = stem;
    }
    let file_type = file_type.unwrap_or_else(|| {
        let name = path.last().map(|n| n.to_lowercase()).unwrap_or_default();
        super::host_files::usual_type(&name).unwrap_or(0xFFD)
    });
    Item::typed(path.into_iter().map(risc_os_name).collect(), data, file_type, date)
}

/// Host names to RISC OS: "." becomes "/" (as RISC OS file systems
/// write a "." in a name) and spaces become hard spaces.
fn risc_os_name(s: &str) -> String {
    s.replace('.', "/").replace(' ', "\u{A0}")
}
