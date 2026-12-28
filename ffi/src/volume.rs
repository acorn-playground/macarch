//! ADFS discs' files, on a floppy, an image file or bytes. The store a
//! volume reads is shared with Swift's store object, which may outlive it.

use crate::discs::{ArcFloppy, lock, share};
use crate::wire::{Blob, Fault, Maybe, WireChange, WireHostFile};
use crate::{Answer, ArcReply, Args, answer, done, give, slice, string, unknown};
use arc_media::adfs::{
    self, Change, Edit, Entry, FileStore, FloppyStore, HostFile, MemoryStore, SetInfo, Store, Volume,
};
use arc_media::error::Result;
use arc_media::floppy::SharedFloppy;
use std::ffi::c_char;
use std::ops::Range;
use std::sync::{Arc, Mutex};

enum AnyStore {
    Memory(MemoryStore),
    Floppy(FloppyStore<SharedFloppy>),
    File(FileStore),
}

/// Does the same with whichever store it is.
macro_rules! any {
    ($store:expr, $s:ident => $does:expr) => {
        match $store {
            AnyStore::Memory($s) => $does,
            AnyStore::Floppy($s) => $does,
            AnyStore::File($s) => $does,
        }
    };
}

pub struct ArcStore(Arc<Mutex<AnyStore>>);

/// A volume's reference to its store.
#[derive(Clone)]
pub struct Shared(Arc<Mutex<AnyStore>>);

impl Store for Shared {
    fn size(&self) -> i64 {
        any!(&*lock(&self.0), s => s.size())
    }
    fn sector_size(&self) -> i64 {
        any!(&*lock(&self.0), s => s.sector_size())
    }
    fn read(&self, address: i64, count: i64) -> Result<Vec<u8>> {
        any!(&*lock(&self.0), s => s.read(address, count))
    }
    fn write(&mut self, address: i64, bytes: &[u8]) -> Result<()> {
        any!(&mut *lock(&self.0), s => s.write(address, bytes))
    }
    fn unusable_areas(&self) -> Vec<Range<i64>> {
        any!(&*lock(&self.0), s => s.unusable_areas())
    }
}

fn store(s: AnyStore) -> *mut ArcStore {
    Box::into_raw(Box::new(ArcStore(Arc::new(Mutex::new(s)))))
}

type Areas = Vec<(i64, i64)>;

fn areas(list: Vec<Range<i64>>) -> Areas {
    list.into_iter().map(|r| (r.start, r.end)).collect()
}

/// `args`: the bytes, the sector size, and the areas that can't be read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_store_memory(args: *const u8, count: usize, fault: *mut ArcReply) -> *mut ArcStore {
    match Args(unsafe { slice(args, count) }).get::<(Blob, i64, Areas)>() {
        Ok((bytes, sector_size, bad)) => {
            let bad = bad.into_iter().map(|(start, end)| start..end).collect();
            store(AnyStore::Memory(MemoryStore::with_unreadable(bytes.0, sector_size, bad)))
        }
        Err(e) => {
            unsafe { fault.write(ArcReply::failure(e)) };
            std::ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_store_floppy(f: *const ArcFloppy) -> *mut ArcStore {
    store(AnyStore::Floppy(FloppyStore::new(unsafe { share(f) })))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_store_file(
    path: *const c_char,
    sector_size: i64,
    writable: bool,
    fault: *mut ArcReply,
) -> *mut ArcStore {
    let file = FileStore::open(&unsafe { string(path) }, sector_size, writable);
    unsafe { give(file.map(|f| ArcStore(Arc::new(Mutex::new(AnyStore::File(f))))).map_err(Fault::from), fault) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_store_free(s: *mut ArcStore) {
    drop(unsafe { Box::from_raw(s) });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_store_size(s: *const ArcStore) -> i64 {
    any!(&*lock(&unsafe { &*s }.0), s => s.size())
}

fn store_call(s: &ArcStore, name: &str, args: Args) -> Answer {
    match name {
        "bytes" => match &*lock(&s.0) {
            AnyStore::Memory(m) => answer(Blob(m.bytes().to_vec())),
            _ => unknown(name),
        },
        "unusableAreas" => answer(areas(Shared(s.0.clone()).unusable_areas())),
        "unreadableAreas" => match &*lock(&s.0) {
            AnyStore::Floppy(f) => answer(areas(f.unreadable_areas())),
            _ => unknown(name),
        },
        "read" => {
            let (address, count): (i64, i64) = args.get()?;
            answer(Blob(any!(&*lock(&s.0), s => s.read(address, count))?))
        }
        "write" => {
            let (address, bytes): (i64, Blob) = args.get()?;
            any!(&mut *lock(&s.0), s => s.write(address, &bytes.0)).map_err(Fault::from)?;
            done()
        }
        "synchronize" => {
            if let AnyStore::File(f) = &*lock(&s.0) {
                f.synchronize();
            }
            done()
        }
        "revert" => {
            let (change,): (WireChange,) = args.get()?;
            answer(WireChange::from(Change::from(change).revert(Shared(s.0.clone()))?))
        }
        _ => unknown(name),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_store_call(
    s: *const ArcStore,
    name: *const c_char,
    args: *const u8,
    count: usize,
) -> ArcReply {
    unsafe { store_call(&*s, &string(name), Args(slice(args, count))) }.into()
}

/// A volume being read, or changed (its changes are kept until they're all
/// there to write, by `arc_volume_commit`).
pub enum ArcVolume {
    Reading(Volume<Shared>),
    Changing(Edit<Shared>),
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_volume_open(s: *const ArcStore, fault: *mut ArcReply) -> *mut ArcVolume {
    let store = Shared(unsafe { &*s }.0.clone());
    unsafe { give(Volume::open(store).map(ArcVolume::Reading).map_err(Fault::from), fault) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_volume_edit(s: *const ArcStore, fault: *mut ArcReply) -> *mut ArcVolume {
    let store = Shared(unsafe { &*s }.0.clone());
    unsafe { give(Edit::begin(store).map(ArcVolume::Changing).map_err(Fault::from), fault) }
}

/// Writes an edit's changes (and frees the volume); answers what they were.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_volume_commit(v: *mut ArcVolume) -> ArcReply {
    match *unsafe { Box::from_raw(v) } {
        ArcVolume::Changing(edit) => match edit.commit() {
            Ok(change) => answer(WireChange::from(change)).into(),
            Err(e) => ArcReply::failure(e.into()),
        },
        ArcVolume::Reading(_) => ArcReply::failure(Fault::internal("not an edit".into())),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_volume_free(v: *mut ArcVolume) {
    drop(unsafe { Box::from_raw(v) });
}

type Path = Vec<String>;

fn volume_call<S: Store>(v: &mut Volume<S>, name: &str, args: Args) -> Answer {
    match name {
        "formatName" => answer(v.format_name()),
        "isNewMap" => answer(v.is_new_map()),
        "hasOldDirectories" => answer(v.has_old_directories()),
        "size" => answer(v.size()),
        "freeBytes" => answer(v.free_bytes()),
        "freeAreas" => answer(areas(v.free_areas())),
        "extents" => {
            let (address, length): (u32, i64) = args.get()?;
            answer(v.extents(address, length)?.iter().map(|e| (e.start, e.count)).collect::<Vec<_>>())
        }
        "discName" => answer(v.disc_name()),
        "setDiscName" => {
            let (name,): (String,) = args.get()?;
            v.set_disc_name(&name).map_err(Fault::from)?;
            done()
        }
        "bootOption" => answer(v.boot_option()),
        "setBootOption" => {
            let (n,): (i64,) = args.get()?;
            v.set_boot_option((n & 3) as u8);
            done()
        }
        "changeDiscID" => {
            v.change_disc_id();
            done()
        }
        "entries" => {
            let (path,): (Path,) = args.get()?;
            answer(v.entries(&path)?)
        }
        "entry" => {
            let (name, path): (String, Path) = args.get()?;
            answer(v.entry(&name, &path)?)
        }
        "title" => {
            let (path,): (Path,) = args.get()?;
            answer(v.title(&path)?)
        }
        "contents" => {
            let (name, path): (String, Path) = args.get()?;
            answer(Blob(v.contents(&name, &path)?))
        }
        "save" => {
            let (data, name, path, load, exec, attributes): (Blob, String, Path, u32, u32, u8) = args.get()?;
            v.save(&data.0, &name, &path, load, exec, attributes).map_err(Fault::from)?;
            done()
        }
        "makeDirectory" => {
            let (name, path, date): (String, Path, f64) = args.get()?;
            v.make_directory(&name, &path, date).map_err(Fault::from)?;
            done()
        }
        "delete" => {
            let (name, path, recursive): (String, Path, bool) = args.get()?;
            v.delete(&name, &path, recursive).map_err(Fault::from)?;
            done()
        }
        "rename" => {
            let (name, path, new): (String, Path, String) = args.get()?;
            v.rename(&name, &path, &new).map_err(Fault::from)?;
            done()
        }
        "setInfo" => {
            let (name, path, load, exec, attributes): (String, Path, Maybe<u32>, Maybe<u32>, Maybe<u8>) = args.get()?;
            let info = SetInfo { load: load.0, exec: exec.0, attributes: attributes.0 };
            v.set_info(&name, &path, info).map_err(Fault::from)?;
            done()
        }
        "flush" => {
            v.flush().map_err(Fault::from)?;
            done()
        }
        "check" => answer(v.check()?),
        "storableName" => {
            let (name,): (String,) = args.get()?;
            answer(v.storable_name(&name))
        }
        "add" => {
            let (file, path): (WireHostFile, Path) = args.get()?;
            HostFile::from(file).add(v, &path).map_err(Fault::from)?;
            done()
        }
        "export" => {
            let (entry, path, to): (Entry, Path, String) = args.get()?;
            answer(adfs::export(&entry, v, &path, &to)?)
        }
        _ => unknown(name),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_volume_call(
    v: *mut ArcVolume,
    name: *const c_char,
    args: *const u8,
    count: usize,
) -> ArcReply {
    let (name, args) = unsafe { (string(name), Args(slice(args, count))) };
    match unsafe { &mut *v } {
        ArcVolume::Reading(v) => volume_call(v, &name, args),
        ArcVolume::Changing(edit) => volume_call(edit.volume(), &name, args),
    }
    .into()
}
