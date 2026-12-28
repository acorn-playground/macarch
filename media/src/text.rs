//! Text as the rest of the crate needs it: Latin-1, what a letter is, what
//! a person would call a character, and names in the order the Finder has
//! them.

use std::cmp::Ordering;
use unicode_segmentation::UnicodeSegmentation;

/// RISC OS names are Latin-1 bytes; anything beyond is "_".
pub fn latin1(s: &str) -> Vec<u8> {
    s.chars().map(|c| if c as u32 <= 0xFF { c as u8 } else { 0x5F }).collect()
}

pub fn from_latin1(b: &[u8]) -> String {
    b.iter().map(|&b| b as char).collect()
}

/// Bytes as text: UTF-8, or Latin-1 if they aren't.
pub fn decode(b: Vec<u8>) -> String {
    String::from_utf8(b).unwrap_or_else(|e| from_latin1(e.as_bytes()))
}

/// What a person would call its characters: an accent made of two code
/// points with its letter, say.
pub fn characters(s: &str) -> impl DoubleEndedIterator<Item = &str> {
    s.graphemes(true)
}

pub fn first_characters(s: &str, n: usize) -> String {
    characters(s).take(n).collect()
}

/// Spaces of all widths, and tabs, off both ends (not line ends).
pub fn trim(s: &str) -> &str {
    s.trim_matches(|c: char| c == '\t' || (c.is_whitespace() && !is_newline(c)))
}

pub fn is_newline(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// The lines of a text, however they end, the empty ones too.
pub fn lines(s: &str) -> Vec<&str> {
    let mut out = vec![];
    let mut start = 0;
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if !is_newline(c) {
            continue;
        }
        out.push(&s[start..i]);
        start = i + c.len_utf8();
        if c == '\r' && chars.next_if(|n| n.1 == '\n').is_some() {
            start += 1;
        }
    }
    out.push(&s[start..]);
    out
}

/// A number of the given base, at most `max`: with a sign if it has one
/// (even "-0"), and nothing else around it.
pub fn number(s: &str, radix: u32, max: u64) -> Option<u64> {
    let (negative, digits) = match s.as_bytes().first()? {
        b'-' => (true, &s[1..]),
        b'+' => (false, &s[1..]),
        _ => (false, s),
    };
    if digits.is_empty() || !digits.bytes().all(|b| (b as char).is_digit(radix)) {
        return None;
    }
    let v = u64::from_str_radix(digits, radix).ok()?;
    (v <= max && !(negative && v > 0)).then_some(v)
}

pub fn hex32(s: &str) -> Option<u32> {
    number(s, 16, u32::MAX as u64).map(|v| v as u32)
}

pub fn hex16(s: &str) -> Option<u16> {
    number(s, 16, u16::MAX as u64).map(|v| v as u16)
}

/// Where punctuation comes, before the digits and letters.
const PUNCTUATION: &str = "_-,;:!¡?¿.·'\"«»()[]{}§¶@*/\\&#%`´^¯¨¸°©®+±÷×<=>¬|¦~¤¢$£¥";

/// A character's place in the order, and its accent's.
fn weight(c: char) -> (u32, u32) {
    let c = c.to_lowercase().next().unwrap_or(c);
    if c.is_whitespace() {
        return (1, 0);
    }
    if let Some(i) = PUNCTUATION.find(c) {
        return (2 + i as u32, 0);
    }
    let (base, accent) = match c {
        'à' => ('a', 2),
        'á' => ('a', 1),
        'â' => ('a', 3),
        'ã' => ('a', 6),
        'ä' => ('a', 5),
        'å' => ('a', 4),
        'ç' => ('c', 1),
        'è' => ('e', 2),
        'é' => ('e', 1),
        'ê' => ('e', 3),
        'ë' => ('e', 5),
        'ì' => ('i', 2),
        'í' => ('i', 1),
        'î' => ('i', 3),
        'ï' => ('i', 5),
        'ñ' => ('n', 1),
        'ò' => ('o', 2),
        'ó' => ('o', 1),
        'ô' => ('o', 3),
        'õ' => ('o', 6),
        'ö' => ('o', 5),
        'ø' => ('o', 7),
        'ù' => ('u', 2),
        'ú' => ('u', 1),
        'û' => ('u', 3),
        'ü' => ('u', 5),
        'ý' => ('y', 1),
        'ÿ' => ('y', 5),
        c => (c, 0),
    };
    (1000 + base as u32, accent)
}

/// Names in the order the Finder lists them: numbers by value ("Disc 2"
/// before "Disc 10"), without regard to case or accents unless nothing else
/// tells them apart.
pub fn compare_names(a: &str, b: &str) -> Ordering {
    let (x, y): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let (mut i, mut j) = (0, 0);
    let mut accents = Ordering::Equal;
    let mut cases = Ordering::Equal;
    while i < x.len() && j < y.len() {
        if x[i].is_ascii_digit() && y[j].is_ascii_digit() {
            let run = |s: &[char], from: usize| from + s[from..].iter().take_while(|c| c.is_ascii_digit()).count();
            let (ei, ej) = (run(&x, i), run(&y, j));
            let value = |s: &[char]| s.iter().skip_while(|&&c| c == '0').collect::<String>();
            let (vi, vj) = (value(&x[i..ei]), value(&y[j..ej]));
            let order = vi.len().cmp(&vj.len()).then(vi.cmp(&vj));
            if order != Ordering::Equal {
                return order;
            }
            (i, j) = (ei, ej);
            continue;
        }
        let ((p, s), (q, t)) = (weight(x[i]), weight(y[j]));
        if p != q {
            return p.cmp(&q);
        }
        accents = accents.then(s.cmp(&t));
        cases = cases.then(x[i].is_uppercase().cmp(&y[j].is_uppercase()));
        i += 1;
        j += 1;
    }
    (x.len() - i).cmp(&(y.len() - j)).then(accents).then(cases).then_with(|| a.cmp(b))
}

/// Whether a character (as `characters` gives them) is a letter.
pub fn is_letter(c: &str) -> bool {
    c.chars().next().is_some_and(char::is_alphabetic)
}

/// Whether a character is a number of any kind.
pub fn is_number(c: &str) -> bool {
    c.chars().next().is_some_and(char::is_numeric)
}
