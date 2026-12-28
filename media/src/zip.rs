//! Reads ZIP archives (stored, deflated and imploded members), including
//! the Acorn extra field ("AC", 0x4341) that RISC OS archivers such as
//! SparkFS use to keep a file's load and execution addresses and attributes:
//!
//! ```text
//! +0 "ARC0"  +4 load address  +8 execution address  +12 attributes
//! ```
//!
//! Written from the PKWARE APPNOTE layout: the end of central directory
//! record, then one central directory header per member, each pointing at
//! a local header followed by the member's data.

mod implode;

use crate::date::{self, Timestamp};
use crate::error::{MediaError, Result};
use crate::{text, zlib};

#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub path: String,
    pub data: Vec<u8>,
    pub is_directory: bool,
    /// From the Acorn extra field, when present.
    pub load: Option<u32>,
    pub exec: Option<u32>,
    pub attributes: Option<u32>,
    pub modified: Timestamp,
}

pub fn is_zip(d: &[u8]) -> bool {
    d.starts_with(b"PK\x03\x04")
}

fn bad(s: impl std::fmt::Display) -> MediaError {
    MediaError::UnsupportedFormat(format!("zip: {s}"))
}

fn u16(d: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([d[o], d[o + 1]])
}

fn u32(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}

/// The `n` bytes at `o`, if they're all there.
fn part(d: &[u8], o: usize, n: usize) -> Option<&[u8]> {
    d.get(o..o.checked_add(n)?)
}

pub fn read(d: &[u8]) -> Result<Vec<Member>> {
    // The end record sits in the last 64 KB + 22 bytes (after any comment).
    let last = d.len().checked_sub(22);
    let end = last.and_then(|last| (last.saturating_sub(65535)..=last).rev().find(|&p| u32(d, p) == 0x0605_4B50));
    let end = end.ok_or_else(|| bad("no end of central directory record"))?;
    let mut at = u32(d, end + 16) as usize;
    let mut out = vec![];
    for _ in 0..u16(d, end + 10) {
        let h = part(d, at, 46).filter(|h| u32(h, 0) == 0x0201_4B50).ok_or_else(|| bad("bad central directory"))?;
        let (flags, method) = (u16(h, 8), u16(h, 10));
        let (crc, packed, size) = (u32(h, 16), u32(h, 20) as usize, u32(h, 24) as usize);
        let (name_length, extra_length) = (u16(h, 28) as usize, u16(h, 30) as usize);
        let rest = part(d, at + 46, name_length + extra_length).ok_or_else(|| bad("truncated header"))?;
        let (name, extra) = rest.split_at(name_length);
        // Names are CP437 unless flagged UTF-8; RISC OS archivers write Latin-1.
        let path =
            if flags & 0x800 != 0 { String::from_utf8_lossy(name).into_owned() } else { text::from_latin1(name) };
        let mut m = Member {
            is_directory: path.ends_with('/'),
            path,
            data: vec![],
            load: None,
            exec: None,
            attributes: None,
            modified: date::from_dos(u16(h, 14), u16(h, 12)),
        };
        acorn_extra(extra, &mut m);
        let local = u32(h, 42) as usize;
        at += 46 + name_length + extra_length + u16(h, 32) as usize;

        let path = &m.path;
        let l = part(d, local, 30)
            .filter(|l| u32(l, 0) == 0x0403_4B50)
            .ok_or_else(|| bad(format!("bad local header for {path}")))?;
        let (name_length, extra_length) = (u16(l, 26) as usize, u16(l, 28) as usize);
        let start = local + 30 + name_length + extra_length;
        let raw = part(d, start, packed).ok_or_else(|| bad(format!("{path} runs past the end")))?;
        let data = match method {
            0 => raw.to_vec(),
            8 => zlib::inflate_raw(raw, size).ok_or_else(|| bad(format!("{path} is corrupt")))?,
            6 => implode::explode(raw, size, flags)?,
            _ => {
                return Err(bad(format!(
                    "{path} uses compression method {method} (only stored, deflate and implode are supported)"
                ))
                .into());
            }
        };
        if flags & 1 != 0 {
            return Err(bad(format!("{path} is encrypted")).into());
        }
        if zlib::crc32(&data) != crc {
            return Err(bad(format!("{path} is corrupt (its CRC doesn't match)")).into());
        }
        m.data = data;
        if m.load.is_none() {
            acorn_extra(&d[start - extra_length..start], &mut m);
        }
        out.push(m);
    }
    Ok(out)
}

/// Picks out the Acorn ("AC") block from an extra field.
fn acorn_extra(mut e: &[u8], m: &mut Member) {
    while e.len() >= 4 {
        let (id, length) = (u16(e, 0), u16(e, 2) as usize);
        let body = &e[4..];
        let (body, rest) = body.split_at(length.min(body.len()));
        if id == 0x4341 && body.len() >= 12 && body.starts_with(b"ARC0") {
            m.load = Some(u32(body, 4));
            m.exec = Some(u32(body, 8));
            if body.len() >= 16 {
                m.attributes = Some(u32(body, 12));
            }
            return;
        }
        e = rest;
    }
}
