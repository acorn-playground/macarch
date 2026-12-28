//! The primitives save states are written in: little-endian fields, one
//! after another, with a four-character tag at each section's start.

use std::fmt;

#[derive(Default)]
pub struct StateWriter {
    pub bytes: Vec<u8>,
}

impl StateWriter {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn u8(&mut self, v: u8) {
        self.bytes.push(v);
    }
    pub fn bool(&mut self, v: bool) {
        self.bytes.push(v as u8);
    }
    pub fn u16(&mut self, v: u16) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u32(&mut self, v: u32) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u64(&mut self, v: u64) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }
    pub fn i64(&mut self, v: i64) {
        self.u64(v as u64);
    }
    pub fn double(&mut self, v: f64) {
        self.u64(v.to_bits());
    }
    pub fn raw(&mut self, b: &[u8]) {
        self.bytes.extend_from_slice(b);
    }
    /// Bytes after their count.
    pub fn data(&mut self, b: &[u8]) {
        self.u32(b.len() as u32);
        self.raw(b);
    }
    pub fn string(&mut self, s: &str) {
        self.data(s.as_bytes());
    }
    pub fn optional_string(&mut self, s: Option<&str>) {
        self.bool(s.is_some());
        if let Some(s) = s {
            self.string(s);
        }
    }
    pub fn u32s(&mut self, a: &[u32]) {
        self.u32(a.len() as u32);
        self.bytes.reserve(a.len() * 4);
        for &v in a {
            self.u32(v);
        }
    }
    pub fn u64s(&mut self, a: &[u64]) {
        self.u32(a.len() as u32);
        self.bytes.reserve(a.len() * 8);
        for &v in a {
            self.u64(v);
        }
    }
    /// Section marker, checked on load to catch layout drift early.
    pub fn tag(&mut self, t: &str) {
        let mut b = [0x20; 4];
        for (to, from) in b.iter_mut().zip(t.bytes()) {
            *to = from;
        }
        self.raw(&b);
    }
}

/// Why a save state can't be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateError(pub String);

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StateError {}

pub struct StateReader<'a> {
    pub bytes: &'a [u8],
    pub p: usize,
}

type R<T> = Result<T, StateError>;

fn corrupt<T>(s: String) -> R<T> {
    Err(StateError(s))
}

impl<'a> StateReader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        StateReader { bytes, p: 0 }
    }
    pub fn remaining(&self) -> usize {
        self.bytes.len() - self.p
    }
    /// The next `n` bytes, where they are.
    pub fn slice(&mut self, n: usize) -> R<&'a [u8]> {
        if n > self.remaining() {
            return corrupt(format!("truncated at byte {}", self.p));
        }
        let s = &self.bytes[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    fn array<const N: usize>(&mut self) -> R<[u8; N]> {
        Ok(self.slice(N)?.try_into().unwrap())
    }
    pub fn u8(&mut self) -> R<u8> {
        Ok(self.slice(1)?[0])
    }
    pub fn bool(&mut self) -> R<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => corrupt(format!("bad boolean at byte {}", self.p - 1)),
        }
    }
    pub fn u16(&mut self) -> R<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    pub fn u32(&mut self) -> R<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    pub fn u64(&mut self) -> R<u64> {
        // (As two words, so a truncated one is reported where it stops.)
        Ok(self.u32()? as u64 | (self.u32()? as u64) << 32)
    }
    pub fn i64(&mut self) -> R<i64> {
        Ok(self.u64()? as i64)
    }
    pub fn double(&mut self) -> R<f64> {
        Ok(f64::from_bits(self.u64()?))
    }
    pub fn raw(&mut self, n: usize) -> R<Vec<u8>> {
        Ok(self.slice(n)?.to_vec())
    }
    pub fn raw_into(&mut self, to: &mut [u8]) -> R<()> {
        to.copy_from_slice(self.slice(to.len())?);
        Ok(())
    }
    /// Bytes after their count, of which there are at most `max`.
    pub fn data(&mut self, max: usize) -> R<Vec<u8>> {
        let n = self.u32()? as usize;
        if n > max {
            return corrupt(format!("field of {n} bytes at byte {}", self.p));
        }
        self.raw(n)
    }
    pub fn string(&mut self) -> R<String> {
        Ok(String::from_utf8_lossy(&self.data(1 << 20)?).into_owned())
    }
    pub fn optional_string(&mut self) -> R<Option<String>> {
        if self.bool()? { Ok(Some(self.string()?)) } else { Ok(None) }
    }
    pub fn u32s(&mut self, expected: Option<usize>) -> R<Vec<u32>> {
        let n = self.u32()? as usize;
        if let Some(e) = expected.filter(|&e| e != n) {
            return corrupt(format!("expected {e} words, found {n}"));
        }
        Ok(self.slice(n * 4)?.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect())
    }
    pub fn u64s(&mut self, expected: Option<usize>) -> R<Vec<u64>> {
        let n = self.u32()? as usize;
        if let Some(e) = expected.filter(|&e| e != n) {
            return corrupt(format!("expected {e} values, found {n}"));
        }
        Ok(self.slice(n * 8)?.chunks_exact(8).map(|b| u64::from_le_bytes(b.try_into().unwrap())).collect())
    }
    pub fn tag(&mut self, t: &str) -> R<()> {
        let mut want = StateWriter::new();
        want.tag(t);
        if self.slice(4)? != want.bytes {
            return corrupt(format!("expected section {t} at byte {}", self.p - 4));
        }
        Ok(())
    }
}
