//! The two applications a RISC OS 3.1 hard disc needs in its root directory.
//! They are ArcLibre 0.11.0's (Apache-2.0), byte for byte: its
//! src/ArcLibre/system, with the icons tools/system_icons.py draws. ArcLibre
//! wrote them from the RISC OS 3 Programmer's Reference Manual; its
//! docs/provenance/independent-components.md has the details.
//!
//! - !System holds modules that applications share, in !System.Modules.
//!   Applications find them through System:Modules (System$Path), and
//!   installers such as Acorn C/C++'s add theirs to <System$Dir>.Modules.
//! - !Scrap is where applications put a document while passing it to
//!   another (Wimp$Scrap) and keep other temporary files (Wimp$ScrapDir).
//!
//! Neither ROM sets these variables; the Filer runs each application's
//! !Boot the first time it shows the directory holding it.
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
    let (system, scrap) = (picture(SYSTEM_ICON), picture(SCRAP_ICON));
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

const SYSTEM_BOOT: &str = include_str!("system_apps/System/!Boot");
const SYSTEM_RUN: &str = include_str!("system_apps/System/!Run");
const SYSTEM_HELP: &str = include_str!("system_apps/System/!Help");
const SCRAP_BOOT: &str = include_str!("system_apps/Scrap/!Boot");
const SCRAP_RUN: &str = include_str!("system_apps/Scrap/!Run");
const SCRAP_HELP: &str = include_str!("system_apps/Scrap/!Help");

// The icons, 34 by 34 square pixels: a hex digit for each of the Wimp's 16
// colours, or "." for transparent.
// !Sprites (mode 12, for standard monitors) keeps every other row.
const SYSTEM_ICON: &str = include_str!("system_apps/System/icon.txt");
const SCRAP_ICON: &str = include_str!("system_apps/Scrap/icon.txt");

const SIDE: usize = 34;

/// Wimp colours; None is transparent.
type Row = [Option<u8>; SIDE];

fn picture(icon: &str) -> Vec<Row> {
    let pixel = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    icon.lines().map(|line| std::array::from_fn(|x| pixel(line.as_bytes()[x]))).collect()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sha256;

    /// The sprite files are ArcLibre 0.11.0's own.
    #[test]
    fn icons_are_arc_libres() {
        for (name, icon, mode, expected) in [
            ("!system", SYSTEM_ICON, 12, "fadcecb64e466060ea5311d96fde0afeb8610fbd935c192cf6dfeb2b43c319c3"),
            ("!system", SYSTEM_ICON, 20, "de8f95f3e0aa1159a2b78c8940e0beb26a931b60b1054e538f9b1ab03ee56385"),
            ("!scrap", SCRAP_ICON, 12, "aa9aaae0b33c75ed8ba7caaf7a115cf3c2d7770c2dca23d6984d830ff539c7a0"),
            ("!scrap", SCRAP_ICON, 20, "d6b53df0709b124ea20bb799735e4300e90d4cd34b0fc160ad4a2c11fcccc5d5"),
        ] {
            let rows = picture(icon);
            assert_eq!(rows.len(), SIDE);
            let file = sprite_file(name, mode, &if mode == 12 { half_height(&rows) } else { rows });
            assert_eq!(sha256::hex(&file), expected, "{name} in mode {mode}");
        }
    }
}
