//! Hard disc images: raw sectors in a file, or in memory.

use crate::error::{HardDiscError, Result};
use crate::host;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

/// Physical shape of a hard drive: ST506 drives under ADFS have 256-byte
/// sectors, IDE drives 512.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HardDiscGeometry {
    pub cylinders: i64,
    pub heads: i64,
    pub sectors_per_track: i64,
    pub sector_size: i64,
}

impl HardDiscGeometry {
    pub const fn new(cylinders: i64, heads: i64, sectors_per_track: i64, sector_size: i64) -> Self {
        HardDiscGeometry { cylinders, heads, sectors_per_track, sector_size }
    }

    /// An ST506 drive as ADFS formats them: 32 sectors of 256 bytes a track.
    pub const fn st506(cylinders: i64, heads: i64) -> Self {
        Self::new(cylinders, heads, 32, 256)
    }

    pub const fn sector_count(&self) -> i64 {
        self.cylinders * self.heads * self.sectors_per_track
    }

    pub const fn byte_count(&self) -> i64 {
        self.sector_count() * self.sector_size
    }

    pub fn megabytes(&self) -> f64 {
        self.byte_count() as f64 / 1_048_576.0
    }

    /// Drives of the period that ADFS formats with 32 sectors per track.
    /// The HD63463 addresses at most 1024 cylinders and 8 heads.
    pub const PRESETS: [(&str, HardDiscGeometry); 3] = [
        ("20 MB (Seagate ST225: 615 cylinders, 4 heads)", Self::st506(615, 4)),
        ("40 MB (Seagate ST251: 820 cylinders, 6 heads)", Self::st506(820, 6)),
        ("64 MB (1024 cylinders, 8 heads: the controller's limit)", Self::st506(1024, 8)),
    ];

    /// IDE drives (512-byte sectors); RISC OS 3.1's ADFS addresses up to 512 MB.
    pub const IDE_PRESETS: [(&str, HardDiscGeometry); 4] = [
        ("40 MB (Conner CP3044: 977 cylinders, 5 heads, 17 sectors)", Self::new(977, 5, 17, 512)),
        ("120 MB (1024 cylinders, 8 heads, 30 sectors)", Self::new(1024, 8, 30, 512)),
        ("250 MB (1010 cylinders, 16 heads, 32 sectors)", Self::new(1010, 16, 32, 512)),
        ("500 MB (1015 cylinders, 16 heads, 63 sectors)", Self::new(1015, 16, 63, 512)),
    ];

    /// Geometry for an existing raw image: from the ADFS disc record in its
    /// boot block when the disc is formatted, else a preset of that size,
    /// else 8 heads and as many cylinders as fit.
    pub fn infer(file_size: i64, boot_block: Option<&[u8]>, sector_size: i64) -> Option<HardDiscGeometry> {
        // Disc record at boot block +&1C0: log2 sector size, sectors
        // per track, heads, density, ... disc size (bytes) at +16.
        if let Some(r) = boot_block.filter(|b| b.len() >= 0x200).map(|b| &b[0x1C0..]) {
            let (spt, heads) = (r[1] as i64, r[2] as i64);
            if 1i64.checked_shl(r[0] as u32) == Some(sector_size) && spt >= 1 && (1..=16).contains(&heads) {
                let cylinders = file_size / (spt * heads * sector_size);
                if (1..=65535).contains(&cylinders) {
                    return Some(Self::new(cylinders, heads, spt, sector_size));
                }
            }
        }
        let presets: &[(&str, HardDiscGeometry)] = if sector_size == 256 { &Self::PRESETS } else { &Self::IDE_PRESETS };
        if let Some((_, g)) = presets.iter().find(|(_, g)| g.byte_count() == file_size) {
            return Some(*g);
        }
        let (heads, spt) = if sector_size == 256 { (8, 32) } else { (16, 63) };
        let track = heads * spt * sector_size;
        (file_size % track == 0 && file_size > 0).then(|| Self::new(file_size / track, heads, spt, sector_size))
    }
}

/// Where a drive's data is.
#[derive(Debug)]
enum Store {
    File(File),
    /// The drive's own bytes, for a host without files.
    Memory(Mutex<Vec<u8>>),
}

impl Store {
    fn read_at(&self, bytes: &mut [u8], offset: u64) {
        match self {
            Store::File(file) => {
                let _ = host::read_at(file, bytes, offset);
            }
            Store::Memory(data) => {
                let data = data.lock().unwrap_or_else(PoisonError::into_inner);
                bytes.copy_from_slice(&data[offset as usize..][..bytes.len()]);
            }
        }
    }

    fn write_at(&self, bytes: &[u8], offset: u64) -> io::Result<()> {
        match self {
            Store::File(file) => host::write_at(file, bytes, offset),
            Store::Memory(data) => {
                let mut data = data.lock().unwrap_or_else(PoisonError::into_inner);
                data[offset as usize..][..bytes.len()].copy_from_slice(bytes);
                Ok(())
            }
        }
    }
}

/// A raw hard disc image in cylinder, head, sector order. Writes go straight
/// to the host's file, or into the drive's own bytes on a host without files.
/// Save states and rewind record the image's path and `write_count`, not its
/// contents.
#[derive(Debug)]
pub struct HardDiscImage {
    path: String,
    geometry: HardDiscGeometry,
    write_count: AtomicU64,
    suppress_writes: AtomicBool,
    store: Store,
}

/// A hard disc as a drive and whatever else has it open share it.
pub type SharedHardDisc = Arc<HardDiscImage>;

impl HardDiscImage {
    fn new(path: &str, geometry: HardDiscGeometry, store: Store) -> Self {
        HardDiscImage {
            path: path.to_string(),
            geometry,
            write_count: AtomicU64::new(0),
            suppress_writes: AtomicBool::new(false),
            store,
        }
    }

    /// A writable drive for a host without a filesystem, such as a browser.
    pub fn from_bytes(bytes: Vec<u8>, sector_size: i64) -> Result<HardDiscImage> {
        let size = bytes.len() as i64;
        let geometry = match sector_size {
            256 | 512 => HardDiscGeometry::infer(size, bytes.get(0xC00..0xE00), sector_size),
            _ => None,
        };
        let geometry = geometry
            .filter(|g| g.byte_count() == size)
            .ok_or_else(|| HardDiscError::UnknownGeometry { path: "memory image".into(), size })?;
        Ok(Self::new("HardDisc4", geometry, Store::Memory(Mutex::new(bytes))))
    }

    pub fn open(path: &str, sector_size: i64) -> Result<HardDiscImage> {
        let cannot = || HardDiscError::CannotOpen(path.to_string());
        let file = OpenOptions::new().read(true).write(true).open(path).map_err(|_| cannot())?;
        let size = file.metadata().map_err(|_| cannot())?.len() as i64;
        let mut boot = [0; 0x200];
        let got = host::read_at(&file, &mut boot, 0xC00).unwrap_or(0);
        let geometry = HardDiscGeometry::infer(size, (got == 0x200).then_some(&boot[..]), sector_size)
            .ok_or_else(|| HardDiscError::UnknownGeometry { path: path.to_string(), size })?;
        Ok(Self::new(path, geometry, Store::File(file)))
    }

    /// A new, unformatted (zero-filled) image.
    pub fn create(path: &str, geometry: HardDiscGeometry) -> Result<HardDiscImage> {
        let cannot = || HardDiscError::Create(path.to_string());
        let size = u64::try_from(geometry.byte_count()).map_err(|_| cannot())?;
        let file =
            OpenOptions::new().read(true).write(true).create(true).truncate(true).open(path).map_err(|_| cannot())?;
        file.set_len(size).map_err(|_| cannot())?;
        Ok(Self::new(path, geometry, Store::File(file)))
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn geometry(&self) -> HardDiscGeometry {
        self.geometry
    }

    /// Sector writes since the image was opened.
    pub fn write_count(&self) -> u64 {
        self.write_count.load(Relaxed)
    }

    /// While the debugger searches the rewind history, replayed writes are
    /// dropped: the file already holds the latest data.
    pub fn suppress_writes(&self) -> bool {
        self.suppress_writes.load(Relaxed)
    }

    pub fn set_suppress_writes(&self, on: bool) {
        self.suppress_writes.store(on, Relaxed);
    }

    /// Where a sector is in the file, or None when it's not on the drive.
    pub fn offset(&self, cylinder: i64, head: i64, sector: i64) -> Option<i64> {
        let g = self.geometry;
        let there = (0..g.cylinders).contains(&cylinder)
            && (0..g.heads).contains(&head)
            && (0..g.sectors_per_track).contains(&sector);
        there.then(|| ((cylinder * g.heads + head) * g.sectors_per_track + sector) * g.sector_size)
    }

    /// One sector, or None when (c, h, s) is not on the drive.
    pub fn read(&self, cylinder: i64, head: i64, sector: i64) -> Option<Vec<u8>> {
        let o = self.offset(cylinder, head, sector)?;
        let mut b = vec![0; self.geometry.sector_size as usize];
        self.store.read_at(&mut b, o as u64);
        Some(b)
    }

    /// Writes a sector: false when it's not on the drive or the file won't
    /// take it.
    pub fn write(&self, cylinder: i64, head: i64, sector: i64, data: &[u8]) -> bool {
        let Some(o) = self.offset(cylinder, head, sector) else { return false };
        if self.suppress_writes() {
            return true;
        }
        self.write_count.fetch_add(1, Relaxed);
        let size = self.geometry.sector_size as usize;
        self.store.write_at(&data[..data.len().min(size)], o as u64).is_ok() && data.len() >= size
    }

    /// Writes what a new image starts with: `bytes` from its beginning, but
    /// for the parts that are zero, as it is already.
    pub(crate) fn fill(&self, bytes: &[u8]) -> Result<()> {
        for (i, chunk) in bytes.chunks(0x10000).enumerate() {
            if chunk.iter().any(|&b| b != 0) {
                self.store.write_at(chunk, i as u64 * 0x10000)?;
            }
        }
        self.synchronize();
        Ok(())
    }

    /// Pushes written data to the disc (on eject and quit).
    pub fn synchronize(&self) {
        if let Store::File(file) = &self.store {
            let _ = file.sync_data();
        }
    }
}
