//! Instructions' names, their conditions and suffixes, and immediates.

const CONDITIONS: [(&str, u32); 18] = [
    ("EQ", 0),
    ("NE", 1),
    ("CS", 2),
    ("HS", 2),
    ("CC", 3),
    ("LO", 3),
    ("MI", 4),
    ("PL", 5),
    ("VS", 6),
    ("VC", 7),
    ("HI", 8),
    ("LS", 9),
    ("GE", 10),
    ("LT", 11),
    ("GT", 12),
    ("LE", 13),
    ("AL", 14),
    ("NV", 15),
];

/// The data processing instructions, by their number.
const DATA_OPS: [&str; 16] = [
    "AND", "EOR", "SUB", "RSB", "ADD", "ADC", "SBC", "RSC", "TST", "TEQ", "CMP", "CMN", "ORR", "MOV", "BIC", "MVN",
];

/// Longest first where one is a prefix of another (ADRL, ADR; BL, B).
const BASES: [&str; 35] = [
    "ADRL", "ADR", "AND", "EOR", "SUB", "RSB", "ADD", "ADC", "SBC", "RSC", "TST", "TEQ", "CMP", "CMN", "ORR", "MOV",
    "BIC", "MVN", "MUL", "MLA", "LDR", "STR", "LDM", "STM", "SWI", "SVC", "SWP", "MRC", "MCR", "CDP", "LDC", "STC",
    "NOP", "BL", "B",
];

const DIRECTIVES: [&str; 21] = [
    "ORG", "ENTRY", "ALIGN", "EQUB", "DCB", "EQUW", "DCW", "EQUD", "DCD", "EQUS", "DCS", "SKIP", "SPACE", "LTORG",
    "INCLUDE", "GET", "INCBIN", "BIN", "END", "EQU", "RN",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Mnemonic {
    pub base: &'static str,
    pub condition: u32,
    pub flags: String,
}

pub(super) fn data_op(base: &str) -> Option<u32> {
    DATA_OPS.iter().position(|o| *o == base).map(|i| i as u32)
}

fn valid_flags(base: &str, f: &str) -> bool {
    match base {
        "TST" | "TEQ" | "CMP" | "CMN" => matches!(f, "" | "P" | "S"),
        "LDR" | "STR" => matches!(f, "" | "B" | "T" | "BT" | "TB"),
        "LDM" | "STM" => matches!(f, "" | "IA" | "IB" | "DA" | "DB" | "FD" | "ED" | "FA" | "EA"),
        "SWP" => matches!(f, "" | "B"),
        "LDC" | "STC" => matches!(f, "" | "L"),
        "MUL" | "MLA" => matches!(f, "" | "S"),
        _ => f.is_empty() || (f == "S" && data_op(base).is_some()),
    }
}

pub(super) fn mnemonic(word: &str) -> Option<Mnemonic> {
    let word = word.to_uppercase();
    BASES.iter().find_map(|&base| {
        let rest = word.strip_prefix(base)?;
        if valid_flags(base, rest) {
            return Some(Mnemonic { base, condition: 14, flags: rest.to_string() });
        }
        // The condition before the suffix, or after it.
        let before = rest.split_at_checked(2);
        let after = rest.len().checked_sub(2).and_then(|n| rest.split_at_checked(n)).map(|(flags, c)| (c, flags));
        [before, after].into_iter().flatten().find_map(|(c, flags)| {
            let (_, condition) = *CONDITIONS.iter().find(|(name, _)| *name == c)?;
            valid_flags(base, flags).then(|| Mnemonic { base, condition, flags: flags.to_string() })
        })
    })
}

pub(super) fn is_opcode(word: &str) -> bool {
    DIRECTIVES.contains(&word.to_uppercase().as_str()) || mnemonic(word).is_some()
}

pub(super) fn standard_register(name: &str) -> Option<u32> {
    let numbered = |letter: char, range: std::ops::RangeInclusive<u32>| {
        range.into_iter().find(|n| name.strip_prefix(letter).is_some_and(|d| d == n.to_string()))
    };
    match name {
        "PC" => Some(15),
        "LR" => Some(14),
        "SP" => Some(13),
        "IP" => Some(12),
        "FP" => Some(11),
        "SL" => Some(10),
        "SB" => Some(9),
        _ => numbered('R', 0..=15)
            .or_else(|| numbered('A', 1..=4).map(|n| n - 1))
            .or_else(|| numbered('V', 1..=6).map(|n| n + 3)),
    }
}

/// The 12-bit operand for an immediate, if it is an 8-bit value rotated
/// right by an even amount.
pub fn immediate(v: u32) -> Option<u32> {
    (0..16).find(|r| v.rotate_left(r * 2) <= 0xFF).map(|r| r << 8 | v.rotate_left(r * 2))
}

/// An immediate that doesn't fit, done another way: MOV #-1 as MVN #0,
/// ADD #-4 as SUB #4, CMP #-1 as CMN #1, AND #~x as BIC #x. Gives the other
/// instruction's number and its operand.
pub(super) fn alternative(op: u32, v: u32) -> Option<(u32, u32)> {
    let (other, w) = match op {
        13 => (15, !v),
        15 => (13, !v),
        0 => (14, !v),
        14 => (0, !v),
        4 => (2, v.wrapping_neg()),
        2 => (4, v.wrapping_neg()),
        10 => (11, v.wrapping_neg()),
        11 => (10, v.wrapping_neg()),
        5 => (6, !v),
        6 => (5, !v),
        _ => return None,
    };
    Some((other, immediate(w)?))
}

/// A value as the sum of two immediates (for ADRL).
pub(super) fn split_immediate(v: u32) -> Option<(u32, u32)> {
    if let Some(a) = immediate(v) {
        return Some((a, 0));
    }
    (0..32).step_by(2).find_map(|shift| {
        let low = v & 0xFF << shift;
        if low == 0 { None } else { Some((immediate(low)?, immediate(v.wrapping_sub(low))?)) }
    })
}
