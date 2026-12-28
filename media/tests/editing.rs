//! Changing the files on ADFS discs (`Volume`): blank D, E and L floppies,
//! real E and F discs, old-map hard discs. (That RISC OS reads the changes
//! is the machine's test.)

mod common;

use arc_media::adfs::*;
use arc_media::error::{AdfsError, Error};
use arc_media::floppy::{FloppyImage, SharedFloppy, detect};
use arc_media::hard_disc::HardDiscGeometry;
use arc_media::{basic, date};
use common::{Temp, at, local, pattern};
use std::collections::{BTreeMap, BTreeSet};

const FORMATS: [FloppyFormat; 3] = [FloppyFormat::E, FloppyFormat::D, FloppyFormat::L];

type Files = BTreeMap<String, Vec<u8>>;

fn blank(format: FloppyFormat) -> MemoryStore {
    MemoryStore::new(blank_floppy(format, "Blank"), if format == FloppyFormat::L { 256 } else { 1024 })
}

fn disc(name: &str) -> Option<MemoryStore> {
    let mut bytes = std::fs::read(local(&format!("top25/{name}"))?).unwrap();
    // Some images are short of the last track.
    bytes.resize(if bytes.len() <= 819_200 { 819_200 } else { 1_638_400 }, 0);
    Some(MemoryStore::new(bytes, 1024))
}

/// Every file on the disc, by path, with its contents.
fn files_in<S: Store>(v: &mut Volume<S>, path: &[String], out: &mut Files) {
    for e in v.entries(path).unwrap() {
        let inside = [path, std::slice::from_ref(&e.name)].concat();
        if e.is_directory() {
            files_in(v, &inside, out);
        } else {
            out.insert(inside.join("."), v.contents(&e.name, path).unwrap());
        }
    }
}

fn files<S: Store>(v: &mut Volume<S>) -> Files {
    let mut out = Files::new();
    files_in(v, &[], &mut out);
    out
}

fn names<S: Store>(v: &mut Volume<S>, path: &str) -> Vec<String> {
    v.entries(&at(path)).unwrap().into_iter().map(|e| e.name).collect()
}

/// Saves data as a file of no type in particular.
fn save<S: Store>(v: &mut Volume<S>, path: &str, name: &str, data: &[u8]) -> arc_media::Result<()> {
    v.save(data, name, &at(path), 0, 0, 0x03)
}

fn problems<S: Store>(v: &mut Volume<S>) -> Vec<String> {
    v.check().unwrap()
}

const NONE: [String; 0] = [];

#[test]
fn blank_discs_are_empty_and_sound() {
    for (format, id, free) in [
        (FloppyFormat::E, "E", 819_200 - 4096),
        (FloppyFormat::D, "D", 819_200 - 0xC00),
        (FloppyFormat::L, "L", 655_360 - 0x700),
    ] {
        let mut v = Volume::open(blank(format)).unwrap();
        assert_eq!(v.format_name(), format!("ADFS {id}"));
        assert_eq!(v.entries(&[]).unwrap(), []);
        assert_eq!(v.disc_name(), "Blank");
        assert_eq!(problems(&mut v), NONE);
        assert_eq!(v.free_bytes(), free);
        assert_eq!(v.has_old_directories(), format == FloppyFormat::L);
    }
    // The reader the game library uses agrees.
    assert_eq!(read_disc(&blank_floppy(FloppyFormat::E, "X")).unwrap().items.len(), 0);
}

#[test]
fn saves_reads_renames_and_deletes() {
    for format in FORMATS {
        let old = format == FloppyFormat::L;
        let mut store = blank(format);
        let big = pattern(100_000, 13);
        let (load, exec) = date::stamp(0xFFF, 1_000_000_000.0);
        edit(&mut store, |v| {
            v.save(b"Hello\n", "ReadMe", &[], load, exec, 0x03)?;
            v.make_directory("!App", &[], date::now())?;
            v.save(b"Run <Obey$Dir>.!RunImage\n", "!Run", &at("!App"), 0xFFFF_EB00, 0, 0x03)?;
            v.save(&big, "Big", &at("!App"), 0x8000, 0x8000, 0x03)?;
            v.make_directory("Deep", &at("!App"), date::now())?;
            v.save(&[1, 2, 3], "Tiny", &at("!App.Deep"), 0xFFFF_FD00, 0, 0x03)
        })
        .unwrap();
        let mut v = Volume::open(&mut store).unwrap();
        assert_eq!(problems(&mut v), NONE, "{format:?}");
        assert_eq!(names(&mut v, ""), ["!App", "ReadMe"], "sorted");
        let read_me = v.entry("readme", &[]).unwrap();
        assert_eq!(read_me.file_type(), Some(0xFFF));
        assert_eq!(read_me.date(), Some(1_000_000_000.0));
        assert_eq!(read_me.access(), "WR/");
        assert_eq!(v.contents("Big", &at("!App")).unwrap(), big);
        assert_eq!(v.entry("Big", &at("!App")).unwrap().file_type(), None, "untyped");
        assert_eq!(v.contents("Tiny", &at("!App.Deep")).unwrap(), [1, 2, 3]);
        if !old {
            assert_eq!(read_disc(store.bytes()).unwrap().items.len(), 4, "the game library's reader sees them");
        }

        edit(&mut store, |v| {
            v.rename("Deep", &at("!App"), "Deeper")?;
            v.rename("ReadMe", &[], "Notes")?;
            v.set_info("Notes", &[], SetInfo { attributes: Some(0x37), ..Default::default() })
        })
        .unwrap();
        let mut v = Volume::open(&mut store).unwrap();
        assert_eq!(problems(&mut v), NONE);
        let notes = v.entry("Notes", &[]).unwrap();
        assert_eq!(notes.access(), if old { "LWR/" } else { "LWR/wr" }, "old directories keep no public access");
        assert_eq!(v.contents("Tiny", &at("!App.Deeper")).unwrap(), [1, 2, 3]);
        assert_eq!(v.title(&at("!App.Deeper")).unwrap(), "Deeper");
        assert!(notes.is_locked());

        // Locked things, and directories with things in, stay.
        let locked = edit(&mut store, |v| v.delete("Notes", &[], false)).unwrap_err();
        assert_eq!(locked, AdfsError::Locked("Notes".to_string()).into());
        let full = edit(&mut store, |v| v.delete("!App", &[], false)).unwrap_err();
        assert_eq!(full, AdfsError::NotEmpty("!App".to_string()).into());
        let free = Volume::open(&mut store).unwrap().free_bytes();
        edit(&mut store, |v| v.delete("!App", &[], true)).unwrap();
        let mut v = Volume::open(&mut store).unwrap();
        assert_eq!(problems(&mut v), NONE);
        assert_eq!(names(&mut v, ""), ["Notes"]);
        assert!(v.free_bytes() > free + big.len() as i64, "the space is free again");
    }
}

#[test]
fn a_failed_change_leaves_the_disc_alone() {
    for format in FORMATS {
        let mut store = blank(format);
        edit(&mut store, |v| save(v, "", "Keep", &[9])).unwrap();
        let before = store.bytes().to_vec();
        let failed = edit(&mut store, |v| {
            save(v, "", "A", &[1; 500_000])?;
            save(v, "", "B", &[2; 500_000])
        });
        assert!(matches!(failed, Err(Error::Adfs(AdfsError::DiscFull { .. }))), "{failed:?}");
        assert_eq!(store.bytes(), before, "{format:?}: all or nothing");
        assert!(edit(&mut store, |v| save(v, "", "Bad.Name", &[1])).is_err());
        let failed = edit(&mut store, |v| (0..78).try_for_each(|i| save(v, "", &format!("F{i}"), &[1])));
        assert_eq!(failed, Err(AdfsError::DirectoryFull("$".to_string()).into()));
        assert_eq!(store.bytes(), before);
    }
}

/// L format's old directories: access in the names' top bits, as RISC
/// OS writes them, ASCII names only, and 47 entries.
#[test]
fn old_directories() {
    let mut store = blank(FloppyFormat::L);
    edit(&mut store, |v| {
        v.make_directory("Sub", &[], date::now())?;
        v.save(&[1, 2], "Top", &[], 0x8000, 0x8000, 0x07)
    })
    .unwrap();
    // As RISC OS 3.11's *CDir and *Save left them: "Sub" with D in the
    // fourth byte's top bit (its terminator), "Top" with R, W and L.
    let root = &store.bytes()[0x200..0x700];
    assert_eq!(root[5..9], [0x53, 0x75, 0x62, 0x8D]);
    assert_eq!(root[31..35], [0xD4, 0xEF, 0xF0, 0x0D]);
    assert_eq!(root[30], root[0], "an entry's sequence number is the directory's when it changed");
    assert_eq!(&root[1228..1234], b"Blank\r", "the root is named after the disc");
    let mut v = Volume::open(&mut store).unwrap();
    assert_eq!(problems(&mut v), NONE);
    assert_eq!(names(&mut v, ""), ["Sub", "Top"]);
    assert_eq!(v.entry("Top", &[]).unwrap().access(), "LWR/");
    assert_eq!(v.entry("Sub", &[]).unwrap().length, 1280);
    assert_eq!(v.title(&at("Sub")).unwrap(), "Sub");

    let accented = edit(&mut store, |v| save(v, "", "Caf\u{E9}", &[1]));
    assert_eq!(accented, Err(AdfsError::BadName("Caf\u{E9}".to_string()).into()));
    let host = HostFile {
        name: "My\u{A0}Notes".to_string(),
        load: 0,
        exec: 0,
        attributes: 0x03,
        data: Some(vec![7]),
        children: vec![],
    };
    edit(&mut store, |v| host.add(v, &at("Sub"))).unwrap();
    let mut v = Volume::open(&mut store).unwrap();
    assert_eq!(v.contents("My_Notes", &at("Sub")).unwrap(), [7], "a Mac space comes in as _");

    fn add<S: Store>(v: &mut Volume<S>, n: u8) -> arc_media::Result<()> {
        (0..n).try_for_each(|i| save(v, "Sub", &format!("F{i}"), &[i]))
    }
    let failed = edit(&mut store, |v| add(v, 47));
    assert_eq!(failed, Err(AdfsError::DirectoryFull("$.Sub".to_string()).into()));
    edit(&mut store, |v| add(v, 46)).unwrap();
    let mut v = Volume::open(&mut store).unwrap();
    assert_eq!(names(&mut v, "Sub").len(), 47);
    assert_eq!(v.contents("F45", &at("Sub")).unwrap(), [45]);
    assert_eq!(problems(&mut v), NONE);
}

/// ADFS numbers an L disc's sectors through side 0, then side 1; D, E
/// and F alternate sides track by track.
#[test]
fn floppy_sector_order() {
    let mut l = FloppyImage::blank(FloppyFormat::L, "L");
    let mut e = FloppyImage::blank(FloppyFormat::E, "E");
    FloppyStore::new(&mut l).write(16 * 256, &[0xAB]).unwrap();
    assert_eq!(l.read_sector(0, 1, 0).unwrap()[0], 0xAB);
    FloppyStore::new(&mut l).write(80 * 16 * 256, &[0xCD]).unwrap();
    assert_eq!(l.read_sector(1, 0, 0).unwrap()[0], 0xCD);
    FloppyStore::new(&mut e).write(5 * 1024, &[0xEF]).unwrap();
    assert_eq!(e.read_sector(1, 0, 0).unwrap()[0], 0xEF);
}

/// An image short of its second half (as some protected discs are):
/// what's there reads, and new files go only where sectors are.
#[test]
fn short_discs_only_use_whats_there() {
    for format in [FloppyFormat::E, FloppyFormat::D] {
        let bytes = blank_floppy(format, "Short");
        let geometry = detect(&bytes).geometry.unwrap();
        let image = FloppyImage::new(bytes[..400 << 10].to_vec(), geometry, None, false);
        let shared: SharedFloppy = image.into_shared();
        let store = || FloppyStore::new(shared.clone());
        assert_eq!(store().unreadable_areas(), [(400 << 10)..819_200], "{format:?}");
        let data = pattern(300_000, 7);
        edit(store(), |v| save(v, "", "Big", &data)).unwrap();
        let mut v = Volume::open(store()).unwrap();
        assert_eq!(v.contents("Big", &[]).unwrap(), data);
        assert_eq!(problems(&mut v), NONE);
        let failed = edit(store(), |v| save(v, "", "More", &[1; 150_000]));
        assert!(matches!(failed, Err(Error::Adfs(AdfsError::DiscFull { .. }))), "{format:?}: {failed:?}");
    }
}

/// Real copy protected discs (JFD images, when present): they read, and
/// filling them leaves their protection tracks and files as they were.
#[test]
fn copy_protected_discs() {
    for (folder, disc) in [
        ("Holed Out!! (1989) (The Fourth Dimension) F1019900", "Holed Out!! (1989) (The Fourth Dimension) F1019901"),
        (
            "Stunt Racer 2000 (1993) (The Fourth Dimension) F1035100",
            "Stunt Racer 2000 (1993) (The Fourth Dimension) F1035102",
        ),
    ] {
        let Some(path) = local(&format!("discimages/{folder}/Discs/{disc}.jfd")) else { continue };
        let image = FloppyImage::open(&path, false).unwrap().into_shared();
        let geometry = image.lock().unwrap().geometry().clone();
        let store = || FloppyStore::new(image.clone());
        let unusable = store().unreadable_areas();
        assert!(!unusable.is_empty(), "{disc}");
        // Every track as the controller sees it, and every file.
        let tracks = || -> Vec<Vec<Vec<u8>>> {
            let image = image.lock().unwrap();
            let track = |t: usize| image.layout(t % 2, t / 2).iter().map(|h| image.read_data(h)).collect();
            (0..geometry.tracks * 2).map(track).collect()
        };
        let before = tracks();
        // All their free space is on protection tracks; deleting a file makes room.
        let mut v = Volume::open(store()).unwrap();
        assert_eq!(v.free_bytes(), 0, "{disc}");
        let mut original = files(&mut v);
        let biggest = original.iter().max_by_key(|(_, data)| data.len()).unwrap().0.clone();
        let (name, directory) = at(&biggest).split_last().map(|(n, d)| (n.clone(), d.to_vec())).unwrap();
        edit(store(), |v| {
            v.set_info(&name, &directory, SetInfo { attributes: Some(0x03), ..Default::default() })?;
            v.delete(&name, &directory, false)
        })
        .unwrap();
        original.remove(&biggest);
        let room = Volume::open(store()).unwrap().free_bytes();
        assert!(room > 20_000, "{disc}");
        let mut added = 0;
        let full = loop {
            match edit(store(), |v| save(v, "", &format!("Add{added}"), &[added as u8; 9_000])) {
                Ok(_) => added += 1,
                Err(e) => break e,
            }
        };
        assert!(matches!(full, Error::Adfs(AdfsError::DiscFull { .. } | AdfsError::DirectoryFull(_))), "{full}");
        let mut v = Volume::open(store()).unwrap();
        assert_eq!(added, (room - v.free_bytes()) / 9_216, "{disc}: the room went on new files");
        assert!(v.free_bytes() < 9_216 * 2, "{disc}: filled");
        assert_eq!(problems(&mut v), NONE, "{disc}");
        for i in 0..added {
            let e = v.entry(&format!("Add{i}"), &[]).unwrap();
            assert_eq!(v.contents(&e.name, &[]).unwrap(), [i as u8; 9_000]);
            for x in v.extents(e.address, e.length).unwrap() {
                let clear = unusable.iter().all(|a| x.start + x.count <= a.start || x.start >= a.end);
                assert!(clear, "{disc}: Add{i} is on a protection track");
            }
        }
        let mut now = files(&mut v);
        now.retain(|path, _| original.contains_key(path));
        assert!(now == original, "{disc}: the files are as they were");
        // The odd tracks are as they were. (Tracks alternate sides, on these.)
        let after = tracks();
        let track = (geometry.sectors_per_track * geometry.sector_size) as i64;
        for t in unusable.iter().flat_map(|a| a.start / track..a.end / track) {
            assert!(after[t as usize] == before[t as usize], "{disc}: logical track {t}");
        }
    }
}

/// Repton 3's map ends with an empty free area, which RISC OS ignores.
#[test]
fn empty_free_areas() {
    let Some(path) = local("discimages/adfs_Repton_3.adf") else { return };
    let image = FloppyImage::open(&path, false).unwrap().into_shared();
    let store = || FloppyStore::new(image.clone());
    let mut v = Volume::open(store()).unwrap();
    let mut expected = files(&mut v);
    assert!(!expected.is_empty());
    // It's full, so a rename: the map (a new disc ID) and root rewritten.
    let first = v.entries(&[]).unwrap().into_iter().find(|e| !e.is_directory()).unwrap().name;
    edit(store(), |v| v.rename(&first, &[], "Renamed")).unwrap();
    let mut v = Volume::open(store()).unwrap();
    assert_eq!(problems(&mut v), NONE);
    let data = expected.remove(&first).unwrap();
    expected.insert("Renamed".to_string(), data);
    assert!(files(&mut v) == expected);
}

#[test]
fn filling_and_freeing_fragments_the_new_map() {
    let mut store = blank(FloppyFormat::E);
    // Alternate sizes, delete every other one, then fit one bigger than any gap.
    edit(&mut store, |v| (0..20).try_for_each(|i| save(v, "", &format!("F{i}"), &[i; 30_000]))).unwrap();
    edit(&mut store, |v| (0..20).step_by(2).try_for_each(|i| v.delete(&format!("F{i}"), &[], false))).unwrap();
    let free = Volume::open(&mut store).unwrap().free_bytes();
    let spread: Vec<u8> = (0..300_000).map(|i| (i / 7) as u8).collect();
    edit(&mut store, |v| save(v, "", "Spread", &spread)).unwrap();
    let mut v = Volume::open(&mut store).unwrap();
    assert_eq!(problems(&mut v), NONE);
    assert_eq!(v.contents("Spread", &[]).unwrap(), spread);
    let e = v.entry("Spread", &[]).unwrap();
    assert!(v.extents(e.address, e.length).unwrap().len() > 1, "in several fragments");
    assert_eq!(free - v.free_bytes(), 300_032, "whole sectors");
    for i in (1..20).step_by(2) {
        assert_eq!(v.contents(&format!("F{i}"), &[]).unwrap(), [i; 30_000]);
    }
    let read = read_disc(store.bytes()).unwrap().items;
    assert!(read.iter().find(|i| i.path == ["Spread"]).unwrap().data == spread);
}

#[test]
fn undo() {
    let mut store = blank(FloppyFormat::E);
    edit(&mut store, |v| save(v, "", "One", &[1, 2, 3])).unwrap();
    let change = edit(&mut store, |v| {
        v.delete("One", &[], false)?;
        save(v, "", "Two", &[4, 5])
    })
    .unwrap();
    let undo = change.revert(&mut store).unwrap();
    let mut v = Volume::open(&mut store).unwrap();
    assert_eq!(names(&mut v, ""), ["One"]);
    assert_eq!(problems(&mut v), NONE);
    undo.revert(&mut store).unwrap();
    assert_eq!(names(&mut Volume::open(&mut store).unwrap(), ""), ["Two"], "and redo");
    // Not once something else has changed it.
    edit(&mut store, |v| save(v, "", "Three", &[6])).unwrap();
    assert_eq!(undo.revert(&mut store), Err(AdfsError::ChangedSince.into()));
}

/// Every disc there is to hand reads without a problem.
#[test]
fn real_discs_check_out() {
    let Some(folder) = local("top25") else { return };
    let mut count = 0;
    for name in std::fs::read_dir(folder).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()) {
        if name.ends_with(".adf") {
            let mut v = Volume::open(disc(&name).unwrap()).unwrap();
            assert_eq!(problems(&mut v), NONE, "{name}");
            assert!(!files(&mut v).is_empty(), "{name}");
            count += 1;
        }
    }
    println!("checked {count}");
}

#[test]
fn real_e_disc() {
    let Some(mut store) = disc("Zarch (1987)(Superior Software).adf") else { return };
    let mut v = Volume::open(&mut store).unwrap();
    assert_eq!(v.format_name(), "ADFS E");
    assert_eq!(v.disc_name(), "Zarch");
    assert_eq!(problems(&mut v), NONE);
    let before = files(&mut v);
    assert!(!before.is_empty());
    edit(&mut store, |v| {
        save(v, "!Zarch", "Added", &[7; 12_345])?;
        v.set_disc_name("Zarch2")?;
        v.set_boot_option(2);
        Ok(())
    })
    .unwrap();
    let mut v = Volume::open(&mut store).unwrap();
    assert_eq!(problems(&mut v), NONE);
    assert_eq!(v.disc_name(), "Zarch2");
    assert_eq!(v.boot_option(), 2);
    let mut after = files(&mut v);
    assert_eq!(after.remove("!Zarch.Added").unwrap(), [7; 12_345]);
    assert!(after == before, "everything else as it was");
}

#[test]
fn real_d_disc() {
    let Some(mut store) = disc("Pacmania (1991)(Krisalis).adf") else { return };
    let mut v = Volume::open(&mut store).unwrap();
    assert_eq!(v.format_name(), "ADFS D");
    assert_eq!(problems(&mut v), NONE);
    let mut expected = files(&mut v);
    let first = v.entries(&[]).unwrap().into_iter().find(|e| !e.is_directory() && !e.is_locked()).unwrap().name;
    edit(&mut store, |v| {
        save(v, "", "Added", &[3; 5000])?;
        v.delete(&first, &[], false)
    })
    .unwrap();
    let mut v = Volume::open(&mut store).unwrap();
    assert_eq!(problems(&mut v), NONE);
    let mut after = files(&mut v);
    assert_eq!(after.remove("Added").unwrap(), [3; 5000]);
    expected.remove(&first);
    assert!(after == expected);
}

#[test]
fn real_f_disc() {
    let Some(mut store) = disc("Stunt Racer 2000 (1994)(Fourth Dimension)(RPC compatible).adf") else { return };
    let mut v = Volume::open(&mut store).unwrap();
    assert_eq!(v.format_name(), "ADFS F");
    assert_eq!(v.disc_name(), "SR2KComp");
    assert_eq!(problems(&mut v), NONE);
    let before = files(&mut v);
    let blob = pattern(120_000, 31);
    edit(&mut store, |v| {
        v.make_directory("Extra", &[], date::now())?;
        save(v, "Extra", "Blob", &blob)?;
        v.set_disc_name("SR2K")
    })
    .unwrap();
    let mut v = Volume::open(&mut store).unwrap();
    assert_eq!(problems(&mut v), NONE);
    assert_eq!(v.disc_name(), "SR2K");
    let mut after = files(&mut v);
    assert_eq!(after.remove("Extra.Blob").unwrap(), blob);
    assert!(after == before);
    // The boot block's copy of the disc record follows the map's.
    let boot = store.read(0xC00, 0x200).unwrap();
    assert_eq!(&boot[0x1C0 + 22..0x1C0 + 26], b"SR2K");
    assert_eq!(checksum(&boot), boot[0x1FF]);
}

#[test]
fn old_map_hard_disc() {
    for g in [HardDiscGeometry::st506(615, 4), HardDiscGeometry::new(977, 5, 17, 512)] {
        let dir = Temp::new();
        let path = dir.path("edit.hdf");
        let items = [
            Item::typed(at("Games.Notes"), vec![1; 300], 0xFFF, date::now()),
            Item::typed(at("zeta"), vec![1, 2, 3], 0xFFD, date::now()),
        ];
        create(&path, g, "Base", &items, &[], 0).unwrap();
        let mut store = FileStore::open(&path, g.sector_size, true).unwrap();
        edit(&mut store, |v| {
            v.delete("Notes", &at("Games"), false)?;
            save(v, "Games", "Big", &[5; 70_000])?;
            v.rename("zeta", &[], "Zeta2")
        })
        .unwrap();
        let mut v = Volume::open(store).unwrap();
        assert_eq!(v.format_name(), "Old-map hard disc");
        assert_eq!(v.disc_name(), "Base");
        assert_eq!(problems(&mut v), NONE);
        let expected = Files::from([("Games.Big".to_string(), vec![5; 70_000]), ("Zeta2".to_string(), vec![1, 2, 3])]);
        assert!(files(&mut v) == expected);
        assert_eq!(contents(&path).unwrap().files.len(), 2, "the hard disc writer agrees");
    }
}

// MARK: The host's files

#[test]
fn host_files_come_in_typed() {
    let dir = Temp::new();
    dir.write("!Game/!Run", "Run <Obey$Dir>.!RunImage\n");
    dir.write("!Game/Sprites,ff9", [1, 2, 3]);
    dir.write("!Game/Code,00008000-0000801c", [4]);
    dir.write("!Game/Prog.bas", "10 PRINT \"HI\"\n20 END\n");
    dir.write("!Game/Read Me.txt", "Read me\n");
    dir.write("!Game/odd.thing", [5, 6]);
    dir.write("!Game/ELITE", [7]);
    dir.write("!Game/ELITE.inf", "$.ELITE     FF1900 FF8023 000001 L\n");
    dir.write("!Game/.DS_Store", [8]);
    dir.write("!Game/AVeryLongFileName", [9]);

    let host = HostFile::read(&dir.path("!Game")).unwrap().unwrap();
    assert_eq!(host.file_count(), 8);
    let mut store = blank(FloppyFormat::E);
    edit(&mut store, |v| host.add(v, &[])).unwrap();
    let mut v = Volume::open(store).unwrap();
    assert_eq!(problems(&mut v), NONE);
    let game = at("!Game");
    let found: BTreeSet<String> = names(&mut v, "!Game").into_iter().collect();
    let expected = ["!Run", "Sprites", "Code", "Prog", "Read\u{A0}Me", "odd/thing", "ELITE", "AVeryLongF"];
    assert_eq!(found, expected.map(str::to_string).into());
    let mut entry = |name: &str| v.entry(name, &game).unwrap();
    assert_eq!(entry("!Run").file_type(), Some(0xFEB));
    assert_eq!(entry("Sprites").file_type(), Some(0xFF9));
    assert_eq!((entry("Code").load, entry("Code").exec), (0x8000, 0x801C));
    assert_eq!(entry("Prog").file_type(), Some(0xFFB));
    assert_eq!(entry("Read\u{A0}Me").file_type(), Some(0xFFF));
    assert_eq!(entry("odd/thing").file_type(), Some(0xFFD));
    assert_eq!(entry("ELITE").load, 0xFFFF_1900);
    assert!(entry("ELITE").is_locked());
    assert!(basic::is_program(&v.contents("Prog", &game).unwrap()), "tokenised");

    // Out again, and back: the same.
    let out = dir.path("out");
    let e = v.entry("!Game", &[]).unwrap();
    export(&e, &mut v, &[], &out).unwrap();
    let names: BTreeSet<_> =
        std::fs::read_dir(&out).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    for name in ["!Run,feb", "Sprites,ff9", "Code,00008000-0000801c", "Read Me,fff", "odd.thing,ffd"] {
        assert!(names.contains(name), "{names:?}");
    }
    let again = HostFile::read(&out).unwrap().unwrap();
    let mut store2 = blank(FloppyFormat::D);
    edit(&mut store2, |v| again.add(v, &[])).unwrap();
    let mut v2 = Volume::open(store2).unwrap();
    let info = |v: &mut Volume<MemoryStore>, path: &str| -> Vec<(String, u32, u32)> {
        v.entries(&at(path)).unwrap().into_iter().map(|e| (e.name, e.load, e.exec)).collect()
    };
    assert_eq!(info(&mut v2, "out"), info(&mut v, "!Game"));
    assert_eq!(files(&mut v2).len(), 8);
}

#[test]
fn file_type_names() {
    assert_eq!(file_type_name(0xFFF), "Text");
    assert_eq!(file_type_name(0x123), "&123");
    assert_eq!(file_type_named("basic"), Some(0xFFB));
    assert_eq!(file_type_named("&ff9"), Some(0xFF9));
    assert_eq!(file_type_named("1A"), Some(0x01A));
    assert_eq!(file_type_named("nonsense"), None);
}
