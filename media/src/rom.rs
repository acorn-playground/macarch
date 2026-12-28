//! A loaded operating system ROM image (contiguous, little-endian words).

use crate::error::{Error, Result, RomError};
use crate::host;
use crate::sha256;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RomImage {
    #[serde(skip)]
    pub data: Vec<u8>,
    pub sha256: String,
    pub version_string: String,
    pub sources: Vec<String>,
    pub layout_note: String,
}

impl RomImage {
    /// Loads from one file, several files, or a directory of files. Multiple
    /// files are combined in alphabetical order; if the result does not start
    /// with an ARM branch instruction, byte-interleaved chip sets (4 x 8-bit
    /// or 2 x 16-bit) are tried as well.
    pub fn load(paths: &[impl AsRef<str>]) -> Result<RomImage> {
        let mut files = vec![];
        for p in paths.iter().map(AsRef::as_ref) {
            if !host::exists(p) {
                return Err(RomError::NotFound(p.to_string()).into());
            }
            if host::is_directory(p) {
                let mut names = host::names(p)?;
                names.retain(|n| {
                    let l = n.to_lowercase();
                    !n.starts_with('.') && !l.ends_with(".txt") && !l.ends_with(".md")
                });
                names.sort();
                files.extend(names.iter().map(|n| host::join(p, n)));
            } else {
                files.push(p.to_string());
            }
        }
        if files.is_empty() {
            return Err(RomError::Empty.into());
        }
        let parts = files
            .iter()
            .map(|f| host::contents(f).ok_or_else(|| Error::from(RomError::NotFound(f.clone()))))
            .collect::<Result<Vec<_>>>()?;
        Self::build(&parts, files)
    }

    pub fn build(parts: &[Vec<u8>], sources: Vec<String>) -> Result<RomImage> {
        let concatenated = parts.concat();
        let size = concatenated.len();
        if size < 1024 {
            return Err(RomError::Invalid(format!("only {size} bytes")).into());
        }
        if size > 8 << 20 {
            return Err(RomError::Invalid(format!("{} MB is more than MEMC's 8 MB of ROM space", size >> 20)).into());
        }
        let note = match parts.len() {
            1 => "single image".to_string(),
            n => format!("{n} files concatenated in name order"),
        };
        let mut candidates = vec![(concatenated, note)];
        if parts.len() == 4 && parts.iter().all(|p| p.len() == parts[0].len()) {
            candidates.push((interleave(parts, 1), "4 x 8-bit chips byte-interleaved".to_string()));
        }
        if parts.len() == 2 && parts[0].len() == parts[1].len() {
            candidates.push((interleave(parts, 2), "2 x 16-bit chips interleaved".to_string()));
        }
        match candidates.into_iter().find(|(d, _)| looks_like_risc_os(d)) {
            Some((data, layout_note)) => Ok(RomImage {
                sha256: sha256::hex(&data),
                version_string: find_version(&data),
                data,
                sources,
                layout_note,
            }),
            None => Err(RomError::Invalid(format!(
                "first word is not an ARM branch in any recognised chip layout (size {size} bytes)"
            ))
            .into()),
        }
    }
}

/// Words made of `width` bytes from each part in turn.
pub(crate) fn interleave(parts: &[Vec<u8>], width: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(parts.iter().map(Vec::len).sum());
    for i in 0..parts[0].len() / width {
        for p in parts {
            out.extend_from_slice(&p[i * width..][..width]);
        }
    }
    out
}

/// The reset vector of an Arthur/RISC OS ROM is a branch (cond AL).
pub fn looks_like_risc_os(d: &[u8]) -> bool {
    let Some(w) = d.first_chunk().map(|w| u32::from_le_bytes(*w)) else { return false };
    w & 0xFF00_0000 == 0xEA00_0000 || w & 0xFFFF_F000 == 0xE59F_F000
}

/// Whether a version string names an operating system ROM: Acorn's,
/// or ArcLibre, the free one rebuilt from RISC OS's public sources.
pub fn is_os(version: &str) -> bool {
    ["RISC OS", "Arthur", "ArcLibre"].iter().any(|n| version.starts_with(n))
}

pub fn find_version(d: &[u8]) -> String {
    // The printable text from `at`, stopping before `end`.
    let text = |at: usize, end: usize| -> String {
        d[at..end.min(d.len())].iter().take_while(|b| (0x20..0x7F).contains(*b)).map(|&b| b as char).collect()
    };
    let numbered = |s: &str| s.starts_with(|c: char| c.is_ascii_digit());
    // ArcLibre says it's compatible with RISC OS 3.11, so it's told by
    // its *FX 0 title, which has the full release number ("ArcLibre
    // 0.10.0 (7 Dec 2026), compatible with RISC OS 3.11"), or failing
    // that its kernel's *Help title ("ArcLibre<tab>0.80 (28 Oct 2026)"),
    // whose two decimals can't tell 0.10 from 0.1. The *FX 0 title is
    // further into the kernel than the *Help one (about 128 KB in).
    let title = b"ArcLibre ";
    for i in 0..d.len().min(0x40000).saturating_sub(64) {
        if d[i..].starts_with(title) {
            let s = text(i + title.len(), i + 64);
            let s = s.split(',').next().unwrap_or("");
            if numbered(s) && s.ends_with(')') {
                return format!("ArcLibre {s}");
            }
        }
    }
    let help = b"ArcLibre\t";
    for i in 0..d.len().min(0x10000).saturating_sub(48) {
        if d[i..].starts_with(help) {
            let s = text(i + help.len(), i + 48);
            if numbered(&s) {
                return format!("ArcLibre {s}").trim().to_string();
            }
        }
    }
    for needle in ["RISC OS", "Arthur"] {
        for i in 0..d.len().saturating_sub(40).min(0x80000) {
            if d[i..].starts_with(needle.as_bytes()) {
                let s = text(i, i + 48);
                if s.len() > needle.len() + 2 && s.contains(|c: char| c.is_ascii_digit()) {
                    return s.trim().to_string();
                }
            }
        }
    }
    format!("unknown ({} KB)", d.len() / 1024)
}
