//! Recognising ROMs, and the free ones MacArch ships. (ROMImporterTests,
//! and what of ArcLibreTests needs no machine.)

mod common;

use arc_media::model::MachineModel;
use arc_media::rom::{self, RomImage};
use arc_media::rom_importer::*;
use common::Temp;
use std::collections::BTreeMap;

/// A stand-in OS image: the reset branch, a version string, filler.
fn fake_rom(version: &str, size: usize) -> Vec<u8> {
    let mut d: Vec<u8> = (0..size as u64).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    d[..4].copy_from_slice(&[0x10, 0x00, 0x00, 0xEA]); // B &48
    d[0x400..][..version.len()].copy_from_slice(version.as_bytes());
    d[0x400 + version.len()] = 0;
    d
}

const VERSION: &str = "RISC OS 9.99 (01 Jan 2000)";
const ARTHUR: &str = "Arthur 1.20 (25 Sep 1987)";
const RISC_OS_3: &str = "RISC OS 3.11 (29 Sep 1992)";

/// Splits an image into byte-wide (4) or halfword-wide (2) chips.
fn chips(d: &[u8], count: usize) -> Vec<Vec<u8>> {
    let width = 4 / count;
    (0..count).map(|c| d.chunks_exact(4).flat_map(|w| &w[c * width..(c + 1) * width]).copied().collect()).collect()
}

fn entry(name: &str, folder: &str, data: &[u8]) -> Entry {
    Entry { name: name.to_string(), folder: folder.to_string(), data: data.to_vec() }
}

#[test]
fn single_image_and_chip_sets_in_any_order() {
    let (rom, arthur) = (fake_rom(VERSION, 512 << 10), fake_rom(ARTHUR, 512 << 10));
    let (four, two) = (chips(&rom, 4), chips(&arthur, 2));
    // Names that sort into the wrong order: the version string sorts it out.
    let r = scan(&[
        entry("whole.rom", "a", &rom),
        entry("x0", "b", &four[2]),
        entry("x1", "b", &four[0]),
        entry("x2", "b", &four[3]),
        entry("x3", "b", &four[1]),
        entry("hi", "c", &two[1]),
        entry("lo", "c", &two[0]),
        entry("readme.txt", "c", b"hello"),
    ]);
    assert_eq!(r.found.len(), 2, "the whole image and the 4-chip set are the same ROM");
    let found: BTreeMap<&str, &Vec<u8>> =
        r.found.iter().map(|f| (f.rom.version_string.as_str(), &f.rom.data)).collect();
    assert!(found == BTreeMap::from([(VERSION, &rom), (ARTHUR, &arthur)]));
    assert_eq!(r.rejected, []);
    assert_eq!(r.found[0].known, None);
}

/// Dumps split into consecutive slices (both of the user's are): name
/// order works; a set whose order can't be told is turned away.
#[test]
fn consecutive_slices() {
    let rom = fake_rom(VERSION, 512 << 10);
    let named = |name: fn(usize) -> String| {
        let slices = rom.chunks(128 << 10).enumerate();
        scan(&slices.map(|(i, s)| entry(&name(i), "f", s)).collect::<Vec<_>>())
    };
    assert!(named(|i| format!("IC2{}", i + 4)).found[0].rom.data == rom);
    let reversed = named(|i| format!("IC2{}", 7 - i));
    assert!(reversed.found.is_empty());
    assert!(reversed.rejected[0].reason.contains("order can't be told"), "{:?}", reversed.rejected);
}

#[test]
fn rejections_say_why() {
    let four = chips(&fake_rom(VERSION, 512 << 10), 4);
    let r = scan(&[
        entry("IC24", "f", &four[0]),
        entry("garbage.bin", "g", &[0x5A; 512 << 10]),
        entry("odd.bin", "g", &[1; 300 << 10]),
    ]);
    assert!(r.found.is_empty());
    let why = |name: &str| r.rejected.iter().find(|r| r.name == name).unwrap().reason.clone();
    assert!(why("IC24").contains("add the others"), "{}", why("IC24"));
    assert!(why("garbage.bin").contains("no RISC OS"), "{}", why("garbage.bin"));
    assert!(why("odd.bin").contains("not a RISC OS ROM size"), "{}", why("odd.bin"));
}

#[test]
fn zip_of_chips_and_install() {
    let four = chips(&fake_rom(VERSION, 512 << 10), 4);
    let names: Vec<String> = (4..8).map(|n| format!("riscos/IC2{n}.ROM")).collect();
    let members: Vec<common::Member> =
        (0..4).map(|i| (names[i].as_str(), four[i].as_slice(), i % 2 == 0, None)).collect();
    let dir = Temp::new();
    let r = scan_paths(&[dir.write("set.zip", common::zip(&members))]);
    assert_eq!(r.found.len(), 1);
    assert_eq!(r.found[0].origin, "set.zip: riscos/IC24.ROM – IC27.ROM");

    let lib = dir.path("ROMs");
    let rom = &r.found[0].rom;
    let path = install(rom, &lib).unwrap();
    assert!(path.ends_with("/RISC OS 9.99 (01 Jan 2000).rom"), "{path}");
    assert_eq!(install(rom, &lib).unwrap(), path, "installing again finds the copy");
    assert_eq!(RomImage::load(&[path]).unwrap().sha256, rom.sha256, "the installed image loads as a single file");
}

#[test]
fn models_each_version_drives() {
    let risc_os_2 = models("RISC OS 2.00 (05 Oct 1988)", 0);
    assert!(!risc_os_2.contains(&MachineModel::A5000));
    assert!(risc_os_2.contains(&MachineModel::A3000));
    assert_eq!(models(RISC_OS_3, 0), MachineModel::ALL);
}

/// The sockets take 4 MB ROMs (RISC OS 3.11 with an extension ROM after
/// it, say): as one image, four 1 MB chips or two 2 MB ones.
#[test]
fn four_megabyte_roms() {
    let rom = fake_rom(RISC_OS_3, 4 << 20);
    let (four, two) = (chips(&rom, 4), chips(&rom, 2));
    for (what, entries) in [
        ("image", vec![entry("big.rom", "a", &rom)]),
        ("four chips", (0..4).map(|i| entry(&format!("x{i}"), "b", &four[(4 - i) % 4])).collect()),
        ("two chips", vec![entry("hi", "c", &two[1]), entry("lo", "c", &two[0])]),
    ] {
        let r = scan(&entries);
        assert!(r.found.first().is_some_and(|f| f.rom.data == rom), "{what}: {:?}", r.rejected);
    }
    // A 2 MB ROM is still whole on its own; half of one isn't.
    assert_eq!(scan(&[entry("whole.rom", "d", &fake_rom(RISC_OS_3, 2 << 20))]).found.len(), 1);
    let half = scan(&[entry("half.rom", "d", &fake_rom(RISC_OS_3, 1 << 20))]);
    assert!(half.found.is_empty());
    assert!(half.rejected[0].reason.contains("part of"), "{:?}", half.rejected);
    assert!(RomImage::build(&[fake_rom(VERSION, 16 << 20)], vec![]).is_err(), "more than MEMC's ROM space");
}

/// The user's chip sets are recognised as the known-good dumps.
#[test]
fn real_chip_sets_are_known() {
    let Some(roms) = common::local("roms") else { return };
    let r = scan_paths(&[roms]);
    assert!(!r.found.is_empty());
    for f in r.found {
        assert!(f.known.is_some(), "{} from {}", f.rom.version_string, f.origin);
    }
}

// MARK: ArcLibre, the free ROM MacArch ships

fn arc_libre(size: &str) -> String {
    common::in_repository(&format!("Apps/MacArch/Resources/ArcLibre/arclibre-0.10.0-{size}.rom"))
}

#[test]
fn arc_libre_is_recognised() {
    for (path, size) in [(arc_libre("2mb"), 2 << 20), (arc_libre("4mb"), 4 << 20)] {
        let image = RomImage::load(&[&path]).unwrap();
        assert!(image.version_string.starts_with("ArcLibre 0.10.0 ("), "{}", image.version_string);
        assert_eq!(image.data.len(), size);
        let title = known(&image.sha256).map(|k| k.title);
        assert_eq!(title, Some("ArcLibre 0.10.0"), "the bundled ArcLibre is a known ROM");
        assert!(rom::is_os(&image.version_string));
        assert_eq!(scan_paths(&[path]).found.len(), 1, "it can be added as a ROM file");
    }
}

/// The 2 MB ROM drives every model; the 4 MB one only the A5000 family,
/// whose sockets take it; 0.8 had no drivers for that family.
#[test]
fn the_models_arc_libre_suits() {
    let suited = |size: &str| {
        let rom = RomImage::load(&[arc_libre(size)]).unwrap();
        models(&rom.version_string, rom.data.len())
    };
    let family = |new_io: bool| MachineModel::ALL.into_iter().filter(|m| m.has_new_io() == new_io).collect::<Vec<_>>();
    assert_eq!(suited("2mb"), MachineModel::ALL);
    assert_eq!(suited("4mb"), family(true));
    assert_eq!(models("ArcLibre 0.80 (28 Oct 2026)", 2 << 20), family(false));
    assert!(why_not("ArcLibre 0.90 (29 Oct 2026)", 4 << 20, MachineModel::A3000).is_some());
    // 0.10 is later than 0.9, though its *Help number (0.10) is smaller.
    assert_eq!(arc_libre_release("ArcLibre 0.91 (30 Oct 2026)"), [0, 9, 1]);
    assert_eq!(arc_libre_release("ArcLibre 0.9.1 (30 Oct 2026)"), [0, 9, 1]);
    assert_eq!(arc_libre_release("ArcLibre 0.10.0 (7 Dec 2026)"), [0, 10, 0]);
    assert_eq!(why_not("ArcLibre 0.10.0 (7 Dec 2026)", 2 << 20, MachineModel::A5000), None);
}

/// A copy of an earlier bundled ArcLibre, which the app deleted when it
/// brought a new release, is replaced by the new release of the same size;
/// other missing ROMs are left for the user to see. (Saved machines moving
/// to it is the machine configuration's test.)
#[test]
fn missing_releases_are_replaced() {
    let dir = Temp::new();
    let roms = dir.path("ROMs");
    let two = install(&RomImage::load(&[arc_libre("2mb")]).unwrap(), &roms).unwrap();
    let four = install(&RomImage::load(&[arc_libre("4mb")]).unwrap(), &roms).unwrap();
    // A build of one's own (not a shipped release) is never chosen.
    let mut own = std::fs::read(&two).unwrap();
    *own.last_mut().unwrap() ^= 0xFF;
    dir.write("ROMs/ArcLibre 9.9.9 (1 Jan 2030).rom", own);
    let plain = |path: String| path.trim_start_matches("/private").to_string();
    let replacement = |name: &str| arc_libre_replacement(&format!("{roms}/{name}"), &roms).map(plain);
    assert_eq!(replacement("ArcLibre 0.91 (30 Oct 2026).rom"), Some(plain(two.clone())));
    assert_eq!(replacement("ArcLibre 0.91 (30 Oct 2026) 4 MB.rom"), Some(plain(four)));
    assert_eq!(replacement("RISC OS 3.11 (29 Sep 1992).rom"), None);
    assert_eq!(arc_libre_replacement(&two, &roms), None, "it's there");
}

/// Earlier releases are kept but hidden from pickers: 0.9.1 is
/// superseded by 0.10.0 of the same size only, and nothing else is.
#[test]
fn earlier_releases_are_superseded() {
    let superseded = |library: &[(&str, usize)]| -> Vec<bool> {
        let library: Vec<_> = library.iter().map(|(v, size)| (v.to_string(), size << 20)).collect();
        library.iter().map(|(v, size)| is_superseded_arc_libre(v, *size, &library)).collect()
    };
    let library = [
        ("ArcLibre 0.9.1 (30 Oct 2026)", 2),
        ("ArcLibre 0.9.1 (30 Oct 2026)", 4),
        ("ArcLibre 0.10.0 (7 Dec 2026)", 2),
        ("RISC OS 3.11 (29 Sep 1992)", 2),
    ];
    assert_eq!(superseded(&library), [true, false, false, false]);
    // *Help-style names from before 0.10 compare by release, not as decimals.
    let named = [("ArcLibre 0.91 (30 Oct 2026)", 2), ("ArcLibre 0.10.0 (7 Dec 2026)", 2)];
    assert_eq!(superseded(&named), [true, false]);
}

/// RISC OS 3.11 and ArcLibre with something after them are 4 MB ROMs.
#[test]
fn padded_roms_are_recognised() {
    let mut roms = vec![arc_libre("2mb")];
    roms.extend(common::local("roms/riscos3_11"));
    for path in roms {
        let base = RomImage::load(&[&path]).unwrap();
        // Something after it, as an extension ROM would be.
        let more = (0..(4 << 20) - base.data.len() as u64).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8);
        let padded: Vec<u8> = base.data.iter().copied().chain(more).collect();
        assert_eq!(scan(&[entry("padded.rom", "", &padded)]).found.len(), 1, "{path} at 4 MB is a ROM");
    }
}
