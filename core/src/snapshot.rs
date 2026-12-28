//! Machine snapshots: a complete, versioned capture of emulated state.
//!
//! Layout:
//!   "MACARCHS"  u32 format version
//!   u32 header length, header JSON (`SnapshotHeader`: configuration, ROM
//!       SHA-256, guest time, media references)
//!   u32 body length, u32 body CRC-32, u32 compressed length, zlib body
//!
//! The body is a sequence of tagged sections (CPU, MEMC, IOC, ...), each
//! written by the component that owns the state. Restoring builds a fresh
//! machine, so a bad snapshot never leaves a half-loaded one behind.
//! Disc images are referenced by path and SHA-256, not embedded; their
//! copy-on-write overlays are embedded.

use crate::configuration::MachineConfiguration;
use crate::machine::Machine;
use crate::state::{Reader, StateError, StateResult, Writer};
use arc_media::floppy::{FloppyImage, SharedFloppy};
use arc_media::hard_disc::SharedHardDisc;
use arc_media::rom::RomImage;
use arc_media::zlib;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, PoisonError};

const MAGIC: &[u8; 8] = b"MACARCHS";
pub const FORMAT_VERSION: u32 = 2;
/// Version 1 (before machine models) is read as an A3000 with ARM2.
const OLDEST_READABLE: u32 = 1;
const LONGEST_BODY: usize = 64 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotError {
    NotASnapshot,
    UnsupportedVersion(u32),
    Corrupt(String),
    RomMismatch {
        expected: String,
        actual: String,
    },
    MediaMissing {
        drive: usize,
        path: Option<String>,
        sha256: String,
    },
    /// The machine it's of can't be made.
    Machine(String),
}

impl From<StateError> for SnapshotError {
    fn from(e: StateError) -> Self {
        SnapshotError::Corrupt(e.0)
    }
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let short = |sha: &str| sha.chars().take(16).collect::<String>();
        match self {
            SnapshotError::NotASnapshot => write!(f, "Not a MacArch snapshot file."),
            SnapshotError::UnsupportedVersion(v) => {
                write!(f, "Snapshot format version {v} is not supported by this build (supports {FORMAT_VERSION}).")
            }
            SnapshotError::Corrupt(s) => write!(f, "Snapshot is corrupt: {s}"),
            SnapshotError::RomMismatch { expected, actual } => {
                write!(f, "Snapshot was taken with ROM {}…; the configured ROM is {}…", short(expected), short(actual))
            }
            SnapshotError::MediaMissing { drive, path, sha256 } => {
                let path = path.as_deref().unwrap_or("unknown path");
                let sha = short(sha256);
                write!(f, "Snapshot needs the disc in drive {drive} ({path}, sha256 {sha}…), which could not be found.")
            }
            SnapshotError::Machine(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for SnapshotError {}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SnapshotMedia {
    pub drive: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub sha256: String,
    pub format: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotHeader {
    pub configuration: MachineConfiguration,
    #[serde(rename = "romSHA256")]
    pub rom_sha256: String,
    pub rom_version: String,
    pub guest_ticks: u64,
    pub frame_count: u64,
    pub media: Vec<SnapshotMedia>,
    pub created_by: String,
    /// Hard discs are not captured: their paths and write counts are, so a
    /// restore can tell whether the disc has changed since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hard_discs: Option<Vec<SnapshotHardDisc>>,
    /// Optional extension: old snapshots had no per-drive change latch model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floppy_disc_changed: Option<Vec<bool>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotHardDisc {
    pub unit: usize,
    pub path: String,
    pub write_count: u64,
}

/// Read just the header (for listing/validation without a ROM).
pub fn header(data: &[u8]) -> Result<SnapshotHeader, SnapshotError> {
    read_header(&mut Reader::new(data))
}

fn read_header(r: &mut Reader) -> Result<SnapshotHeader, SnapshotError> {
    if r.remaining() < 12 || r.raw(8)? != MAGIC {
        return Err(SnapshotError::NotASnapshot);
    }
    let version = r.u32()?;
    if !(OLDEST_READABLE..=FORMAT_VERSION).contains(&version) {
        return Err(SnapshotError::UnsupportedVersion(version));
    }
    let length = r.u32()? as usize;
    serde_json::from_slice(&r.raw(length)?).map_err(|e| SnapshotError::Corrupt(format!("header: {e}")))
}

/// Default disc resolver: reopen the recorded path.
pub fn reopen_disc(media: &SnapshotMedia) -> Option<SharedFloppy> {
    FloppyImage::open(media.path.as_ref()?, false).ok().map(FloppyImage::into_shared)
}

impl Machine {
    /// Capture the complete machine state.
    pub fn snapshot(&self, created_by: &str, compression_level: u32) -> Vec<u8> {
        let mut body = Writer::new();
        body.bytes.reserve(self.bus.memc.ram_size() + (256 << 10));
        self.write_sections(&mut body, |w, tag| w.tag(tag));
        body.tag("END");

        let drives = &self.bus.drives;
        let media = |(drive, d): (usize, &crate::floppy_drive::Drive)| {
            d.image().map(|image| SnapshotMedia {
                drive,
                path: image.source_path().map(str::to_string),
                sha256: image.sha256().to_string(),
                format: image.geometry().format_name.clone(),
            })
        };
        let header = SnapshotHeader {
            configuration: self.configuration.clone(),
            rom_sha256: self.rom.sha256.clone(),
            rom_version: self.rom.version_string.clone(),
            guest_ticks: self.ticks(),
            frame_count: self.bus.vidc.frame_count,
            media: drives.iter().enumerate().filter_map(media).collect(),
            created_by: created_by.to_string(),
            hard_discs: self.hard_disc_records(),
            floppy_disc_changed: Some(drives.iter().map(|d| d.disc_changed).collect()),
        };
        // (Through a `Value`, whose keys are in order.)
        let json = serde_json::to_value(&header).and_then(|v| serde_json::to_vec(&v)).unwrap_or_default();

        let mut out = Writer::new();
        out.raw(MAGIC);
        out.u32(FORMAT_VERSION);
        out.data(&json);
        out.u32(body.bytes.len() as u32);
        out.u32(zlib::crc32(&body.bytes));
        out.data(&zlib::compress(&body.bytes, compression_level));
        out.bytes
    }

    fn write_sections(&self, w: &mut Writer, mut begin: impl FnMut(&mut Writer, &'static str)) {
        let b = &self.bus;
        let ioc = &b.board.ioc;
        begin(w, "CPU");
        self.cpu.save(w, ioc.irq_line, ioc.fiq_line);
        begin(w, "MEMC");
        b.memc.save(w, self.ticks());
        begin(w, "IOC");
        ioc.save(w);
        begin(w, "KBD");
        b.keyboard.save(w);
        begin(w, "RTC");
        b.rtc.save(w);
        begin(w, "VIDC");
        b.vidc.save(w);
        begin(w, "FDC");
        b.fdc.save(w, &b.drives);
        begin(w, "SCHD");
        b.board.sched.save(w);
        begin(w, "MACH");
        self.save_machine_state(w);
        if let Some(hdc) = &b.hdc {
            begin(w, "HDC");
            hdc.save(w);
        }
        if let Some(sio) = &b.super_io {
            begin(w, "SIO");
            sio.save(w, &b.drives);
        }
    }

    /// Uncompressed state sections keyed by tag (diagnostics: diffing two machines).
    pub fn state_sections(&self) -> Vec<(&'static str, Vec<u8>)> {
        let mut starts = Vec::new();
        let mut w = Writer::new();
        self.write_sections(&mut w, |w, tag| starts.push((tag, w.bytes.len())));
        let ends = starts[1..].iter().map(|s| s.1).chain([w.bytes.len()]).collect::<Vec<_>>();
        starts.iter().zip(ends).map(|(&(tag, start), end)| (tag, w.bytes[start..end].to_vec())).collect()
    }

    /// Build a new machine from a snapshot. `rom` must match the snapshot's
    /// ROM; `resolve_disc` supplies the image for each referenced disc
    /// (`reopen_disc` reopens its recorded path; the SHA-256 is checked).
    /// Hard discs are reattached, not restored: `hard_discs` supplies the open
    /// images to reuse (by unit); otherwise each recorded path is reopened.
    pub fn restore(
        data: &[u8],
        rom: Arc<RomImage>,
        resolve_disc: impl Fn(&SnapshotMedia) -> Option<SharedFloppy>,
        hard_discs: Option<&[Option<SharedHardDisc>]>,
    ) -> Result<Machine, SnapshotError> {
        let corrupt = |why: &str| Err(SnapshotError::Corrupt(why.into()));
        let mut r = Reader::new(data);
        let header = read_header(&mut r)?;
        if header.rom_sha256 != rom.sha256 {
            return Err(SnapshotError::RomMismatch { expected: header.rom_sha256, actual: rom.sha256.clone() });
        }
        let size = r.u32()? as usize;
        let crc = r.u32()?;
        let compressed = r.data(LONGEST_BODY)?;
        let body = if size <= LONGEST_BODY { zlib::uncompress(&compressed, size) } else { None };
        let Some(body) = body.filter(|b| b.len() == size) else { return corrupt("body does not decompress") };
        if zlib::crc32(&body) != crc {
            return corrupt("body checksum mismatch");
        }

        let configuration = MachineConfiguration {
            cmos_path: None, // CMOS contents come from the snapshot
            ..header.configuration
        };
        let mut m = Machine::new(configuration, rom, hard_discs).map_err(|e| SnapshotError::Machine(e.to_string()))?;
        for media in &header.media {
            let disc = resolve_disc(media)
                .filter(|d| d.lock().unwrap_or_else(PoisonError::into_inner).sha256() == media.sha256)
                .filter(|_| media.drive < m.bus.drives.len());
            let Some(disc) = disc else {
                let SnapshotMedia { drive, path, sha256, .. } = media.clone();
                return Err(SnapshotError::MediaMissing { drive, path, sha256 });
            };
            m.set_floppy(Some(disc), media.drive);
        }
        m.read_sections(&mut Reader::new(&body))?;
        let changes = header.floppy_disc_changed.unwrap_or(vec![false; 4]);
        if changes.len() != m.bus.drives.len() {
            return corrupt("floppy change latch count");
        }
        for (drive, changed) in m.bus.drives.iter_mut().zip(changes) {
            drive.disc_changed = changed;
        }
        m.bus.fdc.update_disc_changed_line(&m.bus.drives, &mut m.bus.board);
        let restored = format!("restored snapshot at {:.3} s guest time", m.seconds());
        m.bus.board.log.append(restored);
        Ok(m)
    }

    fn read_sections(&mut self, r: &mut Reader) -> StateResult<()> {
        let b = &mut self.bus;
        r.tag("CPU")?;
        let lines = self.cpu.load(r)?;
        r.tag("MEMC")?;
        b.board.sched.ticks = b.memc.load(r)?;
        r.tag("IOC")?;
        b.board.ioc.load(r)?;
        (b.board.ioc.irq_line, b.board.ioc.fiq_line) = lines;
        r.tag("KBD")?;
        b.keyboard.load(r)?;
        r.tag("RTC")?;
        b.rtc.load(r)?;
        r.tag("VIDC")?;
        b.vidc.load(r)?;
        r.tag("FDC")?;
        b.fdc.load(r, &mut b.drives)?;
        r.tag("SCHD")?;
        b.board.sched.load(r)?;
        r.tag("MACH")?;
        self.load_machine_state(r)?;
        let b = &mut self.bus;
        if let Some(hdc) = &mut b.hdc {
            r.tag("HDC")?;
            hdc.load(r)?;
        }
        if let Some(sio) = &mut b.super_io {
            r.tag("SIO")?;
            sio.load(r, &mut b.vidc, &mut b.drives)?;
        }
        r.tag("END")?;
        if r.remaining() > 0 {
            return crate::state::corrupt(format!("{} trailing bytes", r.remaining()));
        }
        Ok(())
    }

    fn hard_disc_records(&self) -> Option<Vec<SnapshotHardDisc>> {
        if self.configuration.model.hard_disc_slots() == 0 {
            return None;
        }
        let record = |(i, d): (usize, &Option<SharedHardDisc>)| {
            d.as_ref().map(|d| SnapshotHardDisc {
                unit: i + 1,
                path: d.path().to_string(),
                write_count: d.write_count(),
            })
        };
        Some(self.bus.hard_discs().iter().enumerate().filter_map(record).collect())
    }
}
