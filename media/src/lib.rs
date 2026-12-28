//! Acorn discs, ROMs, programs and archives: everything in MacArch's core
//! that needs no machine. The machine (`arc-core`) is built on it, and so
//! are the apps' disc editor, the command line tool and the web module.
//!
//! # Who owns what
//!
//! A disc is shared: the drive it's in reads and writes its sectors while
//! an app shows its files, changes them, saves it, or keeps it to put back
//! in later. So:
//!
//! - [`floppy::FloppyImage`] is a plain value: the file's bytes (never
//!   changed, and shared by clones), and the sectors written since, by
//!   offset. Whatever shares one holds a [`floppy::SharedFloppy`]
//!   (`Arc<Mutex<_>>`); the `Arc`'s address is the disc's identity, and
//!   [`floppy::FloppyImage::write_count`] says whether it has been written
//!   to since it was last looked at. The lock is taken for one operation at
//!   a time, never while the machine runs.
//! - [`hard_disc::HardDiscImage`] is a file, written straight through. Its
//!   methods take `&self`, so an `Arc` shares it.
//! - A filing system is read and changed through an [`adfs::Store`]: bytes
//!   by disc address. A [`adfs::Volume`] owns its store. What it owns may
//!   itself be borrowed or shared (`&mut S` and `Box<dyn Store>` are stores,
//!   and a [`adfs::FloppyStore`] is made from a floppy, a `&mut` to one or a
//!   `SharedFloppy`), so an editor can hold a volume open on a disc that's
//!   in a drive. An open volume remembers the map and the
//!   directories it has read: it's to be opened again once something else
//!   has written to the disc.
//! - A change is all or nothing: [`adfs::Edit`] holds its writes in an
//!   [`adfs::BufferedStore`] until `commit`, which gives back an
//!   [`adfs::Change`], plain data that can undo it.
//!
//! Files are only touched by the functions that take a path (see
//! [`host`]), which work the same under WASI; everything else is bytes in,
//! bytes out. Nothing here panics on a bad file: errors are [`Error`]s.

pub mod adfs;
pub mod asm;
pub mod basic;
pub mod classics;
pub mod crc16;
pub mod date;
pub mod disasm;
pub mod econet_frame;
pub mod error;
pub mod expr;
pub mod floppy;
pub mod gzip;
pub mod hard_disc;
pub mod hfe;
pub mod host;
pub mod jfd;
pub mod level4;
pub mod mandelbrot;
pub mod model;
pub mod png;
pub mod rom;
pub mod rom_importer;
pub mod sha256;
pub mod state;
pub mod swi;
pub mod symbols;
pub mod system_apps;
pub mod text;
pub mod zip;
pub mod zlib;

pub use error::{Error, Result};
