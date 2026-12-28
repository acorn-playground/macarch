//! ADFS discs: reading and changing their files, making new ones, and
//! bringing files to and from the host's.

mod builder;
mod directory;
mod disc_reader;
mod floppy_format;
mod format;
mod free_space;
mod host_files;
mod inspector;
mod new_map;
mod old_map;
mod store;
mod volume;
mod writer;

pub use builder::{
    Item, build, create, host_item, items_from, items_from_folder, items_from_zip, items_from_zip_or_disc,
};
pub use directory::Entry;
pub use disc_reader::{Contents, read_disc, read_disc_file};
pub use floppy_format::{FloppyFormat, blank_floppy};
pub use format::{checksum, create_formatted_image, directory_check_byte, is_valid_name, layout, with_system};
pub use host_files::{
    HostFile, NameParts, export, file_type_by_extension, file_type_name, file_type_named, file_types, mac_name,
    risc_os_name,
};
pub use inspector::{Report, ReportEntry, inspect, inspect_file};
pub use store::{Block, BufferedStore, Change, FileStore, FloppyAccess, FloppyStore, MemoryStore, Store};
pub use volume::{Edit, Extent, SetInfo, Volume, edit, is_valid_disc_name, name_key};
pub use writer::{DriveContents, Summary, Usage, add, contents, copy, plan, resize, usage};

/// Little-endian numbers in a disc's structures.
pub(crate) fn le16(b: &[u8], o: usize) -> i64 {
    b[o] as i64 | (b[o + 1] as i64) << 8
}

pub(crate) fn le24(b: &[u8], o: usize) -> u32 {
    b[o] as u32 | (b[o + 1] as u32) << 8 | (b[o + 2] as u32) << 16
}

pub(crate) fn le32(b: &[u8], o: usize) -> u32 {
    le24(b, o) | (b[o + 3] as u32) << 24
}

/// Puts the low `n` bytes of `v` at `o`.
pub(crate) fn put(b: &mut [u8], o: usize, n: usize, v: i64) {
    b[o..o + n].copy_from_slice(&v.to_le_bytes()[..n]);
}

/// A name in a field of `n` bytes, ended by CR when it's shorter.
pub(crate) fn put_name(b: &mut [u8], o: usize, n: usize, name: &[u8]) {
    let field = &mut b[o..o + n];
    field.fill(0);
    let used = name.len().min(n);
    field[..used].copy_from_slice(&name[..used]);
    if used < n {
        field[used] = 0x0D;
    }
}
