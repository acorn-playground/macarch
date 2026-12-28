//! Files between the host and an ADFS disc: RISC OS filetypes by name, and
//! names there and back.

use super::directory::Entry;
use super::store::Store;
use super::volume::Volume;
use crate::date::{self, Timestamp};
use crate::error::{AdfsError, Error, Result};
use crate::{basic, host, text};
use std::fs;

/// RISC OS filetypes, by the names the Filer shows.
#[rustfmt::skip]
const NAMES: [(u16, &str); 55] = [
    (0x004, "AIM"), (0x132, "ICO"), (0x188, "ARMovie"), (0x1AD, "AutoCAD"), (0x3FB, "Pinboard"),
    (0x695, "GIF"), (0x69C, "BMP"), (0x6A2, "RISC OS Font"), (0xA91, "Zip"), (0xADF, "PDF"),
    (0xAE7, "ARMovie"), (0xAFF, "DrawFile"), (0xB60, "PNG"), (0xBBC, "BBC ROM"), (0xBC5, "Squash"),
    (0xC32, "RTF"), (0xC85, "JPEG"), (0xCB6, "Tracker"), (0xD3C, "SoundSamp"), (0xD94, "Archive"),
    (0xDDC, "Archive"), (0xDEA, "DXF"), (0xDFE, "CSV"), (0xF79, "Basic stamp"), (0xF81, "JSScript"),
    (0xF89, "GZip"), (0xFAF, "HTML"), (0xFB1, "WAVE"), (0xFC3, "Patch"), (0xFC8, "DOSDisc"),
    (0xFCA, "Squash"), (0xFD1, "BASICTxt"), (0xFDC, "SoftLink"), (0xFE4, "DOS"), (0xFE5, "EPROM"),
    (0xFE6, "UNIX Ex"), (0xFEA, "Desktop"), (0xFEB, "Obey"), (0xFEC, "Template"), (0xFED, "Palette"),
    (0xFF0, "TIFF"), (0xFF1, "Config"), (0xFF2, "Config"), (0xFF4, "Printout"), (0xFF5, "PoScript"),
    (0xFF6, "Font"), (0xFF7, "BBC font"), (0xFF8, "Absolute"), (0xFF9, "Sprite"), (0xFFA, "Module"),
    (0xFFB, "BASIC"), (0xFFC, "Utility"), (0xFFD, "Data"), (0xFFE, "Command"), (0xFFF, "Text"),
];

/// Every type with a name, by number.
pub fn file_types() -> &'static [(u16, &'static str)] {
    &NAMES
}

/// The Filer's name for a type, or its number ("&123") when it has none.
pub fn file_type_name(file_type: u16) -> String {
    match NAMES.iter().find(|(t, _)| *t == file_type) {
        Some((_, name)) => name.to_string(),
        None => format!("&{file_type:03X}"),
    }
}

/// A type from its name ("Text") or number ("fff", "&FFF").
pub fn file_type_named(s: &str) -> Option<u16> {
    let t = text::trim(s);
    if let Some((number, name)) = NAMES.iter().find(|(_, n)| n.eq_ignore_ascii_case(t)) {
        // Prefer the usual one where two numbers share a name.
        return Some(match *name {
            "Archive" => 0xDDC,
            "ARMovie" => 0xAE7,
            "Squash" => 0xFCA,
            "Config" => 0xFF2,
            _ => *number,
        });
    }
    let hex = t.strip_prefix('&').or_else(|| t.strip_prefix("0x")).or_else(|| t.strip_prefix("0X")).unwrap_or(t);
    if (1..=3).contains(&text::characters(hex).count()) { text::hex16(hex) } else { None }
}

/// The RISC OS type a file extension on the host stands for (in lower case).
pub fn file_type_by_extension(extension: &str) -> Option<u16> {
    Some(match extension {
        "txt" | "text" => 0xFFF,
        "bas" => 0xFFB,
        "htm" | "html" => 0xFAF,
        "csv" => 0xDFE,
        "png" => 0xB60,
        "jpg" | "jpeg" => 0xC85,
        "gif" => 0x695,
        "bmp" => 0x69C,
        "tif" | "tiff" => 0xFF0,
        "pdf" => 0xADF,
        "zip" => 0xA91,
        "ps" => 0xFF5,
        "rtf" => 0xC32,
        "wav" => 0xFB1,
        "mod" => 0xCB6,
        "gz" => 0xF89,
        _ => return None,
    })
}

/// The type of a file with one of the usual names (in lower case): !Run is
/// Obey, !Sprites a sprite file.
pub(super) fn usual_type(name: &str) -> Option<u16> {
    match name {
        "!run" | "!boot" => Some(0xFEB),
        "!sprites" | "!sprites22" | "!sprites23" => Some(0xFF9),
        "!help" => Some(0xFFF),
        _ => None,
    }
}

/// A file or folder from the host, ready to go on an ADFS disc.
///
/// Its RISC OS name and type come, in turn, from a ".inf" file beside it
/// (a BBC name and addresses, as MacBeeb and other emulators write), a
/// ",xxx" type suffix or ",llllllll-eeeeeeee" load and execution addresses
/// (the convention RISC OS emulators and file servers use), a known
/// extension (dropped), or the usual names (!Run is Obey, !Sprites a
/// sprite file); otherwise it's Data. A ".bas" file of text is tokenised
/// as a BASIC program. Names lose characters RISC OS can't hold ("."
/// becomes "/", spaces hard spaces, others "_") and are cut to ten.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostFile {
    pub name: String,
    pub load: u32,
    pub exec: u32,
    pub attributes: u8,
    /// None for a folder.
    pub data: Option<Vec<u8>>,
    pub children: Vec<HostFile>,
}

impl HostFile {
    pub fn is_folder(&self) -> bool {
        self.data.is_none()
    }

    /// Files in all, counting those in folders.
    pub fn file_count(&self) -> usize {
        if self.is_folder() { self.children.iter().map(HostFile::file_count).sum() } else { 1 }
    }

    /// None for things that don't go on the disc: hidden files and .inf files.
    pub fn read(path: &str) -> Result<Option<HostFile>> {
        let name = host::last_component(path);
        if name.starts_with('.') || host::extension(name).eq_ignore_ascii_case("inf") {
            return Ok(None);
        }
        let info = host::info(path)?;
        if info.is_directory {
            let mut names = host::names(path)?;
            names.sort_by(|a, b| text::compare_names(a, b));
            let children =
                names.iter().filter_map(|n| HostFile::read(&host::join(path, n)).transpose()).collect::<Result<_>>()?;
            let (load, exec) = date::stamp(0xFFD, info.modified);
            return Ok(Some(HostFile {
                name: risc_os_name(name),
                load,
                exec,
                attributes: 0x08,
                data: None,
                children,
            }));
        }
        let data = fs::read(path)?;
        if let Some(inf) = Inf::beside(path) {
            return Ok(Some(HostFile {
                name: risc_os_name(&inf.name),
                load: inf.load,
                exec: inf.exec,
                attributes: if inf.locked { 0x07 } else { 0x03 },
                data: Some(data),
                children: vec![],
            }));
        }
        Ok(Some(HostFile::from_data(name, data, info.modified)))
    }

    /// A file called `name` on the host, last changed at `modified`.
    pub fn from_data(name: &str, mut data: Vec<u8>, modified: Timestamp) -> HostFile {
        let parts = NameParts::parse(name);
        let mut name = parts.name.as_str();
        let mut file_type = parts.file_type;
        if file_type.is_none() && parts.addresses.is_none() {
            let extension = host::extension(name).to_lowercase();
            let lower = name.to_lowercase();
            file_type = file_type_by_extension(&extension);
            if file_type.is_some() {
                name = host::without_extension(name);
                // BASIC as text is tokenised; a tokenised program stays as it is.
                if extension == "bas"
                    && !basic::is_program(&data)
                    && let Ok(program) = basic::tokenise(&text::decode(data.clone()))
                {
                    data = program;
                }
            } else if lower == "!runimage" {
                file_type = Some(if basic::is_program(&data) { 0xFFB } else { 0xFF8 });
            } else {
                file_type = usual_type(&lower);
            }
        }
        let (load, exec) = parts.addresses.unwrap_or_else(|| date::stamp(file_type.unwrap_or(0xFFD), modified));
        HostFile { name: risc_os_name(name), load, exec, attributes: 0x03, data: Some(data), children: vec![] }
    }

    /// Puts it on the disc in the directory at `path`: a file replacing an
    /// unlocked one of the same name, a folder merging into a directory.
    pub fn add<S: Store>(&self, volume: &mut Volume<S>, path: &[String]) -> Result<()> {
        let name = volume.storable_name(&self.name);
        if let Some(data) = &self.data {
            return volume.save(data, &name, path, self.load, self.exec, self.attributes);
        }
        volume.make_directory(&name, path, date::from_stamp(self.load, self.exec))?;
        let inside = [path, &[name]].concat();
        self.children.iter().try_for_each(|c| c.add(volume, &inside))
    }
}

/// A name's ",xxx" type or ",llllllll-eeeeeeee" addresses, and the name
/// without them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameParts {
    pub name: String,
    pub file_type: Option<u16>,
    pub addresses: Option<(u32, u32)>,
}

impl NameParts {
    pub fn parse(name: &str) -> NameParts {
        if let Some((stem, suffix)) = name.rsplit_once(',') {
            let is = |s: &str, n: usize| text::characters(s).count() == n;
            if is(suffix, 3)
                && let Some(t) = text::hex16(suffix)
            {
                return NameParts { name: stem.to_string(), file_type: Some(t), addresses: None };
            }
            let parts: Vec<&str> = suffix.split('-').filter(|p| !p.is_empty()).collect();
            if let [l, e] = parts[..]
                && is(l, 8)
                && is(e, 8)
                && let (Some(l), Some(e)) = (text::hex32(l), text::hex32(e))
            {
                return NameParts { name: stem.to_string(), file_type: None, addresses: Some((l, e)) };
            }
        }
        NameParts { name: name.to_string(), file_type: None, addresses: None }
    }
}

struct Inf {
    name: String,
    load: u32,
    exec: u32,
    locked: bool,
}

impl Inf {
    /// "NAME.inf" or, for "NAME.ext", "NAME.inf": a name (the last part of
    /// a path such as "$.Games.Elite"), then hex load and exec addresses,
    /// then perhaps a length and "L" or "Locked".
    fn beside(path: &str) -> Option<Inf> {
        let (folder, name) = (host::parent(path), host::last_component(path));
        // (An extension here may have spaces in it.)
        let stem = match name.rsplit_once('.') {
            Some((stem, extension)) if !extension.is_empty() && stem.contains(|c| c != '.') => stem,
            _ => name,
        };
        [name, stem].iter().find_map(|n| {
            Inf::parse(&text::from_latin1(&host::contents(&host::join(folder, &format!("{n}.inf")))?))
        })
    }

    fn parse(s: &str) -> Option<Inf> {
        let words: Vec<&str> = s.split([' ', '\t', '\n', '\r']).filter(|w| !w.is_empty()).collect();
        let hex = |s: &str| {
            let v = text::hex32(s).filter(|_| s.len() <= 8)?;
            Some(if s.len() == 6 && s.to_uppercase().starts_with("FF") { v | 0xFF00_0000 } else { v })
        };
        let [name, load, exec, rest @ ..] = &words[..] else { return None };
        Some(Inf {
            name: name.split('.').rfind(|p| !p.is_empty()).unwrap_or(name).to_string(),
            load: hex(load)?,
            exec: hex(exec)?,
            locked: rest.iter().any(|w| w.eq_ignore_ascii_case("L") || w.eq_ignore_ascii_case("LOCKED")),
        })
    }
}

/// A host name as a RISC OS one (see `HostFile`).
pub fn risc_os_name(s: &str) -> String {
    let one = |c: &str| {
        let mut code_points = c.chars();
        match (code_points.next(), code_points.next()) {
            (Some('.'), None) => '/',
            (Some(' '), None) => '\u{A0}',
            (Some(c @ '!'..='\u{FF}'), None) if c != '\u{7F}' && !"$&@^%\\:#*\"|".contains(c) => c,
            _ => '_',
        }
    };
    text::characters(s).take(10).map(one).collect()
}

/// A name for the host: "/" back to ".", hard spaces to spaces, and a
/// ",xxx" type suffix (or ",llllllll-eeeeeeee" addresses for an untyped
/// file), so it comes back as it went.
pub fn mac_name(e: &Entry) -> String {
    let base = e.name.replace('/', ".").replace('\u{A0}', " ").replace(':', "-");
    if e.is_directory() {
        base
    } else if let Some(t) = e.file_type() {
        format!("{base},{t:03x}")
    } else {
        format!("{base},{:08x}-{:08x}", e.load, e.exec)
    }
}

/// Writes the entry `e` (a file, or a directory and everything in it)
/// from the directory at `path` to `to`, dated as it is on the disc.
///
/// Inside a directory, files that can't be read (on a copy protected
/// disc's odd sectors) are left out, and their paths returned.
pub fn export<S: Store>(e: &Entry, volume: &mut Volume<S>, path: &[String], to: &str) -> Result<Vec<String>> {
    let mut skipped = vec![];
    if e.is_directory() {
        fs::create_dir_all(to)?;
        let inside = [path, std::slice::from_ref(&e.name)].concat();
        if inside.len() > 128 {
            return Err(AdfsError::Damaged(format!("{} nests too deeply", e.name)).into());
        }
        for child in volume.entries(&inside)? {
            match export(&child, volume, &inside, &host::join(to, &mac_name(&child))) {
                Ok(mut s) => skipped.append(&mut s),
                Err(Error::Adfs(AdfsError::Unreadable(_))) => {
                    skipped.push(format!("$.{}.{}", inside.join("."), child.name));
                }
                Err(e) => return Err(e),
            }
        }
    } else {
        host::write(&volume.contents(&e.name, path)?, to)?;
    }
    if let Some(date) = e.date() {
        host::set_modified(to, date);
    }
    Ok(skipped)
}
