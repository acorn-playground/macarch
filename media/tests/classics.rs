//! The Archimedes Classics catalogue (Apps/MacArch/Resources/Classics):
//! its invariants, and the launcher's prompt reading.

mod common;

use arc_media::classics::{Catalogue, DiscKind, requested_disc};
use std::collections::HashSet;

fn catalogue() -> Catalogue {
    let json = std::fs::read(common::in_repository("Apps/MacArch/Resources/Classics/classics.json")).unwrap();
    Catalogue::parse(&json).unwrap()
}

#[test]
fn the_catalogue_is_a_top_25() {
    let c = catalogue();
    assert_eq!(c.games.iter().map(|g| g.rank).collect::<Vec<_>>(), (1..=25).collect::<Vec<_>>());
    assert_eq!(c.games.iter().map(|g| &g.id).collect::<HashSet<_>>().len(), 25, "IDs are distinct");
    assert_eq!(c.games[0].title, "Star Fighter 3000");
}

#[test]
fn every_disc_is_known_once_and_comes_from_the_archive() {
    let c = catalogue();
    let digests: Vec<_> = c.games.iter().flat_map(|g| g.discs.iter().map(|d| &d.sha256)).collect();
    assert_eq!(digests.iter().collect::<HashSet<_>>().len(), digests.len(), "no disc belongs to two games");
    for game in &c.games {
        assert!(!game.discs.is_empty(), "{}", game.id);
        assert!(game.archive_page_url.starts_with("https://arcarc.top/archive/Games/"), "{}", game.id);
        for disc in &game.discs {
            assert_eq!(disc.sha256.len(), 64, "{}: {}", game.id, disc.file_name);
            assert!(
                disc.url.starts_with(&game.archive_page_url),
                "{}: {} is in the game's folder",
                game.id,
                disc.file_name
            );
            assert_eq!(unescaped(disc.url.rsplit('/').next().unwrap()), disc.file_name);
            assert_eq!(c.disc_with_digest(&disc.sha256.to_uppercase()).unwrap().0.id, game.id);
        }
        let machine = &game.machine;
        assert!(machine.model.ram_choices().contains(&machine.ram_kb), "{}: {}K", game.id, machine.ram_kb);
        if game.discs.iter().any(|d| d.kind == DiscKind::HardDiscArchive) {
            assert!(machine.model.has_ide(), "{} needs a hard disc interface", game.id);
        }
    }
}

/// A URL's text without its %20s.
fn unescaped(s: &str) -> String {
    let mut parts = s.split('%');
    let mut out = parts.next().unwrap().as_bytes().to_vec();
    for p in parts {
        out.push(u8::from_str_radix(&p[..2], 16).unwrap());
        out.extend(&p.as_bytes()[2..]);
    }
    String::from_utf8(out).unwrap()
}

#[test]
fn covers() {
    let covers = common::root().join("Apps/MacArch/Resources/Covers");
    let c = catalogue();
    let missing: Vec<_> =
        c.games.iter().filter(|g| !covers.join(format!("{}.jpg", g.id)).exists()).map(|g| &g.id).collect();
    assert!(missing.is_empty(), "every Classic has its box art: {missing:?}");
}

#[test]
fn command_lines() {
    let c = catalogue();
    let line = |id| c.game(id).unwrap().command_line(false);
    assert_eq!(line("zarch"), "Filer_Run ADFS::0.$.!Zarch\n\n");
    assert_eq!(line("elite"), "Filer_OpenDir ADFS::0.$\nFiler_Run ADFS::0.$.!#lite\n\n");
    // Several discs: run by name, so <Obey$Dir> stays with disc 1.
    assert_eq!(line("nevryon"), "Filer_Run ADFS::WILDPARTY.$.!Nevryon\n\n");
    assert_eq!(line("lemmings"), "Filer_Run ADFS::4.$.!Lemmings\n\n");
}

#[test]
fn prompts_for_discs() {
    let c = catalogue();
    let asked = |id, text| requested_disc(text, c.game(id).unwrap().floppies());
    assert_eq!(asked("stuntracer2000", "Loading... Please insert Disk Two and click"), Some(1));
    assert_eq!(asked("stuntracer2000", "Please insert disc 2"), Some(1));
    assert_eq!(asked("stuntracer2000", "Please insert disc 3"), None, "there's no disc 3");
    assert_eq!(asked("apocalypse", "Please insert disc 'Planets'"), Some(1));
    assert_eq!(asked("apocalypse", "Please insert disc :Apocalypse"), Some(0));
    assert_eq!(asked("apocalypse", "Insert coin"), None);
}
