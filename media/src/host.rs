//! The few things done to the host's files, and paths. Under WASI only what
//! the host opened to the module is there.

use crate::date::{self, Timestamp};
use std::fs::{self, File};
use std::io;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

/// A file's contents, or None if it can't be read.
pub fn contents(path: &str) -> Option<Vec<u8>> {
    fs::read(path).ok()
}

pub fn exists(path: &str) -> bool {
    Path::new(path).exists()
}

pub fn is_directory(path: &str) -> bool {
    Path::new(path).is_dir()
}

/// The names in a directory (in no particular order).
pub fn names(path: &str) -> io::Result<Vec<String>> {
    fs::read_dir(path)?.map(|e| Ok(e?.file_name().to_string_lossy().into_owned())).collect()
}

/// Writes a file whole: beside its place first, then into it, so what was
/// there stays if the writing fails. (WASI hosts may not have the renaming:
/// there it's written straight.)
pub fn write(data: &[u8], path: &str) -> io::Result<()> {
    if cfg!(target_os = "wasi") {
        return fs::write(path, data);
    }
    // Through a link to what it names, rather than putting a file in its place.
    let real = fs::canonicalize(path).unwrap_or_else(|_| path.into());
    let name = real.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let work = real.with_file_name(format!(".{name}.{:x}.writing", random_u64()));
    let result = (|| {
        fs::write(&work, data)?;
        if let Ok(old) = fs::metadata(&real) {
            fs::set_permissions(&work, old.permissions())?;
        }
        fs::rename(&work, &real)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&work);
    }
    result
}

/// What a file is, and when it was last changed. (A link is itself, not
/// what it names.)
pub struct Info {
    pub is_directory: bool,
    pub modified: Timestamp,
}

pub fn info(path: &str) -> io::Result<Info> {
    let m = fs::symlink_metadata(path)?;
    let modified = match m.modified().map(|t| t.duration_since(UNIX_EPOCH)) {
        Ok(Ok(d)) => date::from_parts(d.as_secs() as i64, d.subsec_nanos()),
        Ok(Err(before)) => {
            let d = before.duration();
            match d.subsec_nanos() {
                0 => date::from_parts(-(d.as_secs() as i64), 0),
                n => date::from_parts(-(d.as_secs() as i64) - 1, 1_000_000_000 - n),
            }
        }
        Err(_) => date::now(),
    };
    Ok(Info { is_directory: m.is_dir(), modified })
}

/// Sets a file or directory's modification time, if it can be.
pub fn set_modified(path: &str, date: Timestamp) {
    // To the microsecond: a `Timestamp` holds no finer.
    let seconds = date.floor();
    let microseconds = (((date - seconds) * 1e6).round() as u64).min(999_999);
    let whole = Duration::from_secs(seconds.abs() as u64);
    let whole = if seconds < 0.0 { UNIX_EPOCH.checked_sub(whole) } else { UNIX_EPOCH.checked_add(whole) };
    let Some(t) = whole.and_then(|t| t.checked_add(Duration::from_micros(microseconds))) else { return };
    if let Ok(f) = File::open(path) {
        let _ = f.set_modified(t);
    }
}

/// Bytes at an offset in a file; short at its end.
pub(crate) fn read_at(file: &File, bytes: &mut [u8], offset: u64) -> io::Result<usize> {
    let mut done = 0;
    while done < bytes.len() {
        match read_some(file, &mut bytes[done..], offset + done as u64) {
            Ok(0) => break,
            Ok(n) => done += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(done)
}

#[cfg(unix)]
fn read_some(file: &File, bytes: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, bytes, offset)
}

#[cfg(unix)]
pub(crate) fn write_at(file: &File, bytes: &[u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, bytes, offset)
}

// WASI has one thread, so moving the file's own position does.
#[cfg(not(unix))]
fn read_some(mut file: &File, bytes: &mut [u8], offset: u64) -> io::Result<usize> {
    use std::io::{Read, Seek, SeekFrom};
    file.seek(SeekFrom::Start(offset))?;
    file.read(bytes)
}

#[cfg(not(unix))]
pub(crate) fn write_at(mut file: &File, bytes: &[u8], offset: u64) -> io::Result<()> {
    use std::io::{Seek, SeekFrom, Write};
    file.seek(SeekFrom::Start(offset))?;
    file.write_all(bytes)
}

/// A random number: for disc IDs and temporary names, nothing secret.
pub(crate) fn random_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher, RandomState};
    RandomState::new().build_hasher().finish()
}

// MARK: Paths

/// A path's last part ("c" of "/a/b/c" and "/a/b/c/").
pub fn last_component(path: &str) -> &str {
    let t = path.trim_end_matches('/');
    if t.is_empty() {
        return if path.is_empty() { "" } else { "/" };
    }
    t.rsplit('/').next().unwrap()
}

/// All but a path's last part.
pub fn parent(path: &str) -> &str {
    let t = path.trim_end_matches('/');
    match t.rfind('/') {
        None => {
            if t.is_empty() && !path.is_empty() {
                "/"
            } else {
                ""
            }
        }
        Some(i) => {
            let p = t[..i].trim_end_matches('/');
            if p.is_empty() { "/" } else { p }
        }
    }
}

pub fn join(directory: &str, name: &str) -> String {
    if directory.is_empty() {
        return name.to_string();
    }
    format!("{}/{}", directory.trim_end_matches('/'), name.trim_start_matches('/'))
}

/// Where the extension's dot is in a file name, if it has one: not at its
/// start or end, and an extension has no spaces.
fn extension_dot(name: &str) -> Option<usize> {
    let dot = name.rfind('.')?;
    let ext = &name[dot + 1..];
    let named = name[..dot].contains(|c| c != '.');
    (named && !ext.is_empty() && !ext.contains(' ')).then_some(dot)
}

/// "txt" of "read.me.txt"; "" if there's none.
pub fn extension(name: &str) -> &str {
    let name = last_component(name);
    extension_dot(name).map_or("", |i| &name[i + 1..])
}

/// A file name without its extension.
pub fn without_extension(name: &str) -> &str {
    let name = last_component(name);
    extension_dot(name).map_or(name, |i| &name[..i])
}

/// The path from the root, without "." and ".." parts or doubled slashes,
/// and without macOS's /private where the path works without it.
pub fn standardized(path: &str) -> String {
    if path.starts_with('/') {
        return tidied(path);
    }
    let here = std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    tidied(&format!("{here}/{path}"))
}

/// As `standardized`, but a relative path stays one (with its ".." parts).
pub fn tidied(path: &str) -> String {
    let path = expanding_tilde(path);
    let rooted = path.starts_with('/');
    let mut parts: Vec<&str> = vec![];
    for p in path.split('/') {
        match p {
            "" | "." => {}
            ".." if rooted => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    if !rooted {
        return parts.join("/");
    }
    let out = format!("/{}", parts.join("/"));
    if cfg!(target_os = "macos") && parts.len() > 1 && parts[0] == "private" && exists(&out["/private".len()..]) {
        return out["/private".len()..].to_string();
    }
    out
}

/// "~" at a path's start, as the home directory.
pub fn expanding_tilde(path: &str) -> String {
    match (path.strip_prefix('~'), std::env::var("HOME")) {
        (Some(rest), Ok(home)) if rest.is_empty() || rest.starts_with('/') => format!("{home}{rest}"),
        _ => path.to_string(),
    }
}
