//! Expands ZIP method 6 ("imploded"), which PKZIP 1 and some early RISC OS
//! archives use. From the PKWARE APPNOTE's description:
//!
//! The member starts with two or three Shannon-Fano trees: a literal tree
//! (256 codes, only when general purpose flag bit 2 is set), then length
//! and distance trees (64 codes each). A tree is a byte giving the count
//! less one of the bytes that follow; each of those holds a bit length
//! less one (low four bits) and how many codes in a row have it, less one
//! (high four). Codes are assigned longest first, counting up from zero;
//! stored, they come out of the LSB-first bit stream inverted, so reading
//! a complemented bit at a time against canonical (shortest first) codes
//! of the same lengths decodes them.
//!
//! Then: a 1 bit is a literal (a literal-tree code, or 8 plain bits with
//! two trees). A 0 bit is a match: the distance's low 6 bits (7 with the
//! 8 KB window of flag bit 1) plain, its high 6 bits from the distance
//! tree, plus one; the length from the length tree plus 2 (3 with a
//! literal tree), and when the code is 63, plus 8 more plain bits. Bytes
//! before the start of the output read as zero.

use super::bad;
use crate::error::MediaError;

type R<T> = std::result::Result<T, MediaError>;

struct Tree {
    /// How many codes there are of each length.
    counts: [usize; 17],
    /// The symbols, by code.
    symbols: Vec<usize>,
}

impl Tree {
    fn new(lengths: &[usize]) -> Tree {
        let mut counts = [0; 17];
        for &l in lengths {
            counts[l] += 1;
        }
        let mut symbols: Vec<usize> = (0..lengths.len()).collect();
        symbols.sort_by_key(|&s| lengths[s]);
        Tree { counts, symbols }
    }
}

struct Bits<'a> {
    d: std::slice::Iter<'a, u8>,
    buffer: u8,
    count: u32,
}

impl Bits<'_> {
    fn byte(&mut self) -> R<usize> {
        self.d.next().map(|&b| b as usize).ok_or_else(|| bad("imploded data ends early"))
    }

    fn bit(&mut self) -> R<usize> {
        if self.count == 0 {
            self.buffer = self.byte()? as u8;
            self.count = 8;
        }
        let b = self.buffer & 1;
        self.buffer >>= 1;
        self.count -= 1;
        Ok(b as usize)
    }

    fn bits(&mut self, n: usize) -> R<usize> {
        (0..n).try_fold(0, |v, i| Ok(v | self.bit()? << i))
    }

    fn decode(&mut self, t: &Tree) -> R<usize> {
        let (mut code, mut first, mut index) = (0usize, 0, 0);
        for &n in &t.counts[1..] {
            code |= self.bit()? ^ 1;
            // (An overfull tree's first code passes the one read.)
            if code < first + n {
                return (index + code).checked_sub(first).map(|i| t.symbols[i]).ok_or_else(|| bad("bad imploded code"));
            }
            index += n;
            first = (first + n) << 1;
            code <<= 1;
        }
        Err(bad("bad imploded code"))
    }

    fn tree(&mut self, count: usize) -> R<Tree> {
        let mut lengths = vec![];
        for _ in 0..self.byte()? + 1 {
            let b = self.byte()?;
            lengths.resize(lengths.len() + (b >> 4) + 1, (b & 15) + 1);
        }
        if lengths.len() != count {
            return Err(bad("bad imploded tree"));
        }
        Ok(Tree::new(&lengths))
    }
}

pub(super) fn explode(input: &[u8], size: usize, flags: u16) -> R<Vec<u8>> {
    let (big_window, literal_tree) = (flags & 2 != 0, flags & 4 != 0);
    let mut s = Bits { d: input.iter(), buffer: 0, count: 0 };
    let literals = if literal_tree { Some(s.tree(256)?) } else { None };
    let lengths = s.tree(64)?;
    let distances = s.tree(64)?;
    let low_bits = if big_window { 7 } else { 6 };
    let minimum = if literal_tree { 3 } else { 2 };
    let mut out: Vec<u8> = vec![];
    while out.len() < size {
        if s.bit()? == 1 {
            let b = match &literals {
                Some(t) => s.decode(t)?,
                None => s.bits(8)?,
            };
            out.push(b as u8);
            continue;
        }
        let low = s.bits(low_bits)?;
        let distance = (s.decode(&distances)? << low_bits | low) + 1;
        let mut length = s.decode(&lengths)?;
        if length == 63 {
            length += s.bits(8)?;
        }
        for _ in 0..(length + minimum).min(size - out.len()) {
            out.push(out.len().checked_sub(distance).map_or(0, |i| out[i]));
        }
    }
    Ok(out)
}
