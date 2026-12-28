//! What can go wrong, worded for people. Each part has its own errors, as
//! hosts tell them apart; `Error` is any of them. They serialise by name
//! (`{"adfs":{"locked":"Notes"}}`) for hosts in other languages.

use serde::{Deserialize, Serialize};
use std::fmt;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Error {
    Adfs(AdfsError),
    Media(MediaError),
    HardDisc(HardDiscError),
    Build(BuildError),
    Write(WriteError),
    Read(ReadError),
    Rom(RomError),
    Basic(BasicError),
    /// A disc offered to Level 4's setup isn't Level 4's.
    NotLevel4,
    /// The host's file system said no.
    Io(String),
}

macro_rules! from {
    ($($variant:ident($type:ty)),*) => {$(
        impl From<$type> for Error {
            fn from(e: $type) -> Error {
                Error::$variant(e)
            }
        }
        impl std::error::Error for $type {}
    )*};
}
from!(
    Adfs(AdfsError),
    Media(MediaError),
    HardDisc(HardDiscError),
    Build(BuildError),
    Write(WriteError),
    Read(ReadError),
    Rom(RomError),
    Basic(BasicError)
);

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Io(e.to_string())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Adfs(e) => e.fmt(f),
            Error::Media(e) => e.fmt(f),
            Error::HardDisc(e) => e.fmt(f),
            Error::Build(e) => e.fmt(f),
            Error::Write(e) => e.fmt(f),
            Error::Read(e) => e.fmt(f),
            Error::Rom(e) => e.fmt(f),
            Error::Basic(e) => e.fmt(f),
            Error::NotLevel4 => f.write_str(
                "That disc doesn't have Acorn's Level 4 File Server on it (no !Server and !System). It's the \"Level 4\" disc of Release 3, or the \"FileServer\" disc of Issue 2.",
            ),
            Error::Io(s) => f.write_str(s),
        }
    }
}

/// Reading and changing an ADFS disc's files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AdfsError {
    NotADFS,
    Unsupported(String),
    Damaged(String),
    Unreadable(String),
    WriteProtected,
    BadName(String),
    Exists(String),
    Locked(String),
    NotFound(String),
    NotEmpty(String),
    DirectoryFull(String),
    DiscFull { needed: i64, free: i64 },
    MapFull,
    ChangedSince,
}

impl AdfsError {
    fn kb(n: i64) -> String {
        if n >= 10 << 20 { format!("{} MB", n >> 20) } else { format!("{} KB", (n + 1023) / 1024) }
    }
}

impl fmt::Display for AdfsError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        use AdfsError::*;
        match self {
            NotADFS => {
                f.write_str("The disc isn't an ADFS disc this can read (D, E or F format, or an ADFS hard disc).")
            }
            Unsupported(s) => write!(f, "{s} can't be changed here yet."),
            Damaged(s) => write!(f, "The disc looks damaged: {s}."),
            Unreadable(s) => write!(f, "Part of the disc can't be read: {s}."),
            WriteProtected => f.write_str("The disc is write protected."),
            BadName(s) => write!(
                f,
                "\u{201C}{s}\u{201D} isn't a name the disc can hold: up to 10 characters, without spaces or $ & @ ^ % \\ : . # * \" |."
            ),
            Exists(s) => write!(f, "There's already a directory called \u{201C}{s}\u{201D}."),
            Locked(s) => write!(f, "\u{201C}{s}\u{201D} is locked."),
            NotFound(s) => write!(f, "There's no \u{201C}{s}\u{201D} on the disc."),
            NotEmpty(s) => write!(f, "The directory \u{201C}{s}\u{201D} isn't empty."),
            DirectoryFull(s) => {
                write!(f, "The directory \u{201C}{s}\u{201D} is full: a directory holds at most 77 entries.")
            }
            DiscFull { needed, free } => {
                write!(
                    f,
                    "There isn't room on the disc: that needs {}, and {} is free.",
                    Self::kb(*needed),
                    Self::kb(*free)
                )
            }
            MapFull => f.write_str(
                "The disc's free space is too broken up to record. Compact it in RISC OS (*Compact), then try again.",
            ),
            ChangedSince => f.write_str("The disc has been written to since, so that can't be undone."),
        }
    }
}

/// Reading a disc image or an archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MediaError {
    Unreadable(String),
    UnsupportedFormat(String),
}

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            MediaError::Unreadable(s) => write!(f, "Cannot read disc image: {s}"),
            MediaError::UnsupportedFormat(s) => write!(f, "Unsupported disc image format: {s}"),
        }
    }
}

/// Opening and making hard disc image files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HardDiscError {
    CannotOpen(String),
    UnknownGeometry { path: String, size: i64 },
    Create(String),
}

impl fmt::Display for HardDiscError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            HardDiscError::CannotOpen(p) => write!(f, "Cannot open the hard disc image {p} for reading and writing."),
            HardDiscError::UnknownGeometry { path, size } => write!(
                f,
                "{path} ({size} bytes) is not a recognisable hard disc image: the size should be a whole number of cylinders (heads x sectors x sector size)."
            ),
            HardDiscError::Create(s) => write!(f, "Cannot create the hard disc image: {s}"),
        }
    }
}

/// Laying files out on a new hard disc.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BuildError {
    BadName(String),
    TooManyEntries { directory: String, count: i64 },
    DoesNotFit { needed: i64, available: i64 },
    Conflict(String),
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            BuildError::BadName(s) => write!(
                f,
                "\"{s}\" can't be an ADFS name (at most 10 characters, none of $&@^%\\:.#*\"| or control characters)"
            ),
            BuildError::TooManyEntries { directory, count } => {
                write!(f, "{directory} has {count} entries; an old-map ADFS directory holds at most 77")
            }
            BuildError::DoesNotFit { needed, available } => {
                write!(f, "the files need {} KB but the drive has {} KB free", needed / 1024, available / 1024)
            }
            BuildError::Conflict(s) => write!(f, "{s} is both a file and a directory"),
        }
    }
}

/// Adding files to an existing hard disc.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WriteError {
    NotOldMap(String),
    Damaged(String),
    MapFull,
    #[serde(rename_all = "camelCase")]
    NoRoom {
        path: String,
        needed: i64,
        largest_free: i64,
        total_free: i64,
    },
    TooSmall {
        needed: i64,
        compacted: i64,
    },
    WrongSectorSize,
}

impl WriteError {
    /// There is room in all, but not in one piece: compacting would help.
    pub fn is_fragmented(&self) -> bool {
        match self {
            WriteError::MapFull | WriteError::TooSmall { .. } => true,
            WriteError::NoRoom { needed, total_free, .. } => needed <= total_free,
            _ => false,
        }
    }
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            WriteError::NotOldMap(s) => write!(f, "Only old-map (\"D\" format) hard discs can be added to: {s}"),
            WriteError::Damaged(s) => write!(f, "The hard disc looks damaged ({s}); nothing was changed."),
            WriteError::MapFull => f.write_str(
                "The free space map is too fragmented to record any more free areas. Compact the drive, then try again.",
            ),
            WriteError::NoRoom { path, needed, largest_free, total_free } if needed <= total_free => write!(
                f,
                "{path} needs {} KB in one piece, but the largest free area is {} KB ({} KB free in all). Compact the drive, then try again.",
                needed / 1024,
                largest_free / 1024,
                total_free / 1024
            ),
            WriteError::NoRoom { path, needed, total_free, .. } => {
                write!(f, "There isn't room: {path} needs {} KB but only {} KB is free.", needed / 1024, total_free / 1024)
            }
            WriteError::TooSmall { needed, compacted } => {
                write!(f, "Files on the drive reach {} KB in", needed / 1024)?;
                if compacted < needed {
                    write!(f, "; compacted, they'd need {} KB.", compacted / 1024)
                } else {
                    f.write_str(".")
                }
            }
            WriteError::WrongSectorSize => {
                f.write_str("A drive keeps its sector size: ST506 drives have 256-byte sectors, IDE drives 512.")
            }
        }
    }
}

/// Copying the files off a floppy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReadError {
    NotADFS,
    BadAddress(String),
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            ReadError::NotADFS => f.write_str("not an ADFS D or E format disc"),
            ReadError::BadAddress(p) => write!(f, "{p} is not where the disc's map says"),
        }
    }
}

/// Loading an operating system ROM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RomError {
    NotFound(String),
    Empty,
    Invalid(String),
}

impl fmt::Display for RomError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            RomError::NotFound(p) => write!(f, "ROM not found: {p}"),
            RomError::Empty => f.write_str("No ROM files supplied"),
            RomError::Invalid(s) => write!(f, "ROM image invalid: {s}"),
        }
    }
}

/// Tokenising a BASIC program.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BasicError {
    BadLineNumber {
        line: i64,
    },
    #[serde(rename_all = "camelCase")]
    LineTooLong {
        line_number: i64,
    },
}

impl fmt::Display for BasicError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            BasicError::BadLineNumber { line } => {
                write!(f, "Line {line} of the text has a line number BASIC can’t use.")
            }
            BasicError::LineTooLong { line_number } => write!(f, "Line {line_number} is too long for BASIC."),
        }
    }
}
