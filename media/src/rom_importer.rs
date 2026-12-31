//! Finds RISC OS ROMs among files the user offers (single images, sets of
//! chip dumps, folders, ZIP archives of any of these), says what each one
//! is and how sure we are, and installs them as single images.
//!
//! A ROM is accepted when, in some chip layout, its first word is the ARM
//! branch of the reset vector, an "Arthur" or "RISC OS" version string
//! reads correctly (with byte-wide chips in the wrong order its bytes come
//! out scrambled, so it also proves the layout), and the image is the size
//! that version shipped as: 512 KB for Arthur and RISC OS 2, 2 MB for
//! RISC OS 3. (Some dumps split RISC OS 3 into four consecutive 512 KB
//! files, and the first of them alone would otherwise pass.) Images whose SHA-256
//! is in `KNOWN` are reported as known-good dumps.

use crate::error::Result;
use crate::model::MachineModel;
use crate::rom::{RomImage, find_version, interleave, is_os, looks_like_risc_os};
use crate::{host, sha256, text, zip};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::fs;

/// A file offered for scanning: where it came from (for messages) and
/// which folder it sat in (chip sets are looked for within one folder).
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub folder: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Found {
    pub rom: RomImage,
    /// Where it came from, e.g. "riscos311.zip: IC24.ROM–IC27.ROM".
    pub origin: String,
    pub known: Option<Known>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rejected {
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Scan {
    pub found: Vec<Found>,
    pub rejected: Vec<Rejected>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Known {
    pub sha256: &'static str,
    pub title: &'static str,
    pub note: &'static str,
}

/// Dumps checked by hand against their machines (SHA-256 of the
/// combined image, as MacArch stores it).
pub const KNOWN: [Known; 11] = [
    Known {
        sha256: "e916a0b84a2c8d96d43731ec9a02c9dff31312c95bca725b2b60e7eb3bfe7384",
        title: "RISC OS 3.11",
        note: "UK release, 29 Sep 1992 (2 MB)",
    },
    Known {
        sha256: "b2658bb1d30ea0d5e322dca2895ec969d9a28695f96726da119e08fb3aa068d3",
        title: "RISC OS 2.00",
        note: "UK release, 05 Oct 1988 (512 KB)",
    },
    Known {
        sha256: "d83d2e8cbb6adb1c37883e194c527279b5233c5ce3b0c9c324f6f6ae91447f2d",
        title: "ArcLibre 0.8",
        note: "Free ROM from RISC OS's public sources, 28 Oct 2026 (2 MB)",
    },
    Known {
        sha256: "ee1c8f489ba8d3cc7e6964eee6acae9df41413b3607d4f6943a22fb1951a944c",
        title: "ArcLibre 0.9",
        note: "Free ROM from RISC OS's public sources, 29 Oct 2026 (2 MB)",
    },
    Known {
        sha256: "d50d370b3254e1a159c26b19e893f2b1b6d440fee0a4b80669739e5449ca062e",
        title: "ArcLibre 0.9",
        note: "Free ROM from RISC OS's public sources, with DOSFS, Alarm and printing, 29 Oct 2026 (4 MB)",
    },
    Known {
        sha256: "9e7aa465948c06802c24b46de00635214d6b410df9d788963bbfbf9ef07a4eb9",
        title: "ArcLibre 0.9.1",
        note: "Free ROM from RISC OS's public sources, 30 Oct 2026 (2 MB)",
    },
    Known {
        sha256: "2ae82b6d9342f20f4c400a97b5615332fb2d449ead9571566376c33169f016d6",
        title: "ArcLibre 0.9.1",
        note: "Free ROM from RISC OS's public sources, with DOSFS, Alarm and printing, 30 Oct 2026 (4 MB)",
    },
    Known {
        sha256: "2f1919688bb80a738745e6fd0c8d10ece6f91948502810c73b4cc40c8d12a711",
        title: "ArcLibre 0.10.0",
        note: "Free ROM from RISC OS's public sources, 7 Dec 2026 (2 MB)",
    },
    Known {
        sha256: "c359020f9218f4955935e3a2c3572e7aea1085e78dbb0c1b0c812f7d1caa7b2a",
        title: "ArcLibre 0.10.0",
        note: "Free ROM from RISC OS's public sources, with DOSFS, Alarm and printing, 7 Dec 2026 (4 MB)",
    },
    Known {
        sha256: "ccd0832d38a925c9076d320e7423917656fdeadfd4fc74ccfaca57a5463bcba5",
        title: "ArcLibre 0.11.0",
        note: "Free ROM from RISC OS's public sources, 31 Dec 2026 (2 MB)",
    },
    Known {
        sha256: "030ec613623cbca313afbc5dc1c0b545e7f6552975f104dae0b0811a8148b9f3",
        title: "ArcLibre 0.11.0",
        note: "Free ROM from RISC OS's public sources, with DOSFS, Alarm and printing, 31 Dec 2026 (4 MB)",
    },
];

pub fn known(sha256: &str) -> Option<Known> {
    KNOWN.into_iter().find(|k| k.sha256 == sha256)
}

/// Sizes a whole OS ROM comes in: Arthur and RISC OS 2 512 KB, RISC OS 3
/// 2 MB. The sockets are wired for 4 MB (MEMC's high ROM is 8 MB, but
/// the ROMs only reach 4 MB of it), and people fill them: RISC OS 3.11
/// with an extension ROM after it, or a bigger ArcLibre.
const IMAGE_SIZES: [usize; 4] = [512 << 10, 1 << 20, 2 << 20, 4 << 20];

/// Chip sizes: four 8-bit chips (128 KB, 512 KB or 1 MB) or two 16-bit ones.
const CHIP_SETS: [(usize, usize); 6] =
    [(4, 128 << 10), (4, 512 << 10), (4, 1 << 20), (2, 256 << 10), (2, 1 << 20), (2, 2 << 20)];

/// How many chips of this size make a set.
fn chips_in_set(size: usize) -> Option<usize> {
    CHIP_SETS.iter().find(|(_, s)| *s == size).map(|(count, _)| *count)
}

const MAX_FILE_SIZE: u64 = 16 << 20;

// MARK: Gathering files

/// Files gathered for scanning, and those left out.
#[derive(Default)]
pub struct Gathered {
    pub entries: Vec<Entry>,
    pub rejected: Vec<Rejected>,
}

impl Gathered {
    /// Reads the files, folders and ZIP archives at `paths` (folders to a
    /// few levels; archives inside archives one level).
    pub fn read(paths: &[impl AsRef<str>]) -> Gathered {
        let mut out = Gathered::default();
        paths.iter().for_each(|p| out.walk(p.as_ref(), 0));
        out
    }

    fn walk(&mut self, path: &str, depth: usize) {
        if !host::is_directory(path) {
            if host::exists(path) {
                self.add_file(path);
            }
            return;
        }
        let Ok(mut names) = host::names(path) else { return };
        if depth >= 4 {
            return;
        }
        names.sort();
        for name in names.iter().filter(|n| !n.starts_with('.')) {
            let child = host::join(path, name);
            if host::is_directory(&child) {
                self.walk(&child, depth + 1);
            } else {
                self.add_file(&child);
            }
        }
    }

    fn add_file(&mut self, path: &str) {
        let name = host::last_component(path).to_string();
        let fits = fs::metadata(path).is_ok_and(|m| m.len() <= MAX_FILE_SIZE);
        let Some(data) = host::contents(path).filter(|_| fits) else {
            self.rejected.push(Rejected { name, reason: "too large to be a ROM".to_string() });
            return;
        };
        if zip::is_zip(&data) {
            self.add_zip(&data, &name, 0);
        } else {
            self.entries.push(Entry { name, folder: host::parent(path).to_string(), data });
        }
    }

    fn add_zip(&mut self, bytes: &[u8], name: &str, depth: usize) {
        let members = match zip::read(bytes) {
            Ok(members) => members,
            Err(e) => {
                let reason = format!("can't be read as a ZIP archive: {e}");
                self.rejected.push(Rejected { name: name.to_string(), reason });
                return;
            }
        };
        for m in members.into_iter().filter(|m| !m.is_directory) {
            if host::last_component(&m.path).starts_with('.') || m.path.starts_with("__MACOSX/") {
                continue;
            }
            let member = format!("{name}: {}", m.path);
            if !zip::is_zip(&m.data) {
                let folder = format!("{name}:{}", host::parent(&m.path));
                self.entries.push(Entry { name: member, folder, data: m.data });
            } else if depth < 1 {
                self.add_zip(&m.data, &member, depth + 1);
            }
        }
    }
}

// MARK: Recognising

pub fn scan_paths(paths: &[impl AsRef<str>]) -> Scan {
    let mut gathered = Gathered::read(paths);
    let mut result = scan(&gathered.entries);
    gathered.rejected.append(&mut result.rejected);
    result.rejected = gathered.rejected;
    result
}

pub fn scan(entries: &[Entry]) -> Scan {
    let mut result = Scan::default();
    let mut used = HashSet::new();
    let accept = |found: &mut Vec<Found>, rom: RomImage, origin: String| {
        if found.iter().all(|f: &Found| f.rom.sha256 != rom.sha256) {
            found.push(Found { known: known(&rom.sha256), rom, origin });
        }
    };
    // Whole images first.
    for (i, e) in entries.iter().enumerate().filter(|(_, e)| IMAGE_SIZES.contains(&e.data.len())) {
        if let Some(rom) = whole_image(e).filter(|r| fits(r.data.len(), &r.version_string)) {
            accept(&mut result.found, rom, e.name.clone());
            used.insert(i);
        }
    }
    // Then chip sets: files of one chip size in one folder.
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, e) in entries.iter().enumerate().filter(|(i, _)| !used.contains(i)) {
        groups.entry(format!("{}\0{}", e.folder, e.data.len())).or_default().push(i);
    }
    for mut members in groups.into_values() {
        members.sort_by(|&a, &b| text::compare_names(&entries[a].name, &entries[b].name));
        let Some(count) = chips_in_set(entries[members[0]].data.len()) else { continue };
        if members.len() % count != 0 {
            continue;
        }
        // Several sets in one folder: take them in name order.
        for set in members.chunks(count) {
            let chips: Vec<&Entry> = set.iter().map(|&i| &entries[i]).collect();
            match recognise_chips(&chips) {
                Chips::Found(rom) => accept(&mut result.found, *rom, chip_range(&chips)),
                Chips::Unordered(reason) => result.rejected.push(Rejected { name: chip_range(&chips), reason }),
                Chips::Unknown => continue,
            }
            used.extend(set);
        }
    }
    for (_, e) in entries.iter().enumerate().filter(|(i, _)| !used.contains(i)) {
        if let Some(reason) = rejection(e, entries) {
            result.rejected.push(Rejected { name: e.name.clone(), reason });
        }
    }
    result.found.sort_by(|a, b| b.rom.version_string.cmp(&a.rom.version_string));
    result
}

/// A whole image in one file, though perhaps not of the right size.
fn whole_image(e: &Entry) -> Option<RomImage> {
    let rom = RomImage::build(std::slice::from_ref(&e.data), vec![e.name.clone()]).ok()?;
    is_os(&rom.version_string).then_some(rom)
}

/// The size each version shipped as.
fn expected_size(version: &str) -> usize {
    if version.starts_with("RISC OS 3") || version.starts_with("ArcLibre") { 2 << 20 } else { 512 << 10 }
}

/// Whether an image is a whole ROM: the size its version shipped as,
/// or a bigger one holding more after it (up to the sockets' 4 MB).
fn fits(size: usize, version: &str) -> bool {
    IMAGE_SIZES.contains(&size) && size >= expected_size(version)
}

enum Chips {
    Found(Box<RomImage>),
    Unordered(String),
    Unknown,
}

/// A set of files: consecutive slices in name order, or chips side by
/// side in name order and then every other order (only the right one
/// reads the version string correctly).
fn recognise_chips(chips: &[&Entry]) -> Chips {
    let n = chips.len();
    let parts = |order: &[usize]| order.iter().map(|&i| chips[i].data.clone()).collect::<Vec<_>>();
    let check = |data: Vec<u8>, order: &[usize], layout_note: String| -> Option<Chips> {
        let version_string = Some(&data).filter(|d| looks_like_risc_os(d)).map(|d| find_version(d))?;
        let sources = order.iter().map(|&i| chips[i].name.clone()).collect();
        (is_os(&version_string) && fits(data.len(), &version_string)).then(|| {
            Chips::Found(Box::new(RomImage { sha256: sha256::hex(&data), data, version_string, sources, layout_note }))
        })
    };
    let starts_rom = |e: &Entry| looks_like_risc_os(&e.data) && is_os(&find_version(&e.data));
    let orders = permutations(&(0..n).collect::<Vec<_>>());
    // Consecutive slices: the version string can't prove their order,
    // so name order is taken only when the first file holds the kernel
    // (its reset branch and version string); any other order only when
    // it gives a known dump.
    let in_name_order = || {
        let order = &orders[0];
        check(parts(order).concat(), order, format!("{n} files in name order")).filter(|_| starts_rom(chips[0]))
    };
    let side_by_side = || {
        let note = format!("{n} x {}-bit chips interleaved", if n == 4 { 8 } else { 16 });
        orders.iter().find_map(|order| check(interleave(&parts(order), 4 / n), order, note.clone()))
    };
    let reordered = || {
        orders.iter().find_map(|order| {
            let data =
                Some(parts(order).concat()).filter(|d| looks_like_risc_os(d) && known(&sha256::hex(d)).is_some())?;
            check(data, order, format!("{n} files, reordered to match a known dump"))
        })
    };
    if let Some(found) = in_name_order().or_else(side_by_side).or_else(reordered) {
        return found;
    }
    match chips.iter().find(|e| starts_rom(e)) {
        Some(first) => Chips::Unordered(format!(
            "{} starts {}, but the other files' order can't be told: name them so they sort in order (such as IC24–IC27) and add them again",
            first.name,
            find_version(&first.data)
        )),
        None => Chips::Unknown,
    }
}

fn permutations(a: &[usize]) -> Vec<Vec<usize>> {
    if a.len() < 2 {
        return vec![a.to_vec()];
    }
    let mut out = vec![];
    for (i, &first) in a.iter().enumerate() {
        let rest = [&a[..i], &a[i + 1..]].concat();
        out.extend(permutations(&rest).iter().map(|p| [&[first], &p[..]].concat()));
    }
    out
}

fn chip_range(chips: &[&Entry]) -> String {
    match chips {
        [] => String::new(),
        [one] => one.name.clone(),
        [first, .., last] => format!("{} – {}", first.name, host::last_component(&last.name)),
    }
}

/// Why a file was left out, or None for files that obviously aren't
/// ROMs (text, pictures) and are skipped quietly.
fn rejection(e: &Entry, all: &[Entry]) -> Option<String> {
    let n = e.data.len();
    if n < 64 << 10 {
        return None;
    }
    let whole = IMAGE_SIZES.contains(&n);
    if let Some(rom) = whole_image(e).filter(|r| whole && !fits(n, &r.version_string)) {
        let version = rom.version_string;
        let size = expected_size(&version) >> 20;
        return Some(format!("part of {version}, which is {size} MB: add all of its files together"));
    }
    let partners = all.iter().filter(|o| o.folder == e.folder && o.data.len() == n).count();
    Some(match chips_in_set(n) {
        Some(count) if partners % count != 0 => format!(
            "no RISC OS or Arthur version string in it; if it's one chip of a set of {count}, add the others with it ({partners} found)"
        ),
        Some(_) => "looks like a ROM chip, but no order of its set reads as RISC OS".to_string(),
        None if whole => {
            "the right size for a ROM, but no RISC OS or Arthur version string was found in it".to_string()
        }
        None => format!(
            "{} KB is not a RISC OS ROM size (512 KB, 2 MB or 4 MB, or chips of 128 KB, 512 KB or 1 MB)",
            n / 1024
        ),
    })
}

// MARK: Installing

/// Models a ROM of this version and size can drive. The A5000 family's
/// ADFS needs RISC OS 3, or ArcLibre 0.9 or later (0.8 had only the
/// earlier machines' drivers). ArcLibre's 4 MB ROM is for the A5000
/// family alone: the earlier machines' sockets take at most 2 MB.
pub fn models(version: &str, size: usize) -> Vec<MachineModel> {
    MachineModel::ALL.into_iter().filter(|&m| why_not(version, size, m).is_none()).collect()
}

/// An ArcLibre version string's release number as components: "ArcLibre
/// 0.10.0 (7 Dec 2026)" is [0, 10, 0]. A *Help-style two-decimal number,
/// as ROMs before 0.10 were named by, is major.minor-digit.patch-digit:
/// "ArcLibre 0.91 (30 Oct 2026)" is [0, 9, 1].
pub fn arc_libre_release(version: &str) -> Vec<i64> {
    let from = version.char_indices().nth("ArcLibre ".len()).map_or(version.len(), |(i, _)| i);
    let number = version[from..].split(|c: char| !c.is_ascii_digit() && c != '.').next().unwrap_or("");
    let parts: Vec<&str> = number.split('.').filter(|p| !p.is_empty()).collect();
    if let [major, minor] = parts[..]
        && minor.len() == 2
        && let Ok(major) = major.parse()
    {
        return [major].into_iter().chain(minor.bytes().map(|b| (b - b'0') as i64)).collect();
    }
    parts.iter().filter_map(|p| p.parse().ok()).collect()
}

/// Whether an ArcLibre ROM is an earlier release than another ArcLibre
/// of the same size (2 MB or 4 MB) in `others` (each a version string and
/// size). Apps keep such ROMs, so what was made with them still starts,
/// but leave them out of pickers unless asked.
pub fn is_superseded_arc_libre(version: &str, size: usize, others: &[(String, usize)]) -> bool {
    let is_big = |size: usize| size > 2 << 20;
    let release = arc_libre_release(version);
    version.starts_with("ArcLibre")
        && others
            .iter()
            .any(|(v, s)| v.starts_with("ArcLibre") && is_big(*s) == is_big(size) && release < arc_libre_release(v))
}

/// Why a ROM can't drive a model ("Not for the A3000: …"), or None if it can.
pub fn why_not(version: &str, size: usize, model: MachineModel) -> Option<&'static str> {
    if version.starts_with("ArcLibre") {
        if size > 2 << 20 && !model.has_new_io() {
            return Some("its ROM sockets take at most 2 MB; ArcLibre's 4 MB ROM is for the A5000 family");
        }
        if model.has_new_io() && arc_libre_release(version) < vec![0, 9] {
            return Some("it needs RISC OS 3, or ArcLibre 0.9 or later");
        }
        return None;
    }
    (model.has_new_io() && !version.starts_with("RISC OS 3")).then_some("it needs RISC OS 3")
}

/// Writes the ROM as a single image in `directory` (named after its
/// version) unless an image with the same contents is already there.
/// Returns the image's path.
pub fn install(rom: &RomImage, directory: &str) -> Result<String> {
    fs::create_dir_all(directory)?;
    if let Some(existing) = installed_path(&rom.sha256, directory) {
        return Ok(existing);
    }
    // A bigger image than its version shipped as is named with its size,
    // beside the usual one (ArcLibre's 4 MB ROM by its 2 MB one).
    let mut base = rom.version_string.replace(['/', ':', '\\'], "-");
    if rom.data.len() > expected_size(&rom.version_string) {
        base += &format!(" {} MB", rom.data.len() >> 20);
    }
    let mut path = host::join(directory, &format!("{base}.rom"));
    if host::exists(&path) {
        path = host::join(directory, &format!("{base} {}.rom", &rom.sha256[..8]));
    }
    host::write(&rom.data, &path)?;
    Ok(path)
}

/// An image in `directory` with these contents, if any.
pub fn installed_path(sha256: &str, directory: &str) -> Option<String> {
    let names = host::names(directory).ok()?;
    let mut paths = names.iter().filter(|n| n.ends_with(".rom")).map(|n| host::join(directory, n));
    paths.find(|p| host::contents(p).is_some_and(|d| sha256::hex(&d) == sha256))
}

/// The ArcLibre ROM that replaced `path`, if `path` named a copy of a
/// shipped ArcLibre that the app kept in `directory` (as `install` names
/// them: "ArcLibre 0.91 (30 Oct 2026).rom", with " 4 MB" for the 4 MB
/// ROM) and that copy has gone, as an earlier release does when the app
/// brings a new one: the latest shipped ArcLibre of the same size there.
/// Machines saved with the earlier release then start with the new one
/// instead of failing for a missing file.
pub fn arc_libre_replacement(path: &str, directory: &str) -> Option<String> {
    let missing = host::standardized(path);
    let folder = host::standardized(directory);
    let is_arc_libre = |name: &str| name.starts_with("ArcLibre ") && host::extension(name).eq_ignore_ascii_case("rom");
    let name = host::last_component(&missing);
    if host::exists(&missing) || host::parent(&missing) != folder || !is_arc_libre(name) {
        return None;
    }
    let four_mb = host::without_extension(name).contains(" 4 MB");
    let mut best: Option<(Vec<i64>, String)> = None;
    for name in host::names(&folder).unwrap_or_default().iter().filter(|n| is_arc_libre(n)) {
        let candidate = host::join(&folder, name);
        let Ok(rom) = RomImage::load(&[&candidate]) else { continue };
        let shipped = known(&rom.sha256).is_some_and(|k| k.title.starts_with("ArcLibre"));
        let release = arc_libre_release(&rom.version_string);
        if shipped && (rom.data.len() > 2 << 20) == four_mb && best.as_ref().is_none_or(|(b, _)| *b < release) {
            best = Some((release, candidate));
        }
    }
    best.map(|(_, path)| path)
}
