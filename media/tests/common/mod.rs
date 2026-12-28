//! What the tests share: the repository's discs and ROMs, places for
//! files, and patterns to fill them with.
#![allow(dead_code)]

pub mod mandelbrot;

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

pub fn root() -> PathBuf {
    fs::canonicalize(concat!(env!("CARGO_MANIFEST_DIR"), "/..")).unwrap()
}

/// A file of the repository's.
pub fn in_repository(path: &str) -> String {
    root().join(path).to_string_lossy().into_owned()
}

/// A file that git ignores, which may not be there (the test is then skipped).
pub fn local(path: &str) -> Option<String> {
    let full = root().join(path);
    if !full.exists() {
        eprintln!("SKIPPED: {path} not present");
        return None;
    }
    Some(full.to_string_lossy().into_owned())
}

/// A folder that goes when it's dropped.
pub struct Temp(PathBuf);

impl Temp {
    pub fn new() -> Temp {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("arc-media-{}-{n}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Temp(path)
    }

    pub fn path(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().into_owned()
    }

    pub fn write(&self, name: &str, data: impl AsRef<[u8]>) -> String {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, data).unwrap();
        path.to_string_lossy().into_owned()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A RISC OS path below "$": "!App.Data" (or "").
pub fn at(path: &str) -> Vec<String> {
    path.split('.').filter(|p| !p.is_empty()).map(str::to_string).collect()
}

/// `n` bytes counting up by `step`.
pub fn pattern(n: usize, step: usize) -> Vec<u8> {
    (0..n).map(|i| i.wrapping_mul(step) as u8).collect()
}

pub fn le32(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}

pub fn words(d: &[u8]) -> Vec<u32> {
    d.chunks_exact(4).map(|w| le32(w, 0)).collect()
}

/// A member of a ZIP archive: its name, its data, whether it's deflated,
/// and its Acorn load and execution addresses if it has them.
pub type Member<'a> = (&'a str, &'a [u8], bool, Option<(u32, u32)>);

/// A ZIP archive built by hand.
pub fn zip(members: &[Member]) -> Vec<u8> {
    let (mut out, mut central) = (vec![], vec![]);
    for (name, data, deflate, acorn) in members {
        // A zlib stream less its 2-byte header and Adler-32 is raw deflate.
        let body = if *deflate {
            let z = arc_media::zlib::compress(data, 6);
            z[2..z.len() - 4].to_vec()
        } else {
            data.to_vec()
        };
        let mut extra = vec![];
        if let Some((load, exec)) = acorn {
            extra.extend(0x4341u16.to_le_bytes());
            extra.extend(20u16.to_le_bytes());
            extra.extend(b"ARC0");
            [*load, *exec, 3, 0].iter().for_each(|v| extra.extend(v.to_le_bytes()));
        }
        let mut common = vec![];
        [20u16, 0, if *deflate { 8 } else { 0 }, 0, 0x21].iter().for_each(|v| common.extend(v.to_le_bytes()));
        [arc_media::zlib::crc32(data), body.len() as u32, data.len() as u32]
            .iter()
            .for_each(|v| common.extend(v.to_le_bytes()));
        [name.len() as u16, extra.len() as u16].iter().for_each(|v| common.extend(v.to_le_bytes()));
        central.extend(0x0201_4B50u32.to_le_bytes());
        central.extend(20u16.to_le_bytes());
        central.extend(&common);
        central.extend([0; 10]);
        central.extend((out.len() as u32).to_le_bytes());
        central.extend(name.as_bytes());
        central.extend(&extra);
        out.extend(0x0403_4B50u32.to_le_bytes());
        out.extend(&common);
        out.extend(name.as_bytes());
        out.extend(&extra);
        out.extend(&body);
    }
    let start = out.len() as u32;
    let size = central.len() as u32;
    let count = (members.len() as u16).to_le_bytes();
    out.extend(central);
    out.extend(0x0605_4B50u32.to_le_bytes());
    out.extend([0; 4]);
    out.extend(count);
    out.extend(count);
    out.extend(size.to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend([0; 2]);
    out
}
