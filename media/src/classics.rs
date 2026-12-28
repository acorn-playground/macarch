//! The Archimedes Classics: a Top 25 of Archimedes games, each with the
//! discs it comes on (from the Archimedes Archive, arcarc.top), the machine
//! it plays on and how it's started, so playing one boots into the game.
//! The catalogue is data (the app bundles classics.json); MacArch never
//! downloads the discs itself. (After MacBeeb's BBC Micro Classics.)
//!
//! Starting one is the machine's (it has to watch the screen); what it
//! looks for is here.

use crate::model::MachineModel;
use crate::text;
use serde::{Deserialize, Deserializer, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalogue {
    pub version: i64,
    pub source: String,
    pub archive: Archive,
    /// In rank order.
    pub games: Vec<Game>,
}

impl Catalogue {
    pub fn parse(json: &[u8]) -> Result<Catalogue, serde_json::Error> {
        let mut c: Catalogue = serde_json::from_slice(json)?;
        c.games.sort_by_key(|g| g.rank);
        Ok(c)
    }

    pub fn game(&self, id: &str) -> Option<&Game> {
        self.games.iter().find(|g| g.id == id)
    }

    /// The game a disc (or archive) is, and which of its discs, by SHA-256
    /// (hex). Only the digest identifies a disc; names are hints.
    pub fn disc_with_digest(&self, digest: &str) -> Option<(&Game, usize)> {
        let digest = digest.to_lowercase();
        self.games.iter().find_map(|g| Some((g, g.discs.iter().position(|d| d.sha256 == digest)?)))
    }
}

/// The archive the discs come from: the special book at the end of the shelf.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Archive {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub pitch: String,
    pub about: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Game {
    /// Stable, and its cover's name: "zarch" (Covers/zarch.jpg).
    pub id: String,
    pub rank: i64,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edition_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authors: Option<String>,
    pub description: String,
    /// Something the player needs to know to get going (a code sheet, a
    /// click on the icon bar).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// The game's folder in the archive, listing its files.
    #[serde(rename = "archivePageURL")]
    pub archive_page_url: String,
    pub machine: Machine,
    /// In the order they're asked for; the first goes in drive 0.
    pub discs: Vec<Disc>,
    pub start: Start,
    /// It loads onto the icon bar and waits there: its icon's clicked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub click_icon_bar: Option<bool>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DiscKind {
    /// A floppy image (ADFS, JFD or HFE).
    #[default]
    Floppy,
    /// A ZIP of the game's files, which become a hard disc.
    HardDiscArchive,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Disc {
    /// "Disc 1", "Maps disc".
    pub label: String,
    pub file_name: String,
    pub url: String,
    #[serde(deserialize_with = "lowercase")]
    pub sha256: String,
    pub byte_count: i64,
    #[serde(default)]
    pub kind: DiscKind,
    /// The ADFS disc name, which the game's run by (so <Obey$Dir> stays
    /// with this disc when another goes in) and which prompts for it name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disc_name: Option<String>,
}

fn lowercase<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(String::deserialize(d)?.to_lowercase())
}

/// The machine a game's set up as when it's played.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Machine {
    pub model: MachineModel,
    #[serde(rename = "ramKB")]
    pub ram_kb: usize,
    /// RISC OS versions it runs on, best first: "RISC OS 3", "RISC OS 2".
    pub roms: Vec<String>,
    /// For people: "Acorn A3000, 2 MB, RISC OS 2 or 3".
    pub summary: String,
}

/// How a game's started once the desktop's up.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Start {
    /// An application, as a double-click in the Filer starts it. On a hard
    /// disc game it's on drive 4. `open_directory` opens the disc's window
    /// first, so the Filer sees its !System.
    #[serde(rename_all = "camelCase")]
    Run {
        #[serde(rename = "run")]
        application: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        open_directory: bool,
    },
    /// Commands at the desktop's command line (F12), one per line.
    Command {
        #[serde(rename = "command")]
        text: String,
    },
}

impl Game {
    /// The floppies (not a hard disc built from an archive).
    pub fn floppies(&self) -> impl Iterator<Item = &Disc> {
        self.discs.iter().filter(|d| d.kind == DiscKind::Floppy)
    }

    /// What's typed at the command line (after F12) to start it: an empty
    /// line at the end takes the command line away again, back to the
    /// desktop, where a Filer_Run starts. RISC OS 2 has no Filer_Run, so
    /// there the application's run from the command line.
    pub fn command_line(&self, risc_os_2: bool) -> String {
        let (application, open) = match &self.start {
            Start::Command { text } if text.ends_with('\n') => return text.clone(),
            Start::Command { text } => return format!("{text}\n"),
            Start::Run { application, open_directory } => (application, *open_directory),
        };
        let name = self.floppies().next().and_then(|d| d.disc_name.as_deref());
        let drive = match name {
            _ if self.discs.first().is_some_and(|d| d.kind == DiscKind::HardDiscArchive) => "4",
            // By name, as the Filer does, so <Obey$Dir> doesn't follow
            // drive 0 to the next disc.
            Some(name) if self.floppies().count() > 1 => name,
            _ => "0",
        };
        let window = if open { format!("Filer_OpenDir ADFS::{drive}.$\n") } else { String::new() };
        let run = if risc_os_2 { "Run" } else { "Filer_Run" };
        format!("{window}{run} ADFS::{drive}.$.{application}\n\n")
    }
}

/// What follows "insert disc" (or "insert the disk") in text.
fn after_insert(s: &str) -> Option<&str> {
    // Past some spaces, if there are any.
    let spaces = |s: &'_ str| -> Option<usize> { Some(s.len() - s.trim_start().len()).filter(|&n| n > 0) };
    s.match_indices("insert").find_map(|(at, word)| {
        let s = &s[at + word.len()..];
        let s = &s[spaces(s)?..];
        let the = s.strip_prefix("the").and_then(|s| Some(&s[spaces(s)?..])).unwrap_or(s);
        let rest = the.strip_prefix("disc").or_else(|| the.strip_prefix("disk"))?;
        (!rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')).then_some(rest)
    })
}

/// Which disc text asks for, if it does: "Please insert Disk Two",
/// "insert disc 2", or a disc's name ("Please insert disc 'Planets'").
pub fn requested_disc<'a>(text: &str, discs: impl IntoIterator<Item = &'a Disc>) -> Option<usize> {
    const NUMBERS: [&str; 8] = ["one", "two", "three", "four", "five", "six", "seven", "eight"];
    let discs: Vec<&Disc> = discs.into_iter().collect();
    let lower = text.to_lowercase();
    let rest = text::first_characters(after_insert(&lower)?, 40);
    let words = rest.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty());
    let words: Vec<&str> = words.take(3).collect();
    if let Some(first) = words.first()
        && let Some(n) = (1..=8).find(|n| *first == NUMBERS[n - 1] || *first == n.to_string())
        && n <= discs.len()
    {
        return Some(n - 1);
    }
    discs.iter().position(|d| d.disc_name.as_ref().is_some_and(|n| words.contains(&n.to_lowercase().as_str())))
}

/// Where a newly loaded application's icon is on RISC OS 3's icon bar
/// (in the desktop's default mode), as (x, y): the third icon from the
/// right, after the Task Manager's and the palette's. None until it's there.
pub fn new_icon_bar_icon(pixels: &[u32], width: usize, height: usize) -> Option<(usize, usize)> {
    // Inside the bar: below its top edge, above the icons' names.
    let band = 242..=258;
    if width <= 700 || height <= *band.end() || pixels.len() < width * height {
        return None;
    }
    let background = pixels[241 * width + 400];
    // The bar's right-hand end.
    let mut x = 400;
    while x < width - 1 && pixels[241 * width + x] == background {
        x += 1;
    }
    // Three icons, each ended by a gap of 4 pixels.
    let mut icons = 0;
    let mut right: Option<usize> = None;
    let mut gap = 0;
    for x in (200..=x - 2).rev() {
        if band.clone().any(|y| pixels[y * width + x] != background) {
            right = right.or(Some(x));
            gap = 0;
        } else if let Some(end) = right {
            gap += 1;
            if gap >= 4 {
                icons += 1;
                let start = x + gap;
                if icons == 3 {
                    return (end - start >= 7).then_some(((start + end) / 2, 250));
                }
                right = None;
            }
        }
    }
    None
}
