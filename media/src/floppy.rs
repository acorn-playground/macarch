//! Floppy disc images, and what kind a file is.

use crate::error::{MediaError, Result};
use crate::state::{StateError, StateReader, StateWriter};
use crate::{gzip, hfe, host, jfd, sha256};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// Physical sector layout of a disc as seen by the floppy controller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscGeometry {
    pub sides: usize,
    pub tracks: usize,
    pub sectors_per_track: usize,
    pub sector_size: usize,
    #[serde(rename = "firstSectorID")]
    pub first_sector_id: usize,
    pub format_name: String,
}

impl DiscGeometry {
    fn adfs(sides: usize, tracks: usize, sectors_per_track: usize, sector_size: usize, name: &str) -> Self {
        DiscGeometry {
            sides,
            tracks,
            sectors_per_track,
            sector_size,
            first_sector_id: 0,
            format_name: name.to_string(),
        }
    }

    /// The nominal shape of a track-level image: an 800K disc's.
    pub(crate) fn track_level(tracks: usize, name: String) -> Self {
        Self::adfs(2, tracks, 5, 1024, &name)
    }

    pub fn size_code(&self) -> u8 {
        match self.sector_size {
            128 => 0,
            256 => 1,
            512 => 2,
            _ => 3,
        }
    }

    pub fn total_bytes(&self) -> usize {
        self.sides * self.tracks * self.sectors_per_track * self.sector_size
    }
}

/// One sector as it appears on a physical track: the ID field the
/// controller reads, where it sits in the revolution, and any recorded
/// CRC faults (copy-protected images rely on these).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SectorHeader {
    pub cylinder: u8,
    pub head: u8,
    pub id: u8,
    pub size_code: u8,
    /// Start of the ID field as a fraction of a revolution after the index pulse.
    pub position: f64,
    pub double_density: bool,
    pub id_crc_error: bool,
    pub data_crc_error: bool,
    /// Where the sector's data is in the image's bytes. (Negative for one
    /// added since, which is only in the overlay.)
    pub data_offset: i64,
}

impl SectorHeader {
    pub fn new(cylinder: u8, head: u8, id: u8, size_code: u8, position: f64, data_offset: i64) -> Self {
        SectorHeader {
            cylinder,
            head,
            id,
            size_code,
            position,
            double_density: true,
            id_crc_error: false,
            data_crc_error: false,
            data_offset,
        }
    }

    pub fn size(&self) -> usize {
        128 << (self.size_code & 3)
    }

    pub fn save(&self, w: &mut StateWriter) {
        w.u8(self.cylinder);
        w.u8(self.head);
        w.u8(self.id);
        w.u8(self.size_code);
        w.double(self.position);
        w.bool(self.double_density);
        w.bool(self.id_crc_error);
        w.bool(self.data_crc_error);
        w.i64(self.data_offset);
    }

    pub fn load(r: &mut StateReader) -> std::result::Result<SectorHeader, StateError> {
        Ok(SectorHeader {
            cylinder: r.u8()?,
            head: r.u8()?,
            id: r.u8()?,
            size_code: r.u8()?,
            position: r.double()?,
            double_density: r.bool()?,
            id_crc_error: r.bool()?,
            data_crc_error: r.bool()?,
            data_offset: r.i64()?,
        })
    }
}

/// Each track's sectors, by `track * 2 + side`.
pub(crate) type Layouts = Vec<Vec<SectorHeader>>;

/// A floppy disc image with a copy-on-write overlay. The base image bytes
/// are never modified (clones share them); writes land in the overlay, by
/// the sector's byte offset in them.
///
/// Raw sector images (ADF, ADL, ...) derive each track's layout from their
/// geometry. Track-level images (JFD) carry an explicit per-track sector
/// list, so missing sectors, unformatted tracks and CRC errors survive.
#[derive(Debug, Clone)]
pub struct FloppyImage {
    geometry: DiscGeometry,
    source_path: Option<String>,
    sha256: String,
    base: Arc<Vec<u8>>,
    /// Explicit layouts; None for raw images.
    track_layouts: Option<Arc<Layouts>>,
    overlay: BTreeMap<i64, Vec<u8>>,
    /// Sectors added by writes to IDs a track-level image lacks, by track index.
    added_sectors: BTreeMap<i64, Vec<SectorHeader>>,
    pub write_protected: bool,
    write_count: u64,
}

/// A floppy as the drive it's in and an app share it: the `Arc`'s address
/// is the disc's identity.
pub type SharedFloppy = Arc<Mutex<FloppyImage>>;

impl FloppyImage {
    /// A raw sector image.
    pub fn new(data: Vec<u8>, geometry: DiscGeometry, source_path: Option<String>, write_protected: bool) -> Self {
        let sha256 = sha256::hex(&data);
        Self::with_layouts(data, None, geometry, sha256, source_path, write_protected)
    }

    /// Track-level image: `store` holds sector data at each header's `data_offset`.
    pub(crate) fn with_layouts(
        store: Vec<u8>,
        layouts: Option<Layouts>,
        geometry: DiscGeometry,
        sha256: String,
        source_path: Option<String>,
        write_protected: bool,
    ) -> Self {
        FloppyImage {
            geometry,
            source_path,
            sha256,
            base: Arc::new(store),
            track_layouts: layouts.map(Arc::new),
            overlay: BTreeMap::new(),
            added_sectors: BTreeMap::new(),
            write_protected,
            write_count: 0,
        }
    }

    /// Opens an image file, detecting its format from size and content.
    pub fn open(path: &str, write_protected: bool) -> Result<FloppyImage> {
        let bytes = host::contents(path).ok_or_else(|| MediaError::Unreadable(path.to_string()))?;
        // Absolute, so save states can reopen it from any working directory.
        Self::from_bytes(bytes, Some(host::standardized(path)), write_protected)
    }

    /// As `open`, for bytes already in hand.
    pub fn from_bytes(bytes: Vec<u8>, source_path: Option<String>, write_protected: bool) -> Result<FloppyImage> {
        let found = detect(&bytes);
        match (found.format.as_str(), found.geometry) {
            ("JFD", _) => jfd::load(&bytes, source_path, write_protected),
            ("HFE", _) => hfe::load(&bytes, source_path, write_protected),
            (_, Some(g)) => Ok(FloppyImage::new(bytes, g, source_path, write_protected)),
            (f, None) => Err(MediaError::UnsupportedFormat(format!("{f}: {}", found.notes)).into()),
        }
    }

    pub fn into_shared(self) -> SharedFloppy {
        Arc::new(Mutex::new(self))
    }

    pub fn geometry(&self) -> &DiscGeometry {
        &self.geometry
    }

    pub fn source_path(&self) -> Option<&str> {
        self.source_path.as_deref()
    }

    /// SHA-256 of the image file as loaded (or last saved).
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    /// The bytes as loaded (or last saved), without the changes since.
    pub fn base(&self) -> &[u8] {
        &self.base
    }

    /// The sectors written since, by their offset in the base.
    pub fn overlay(&self) -> &BTreeMap<i64, Vec<u8>> {
        &self.overlay
    }

    pub fn is_modified(&self) -> bool {
        !self.overlay.is_empty() || !self.added_sectors.is_empty()
    }

    /// Sector writes so far, to notice the disc changing.
    pub fn write_count(&self) -> u64 {
        self.write_count
    }

    /// Byte offset of a sector in a side-interleaved raw image, or None.
    pub fn offset(&self, side: usize, track: usize, sector_id: usize) -> Option<usize> {
        let g = &self.geometry;
        let s = sector_id.checked_sub(g.first_sector_id)?;
        let there = side < g.sides && track < g.tracks && s < g.sectors_per_track;
        there.then(|| ((track * g.sides + side) * g.sectors_per_track + s) * g.sector_size)
    }

    /// Sectors on a physical track in rotational order (empty if unformatted).
    pub fn layout(&self, side: usize, track: usize) -> Vec<SectorHeader> {
        if let Some(t) = &self.track_layouts {
            if side > 1 {
                return vec![];
            }
            let i = track * 2 + side;
            let mut list = t.get(i).cloned().unwrap_or_default();
            if i < t.len()
                && let Some(extra) = self.added_sectors.get(&(i as i64))
            {
                list.extend_from_slice(extra);
                list.sort_by(|a, b| a.position.total_cmp(&b.position));
            }
            return list;
        }
        // A short image stops before its last track(s): they were
        // unformatted on the disc (some protection checks they still are),
        // so they stay unformatted until written.
        let mut list = self.raw_layout(side, track);
        list.retain(|h| {
            h.data_offset as usize + h.size() <= self.base.len() || self.overlay.contains_key(&h.data_offset)
        });
        list
    }

    /// A raw image's track as its geometry lays it out, present or not.
    fn raw_layout(&self, side: usize, track: usize) -> Vec<SectorHeader> {
        let g = &self.geometry;
        if side >= g.sides || track >= g.tracks {
            return vec![];
        }
        (0..g.sectors_per_track)
            .map(|s| {
                SectorHeader::new(
                    track as u8,
                    side as u8,
                    (s + g.first_sector_id) as u8,
                    g.size_code(),
                    s as f64 / g.sectors_per_track as f64,
                    (((track * g.sides + side) * g.sectors_per_track + s) * g.sector_size) as i64,
                )
            })
            .collect()
    }

    pub fn header(&self, side: usize, track: usize, sector_id: usize) -> Option<SectorHeader> {
        self.layout(side, track).into_iter().find(|h| h.id as usize == sector_id)
    }

    pub fn read_data(&self, h: &SectorHeader) -> Vec<u8> {
        if let Some(d) = self.overlay.get(&h.data_offset) {
            return d.clone();
        }
        let mut out = vec![0; h.size()];
        // Short image (a sector only partly present): zeroes after it.
        if let Some(there) = usize::try_from(h.data_offset).ok().and_then(|o| self.base.get(o..)) {
            let n = there.len().min(out.len());
            out[..n].copy_from_slice(&there[..n]);
        }
        out
    }

    /// Writes a sector's data; false if the disc is write protected.
    pub fn write_data(&mut self, h: &SectorHeader, data: &[u8]) -> bool {
        if self.write_protected {
            return false;
        }
        let mut d = data[..data.len().min(h.size())].to_vec();
        d.resize(h.size(), 0);
        self.overlay.insert(h.data_offset, d);
        self.write_count += 1;
        true
    }

    pub fn read_sector(&self, side: usize, track: usize, sector_id: usize) -> Option<Vec<u8>> {
        self.header(side, track, sector_id).map(|h| self.read_data(&h))
    }

    pub fn write_sector(&mut self, side: usize, track: usize, sector_id: usize, data: &[u8]) -> bool {
        self.header(side, track, sector_id).is_some_and(|h| self.write_data(&h, data))
    }

    /// Writes a sector as a format command lays it down: on a raw image,
    /// this also formats a track the image is short of.
    pub fn format_sector(&mut self, side: usize, track: usize, sector_id: usize, data: &[u8]) -> bool {
        if self.track_layouts.is_some() {
            return self.write_sector(side, track, sector_id, data);
        }
        let h = self.raw_layout(side, track).into_iter().find(|h| h.id as usize == sector_id);
        h.is_some_and(|h| self.write_data(&h, data))
    }

    /// Full image contents with the changes applied, in raw (ADF-style)
    /// sector order. Track-level images are flattened: sectors outside the
    /// nominal geometry are dropped and missing ones read as zero.
    pub fn merged_image(&self) -> Vec<u8> {
        let g = &self.geometry;
        if self.track_layouts.is_none() {
            let mut out = self.base.to_vec();
            if out.len() < g.total_bytes() {
                out.resize(g.total_bytes(), 0);
            }
            for (&o, d) in &self.overlay {
                if let Some(to) = usize::try_from(o).ok().and_then(|o| out.get_mut(o..)) {
                    let n = to.len().min(d.len());
                    to[..n].copy_from_slice(&d[..n]);
                }
            }
            return out;
        }
        let mut out = vec![0; g.total_bytes()];
        for track in 0..g.tracks {
            for side in 0..g.sides {
                for s in 0..g.sectors_per_track {
                    let id = s + g.first_sector_id;
                    if let (Some(o), Some(d)) = (self.offset(side, track, id), self.read_sector(side, track, id)) {
                        let n = d.len().min(g.sector_size);
                        out[o..o + n].copy_from_slice(&d[..n]);
                    }
                }
            }
        }
        out
    }

    /// Adds a standard-position 1 KB sector to a formatted track of a
    /// track-level image (see the WD1772's writing); returns its header.
    pub fn add_sector(&mut self, side: usize, track: usize, id: u8) -> Option<SectorHeader> {
        if self.track_layouts.is_none() || self.write_protected || self.layout(side, track).is_empty() {
            return None;
        }
        let i = (track * 2 + side) as i64;
        let h = SectorHeader::new(track as u8, side as u8, id, 3, (id % 5) as f64 / 5.0, -i * 256 - id as i64 - 1);
        self.added_sectors.entry(i).or_default().push(h);
        Some(h)
    }

    pub fn discard_changes(&mut self) {
        self.overlay.clear();
        self.added_sectors.clear();
    }

    /// Whether the changes can be written back as a raw sector image. Track-
    /// level images (JFD, HFE) cannot: flattening would lose their protection.
    pub fn can_save_as_raw_image(&self) -> bool {
        self.track_layouts.is_none()
    }

    /// Writes the image with its changes to `path`, or where it came from
    /// (whole or not at all), then makes that file the image's source: the
    /// changes become its base and the overlay is cleared. Never called
    /// implicitly; the app asks first.
    pub fn save_changes(&mut self, path: Option<&str>) -> Result<()> {
        if !self.can_save_as_raw_image() {
            return Err(MediaError::UnsupportedFormat(
                "Track-level images (JFD, HFE) are kept read-only; use a save state to keep their changes".to_string(),
            )
            .into());
        }
        let Some(target) = path.map(str::to_string).or_else(|| self.source_path.clone()) else {
            return Err(MediaError::Unreadable("no file to save to".to_string()).into());
        };
        let merged = self.merged_image();
        host::write(&merged, &target)?;
        self.sha256 = sha256::hex(&merged);
        self.base = Arc::new(merged);
        self.overlay.clear();
        self.source_path = Some(host::standardized(&target));
        Ok(())
    }

    /// Logical byte read (ADFS disc address order) for inspection tools.
    pub fn logical_bytes(&self, address: usize, count: usize) -> Vec<u8> {
        let merged;
        let bytes = if self.is_modified() || self.track_layouts.is_some() {
            merged = self.merged_image();
            &merged
        } else {
            &*self.base
        };
        let end = bytes.len().min(address.saturating_add(count));
        bytes.get(address..end).unwrap_or(&[]).to_vec()
    }

    // MARK: Save states

    /// The copy-on-write state (the base image itself is referenced by hash).
    pub fn save_state(&self, w: &mut StateWriter) {
        w.bool(self.write_protected);
        w.u32(self.overlay.len() as u32);
        for (&k, d) in &self.overlay {
            w.i64(k);
            w.data(d);
        }
        w.u32(self.added_sectors.len() as u32);
        for (&t, list) in &self.added_sectors {
            w.i64(t);
            w.u32(list.len() as u32);
            for h in list {
                h.save(w);
            }
        }
    }

    pub fn load_state(&mut self, r: &mut StateReader) -> std::result::Result<(), StateError> {
        self.write_protected = r.bool()?;
        self.overlay.clear();
        for _ in 0..r.u32()? {
            let k = r.i64()?;
            self.overlay.insert(k, r.data(16384)?);
        }
        self.added_sectors.clear();
        for _ in 0..r.u32()? {
            let t = r.i64()?;
            let mut list = vec![];
            for _ in 0..r.u32()? {
                list.push(SectorHeader::load(r)?);
            }
            self.added_sectors.insert(t, list);
        }
        Ok(())
    }
}

/// What kind of image a file is, by size and content (never by extension).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Detected {
    pub format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry: Option<DiscGeometry>,
    pub notes: String,
}

pub fn detect(d: &[u8]) -> Detected {
    let found = |format: &str, geometry: Option<DiscGeometry>, notes: &str| Detected {
        format: format.to_string(),
        geometry,
        notes: notes.to_string(),
    };
    if d.starts_with(&gzip::MAGIC) {
        if gzip::inflate(d, gzip::LIMIT).is_some_and(|inner| inner.starts_with(jfd::MAGIC)) {
            return found("JFD", None, "gzip-compressed JASPP JFD (protected/track-level format)");
        }
        return found("gzip", None, "gzip-compressed");
    }
    if d.starts_with(jfd::MAGIC) {
        return found("JFD", None, "JASPP JFD track-level format");
    }
    if d.starts_with(hfe::MAGIC) || d.starts_with(hfe::MAGIC_V3) {
        return found("HFE", None, "HxC Floppy Emulator track-level format");
    }
    let hugo = d.len() > 0x405 && d[0x401..].starts_with(b"Hugo");
    let nick = d.len() > 0x805 && d[0x801..].starts_with(b"Nick");
    // Some imagers stop before the last track or two of an 800K disc
    // (Krisalis titles turn up 5120 bytes short). Accept a truncated
    // ADFS D/E image; the missing tracks are unformatted (see layout).
    const FULL: usize = 819_200;
    let short_adfs = (FULL - 4 * 5120..FULL).contains(&d.len()) && d.len().is_multiple_of(1024) && (hugo || nick);
    match d.len() {
        n if n == FULL || short_adfs => {
            let mut notes = if hugo {
                "ADFS D (old map, 'Hugo' root directory)"
            } else if nick {
                "ADFS E (new map, 'Nick' root directory)"
            } else {
                "ADFS D/E 800K raw sector image"
            }
            .to_string();
            if n < FULL {
                let short = FULL - n;
                notes += &format!("; image is {short} bytes short (the last {} sectors are unformatted)", short / 1024);
            }
            found("ADF", Some(DiscGeometry::adfs(2, 80, 5, 1024, "ADFS D/E")), &notes)
        }
        655_360 => found("ADL", Some(DiscGeometry::adfs(2, 80, 16, 256, "ADFS L")), "ADFS L 640K"),
        327_680 => found("ADM", Some(DiscGeometry::adfs(1, 80, 16, 256, "ADFS M")), "ADFS M 320K"),
        163_840 => found("ADS", Some(DiscGeometry::adfs(1, 40, 16, 256, "ADFS S")), "ADFS S 160K"),
        1_638_400 => found(
            "ADF-HD",
            Some(DiscGeometry::adfs(2, 80, 10, 1024, "ADFS F")),
            "ADFS F 1.6MB (high density: not supported by A3000 drive)",
        ),
        n => found("unknown", None, &format!("size {n} bytes")),
    }
}
