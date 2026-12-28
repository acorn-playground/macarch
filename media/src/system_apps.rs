//! The two applications a RISC OS 3.1 hard disc needs in its root directory,
//! set up as Acorn's own were (their 0.56 !System and 0.58 !Scrap, from
//! January 1992), but written for MacArch: the files, help text and icons
//! here are new, not copied from Acorn's discs.
//!
//! - !System holds modules that applications share, in !System.Modules.
//!   Applications find them through System:Modules (System$Path), and
//!   installers such as Acorn C/C++'s add theirs to <System$Dir>.Modules.
//! - !Scrap is where applications put a document while passing it to
//!   another (Wimp$Scrap) and keep other temporary files (Wimp$ScrapDir).
//!
//! Neither ROM sets these variables; the Filer runs each application's
//! !Boot the first time it shows the directory holding it. As with Acorn's,
//! !Boot only sets a variable that isn't already set, so the first !System
//! or !Scrap seen is the one used; double-clicking one (its !Run) makes it
//! the one used.

use crate::adfs::Item;
use crate::date::Timestamp;

/// The files and (empty) directories, under !System and !Scrap.
pub fn items(date: Timestamp) -> (Vec<Item>, Vec<Vec<String>>) {
    let path = |app: &str, name: &str| vec![app.to_string(), name.to_string()];
    let text = |app: &str, name: &str, s: &str| Item::typed(path(app, name), s.as_bytes().to_vec(), 0xFFF, date);
    let obey = |app: &str, name: &str, s: &str| Item::typed(path(app, name), s.as_bytes().to_vec(), 0xFEB, date);
    let sprites = |app: &str, name: &str, mode: u32, rows: &[Row]| {
        Item::typed(path(app, name), sprite_file(&app.to_lowercase(), mode, rows), 0xFF9, date)
    };
    let (system, scrap) = (picture(system_icon), picture(scrap_icon));
    let items = vec![
        obey("!System", "!Boot", SYSTEM_BOOT),
        obey("!System", "!Run", SYSTEM_RUN),
        text("!System", "!Help", SYSTEM_HELP),
        sprites("!System", "!Sprites", 12, &half_height(&system)),
        sprites("!System", "!Sprites22", 20, &system),
        obey("!Scrap", "!Boot", SCRAP_BOOT),
        obey("!Scrap", "!Run", SCRAP_RUN),
        text("!Scrap", "!Help", SCRAP_HELP),
        sprites("!Scrap", "!Sprites", 12, &half_height(&scrap)),
        sprites("!Scrap", "!Sprites22", 20, &scrap),
    ];
    (items, vec![path("!System", "Modules"), path("!Scrap", "ScrapDir")])
}

const SYSTEM_BOOT: &str = r#"| !System: modules shared by applications, in System:Modules.
| The first !System the Filer sees is used; double-click another to use it.
IconSprites <Obey$Dir>.!Sprites
If "<System$Dir>" = "" Then Set System$Dir <Obey$Dir>
If "<System$Path>" = "" Then Set System$Path <System$Dir>.
"#;

const SYSTEM_RUN: &str = r#"| !System: use this one for System:Modules.
IconSprites <Obey$Dir>.!Sprites
Set System$Dir <Obey$Dir>
Set System$Path <System$Dir>.
"#;

const SCRAP_BOOT: &str = r#"| !Scrap: where applications put files they pass to each other.
| The first !Scrap the Filer sees is used; double-click another to use it.
IconSprites <Obey$Dir>.!Sprites
If "<Wimp$ScrapDir>" = "" Then Set Wimp$ScrapDir <Obey$Dir>.ScrapDir
If "<Wimp$Scrap>" = "" Then Set Wimp$Scrap <Wimp$ScrapDir>.ScrapFile
"#;

const SCRAP_RUN: &str = r#"| !Scrap: use this one for files passed between applications.
IconSprites <Obey$Dir>.!Sprites
Set Wimp$ScrapDir <Obey$Dir>.ScrapDir
Set Wimp$Scrap <Wimp$ScrapDir>.ScrapFile
"#;

const SYSTEM_HELP: &str = r#"!System
=======

!System holds the relocatable modules that applications share, in
its Modules directory. Applications load them from there when they
need them: you don't need to do anything, except let the Filer see
!System once after you switch on, by opening the directory that
holds it.

If an application says "Filing system or path System: not present",
open the directory holding !System and try again.

If an application says it needs a later version of a module, that
module isn't in !System.Modules, or is older than it needs. Installers
(Acorn C/C++'s, for example) copy their modules in for you.

If there is more than one !System, the first one the Filer sees is
used. Double-click a !System to use that one instead.
"#;

const SCRAP_HELP: &str = r#"!Scrap
======

!Scrap is where applications keep a document while passing it to
another application, and where some keep other temporary files.
Let the Filer see it once after you switch on, by opening the
directory that holds it.

If an application says it can't transfer a file and suggests setting
Wimp$Scrap, open the directory holding !Scrap and try again.

!Scrap must be somewhere applications can write: not on a
write-protected floppy disc. If there is more than one !Scrap, the
first one the Filer sees is used. Double-click a !Scrap to use that
one instead.
"#;

// The icons, 34 by 34 square pixels in the Wimp's 16 colours (0 white,
// 1-6 greys, 7 black, 8 dark blue, 9 yellow, 10 green, 11 red, 12 cream,
// 13 dark green, 14 orange, 15 light blue).
// !Sprites (mode 12, for standard monitors) keeps every other row.

const SIDE: usize = 34;

/// Wimp colours; None is transparent.
type Row = [Option<u8>; SIDE];

fn picture(pixel: fn(usize, usize) -> Option<u8>) -> Vec<Row> {
    (0..SIDE).map(|y| std::array::from_fn(|x| pixel(x, y))).collect()
}

/// A chip: a black package with grey legs above and below, a notch at
/// one corner and a white mark.
fn system_icon(x: usize, y: usize) -> Option<u8> {
    if (5..=28).contains(&x) && (9..=24).contains(&y) {
        if x == 5 || x == 28 || y == 9 || y == 24 {
            return Some(6); // edge
        }
        if x - 5 + y - 9 < 4 {
            return Some(4); // the notch
        }
        let mark = (12..=16).contains(&y) && (14..=19).contains(&x);
        return Some(if mark && (y == 12 || y == 16 || x == 14 || x == 19) { 0 } else { 7 });
    }
    let leg = (7..=26).contains(&x) && (x - 7) % 4 < 2;
    (leg && ((4..=8).contains(&y) || (25..=29).contains(&y))).then_some(2)
}

/// A sheet of paper, its top right corner turned down, with lines of writing.
fn scrap_icon(x: usize, y: usize) -> Option<u8> {
    const LEFT: usize = 6;
    const RIGHT: usize = 27;
    const TOP: usize = 2;
    const BOTTOM: usize = 31;
    const FOLD: usize = 8;
    if !(LEFT..=RIGHT).contains(&x) || !(TOP..=BOTTOM).contains(&y) {
        return None;
    }
    let row = y - TOP;
    let cut = RIGHT - FOLD + row; // the fold's diagonal, at this row
    if row < FOLD && x > cut {
        return None; // above the fold: no paper
    }
    if row < FOLD && x == cut {
        return Some(7);
    }
    if row == FOLD && x >= RIGHT - FOLD {
        return Some(7); // the flap's lower edge
    }
    if row < FOLD && x > RIGHT - FOLD && x < cut {
        return Some(2); // the turned-down flap
    }
    if x == LEFT || x == RIGHT || y == TOP || y == BOTTOM || (row < FOLD && x == RIGHT - FOLD) {
        return Some(7);
    }
    let line_end = RIGHT - 2 - if y % 2 == 0 { 5 } else { 0 };
    let writing = row > FOLD + 1 && y < BOTTOM - 2 && row.is_multiple_of(3) && x > LEFT + 2 && x < line_end;
    Some(if writing { 4 } else { 0 })
}

/// Every other row, for rectangular-pixel modes such as mode 12.
fn half_height(rows: &[Row]) -> Vec<Row> {
    rows.iter().step_by(2).copied().collect()
}

/// A sprite file (a sprite area without its first word) holding one
/// 16-colour sprite with a mask, in `mode`.
fn sprite_file(name: &str, mode: u32, rows: &[Row]) -> Vec<u8> {
    const HEADER: usize = 44;
    let words = (SIDE * 4).div_ceil(32);
    let (mut image, mut mask) = (vec![], vec![]);
    for row in rows {
        let (mut i, mut m) = (vec![0u8; words * 4], vec![0u8; words * 4]);
        for (x, colour) in row.iter().enumerate() {
            if let Some(c) = colour {
                let shift = x % 2 * 4;
                i[x / 2] |= c << shift;
                m[x / 2] |= 0xF << shift;
            }
        }
        image.append(&mut i);
        mask.append(&mut m);
    }
    let size = HEADER + image.len() + mask.len();
    let mut out: Vec<u8> = vec![];
    let word = |out: &mut Vec<u8>, v: usize| out.extend_from_slice(&(v as u32).to_le_bytes());
    // The area's header: one sprite, the first at 16, and the end.
    [1, 16, 16 + size].into_iter().for_each(|v| word(&mut out, v));
    word(&mut out, size);
    let mut padded = [0; 12];
    padded[..name.len()].copy_from_slice(name.as_bytes());
    out.extend_from_slice(&padded);
    [words - 1, rows.len() - 1, 0, (SIDE * 4 - 1) % 32, HEADER, HEADER + image.len(), mode as usize]
        .into_iter()
        .for_each(|v| word(&mut out, v));
    out.append(&mut image);
    out.append(&mut mask);
    out
}
