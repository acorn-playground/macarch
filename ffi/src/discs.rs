//! Discs a drive may hold (shared: the machine has one of the references,
//! the Swift object another), and symbol tables and the assembler.

use crate::wire::{Blob, Fault, Maybe};
use crate::{Answer, ArcReply, Args, answer, done, give, maybe, slice, string, unknown};
use arc_media::adfs::FloppyFormat;
use arc_media::asm;
use arc_media::disasm::{disassemble, disassemble_with};
use arc_media::error::Error;
use arc_media::floppy::{DiscGeometry, FloppyImage, SectorHeader};
use arc_media::hard_disc::{HardDiscGeometry, HardDiscImage};
use arc_media::symbols::{LoadError, SourceLocation, SymbolTable};
use arc_media::{crc16, hfe, jfd, png};
use serde::{Deserialize, Serialize};
use std::ffi::c_char;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

pub type ArcFloppy = Mutex<FloppyImage>;

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Another reference to a shared object from its pointer.
///
/// # Safety
/// `p` must have come from `Arc::into_raw`, and still have a reference.
pub unsafe fn share<T>(p: *const T) -> Arc<T> {
    unsafe {
        Arc::increment_strong_count(p);
        Arc::from_raw(p)
    }
}

/// # Safety
/// As `share`; nulls are `None`.
pub unsafe fn share_list<T>(p: *const *const T, count: usize) -> Vec<Option<Arc<T>>> {
    unsafe { slice(p, count) }.iter().map(|&p| (!p.is_null()).then(|| unsafe { share(p) })).collect()
}

/// Gives a reference to the caller, or says why there isn't one.
///
/// # Safety
/// `fault` must be writable.
unsafe fn give_shared<T>(made: Result<T, Fault>, fault: *mut ArcReply) -> *const T {
    match made {
        Ok(object) => Arc::into_raw(Arc::new(object)),
        Err(e) => {
            unsafe { fault.write(ArcReply::failure(e)) };
            std::ptr::null()
        }
    }
}

// MARK: Floppies

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Header {
    cylinder: u8,
    head: u8,
    id: u8,
    size_code: u8,
    position: f64,
    double_density: bool,
    #[serde(rename = "idCRCError")]
    id_crc_error: bool,
    #[serde(rename = "dataCRCError")]
    data_crc_error: bool,
    data_offset: i64,
}

impl From<SectorHeader> for Header {
    fn from(h: SectorHeader) -> Self {
        Header {
            cylinder: h.cylinder,
            head: h.head,
            id: h.id,
            size_code: h.size_code,
            position: h.position,
            double_density: h.double_density,
            id_crc_error: h.id_crc_error,
            data_crc_error: h.data_crc_error,
            data_offset: h.data_offset,
        }
    }
}

impl From<Header> for SectorHeader {
    fn from(h: Header) -> Self {
        SectorHeader {
            double_density: h.double_density,
            id_crc_error: h.id_crc_error,
            data_crc_error: h.data_crc_error,
            ..SectorHeader::new(h.cylinder, h.head, h.id, h.size_code, h.position, h.data_offset)
        }
    }
}

fn new_floppy(name: &str, args: Args) -> Result<FloppyImage, Fault> {
    Ok(match name {
        "open" => {
            let (path, write_protected): (String, bool) = args.get()?;
            FloppyImage::open(&path, write_protected)?
        }
        "new" => {
            let (data, geometry, path, write_protected): (Blob, DiscGeometry, Maybe<String>, bool) = args.get()?;
            FloppyImage::new(data.0, geometry, path.0, write_protected)
        }
        "blank" => {
            let (format, name): (FloppyFormat, String) = args.get()?;
            FloppyImage::blank(format, &name)
        }
        "jfd" | "hfe" => {
            let (data, path, write_protected): (Blob, Maybe<String>, bool) = args.get()?;
            let load = if name == "jfd" { jfd::load } else { hfe::load };
            load(&data.0, path.0, write_protected)?
        }
        _ => return Err(Fault::internal(format!("no floppy from {name}"))),
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_floppy_new(
    name: *const c_char,
    args: *const u8,
    count: usize,
    fault: *mut ArcReply,
) -> *const ArcFloppy {
    unsafe {
        let made = new_floppy(&string(name), Args(slice(args, count)));
        give_shared(made.map(Mutex::new), fault)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_floppy_retain(f: *const ArcFloppy) {
    unsafe { Arc::increment_strong_count(f) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_floppy_release(f: *const ArcFloppy) {
    unsafe { Arc::decrement_strong_count(f) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_floppy_is_modified(f: *const ArcFloppy) -> bool {
    lock(unsafe { &*f }).is_modified()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_floppy_write_count(f: *const ArcFloppy) -> u64 {
    lock(unsafe { &*f }).write_count()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_floppy_write_protected(f: *const ArcFloppy) -> bool {
    lock(unsafe { &*f }).write_protected
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_floppy_set_write_protected(f: *const ArcFloppy, on: bool) {
    lock(unsafe { &*f }).write_protected = on;
}

fn floppy_call(f: &ArcFloppy, name: &str, args: Args) -> Answer {
    let mut f = lock(f);
    match name {
        "geometry" => answer(f.geometry()),
        "sourcePath" => maybe(f.source_path()),
        "sha256" => answer(f.sha256()),
        "base" => answer(Blob(f.base().to_vec())),
        "overlay" => answer(f.overlay().iter().map(|(k, v)| (*k, Blob(v.clone()))).collect::<Vec<_>>()),
        "layout" => {
            let (side, track): (usize, usize) = args.get()?;
            answer(f.layout(side, track).into_iter().map(Header::from).collect::<Vec<_>>())
        }
        "readData" => {
            let (header,): (Header,) = args.get()?;
            answer(Blob(f.read_data(&header.into())))
        }
        "writeData" => {
            let (header, data): (Header, Blob) = args.get()?;
            answer(f.write_data(&header.into(), &data.0))
        }
        "readSector" => {
            let (side, track, id): (usize, usize, usize) = args.get()?;
            maybe(f.read_sector(side, track, id).map(Blob))
        }
        "writeSector" => {
            let (side, track, id, data): (usize, usize, usize, Blob) = args.get()?;
            answer(f.write_sector(side, track, id, &data.0))
        }
        "formatSector" => {
            let (side, track, id, data): (usize, usize, usize, Blob) = args.get()?;
            answer(f.format_sector(side, track, id, &data.0))
        }
        "mergedImage" => answer(Blob(f.merged_image())),
        "discardChanges" => {
            f.discard_changes();
            done()
        }
        "canSaveAsRawImage" => answer(f.can_save_as_raw_image()),
        "saveChanges" => {
            let (path,): (Maybe<String>,) = args.get()?;
            f.save_changes(path.0.as_deref()).map_err(Fault::from)?;
            done()
        }
        "logicalBytes" => {
            let (address, count): (usize, usize) = args.get()?;
            answer(Blob(f.logical_bytes(address, count)))
        }
        _ => unknown(name),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_floppy_call(
    f: *const ArcFloppy,
    name: *const c_char,
    args: *const u8,
    count: usize,
) -> ArcReply {
    unsafe { floppy_call(&*f, &string(name), Args(slice(args, count))) }.into()
}

// MARK: Hard discs

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_hard_disc_open(
    path: *const c_char,
    sector_size: i64,
    fault: *mut ArcReply,
) -> *const HardDiscImage {
    unsafe { give_shared(HardDiscImage::open(&string(path), sector_size).map_err(Fault::from), fault) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_hard_disc_create(
    path: *const c_char,
    cylinders: i64,
    heads: i64,
    sectors_per_track: i64,
    sector_size: i64,
    fault: *mut ArcReply,
) -> *const HardDiscImage {
    let geometry = HardDiscGeometry { cylinders, heads, sectors_per_track, sector_size };
    unsafe { give_shared(HardDiscImage::create(&string(path), geometry).map_err(Fault::from), fault) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_hard_disc_retain(d: *const HardDiscImage) {
    unsafe { Arc::increment_strong_count(d) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_hard_disc_release(d: *const HardDiscImage) {
    unsafe { Arc::decrement_strong_count(d) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_hard_disc_write_count(d: *const HardDiscImage) -> u64 {
    unsafe { &*d }.write_count()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_hard_disc_suppress_writes(d: *const HardDiscImage) -> bool {
    unsafe { &*d }.suppress_writes()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_hard_disc_set_suppress_writes(d: *const HardDiscImage, on: bool) {
    unsafe { &*d }.set_suppress_writes(on);
}

fn hard_disc_call(d: &HardDiscImage, name: &str, args: Args) -> Answer {
    match name {
        "path" => answer(d.path()),
        "geometry" => answer(d.geometry()),
        "read" => {
            let (cylinder, head, sector): (i64, i64, i64) = args.get()?;
            maybe(d.read(cylinder, head, sector).map(Blob))
        }
        "write" => {
            let (cylinder, head, sector, data): (i64, i64, i64, Blob) = args.get()?;
            answer(d.write(cylinder, head, sector, &data.0))
        }
        "synchronize" => {
            d.synchronize();
            done()
        }
        _ => unknown(name),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_hard_disc_call(
    d: *const HardDiscImage,
    name: *const c_char,
    args: *const u8,
    count: usize,
) -> ArcReply {
    unsafe { hard_disc_call(&*d, &string(name), Args(slice(args, count))) }.into()
}

// MARK: Symbols

#[unsafe(no_mangle)]
pub extern "C" fn arc_symbols_new() -> *mut SymbolTable {
    Box::into_raw(Box::default())
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_symbols_built_in() -> *mut SymbolTable {
    Box::into_raw(Box::new(SymbolTable::built_in().clone()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_symbols_load(path: *const c_char, fault: *mut ArcReply) -> *mut SymbolTable {
    unsafe { give(SymbolTable::load(&string(path)).map_err(|e| Fault::from(e)), fault) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_symbols_parse(text: *const c_char) -> *mut SymbolTable {
    Box::into_raw(Box::new(SymbolTable::parse(&unsafe { string(text) })))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_symbols_copy(t: *const SymbolTable) -> *mut SymbolTable {
    Box::into_raw(Box::new(unsafe { &*t }.clone()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_symbols_free(t: *mut SymbolTable) {
    drop(unsafe { Box::from_raw(t) });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_symbols_count(t: *const SymbolTable) -> usize {
    unsafe { &*t }.len()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_symbols_line_count(t: *const SymbolTable) -> usize {
    unsafe { &*t }.line_count()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_symbols_merge(t: *mut SymbolTable, other: *const SymbolTable) {
    unsafe { (*t).merge(&*other) }
}

fn symbols_call(t: &mut SymbolTable, name: &str, args: Args) -> Answer {
    match name {
        "add" => {
            let (name, address): (String, u32) = args.get()?;
            t.add(&name, address);
            done()
        }
        "addLine" => {
            let (address, location): (u32, SourceLocation) = args.get()?;
            t.add_line(address, location);
            done()
        }
        "removeLines" => {
            let (files,): (Vec<String>,) = args.get()?;
            t.remove_lines(files.iter().map(String::as_str));
            done()
        }
        "byName" => answer(t.by_name()),
        "byAddress" => answer(t.by_address().iter().collect::<Vec<_>>()),
        "lines" => answer(t.lines().iter().collect::<Vec<_>>()),
        "sourceFiles" => answer(t.source_files()),
        "location" => {
            let (address,): (u32,) = args.get()?;
            maybe(t.location(address))
        }
        "addresses" => {
            let (file, line): (String, i64) = args.get()?;
            maybe(t.addresses(&file, line))
        }
        "addressOfLine" => {
            let (text,): (String,) = args.get()?;
            maybe(t.address_of_line(&text))
        }
        "address" => {
            let (name,): (String,) = args.get()?;
            maybe(t.address(&name))
        }
        "names" => {
            let (address,): (u32,) = args.get()?;
            answer(t.names(address))
        }
        "nearest" => {
            let (address, range): (u32, u32) = args.get()?;
            maybe(t.nearest(address, range))
        }
        "describe" => {
            let (address,): (u32,) = args.get()?;
            maybe(t.describe(address))
        }
        _ => unknown(name),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_symbols_call(
    t: *mut SymbolTable,
    name: *const c_char,
    args: *const u8,
    count: usize,
) -> ArcReply {
    unsafe { symbols_call(&mut *t, &string(name), Args(slice(args, count))) }.into()
}

// MARK: The assembler and disassembler

/// Assembles a file (its path), or a source and what to call it. Answers
/// the origin, bytes, entry and warnings; the symbols are `symbols`' to have.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_assemble(
    source: *const c_char,
    file: *const c_char,
    symbols: *mut *mut SymbolTable,
) -> ArcReply {
    let file = unsafe { string(file) };
    let assembled = match source.is_null() {
        true => asm::assemble_file(&file),
        false => asm::assemble_source(&unsafe { string(source) }, &file),
    };
    match assembled {
        Ok(a) => {
            unsafe { symbols.write(Box::into_raw(Box::new(a.symbols))) };
            answer((a.origin, Blob(a.bytes), a.entry, a.warnings)).into()
        }
        // (Not a fault: Swift's failure is the list of what's wrong.)
        Err(failure) => {
            let reply = ArcReply::from(answer(failure.diagnostics));
            ArcReply { failed: true, ..reply }
        }
    }
}

/// An instruction, with names for addresses from `symbols` if there are any.
/// (Text, not a property list.)
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_disassemble(instruction: u32, address: u32, symbols: *const SymbolTable) -> ArcReply {
    let text = match unsafe { symbols.as_ref() } {
        Some(symbols) => disassemble_with(instruction, address, symbols),
        None => disassemble(instruction, address),
    };
    ArcReply::raw(text.into_bytes())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_crc16(data: *const u8, count: usize) -> u16 {
    crc16::ccitt(unsafe { slice(data, count) })
}

/// A picture (0xAARRGGBB, by rows) as a PNG file.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_png(
    pixels: *const u32,
    width: usize,
    height: usize,
    scale_x: usize,
    scale_y: usize,
) -> ArcReply {
    let pixels = unsafe { slice(pixels, width * height) };
    ArcReply::raw(png::encode(width, height, pixels, scale_x, scale_y))
}

impl From<LoadError> for Fault {
    fn from(e: LoadError) -> Fault {
        let message = e.to_string();
        let (name, path) = match e {
            LoadError::Unreadable(path) => ("unreadable", path),
            LoadError::Empty(path) => ("empty", path),
        };
        Fault::new("symbols", name, message).with_text("0", path)
    }
}

impl From<asm::Failure> for Fault {
    fn from(e: asm::Failure) -> Fault {
        Fault::new("assembler", "", e)
    }
}

/// For the calls whose errors are only the media crate's.
impl From<arc_media::error::MediaError> for Fault {
    fn from(e: arc_media::error::MediaError) -> Fault {
        Error::from(e).into()
    }
}
