//! Making hard discs, and adding to, compacting, resizing and copying
//! them. (HardDiscBuilderTests, without RISC OS using them: those need the
//! machine.)

mod common;

use arc_media::adfs::*;
use arc_media::error::{Error, WriteError};
use arc_media::hard_disc::{HardDiscGeometry, HardDiscImage};
use arc_media::{date, text, zip};
use common::{Temp, at, pattern};
use std::collections::BTreeMap;

const BIG_IDE: HardDiscGeometry = HardDiscGeometry::new(977, 5, 17, 512);
const SMALL_IDE: HardDiscGeometry = HardDiscGeometry::new(160, 8, 32, 512);

fn item(path: &str, data: impl Into<Vec<u8>>, file_type: u16) -> Item {
    Item::typed(at(path), data.into(), file_type, date::now())
}

/// Every file's contents, by path.
fn files(path: &str) -> BTreeMap<String, Vec<u8>> {
    contents(path).unwrap().files.into_iter().map(|i| (i.path.join("."), i.data)).collect()
}

fn listing(path: &str) -> Vec<(String, usize)> {
    files(path).into_iter().map(|(path, data)| (path, data.len())).collect()
}

fn volume(path: &str, g: HardDiscGeometry) -> Volume<FileStore> {
    Volume::open(FileStore::open(path, g.sector_size, false).unwrap()).unwrap()
}

#[test]
fn zip_members_and_acorn_types() {
    let text = "Hello, Archimedes. ".repeat(40).into_bytes();
    let file = common::zip(&[
        ("!App/!Run", b"Run <Obey$Dir>.Code\n", false, Some((0xFFFF_EB12, 0x3456_7890))),
        ("!App/Docs/Read.me", &text, true, None),
    ]);
    let members = zip::read(&file).unwrap();
    assert_eq!(members.iter().map(|m| m.path.as_str()).collect::<Vec<_>>(), ["!App/!Run", "!App/Docs/Read.me"]);
    assert_eq!(members[0].load, Some(0xFFFF_EB12));
    assert_eq!(members[1].data, text);

    let items = items_from_zip(&file).unwrap();
    assert_eq!(items[0].path, ["!App", "!Run"]);
    assert_eq!(items[0].load, 0xFFFF_EB12);
    assert_eq!(items[1].path, ["!App", "Docs", "Read/me"]);
    assert_eq!(items[1].load >> 8 & 0xFFF, 0xFFD, "no Acorn information: Data");
}

#[test]
fn host_names_and_types() {
    let host = |path: &[&str]| host_item(path, vec![], date::now());
    assert_eq!(host(&["Game", "Code,ff8"]).path, ["Game", "Code"]);
    assert_eq!(host(&["Game", "Code,ff8"]).load >> 8 & 0xFFF, 0xFF8);
    assert_eq!(host(&["!App", "!Run"]).load >> 8 & 0xFFF, 0xFEB);
    assert_eq!(host(&["my file.txt"]).path, ["my\u{A0}file/txt"]);
    assert_eq!(text::latin1("my\u{A0}file"), [0x6D, 0x79, 0xA0, 0x66, 0x69, 0x6C, 0x65]);
}

#[test]
fn layout_checksums_and_sorted_directories() {
    let g = HardDiscGeometry::st506(615, 4);
    let items = [item("zeta", [1, 2, 3], 0xFFD), item("Alpha.inner", [7; 700], 0xFFF), item("beta", [], 0xFFD)];
    let mut d = build(g, "Test", &items, &[], 0).unwrap();
    assert_eq!(d[0x0FF], checksum(&d[..0x100]));
    assert_eq!(d[0x1FF], checksum(&d[0x100..0x200]));
    assert_eq!(d[0xDFF], checksum(&d[0xC00..0xE00]), "boot block untouched");
    assert_eq!(d[0x400 + 2047], directory_check_byte(&d[0x400..0xC00]));
    // Free space starts after the files and runs to the end of the drive.
    let free = common::le32(&d, 0) & 0xFF_FFFF;
    assert_eq!(free as usize * 256, d.len());

    // Read back as an 800K image (the inspector knows floppy sizes).
    d.resize(819_200, 0);
    let root = inspect(&d).root;
    assert_eq!(root.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Alpha", "beta", "zeta"]);
    assert!(root[0].is_directory);
    let inside = root[0].children.as_ref().unwrap();
    assert_eq!(inside.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["inner"]);
    assert_eq!(inside[0].file_type.as_deref(), Some("FFF"));
    assert_eq!(root[2].length, 3);

    assert!(build(g, "T", &[item("much_too_long", [], 0xFFD)], &[], 0).is_err());
    let many: Vec<Item> = (0..78).map(|i| item(&format!("f{i}"), [], 0xFFD)).collect();
    assert!(build(g, "T", &many, &[], 0).is_err());
    assert!(build(g, "T", &[item("a", [], 0xFFD), item("a.b", [], 0xFFD)], &[], 0).is_err());
}

/// A blank drive's map, root and boot block, as !HForm's.
#[test]
fn blank_layout_check_bytes() {
    let d = layout(HardDiscGeometry::st506(615, 4), "", 0x1234);
    assert_eq!(d[0x0FC..=0x0FF], [0x80, 0x33, 0x01, 0xC2]);
    assert_eq!(d[0x100..=0x102], [0x72, 0x33, 0x01]);
    assert_eq!(d[0x1FF], 0xEF);
    assert_eq!(d[0xBFF], 0x2C, "root directory check byte");
    assert_eq!(d[0xDB0..=0xDBF], [0, 0, 0, 0, 0x0A, 0x20, 0x0C, 0x0D, 0xFF, 0x03, 0x80, 0, 0, 0, 0x33, 0x01]);
    assert_eq!(d[0xDC0..=0xDC3], [8, 32, 4, 0]);
    assert_eq!(d[0xDD0..=0xDD3], [0x00, 0x80, 0x33, 0x01]);
    assert_eq!(d[0xDFF], 0xFF, "boot block checksum");
    for (cylinders, heads, expected) in [(820, 6, [0x77, 0xA3, 0x2B]), (1024, 8, [0x12, 0x3E, 0x22])] {
        let d = layout(HardDiscGeometry::st506(cylinders, heads), "", 0x1234);
        assert_eq!([d[0xFF], d[0x1FF], d[0xDFF]], expected);
    }
}

// MARK: Adding to an existing drive

#[test]
fn add_files_to_existing_drive() {
    for g in [HardDiscGeometry::st506(615, 4), BIG_IDE] {
        let dir = Temp::new();
        let path = dir.path("add.hdf");
        create(&path, g, "Base", &[item("Games.Notes", [1; 300], 0xFFF), item("zeta", [1, 2, 3], 0xFFD)], &[], 0)
            .unwrap();
        let before = std::fs::read(&path).unwrap();
        let items = [
            item("Games.Extra", [2; 5000], 0xFFD),
            item("New.Deep.File", [3; 10], 0xFFD),
            item("zeta", [4; 4000], 0xFFD),
            item("Alpha", [], 0xFFD),
        ];
        let planned = plan(&path, &items, false).unwrap();
        assert!(std::fs::read(&path).unwrap() == before, "planning changes nothing");
        assert_eq!(planned.added, ["Games.Extra", "New.Deep.File", "Alpha"]);
        assert_eq!(planned.replaced, ["zeta"]);
        assert_eq!(planned.directories_made, ["New", "New.Deep"]);

        let done = add(&path, &items, false).unwrap();
        assert_eq!(done, planned);
        let expected =
            [("Alpha", 0), ("Games.Extra", 5000), ("Games.Notes", 300), ("New.Deep.File", 10), ("zeta", 4000)];
        assert_eq!(listing(&path), expected.map(|(path, length)| (path.to_string(), length)));
        let mut v = volume(&path, g);
        let root: Vec<String> = v.entries(&[]).unwrap().into_iter().map(|e| e.name).collect();
        assert_eq!(root, ["Alpha", "Games", "New", "zeta"]);
        assert_eq!(v.check().unwrap(), Vec::<String>::new());
        assert!(v.free_areas().iter().all(|a| a.start % g.sector_size == 0), "allocation keeps to whole sectors");
        assert_eq!(v.free_bytes(), done.bytes_free);

        // Shrinking a file gives its space back, merged with its neighbours.
        add(&path, &[item("zeta", [5], 0xFFD)], false).unwrap();
        assert!(volume(&path, g).free_areas().len() <= 2);
        assert!(add(&path, &[item("Games", [], 0xFFD)], false).is_err());
        assert!(add(&path, &[item("Big", vec![0; g.byte_count() as usize], 0xFFD)], false).is_err());
        assert_eq!(files(&path)["zeta"], [5], "a failed add leaves the drive as it was");
    }
}

/// A 20 MB drive with gaps where two 3 MB files were, and a directory
/// (with one inside it) above them.
fn fragmented_drive(path: &str, g: HardDiscGeometry) -> BTreeMap<String, Vec<u8>> {
    let fill = |n: usize, seed: usize| -> Vec<u8> { (0..n).map(|i| (i * (seed * 2 + 1) + seed) as u8).collect() };
    let mut items: Vec<Item> = (1..=5).map(|n| item(&format!("File{n}"), fill(3 << 20, n), 0xFFD)).collect();
    items.push(item("Sub.Notes", *b"Moved by compaction\n", 0xFFF));
    items.push(item("Sub.Deeper.Blob", fill(70_000, 9), 0xFFD));
    create(path, g, "Frag", &items, &[], 0).unwrap();
    add(path, &[item("File2", [2], 0xFFD), item("File4", [4], 0xFFD)], false).unwrap();
    files(path)
}

#[test]
fn compacting_makes_room() {
    for g in [HardDiscGeometry::st506(615, 4), SMALL_IDE] {
        let dir = Temp::new();
        let path = dir.path("frag.hdf");
        let before = fragmented_drive(&path, g);
        let big = item("Big", (0..5 << 20).map(|i| (i >> 3) as u8).collect::<Vec<_>>(), 0xFFD);
        let big = std::slice::from_ref(&big);
        let refused = plan(&path, big, false).unwrap_err();
        assert!(matches!(&refused, Error::Write(e) if e.is_fragmented()), "{refused}");
        let planned = plan(&path, big, true).unwrap();
        assert!(planned.bytes_moved > 6 << 20);
        assert!(files(&path) == before, "planning changes nothing");
        assert_eq!(add(&path, big, true).unwrap(), planned);
        let mut expected = before;
        expected.insert("Big".to_string(), big[0].data.clone());
        assert!(files(&path) == expected, "every file kept its contents");
        let mut v = volume(&path, g);
        assert_eq!(v.free_areas().len(), 1, "the free space is one area");
        // The moved directories point at their moved parents.
        let image = std::fs::read(&path).unwrap();
        let parent = |address: u32| common::le32(&image, address as usize * 256 + 2010) & 0xFF_FFFF;
        let sub = v.entry("Sub", &[]).unwrap().address;
        let deeper = v.entry("Deeper", &at("Sub")).unwrap().address;
        assert_eq!(parent(deeper), sub);
        assert_eq!(parent(sub), 0x4);
    }
}

// MARK: Resizing

#[test]
fn resize_grows_and_shrinks() {
    let (st506, ide) = (HardDiscGeometry::PRESETS, HardDiscGeometry::IDE_PRESETS);
    for (small, large, other) in [(st506[0].1, st506[1].1, ide[1].1), (SMALL_IDE, ide[0].1, st506[2].1)] {
        let dir = Temp::new();
        let path = dir.path("resize.hdf");
        let before = fragmented_drive(&path, small);
        let start = usage(&path).unwrap();
        assert_eq!(start.size, small.byte_count());

        let grown = resize(&path, large, false).unwrap();
        assert_eq!(grown.size, large.byte_count());
        assert_eq!(grown.bytes_free, start.bytes_free + large.byte_count() - small.byte_count());
        assert_eq!(std::fs::metadata(&path).unwrap().len() as i64, large.byte_count());
        let shape = |g: HardDiscGeometry| HardDiscImage::open(&path, g.sector_size).unwrap().geometry();
        assert_eq!(shape(large), large, "the boot block describes the new shape");
        assert!(files(&path) == before);
        // The new space is usable: more than the old drive's size in one file.
        let huge = vec![1; small.byte_count() as usize / 2 + (4 << 20)];
        add(&path, &[item("Huge", huge, 0xFFD)], false).unwrap();
        add(&path, &[item("Huge", [], 0xFFD)], false).unwrap();

        // Back down: the files reach past the end until compacted.
        let half = HardDiscGeometry { cylinders: small.cylinders / 2, ..small };
        match resize(&path, half, false) {
            Err(Error::Write(WriteError::TooSmall { needed, compacted })) => {
                assert!(needed > half.byte_count());
                assert!(compacted <= half.byte_count());
            }
            other => panic!("{other:?}"),
        }
        assert!(files(&path)["File5"] == before["File5"], "a refused resize changes nothing");
        assert_eq!(resize(&path, half, true).unwrap().size, half.byte_count());
        assert_eq!(shape(half), half);
        let mut expected = before;
        expected.insert("Huge".to_string(), vec![]);
        assert!(files(&path) == expected);
        assert!(resize(&path, HardDiscGeometry::st506(10, 4), false).is_err(), "too small even compacted");
        assert!(resize(&path, other, false).is_err(), "sector size is kept");
    }
}

// MARK: Copying between drive types

/// An ST506 drive's files, empty directory and name on a new IDE drive.
#[test]
fn copy_st506_drive_to_ide() {
    let dir = Temp::new();
    let (st, ide) = (dir.path("st.hdf"), dir.path("ide.hdf"));
    let mut run = Item::new(at("!App.!Run"), b"Echo Copied by MacArch\n".to_vec(), 0xFFFF_EB12, 0x3456_7890);
    run.attributes = 0x0B & 0x37;
    let items = [run, item("!App.Data", pattern(40_000, 3), 0xFFD)];
    create(&st, HardDiscGeometry::PRESETS[0].1, "Games", &items, &[at("!App.Scrap")], 0).unwrap();
    let geometry = HardDiscGeometry::IDE_PRESETS[0].1;
    copy(&st, &ide, geometry).unwrap();

    let (a, b) = (contents(&st).unwrap(), contents(&ide).unwrap());
    assert_eq!(b.name, "Games");
    assert_eq!(b.directories, [at("!App"), at("!App.Scrap")]);
    assert_eq!(b.files, a.files);
    assert_eq!(usage(&ide).unwrap().geometry, geometry);
}

/// A new drive with !System and !Scrap.
#[test]
fn new_drive_with_system() {
    let dir = Temp::new();
    let path = dir.path("system.hdf");
    create_formatted_image(&path, HardDiscGeometry::st506(615, 4), "Sys", Some(date::now())).unwrap();
    let names = ["!Boot", "!Help", "!Run", "!Sprites", "!Sprites22"];
    let mut expected: Vec<String> =
        ["!Scrap", "!System"].iter().flat_map(|app| names.map(|n| format!("{app}.{n}"))).collect();
    expected.sort();
    assert_eq!(files(&path).into_keys().collect::<Vec<_>>(), expected);
    let (items, directories) = with_system(vec![item("!System.!Boot", [], 0xFEB)], date::now());
    assert_eq!(items.iter().filter(|i| i.path[0] == "!System").count(), 1, "an existing !System is left alone");
    assert_eq!(directories, [at("!Scrap.ScrapDir"), at("Library")], "and !Scrap and Library are still added");
}
