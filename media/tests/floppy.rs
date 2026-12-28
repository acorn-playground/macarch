//! Floppy images: HFE and short ADFs, formats told apart, writing over
//! them and saving. (From FloppyFormatTests and HardwareTests.)

mod common;

use arc_media::floppy::{DiscGeometry, FloppyImage, SectorHeader, detect};
use arc_media::{adfs, crc16, gzip, hfe, sha256};
use common::{Temp, local, pattern};

/// MFM cells for a stream of bytes.
#[derive(Default)]
struct Mfm {
    cells: Vec<u8>,
    last: u8,
}

impl Mfm {
    fn byte(&mut self, b: u8) {
        for k in (0..8).rev() {
            let d = b >> k & 1;
            self.cells.extend([(self.last == 0 && d == 0) as u8, d]);
            self.last = d;
        }
    }

    /// A1 with the missing clock.
    fn sync(&mut self) {
        self.cells.extend([0, 1, 0, 0, 0, 1, 0, 0, 1, 0, 0, 0, 1, 0, 0, 1]);
        self.last = 1;
    }

    fn gap(&mut self, n: usize, v: u8) {
        (0..n).for_each(|_| self.byte(v));
    }

    fn field(&mut self, mark: u8, body: &[u8], corrupt: bool) {
        self.gap(12, 0);
        (0..3).for_each(|_| self.sync());
        self.byte(mark);
        body.iter().for_each(|&b| self.byte(b));
        let crc = crc16::ccitt(&[&[0xA1, 0xA1, 0xA1, mark], body].concat()) ^ if corrupt { 0x5555 } else { 0 };
        crc.to_be_bytes().iter().for_each(|&b| self.byte(b));
    }
}

/// An ADFS D/E track: sectors 0-4 of 1 KB, with optional faults.
fn track(t: usize, side: usize, skip: Option<u8>, bad_data: Option<u8>) -> Vec<u8> {
    let mut w = Mfm::default();
    w.gap(60, 0x4E);
    for id in (0..5).filter(|id| Some(*id) != skip) {
        w.field(0xFE, &[t as u8, side as u8, id, 3], false);
        w.gap(22, 0x4E);
        let data: Vec<u8> = (0..1024).map(|i| (i + id as usize * 7 + t + side * 3) as u8).collect();
        w.field(0xFB, &data, Some(id) == bad_data);
        w.gap(40, 0x4E);
    }
    while w.cells.len() < 100_000 {
        w.byte(0x4E);
    }
    // Pack cells least significant bit first.
    w.cells.chunks_exact(8).map(|c| c.iter().rev().fold(0, |b, cell| b << 1 | cell)).collect()
}

fn hfe_file(tracks: usize, make: impl Fn(usize, usize) -> Vec<u8>) -> Vec<u8> {
    let mut header = vec![0xFF; 512];
    header[..8].copy_from_slice(b"HXCPICFE");
    header[8..20].copy_from_slice(&[0, tracks as u8, 2, 0, 250, 0, 0, 0, 7, 1, 1, 0]);
    let mut list = vec![0xFF; 512];
    let mut body = vec![];
    let mut block = 2;
    for t in 0..tracks {
        let sides = [make(t, 0), make(t, 1)];
        let blocks = sides[0].len().max(sides[1].len()).div_ceil(256);
        list[t * 4..t * 4 + 2].copy_from_slice(&(block as u16).to_le_bytes());
        list[t * 4 + 2..t * 4 + 4].copy_from_slice(&((blocks * 512) as u16).to_le_bytes());
        for b in 0..blocks {
            for side in &sides {
                let mut chunk = side[(b * 256).min(side.len())..].to_vec();
                chunk.resize(256, 0x55);
                body.extend(chunk);
            }
        }
        block += blocks;
    }
    [header, list, body].concat()
}

fn ids(sectors: &[SectorHeader]) -> Vec<u8> {
    sectors.iter().map(|h| h.id).collect()
}

#[test]
fn hfe_decodes_sectors_and_faults() {
    let file =
        hfe_file(
            2,
            |t, side| {
                if t == 1 && side == 1 { track(t, side, Some(2), Some(4)) } else { track(t, side, None, None) }
            },
        );
    assert_eq!(detect(&file).format, "HFE");
    let img = hfe::load(&file, None, true).unwrap();
    assert_eq!(ids(&img.layout(0, 0)), [0, 1, 2, 3, 4]);
    assert_eq!(img.read_sector(1, 0, 3), Some((0..1024).map(|i| (i + 21 + 3) as u8).collect()));
    let faulty = img.layout(1, 1);
    assert_eq!(ids(&faulty), [0, 1, 3, 4]);
    assert_eq!(faulty.iter().map(|h| h.data_crc_error).collect::<Vec<_>>(), [false, false, false, true]);
    assert!(!faulty.iter().any(|h| h.id_crc_error));
    assert!(faulty.is_sorted_by(|a, b| a.position <= b.position));
    assert!(img.layout(0, 2).is_empty());
    assert!(!img.can_save_as_raw_image());
}

#[test]
fn truncated_adfs_image_is_accepted() {
    let mut adf = vec![0; 819_200 - 5120];
    adf[0x401..0x405].copy_from_slice(b"Hugo");
    let found = detect(&adf);
    assert_eq!(found.format, "ADF");
    assert!(found.notes.contains("5120 bytes short"), "{}", found.notes);
    let mut img = FloppyImage::new(adf, found.geometry.unwrap(), None, false);
    // The missing track was unformatted (protection on Play It Again Sam 1
    // verifies that it is), until a format writes it.
    assert!(img.layout(1, 79).is_empty());
    assert_eq!(img.read_sector(1, 79, 4), None);
    assert_eq!(img.layout(0, 79).len(), 5);
    assert!(img.format_sector(1, 79, 4, &[0xE5; 1024]));
    assert_eq!(img.read_sector(1, 79, 4), Some(vec![0xE5; 1024]));
    // Without an ADFS directory, an odd size stays unknown.
    assert_eq!(detect(&vec![0; 819_200 - 5120]).format, "unknown");
}

/// The user's UIM HFE: every sector decodes with good CRCs, and it is
/// the same disc as the ADF (the two dumps differ in some file data).
#[test]
fn uim_hfe_decodes() {
    let Some(path) = local("discimages/UIM (1989)(4th Dimension).hfe") else { return };
    let file = std::fs::read(path).unwrap();
    let info = hfe::info(&file).unwrap();
    assert_eq!(info.sectors, 800);
    assert_eq!(info.crc_errors, 0);
    let report = adfs::inspect(&file);
    assert_eq!(report.root.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["!Boot", "!Readme", "!UIM"]);
}

/// Each sector's bytes are its number.
fn synthetic_disc() -> FloppyImage {
    let data = (0..819_200).map(|i| (i / 1024) as u8).collect();
    let geometry = DiscGeometry {
        sides: 2,
        tracks: 80,
        sectors_per_track: 5,
        sector_size: 1024,
        first_sector_id: 0,
        format_name: "test".to_string(),
    };
    FloppyImage::new(data, geometry, None, false)
}

#[test]
fn copy_on_write_overlay() {
    let mut d = synthetic_disc();
    let before = d.sha256().to_string();
    d.write_sector(0, 0, 0, &[0xAA; 1024]);
    assert!(d.is_modified());
    assert_eq!(d.read_sector(0, 0, 0).unwrap()[0], 0xAA);
    assert_eq!(d.sha256(), before, "base image hash unchanged");
    d.discard_changes();
    assert_eq!(d.read_sector(0, 0, 0).unwrap()[0], 0);
}

#[test]
fn format_detection() {
    assert_eq!(detect(&vec![0; 819_200]).geometry.map(|g| g.sector_size), Some(1024));
    assert_eq!(detect(&[0; 1234]).geometry, None);
}

#[test]
fn gzip_multi_member() {
    // Two concatenated gzip members ("Hello, " and "world").
    let a = [31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 243, 72, 205, 201, 201, 215, 81, 0, 0, 5, 111, 87, 222, 7, 0, 0, 0];
    let b = [31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 43, 207, 47, 202, 73, 1, 0, 67, 17, 119, 58, 5, 0, 0, 0];
    assert_eq!(gzip::inflate(&[&a[..], &b].concat(), gzip::LIMIT).as_deref(), Some(&b"Hello, world"[..]));
}

#[test]
fn holed_out_image_loads() {
    let name = "Holed Out!! (1989) (The Fourth Dimension) F10199";
    let Some(path) = local(&format!("discimages/{name}00/Discs/{name}01.jfd")) else { return };
    let img = FloppyImage::open(&path, false).unwrap();
    assert_eq!(img.geometry().tracks, 83);
    assert!(img.layout(0, 15).is_empty(), "protection track is unformatted");
    assert_eq!(ids(&img.layout(1, 14)), [0, 1, 2, 3]);
    assert_eq!(ids(&img.layout(1, 17)), [4]);
    assert!((img.layout(1, 17)[0].position - 0.8).abs() < 1e-9);
    assert_eq!(&img.read_sector(0, 0, 1).unwrap()[1..5], b"Hugo");
    let report = adfs::inspect(&std::fs::read(path).unwrap());
    assert!(report.root.iter().any(|e| e.name == "!BOOT"));
}

#[test]
fn save_changes_writes_merged_image_and_resets_overlay() {
    let dir = Temp::new();
    let path = dir.write("disc.adf", synthetic_disc().merged_image());
    let mut img = FloppyImage::open(&path, false).unwrap();
    let original = img.sha256().to_string();
    img.write_sector(1, 3, 2, &[0xAB; 1024]);
    assert!(img.is_modified());
    // Save As leaves the original untouched.
    let copy = dir.path("copy.adf");
    img.save_changes(Some(&copy)).unwrap();
    assert!(!img.is_modified());
    assert_eq!(img.source_path(), Some(copy.as_str()));
    assert_eq!(sha256::hex(&std::fs::read(&path).unwrap()), original);
    let reopened = FloppyImage::open(&copy, false).unwrap();
    assert_eq!(reopened.read_sector(1, 3, 2).unwrap()[0], 0xAB);
    assert_eq!(reopened.sha256(), img.sha256());
}

/// A disc that isn't sectors in order (any with a layout of its own, as
/// JFDs have) isn't saved as if it were.
#[test]
fn jfd_is_not_saved_as_raw() {
    let dir = Temp::new();
    let file = hfe_file(1, |t, side| track(t, side, None, None));
    let never = dir.path("never.jfd");
    let mut img = hfe::load(&file, Some(never.clone()), false).unwrap();
    assert!(!img.can_save_as_raw_image());
    assert!(img.save_changes(None).is_err());
    assert!(!std::path::Path::new(&never).exists());
}

/// A shared disc's changes, saved with a machine's state, and loaded back.
#[test]
fn changes_go_in_save_states() {
    use arc_media::state::{StateReader, StateWriter};
    let mut d = synthetic_disc();
    d.write_sector(1, 3, 2, &pattern(1024, 5));
    d.write_sector(0, 0, 0, &pattern(1024, 3));
    let mut w = StateWriter::new();
    d.save_state(&mut w);
    let mut fresh = synthetic_disc();
    fresh.load_state(&mut StateReader::new(&w.bytes)).unwrap();
    assert_eq!(fresh.merged_image(), d.merged_image());
    // Not onto another disc's.
    let mut other = FloppyImage::new(vec![0; 819_200], d.geometry().clone(), None, false);
    let _ = other.load_state(&mut StateReader::new(&w.bytes[..w.bytes.len() / 2])).unwrap_err();
}
