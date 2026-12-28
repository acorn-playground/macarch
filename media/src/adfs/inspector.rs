//! A read-only ADFS catalogue reader for `disk_inspect`. It is an inspection
//! convenience only; the emulated machine always reads discs through its
//! floppy controller.

use super::directory::{OLD_SIZE, SIZE};
use super::{le24, le32};
use crate::error::{MediaError, Result};
use crate::floppy::{self, DiscGeometry, FloppyImage};
use crate::{hfe, host, jfd, sha256, text};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportEntry {
    pub name: String,
    pub load: u32,
    pub exec: u32,
    pub length: u32,
    pub disc_address: u32,
    pub is_directory: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<ReportEntry>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub format: String,
    pub notes: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry: Option<DiscGeometry>,
    pub sha256: String,
    pub size: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disc_title: Option<String>,
    pub root: Vec<ReportEntry>,
    pub warnings: Vec<String>,
}

pub fn inspect_file(path: &str) -> Result<Report> {
    Ok(inspect(&host::contents(path).ok_or_else(|| MediaError::Unreadable(path.to_string()))?))
}

pub fn inspect(d: &[u8]) -> Report {
    let found = floppy::detect(d);
    let mut report = Report {
        format: found.format,
        notes: found.notes,
        geometry: found.geometry,
        sha256: sha256::hex(d),
        size: d.len(),
        directory_format: None,
        disc_title: None,
        root: vec![],
        warnings: vec![],
    };
    let track_level = match report.format.as_str() {
        "JFD" => jfd::load(d, None, true).and_then(|image| {
            let i = jfd::info(d)?;
            let mut warnings = vec![];
            if i.has_delta_data {
                warnings.push("image carries delta (written-data) tables, which are ignored".to_string());
            }
            let notes = format!(
                "; title \"{}\", {} of {} track sides formatted, {} sectors",
                i.title,
                i.formatted_tracks,
                i.tracks * 2,
                i.sectors
            );
            Ok((image, notes, warnings))
        }),
        "HFE" => hfe::load(d, None, true).and_then(|image| {
            let i = hfe::info(d)?;
            let mut notes = format!(
                "; {}, {} of {} track sides formatted, {} sectors",
                i.encoding,
                i.formatted_tracks,
                i.tracks * 2,
                i.sectors
            );
            if i.crc_errors > 0 {
                notes += &format!(", {} with CRC errors", i.crc_errors);
            }
            Ok((image, notes, vec![]))
        }),
        _ => {
            if report.geometry.is_some() {
                read_root(d, &mut report);
            }
            return report;
        }
    };
    match track_level {
        Err(e) => report.notes = e.to_string(),
        Ok((image, notes, warnings)) => {
            // Flatten the standard sectors to an ADF-ordered image and read
            // that. ADFS D/E occupies the first 80 tracks; extra tracks hold
            // protection.
            let flat = image.merged_image();
            let inner = inspect(&flat[..flat.len().min(819_200)]);
            report.directory_format = inner.directory_format;
            report.disc_title = inner.disc_title;
            report.root = inner.root;
            report.warnings = inner.warnings;
            report.notes += &notes;
            report.warnings.extend(non_standard_tracks(&image).into_iter().map(|t| format!("non-standard: {t}")));
            report.warnings.extend(warnings);
            report.geometry = Some(image.geometry().clone());
        }
    }
    report
}

fn read_root(d: &[u8], report: &mut Report) {
    let is_nick = |at: usize| d.len() > 0x805 && &d[at..at + 4] == b"Nick";
    if d.len() > 0x405 && &d[0x401..0x405] == b"Hugo" {
        let big = d.len() >= 819_200;
        let size = if big { SIZE } else { OLD_SIZE };
        report.directory_format = Some(
            if big { "old map, big 'Hugo' directories (ADFS D)" } else { "old map, 'Hugo' directories" }.to_string(),
        );
        report.root = read_old_directory(d, 0x400, size, 0, &mut report.warnings);
        if big {
            report.disc_title = Some(string(d, 0x400 + SIZE - 41 + 19, 19));
        }
    } else if is_nick(0x801) || is_nick(0x401) {
        report.directory_format = Some("new map, 'Nick' directories (ADFS E)".to_string());
        // The names only.
        let at = if is_nick(0x401) { 0x400 } else { 0x800 };
        let entries = d[at + 5..].chunks_exact(26).take(77).take_while(|e| e[0] != 0);
        report.root = entries.map(|e| entry(e, le24(e, 22), e[25] & 0x08 != 0)).collect();
        report
            .warnings
            .push("E-format fragment addresses are not resolved; listing root names only".to_string());
    } else {
        report.warnings.push("no recognisable ADFS root directory".to_string());
    }
}

/// Track sides whose layout differs from 5 x 1 KB sectors 0-4 (protection).
fn non_standard_tracks(image: &FloppyImage) -> Vec<String> {
    let mut out = vec![];
    for track in 0..image.geometry().tracks {
        for side in 0..2 {
            let l = image.layout(side, track);
            let standard = |(i, h): (usize, &floppy::SectorHeader)| {
                h.id as usize == i && h.size() == 1024 && !h.id_crc_error && !h.data_crc_error
            };
            if l.len() == 5 && l.iter().enumerate().all(standard) {
                continue;
            }
            let flag = |on: bool, s: &'static str| if on { s } else { "" };
            let sectors: Vec<String> = l
                .iter()
                .map(|h| {
                    format!(
                        "{}/{}{}{}{}",
                        h.id,
                        h.size(),
                        flag(h.id_crc_error, " idCRC"),
                        flag(h.data_crc_error, " dataCRC"),
                        flag(!h.double_density, " SD")
                    )
                })
                .collect();
            let what = if l.is_empty() { "unformatted".to_string() } else { sectors.join(", ") };
            out.push(format!("track {track} side {side}: {what}"));
        }
    }
    out
}

/// A name in a field of `n` bytes, without its top bits.
pub(crate) fn string(d: &[u8], o: usize, n: usize) -> String {
    let s: String =
        d.iter().skip(o).take(n).map(|c| c & 0x7F).take_while(|&c| c >= 0x20).map(|c| c as char).collect();
    text::trim(&s).to_string()
}

fn entry(e: &[u8], disc_address: u32, is_directory: bool) -> ReportEntry {
    let load = le32(e, 10);
    ReportEntry {
        name: string(e, 0, 10),
        load,
        exec: le32(e, 14),
        length: le32(e, 18),
        disc_address,
        is_directory,
        file_type: (load & 0xFFF0_0000 == 0xFFF0_0000).then(|| format!("{:03X}", load >> 8 & 0xFFF)),
        children: None,
    }
}

fn read_old_directory(d: &[u8], base: usize, size: usize, depth: usize, warnings: &mut Vec<String>) -> Vec<ReportEntry> {
    let Some(bytes) = d.get(base..base.saturating_add(size)) else {
        warnings.push(format!("directory at {base} beyond image"));
        return vec![];
    };
    let mut out = vec![];
    for e in bytes[5..size - 41].chunks_exact(26).take_while(|e| e[0] != 0) {
        // Big (2048-byte) directories keep attributes in byte 25; the
        // older 1280-byte ones in the top bit of the name's 4th character.
        let is_directory = if size == SIZE { e[25] & 0x08 != 0 } else { e[3] & 0x80 != 0 };
        let address = le24(e, 22) * 256;
        let mut found = entry(e, address, is_directory);
        if is_directory && depth < 6 {
            found.children = Some(read_old_directory(d, address as usize, size, depth + 1, warnings));
        }
        out.push(found);
    }
    out
}
