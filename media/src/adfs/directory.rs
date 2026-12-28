//! ADFS directories.

use super::format::directory_check_byte;
use super::{le24, le32, put, put_name};
use crate::date::{self, Timestamp};
use crate::error::AdfsError;
use crate::text;
use serde::{Deserialize, Serialize};

/// A file or directory on a disc.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub load: u32,
    pub exec: u32,
    pub length: i64,
    /// Bit 0 owner read, 1 owner write, 2 locked, 3 directory, 4 public read, 5 public write.
    pub attributes: u8,
    /// Where it is: a sector address (old map) or an indirect one (new map).
    pub address: u32,
}

impl Entry {
    pub fn is_directory(&self) -> bool {
        self.attributes & 0x08 != 0
    }
    pub fn is_locked(&self) -> bool {
        self.attributes & 0x04 != 0
    }
    pub fn is_application(&self) -> bool {
        self.is_directory() && self.name.starts_with('!')
    }
    /// Whether the load and execution addresses hold a type and a date.
    pub fn is_typed(&self) -> bool {
        self.load & 0xFFF0_0000 == 0xFFF0_0000
    }
    /// The 12-bit RISC OS filetype, when the load address holds one.
    pub fn file_type(&self) -> Option<u16> {
        (self.is_typed() && !self.is_directory()).then_some((self.load >> 8 & 0xFFF) as u16)
    }
    /// The date stamp of a typed file or directory.
    pub fn date(&self) -> Option<Timestamp> {
        self.is_typed().then(|| date::from_stamp(self.load, self.exec))
    }
    /// "WR/r", as *Info and the Filer show access.
    pub fn access(&self) -> String {
        [(0x08, "D"), (0x04, "L"), (0x02, "W"), (0x01, "R"), (0, "/"), (0x20, "w"), (0x10, "r")]
            .iter()
            .filter(|(bit, _)| *bit == 0 || self.attributes & bit != 0)
            .map(|(_, s)| *s)
            .collect()
    }
}

/// An entry as a directory holds it, its name in bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawEntry {
    pub name: Vec<u8>,
    pub load: u32,
    pub exec: u32,
    pub length: u32,
    pub address: u32,
    pub attributes: u8,
    /// An old directory's: the directory's sequence number when the entry last changed.
    pub sequence: u8,
}

impl RawEntry {
    pub fn is_directory(&self) -> bool {
        self.attributes & 0x08 != 0
    }
    pub fn is_locked(&self) -> bool {
        self.attributes & 0x04 != 0
    }
    pub fn string(&self) -> String {
        text::from_latin1(&self.name)
    }
    pub fn to_entry(&self) -> Entry {
        Entry {
            name: self.string(),
            load: self.load,
            exec: self.exec,
            length: self.length as i64,
            attributes: self.attributes,
            address: self.address,
        }
    }
}

/// How two names are told to be the same, and put in order.
pub(crate) type Key = fn(&[u8]) -> Vec<u8>;

/// FileCore's way: without regard to case, for ASCII letters.
pub(crate) fn ascii_key(name: &[u8]) -> Vec<u8> {
    name.to_ascii_uppercase()
}

/// The size of L, M and S format directories.
pub(crate) const OLD_SIZE: usize = 1280;
/// The size of all others.
pub(crate) const SIZE: usize = 2048;
/// Entries a 2048-byte directory holds.
pub(crate) const MAX_ENTRIES: usize = 77;
/// Where the parent's address is in a 2048-byte directory.
pub(crate) const PARENT: usize = 2010;
const ENTRY: usize = 26;

/// A directory: entries of 26 bytes from offset 5, sorted by name
/// without regard to case, and a tail with the parent's address, the
/// title and the name. The master sequence number at 0 and six bytes from
/// the end, and the "Hugo" or "Nick" at 1 and five from the end, must
/// agree, and the last byte is a check over the entries and tail.
///
/// D, E and F format directories are 2048 bytes (77 entries, access in
/// each entry's last byte). The old ones of L, M and S format are 1280
/// (47 entries); they keep R, W, L and D in the top bits of the name's
/// first four characters, and in the last byte the directory's sequence
/// number when the entry last changed.
#[derive(Debug, Clone)]
pub(crate) struct Directory {
    pub address: u32,
    pub bytes: Vec<u8>,
    pub entries: Vec<RawEntry>,
    pub path: String,
    pub changed: bool,
}

/// What's wrong with bytes that aren't a directory.
pub(crate) enum Fault {
    Big,
    NotOne,
    Check,
}

impl Fault {
    pub fn error(self, path: &str) -> AdfsError {
        match self {
            Fault::Big => AdfsError::Unsupported("Discs with big directories (E+ and F+ formats)".to_string()),
            Fault::NotOne => AdfsError::Damaged(format!("{path} isn't a valid directory")),
            Fault::Check => {
                AdfsError::Damaged(format!("{path}'s check byte is wrong (RISC OS would call it a broken directory)"))
            }
        }
    }
}

/// Where a directory of `size` bytes' entries end and its tail starts.
pub(crate) fn tail(size: usize) -> usize {
    if size == OLD_SIZE { 1227 } else { 2007 }
}

impl Directory {
    pub fn is_old(&self) -> bool {
        self.bytes.len() == OLD_SIZE
    }
    pub fn max_entries(&self) -> usize {
        (tail(self.bytes.len()) - 5) / ENTRY
    }
    fn parent_offset(&self) -> usize {
        if self.is_old() { 1238 } else { PARENT }
    }
    pub fn title_offset(&self) -> usize {
        if self.is_old() { 1241 } else { 2013 }
    }
    fn name_offset(&self) -> usize {
        if self.is_old() { 1228 } else { 2032 }
    }

    /// Reads a directory of 1280 or 2048 bytes.
    pub fn parse(address: u32, bytes: Vec<u8>, path: &str) -> Result<Directory, Fault> {
        let size = bytes.len();
        let is_old = size == OLD_SIZE;
        let signature = &bytes[1..5];
        if signature == b"SBPr" {
            return Err(Fault::Big);
        }
        if (signature != b"Hugo" && signature != b"Nick")
            || &bytes[size - 5..size - 1] != signature
            || bytes[0] != bytes[size - 6]
        {
            return Err(Fault::NotOne);
        }
        if directory_check_byte(&bytes) != bytes[size - 1] {
            return Err(Fault::Check);
        }
        let entries = bytes[5..tail(size)]
            .chunks_exact(ENTRY)
            .take_while(|e| e[0] != 0)
            .map(|e| {
                let mut out = RawEntry {
                    name: e[..10]
                        .iter()
                        .map(|&c| if is_old { c & 0x7F } else { c })
                        .take_while(|&c| c > 0x20)
                        .collect(),
                    load: le32(e, 10),
                    exec: le32(e, 14),
                    length: le32(e, 18),
                    address: le24(e, 22),
                    attributes: e[25],
                    sequence: 0,
                };
                if is_old {
                    out.attributes = (0..4).fold(0, |a, k| a | e[k] >> 7 << k);
                    out.sequence = e[25];
                }
                out
            })
            .collect();
        Ok(Directory { address, bytes, entries, path: path.to_string(), changed: false })
    }

    /// A new one, with nothing in it.
    pub fn empty(address: u32, size: usize, parent: u32, name: &[u8], signature: &[u8; 4], path: String) -> Directory {
        let mut bytes = vec![0; size];
        bytes[1..5].copy_from_slice(signature);
        bytes[size - 5..size - 1].copy_from_slice(signature);
        let mut d = Directory { address, bytes, entries: vec![], path, changed: true };
        d.set_parent(parent);
        d.set_name(name);
        d
    }

    pub fn set_parent(&mut self, parent: u32) {
        let o = self.parent_offset();
        put(&mut self.bytes, o, 3, parent as i64);
        self.changed = true;
    }

    /// The name in the tail, and the title too (as *CDir sets it).
    pub fn set_name(&mut self, name: &[u8]) {
        let (title, short) = (self.title_offset(), self.name_offset());
        put_name(&mut self.bytes, title, 19, name);
        put_name(&mut self.bytes, short, 10, name);
        self.changed = true;
    }

    /// What an entry can hold here: an old directory keeps only R, W, L and
    /// D, and the sequence number it'll have when it's next written.
    fn stored(&self, mut e: RawEntry) -> RawEntry {
        if self.is_old() {
            e.attributes &= 0x0F;
            e.sequence = self.bytes[0].wrapping_add(1);
        }
        e
    }

    pub fn replace(&mut self, i: usize, e: RawEntry) {
        self.entries[i] = self.stored(e);
        self.changed = true;
    }

    pub fn index(&self, name: &[u8], key: Key) -> Option<usize> {
        let k = key(name);
        self.entries.iter().position(|e| key(&e.name) == k)
    }

    /// Puts an entry in its place, instead of any of the same name.
    pub fn insert(&mut self, e: RawEntry, key: Key) {
        let e = self.stored(e);
        let k = key(&e.name);
        self.entries.retain(|o| key(&o.name) != k);
        let at = self.entries.iter().position(|o| k < key(&o.name)).unwrap_or(self.entries.len());
        self.entries.insert(at, e);
        self.changed = true;
    }

    pub fn remove(&mut self, i: usize) -> RawEntry {
        self.changed = true;
        self.entries.remove(i)
    }

    /// The bytes to write, with the next sequence number.
    pub fn encode(&mut self) -> &[u8] {
        let (size, is_old) = (self.bytes.len(), self.is_old());
        let b = &mut self.bytes;
        b[5..tail(size)].fill(0);
        for (e, to) in self.entries.iter().zip(b[5..tail(size)].chunks_exact_mut(ENTRY)) {
            put_name(to, 0, 10, &e.name);
            if is_old {
                for (k, c) in to[..4].iter_mut().enumerate() {
                    *c |= (e.attributes >> k & 1) << 7;
                }
            }
            put(to, 10, 4, e.load as i64);
            put(to, 14, 4, e.exec as i64);
            put(to, 18, 4, e.length as i64);
            put(to, 22, 3, e.address as i64);
            to[25] = if is_old { e.sequence } else { e.attributes };
        }
        b[0] = b[0].wrapping_add(1);
        b[size - 6] = b[0];
        b[size - 1] = directory_check_byte(b);
        b
    }
}
