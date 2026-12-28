//! BBC BASIC V as a debugger sees it: the interpreter in the ROM, and the
//! program, variables and PROC/FN calls in memory. (After MacBeeb's BASIC 2
//! version; the layout here was found by watching the RISC OS 2 and 3 ROMs'
//! BASIC run.)
//!
//! BASIC keeps its workspace pointer (ARGP, &8700) in R8, the text pointer in
//! R12 between statements and its stack in R13, full descending from HIMEM.
//! Relative to ARGP:
//!   -&700 the command line (typed, then tokenised at -&500)
//!   -&200 the heads of the variable lists, a word per initial character
//!         from @ (the list for c at -&200 + 4 * (c - &40))
//!   -&100 @% to Z%
//!   -&94 PAGE  -&90 TOP  -&8C the end of the variables  -&88 LOMEM
//!   -&84 HIMEM  -&80 ERR  -&7C the ON ERROR handler  -&74 ERL
//! A variable is a link word, the rest of its name (with its % $ or (), a
//! 0, then its value: an integer's 4 bytes; a real's 4-byte mantissa (its
//! top bit the sign, the 1 it stands for implied) and exponent (excess
//! &80); a string's address (4 bytes) and length; an array's block's
//! address. An array's block is its dimensions' sizes (each its highest
//! index plus one), a 0, the number of elements, then the elements.
//!
//! A PROC or FN call pushes a frame on BASIC's stack: the token (a word,
//! &F2 PROC or &A4 FN), the text pointer after the call, the PROC's name
//! (or the start of the statement calling the FN), then its LOCALs, each saved as the value's address,
//! its type and its old value. A GOSUB pushes RETURN's token (&F8) and the
//! text pointer after it.

use crate::memc::{Memc, Space};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;
use std::ops::{Range, RangeInclusive};

const ROM_BASE: u32 = 0x0380_0000;
/// The words of the ROM looked through: 2 MB (smaller ones repeat).
const ROM_WORDS: usize = 0x8_0000;
const ARGP: u32 = 0x8700;

const PROC: u8 = 0xF2;
const FN: u8 = 0xA4;
const GOSUB: u8 = 0xE4;
const RETURN: u8 = 0xF8;

/// The BASIC module in the ROM, found by the code in it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct BasicInterpreter {
    /// E.g. "BASIC V 1.05".
    pub name: String,
    /// The instruction each statement is dispatched from: R10 is its
    /// first character, at R12 - 1.
    pub statement: u32,
    /// The start of BASIC's error handling: R14 points to the error (its
    /// number, then the message), R12 - 2 to where it happened.
    pub error_handler: u32,
    /// Where BASIC's command loop continues after reading a command line
    /// (the user R14 while it waits for one).
    pub prompt_return: u32,
    /// ARGP.
    pub workspace: u32,
    /// Roughly where the module's code is.
    pub code: RangeInclusive<u32>,
}

impl BasicInterpreter {
    /// The interpreter in the machine's ROM.
    pub fn find(memc: &Memc) -> Option<Self> {
        let rom: Vec<u32> = (0..ROM_WORDS as u32).map(|i| memc.rom_word(ROM_BASE + i * 4)).collect();
        let address = |index: usize| ROM_BASE + index as u32 * 4;
        // The statement dispatch: LDR R4, [PC, R10, LSL #2] : ADD PC, PC, R4,
        // after LDRB R10, [R12], #1 (and in RISC OS 2, skipping spaces).
        let statement = (1..rom.len() - 1).find(|&i| {
            rom[i] == 0xE79F_410A
                && rom[i + 1] == 0xE08F_F004
                && (1..=3).any(|back| i >= back && rom[i - back] == 0xE4DC_A001)
        })?;
        // Error handling starts MOV R8, #&8700 (ARGP), soon followed by
        // MOV R0, #&DA (OS_Byte &DA, flushing the VDU queue).
        let error_handler = (0..rom.len())
            .find(|&i| rom[i] == 0xE3A0_8C87 && rom[i + 1..].iter().take(4).any(|w| *w == 0xE3A0_00DA))?;
        // The command loop: SWI OS_WriteI+'>' : BL (read a line).
        let prompt = (0..rom.len() - 1).find(|&i| rom[i] == 0xEF00_013E).filter(|&i| rom[i + 1] >> 24 == 0xEB)?;
        let places = [statement, error_handler, prompt];
        let (lowest, highest) = (address(*places.iter().min()?), address(*places.iter().max()?));
        Some(BasicInterpreter {
            name: name(&rom, statement),
            statement: address(statement),
            error_handler: address(error_handler),
            prompt_return: address(prompt + 2),
            workspace: ARGP,
            code: lowest - 0x4000..=highest + 0x8000,
        })
    }
}

/// The module's name and version, from its help string ("BBC BASIC V",
/// a tab and the version).
fn name(rom: &[u32], near: usize) -> String {
    const TAG: &[u8] = b"BASIC V\t";
    let range = near.saturating_sub(0x8000)..rom.len().min(near + 0x1000);
    let bytes: Vec<u8> = rom[range].iter().flat_map(|w| w.to_le_bytes()).collect();
    for i in (0..bytes.len().saturating_sub(TAG.len())).filter(|&i| bytes[i..].starts_with(TAG)) {
        let rest = bytes[i + TAG.len()..].iter().skip_while(|b| **b == b'\t');
        let version: String = rest.take_while(|b| **b == b'.' || b.is_ascii_digit()).map(|b| *b as char).collect();
        if !version.is_empty() {
            return format!("BASIC V {version}");
        }
    }
    "BASIC V".into()
}

/// Where a statement is.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct BasicLocation {
    pub line: i64,
    /// 1 for the first in the line; each colon starts another.
    pub statement: i64,
    /// The statement's first character (or, for an error or a call, the
    /// text pointer's place in it).
    pub address: u32,
}

/// A BASIC number or string.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BasicValue {
    Integer(i32),
    Real(f64),
    String(String),
}

/// As PRINT shows it, with strings in quotes.
impl fmt::Display for BasicValue {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            BasicValue::Integer(n) => write!(f, "{n}"),
            BasicValue::Real(x) => f.write_str(&format_real(*x)),
            BasicValue::String(s) => write!(f, "\"{s}\""),
        }
    }
}

impl BasicValue {
    pub fn number(&self) -> Option<f64> {
        match self {
            BasicValue::Integer(n) => Some(*n as f64),
            BasicValue::Real(x) => Some(*x),
            BasicValue::String(_) => None,
        }
    }
}

/// As PRINT shows a real by default: 9 significant figures, with an
/// exponent if it's below 0.1 or 1E9 or more.
pub fn format_real(x: f64) -> String {
    if x == 0.0 {
        return "0".into();
    }
    if !x.is_finite() {
        return if x > 0.0 { "1.7E38" } else { "-1.7E38" }.into();
    }
    let text = format!("{:.8e}", x.abs());
    let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let digits = mantissa.replace('.', "");
    let digits = match digits.trim_end_matches('0') {
        "" => "0",
        d => d,
    };
    let shown = if (-1..9).contains(&exponent) {
        let whole = (exponent + 1) as usize;
        if exponent < 0 {
            format!("0.{digits}")
        } else if digits.len() > whole {
            format!("{}.{}", &digits[..whole], &digits[whole..])
        } else {
            format!("{digits:0<whole$}")
        }
    } else {
        let point = if digits.len() > 1 { "." } else { "" };
        format!("{}{point}{}E{exponent}", &digits[..1], &digits[1..])
    };
    format!("{}{shown}", if x < 0.0 { "-" } else { "" })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VariableKind {
    Integer,
    Real,
    String,
}

/// A variable, from BASIC's lists.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BasicVariable {
    /// With its % or $, and ( for an array.
    pub name: String,
    pub kind: VariableKind,
    /// An array's highest index in each dimension (as DIMmed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<Vec<i64>>,
    /// A scalar's value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<BasicValue>,
    /// The value's address (an array's first element's).
    pub address: u32,
    /// Saved by a LOCAL (or as a parameter) in the PROC or FN running now.
    pub is_local: bool,
    /// One of @% to Z%.
    pub is_resident: bool,
}

/// A program line in memory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct BasicLine {
    /// The &0D before it.
    pub start: u32,
    pub number: i64,
    pub length: u32,
}

impl BasicLine {
    /// Its text: after the number and length, to the next &0D.
    pub fn text(&self) -> Range<u32> {
        self.start.wrapping_add(4)..self.start.wrapping_add(self.length)
    }
}

/// A PROC or FN call's frame on BASIC's stack.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct BasicCall {
    /// &F2 PROC, &A4 FN.
    pub token: u8,
    /// The frame's address (deeper calls' are lower).
    pub frame: u32,
    /// For a PROC, its name (after the token); for an FN, the start of the
    /// statement calling it. Then where the text continues after the call.
    pub caller: u32,
    pub after: u32,
}

pub fn is_name_character(c: u8) -> bool {
    matches!(c, 0x30..=0x39 | 0x40..=0x5A | 0x5F..=0x7A)
}

/// BASIC's characters, a byte each.
pub fn text(bytes: impl IntoIterator<Item = u8>) -> String {
    bytes.into_iter().map(char::from).collect()
}

/// BASIC's memory, through the CPU's view.
#[derive(Clone, Copy)]
pub struct BasicMemory<'a> {
    pub memc: &'a Memc,
    /// ARGP.
    pub workspace: u32,
}

impl<'a> BasicMemory<'a> {
    pub fn new(memc: &'a Memc, workspace: Option<u32>) -> Self {
        BasicMemory { memc, workspace: workspace.unwrap_or(ARGP) }
    }

    pub fn byte(&self, address: u32) -> u8 {
        self.memc.debug_read(address, Space::Logical).unwrap_or(0xFF)
    }

    pub fn word(&self, address: u32) -> u32 {
        u32::from_le_bytes(std::array::from_fn(|i| self.byte(address.wrapping_add(i as u32))))
    }

    pub fn page(&self) -> u32 {
        self.word(self.workspace - 0x94)
    }
    pub fn top(&self) -> u32 {
        self.word(self.workspace - 0x90)
    }
    pub fn lomem(&self) -> u32 {
        self.word(self.workspace - 0x88)
    }
    pub fn himem(&self) -> u32 {
        self.word(self.workspace - 0x84)
    }
    pub fn err(&self) -> u32 {
        self.word(self.workspace - 0x80)
    }
    pub fn error_handler(&self) -> u32 {
        self.word(self.workspace - 0x7C)
    }
    pub fn erl(&self) -> u32 {
        self.word(self.workspace - 0x74)
    }

    /// Whether `address` is in the program or a command typed in (kept as
    /// typed, then tokenised).
    fn is_text(&self, address: u32) -> bool {
        (self.page()..self.top()).contains(&address)
            || (self.workspace - 0x700..self.workspace - 0x300).contains(&address)
    }

    // MARK: The program

    /// The program's lines, in order.
    pub fn lines(&self) -> Vec<BasicLine> {
        let mut lines = Vec::new();
        let (mut a, end) = (self.page(), self.top());
        while a < end && self.byte(a) == 0x0D && self.byte(a.wrapping_add(1)) != 0xFF && lines.len() < 0x10000 {
            let line = self.line_at(a);
            if line.length < 4 {
                break;
            }
            lines.push(line);
            a = a.wrapping_add(line.length);
        }
        lines
    }

    fn line_at(&self, start: u32) -> BasicLine {
        let [high, low, length] = std::array::from_fn(|i| self.byte(start.wrapping_add(i as u32 + 1)));
        BasicLine { start, number: u16::from_be_bytes([high, low]) as i64, length: length as u32 }
    }

    /// Whether a line's still where it was.
    pub fn is_line(&self, line: &BasicLine) -> bool {
        self.byte(line.start) == 0x0D && self.line_at(line.start) == *line
    }

    pub fn bytes(&self, range: Range<u32>) -> Vec<u8> {
        range.map(|a| self.byte(a)).collect()
    }

    /// The statement `address` is in, in `line`.
    pub fn location(&self, address: u32, line: &BasicLine) -> BasicLocation {
        let mut statement = 1;
        let mut quoted = false;
        let Range { start: mut a, end } = line.text();
        while a < address && a < end {
            match self.byte(a) {
                b'"' => quoted = !quoted,
                _ if quoted => {}
                b':' => statement += 1,
                // REM and DATA: the rest is text.
                0xF4 | 0xDC => break,
                // A line number, and the two-byte tokens.
                0x8D => a += 3,
                0xC6..=0xC8 => a += 1,
                _ => {}
            }
            a += 1;
        }
        BasicLocation { line: line.number, statement, address }
    }

    fn skip(&self, a: &mut u32, end: u32, while_true: impl Fn(u8) -> bool) {
        while *a < end && while_true(self.byte(*a)) {
            *a += 1;
        }
    }

    /// The name a DEF line defines (e.g. "PROCdraw"), if it's one.
    pub fn definition(&self, line: &BasicLine) -> Option<String> {
        let Range { start: mut a, end } = line.text();
        self.skip(&mut a, end, |b| b == b' ');
        if self.byte(a) != 0xDD {
            return None;
        }
        a += 1;
        self.skip(&mut a, end, |b| b == b' ');
        self.name(a)
    }

    /// The PROC or FN name at `address` (its token, then the name).
    fn name(&self, address: u32) -> Option<String> {
        let mut name = match self.byte(address) {
            PROC => "PROC",
            FN => "FN",
            _ => return None,
        }
        .to_string();
        let mut a = address.wrapping_add(1);
        while is_name_character(self.byte(a)) && name.len() < 256 {
            name.push(self.byte(a) as char);
            a = a.wrapping_add(1);
        }
        Some(name)
    }

    /// The parameters' names in a DEF line, after the name.
    pub fn parameters(&self, line: &BasicLine) -> Vec<String> {
        let Range { start: mut a, end } = line.text();
        self.skip(&mut a, end, |b| b != PROC && b != FN);
        a += 1;
        self.skip(&mut a, end, is_name_character);
        self.skip(&mut a, end, |b| b == b' ');
        let mut names = Vec::new();
        if a >= end || self.byte(a) != b'(' {
            return names;
        }
        let mut name = String::new();
        for a in a + 1..end {
            match self.byte(a) {
                c @ (b',' | b')') => {
                    if !name.is_empty() {
                        names.push(std::mem::take(&mut name));
                    }
                    if c == b')' {
                        break;
                    }
                }
                c if is_name_character(c) || matches!(c, b'%' | b'$' | b'(') => name.push(c as char),
                _ => {}
            }
        }
        names
    }

    // MARK: PROC and FN calls

    /// A PROC or FN frame at a place on BASIC's stack, if there's one.
    fn call_at(&self, a: u32) -> Option<BasicCall> {
        let token = u8::try_from(self.word(a)).ok().filter(|t| *t == PROC || *t == FN)?;
        let (after, caller) = (self.word(a.wrapping_add(4)), self.word(a.wrapping_add(8)));
        let whole = self.is_text(after) && self.is_text(caller) && caller < after && after - caller < 256;
        whole.then_some(BasicCall { token, frame: a, caller, after })
    }

    /// BASIC's stack, if `sp` can be in it.
    fn stack(&self, sp: u32) -> Option<(u32, u32)> {
        let top = self.himem();
        (sp < top && top - sp < 0x40_0000).then_some((sp & !3, top))
    }

    /// The PROC and FN frames on BASIC's stack, from `sp` up to HIMEM:
    /// innermost first.
    pub fn calls(&self, sp: u32) -> Vec<BasicCall> {
        let mut calls = Vec::new();
        let Some((mut a, top)) = self.stack(sp) else { return calls };
        while a.saturating_add(12) <= top {
            if let Some(call) = self.call_at(a) {
                calls.push(call);
                a += 12;
            } else {
                a += 4;
            }
        }
        calls
    }

    /// The innermost call's or GOSUB's frame's address (its depth: lower
    /// is deeper), or for the main program, the top of memory. A GOSUB
    /// pushes RETURN's token (&F8) and the text pointer after the GOSUB.
    pub fn frame_key(&self, sp: u32) -> u32 {
        let Some((mut a, top)) = self.stack(sp) else { return u32::MAX };
        while a.saturating_add(8) <= top {
            let found = if self.word(a) == RETURN as u32 {
                let after = self.word(a + 4);
                self.is_text(after) && (1..=8).any(|back| self.byte(after.wrapping_sub(back)) == GOSUB)
            } else {
                a.saturating_add(12) <= top && self.call_at(a).is_some()
            };
            if found {
                return a;
            }
            a += 4;
        }
        u32::MAX
    }

    /// The LOCALs saved in a call's frame: their values' addresses. Each is
    /// saved as the address, the type (4 integer, 5 real, &80 string) and
    /// the old value (a string's length and characters), in words.
    pub fn locals(&self, call: &BasicCall) -> HashSet<u32> {
        let mut addresses = HashSet::new();
        let mut a = call.frame.wrapping_add(12);
        let top = self.himem();
        while a.saturating_add(8) <= top && addresses.len() < 256 {
            let address = self.word(a);
            if !(self.workspace - 0x100..top).contains(&address) {
                break;
            }
            let size = match self.word(a + 4) {
                4 => 4,
                5 => 8,
                0x80 => (self.byte(a.wrapping_add(8)) as u32 + 4) & !3,
                _ => break,
            };
            addresses.insert(address);
            a = a.wrapping_add(8 + size);
        }
        addresses
    }

    /// The PROC or FN a call is to: the last one before where the text
    /// carries on (from its name, for a PROC, or the start of the
    /// statement, for an FN).
    pub fn callee(&self, call: &BasicCall) -> Option<String> {
        let mut found = None;
        let mut quoted = false;
        for a in call.caller.wrapping_sub(1)..call.after {
            match self.byte(a) {
                b'"' => quoted = !quoted,
                PROC | FN if !quoted => found = Some(a),
                _ => {}
            }
        }
        self.name(found?)
    }

    // MARK: Variables

    /// Where one of @% to Z% is.
    pub fn resident(&self, letter: u8) -> u32 {
        self.workspace - 0x100 + (letter - b'@') as u32 * 4
    }

    /// Every variable (not PROCs and FNs), @% to Z% first.
    pub fn variables(&self) -> Vec<BasicVariable> {
        let mut variables: Vec<BasicVariable> = (b'@'..=b'Z')
            .map(|c| BasicVariable {
                name: format!("{}%", c as char),
                kind: VariableKind::Integer,
                dimensions: None,
                value: Some(self.integer(self.resident(c))),
                address: self.resident(c),
                is_local: false,
                is_resident: true,
            })
            .collect();
        let (low, high) = (self.page(), self.himem());
        for c in b'A'..=b'z' {
            let mut entry = self.word(self.workspace - 0x200 + (c - b'@') as u32 * 4);
            let mut seen = 0;
            while (low..high).contains(&entry) && seen < 4096 {
                seen += 1;
                let mut name = String::from(c as char);
                let mut a = entry.wrapping_add(4);
                while self.byte(a) != 0 && name.chars().count() < 256 {
                    name.push(self.byte(a) as char);
                    a = a.wrapping_add(1);
                }
                variables.extend(self.variable(name, a.wrapping_add(1)));
                entry = self.word(entry);
            }
        }
        variables
    }

    fn variable(&self, name: String, a: u32) -> Option<BasicVariable> {
        let aligned = a.wrapping_add(3) & !3;
        let base = name.strip_suffix('(');
        let kind = match base.unwrap_or(&name).as_bytes().last() {
            Some(b'%') => VariableKind::Integer,
            Some(b'$') => VariableKind::String,
            _ => VariableKind::Real,
        };
        let (mut dimensions, mut value) = (None, None);
        let address = if base.is_none() {
            // Integers are word-aligned.
            let at = if kind == VariableKind::Integer { aligned } else { a };
            value = Some(self.value(kind, at));
            at
        } else {
            // An array: its block's address (word-aligned).
            let block = self.word(aligned);
            if !(self.page()..self.himem()).contains(&block) {
                return None;
            }
            let mut sizes = Vec::new();
            let mut d = block;
            while sizes.len() < 16 {
                let size = self.word(d);
                d = d.wrapping_add(4);
                if size == 0 {
                    break;
                }
                sizes.push(size as i64 - 1);
            }
            if sizes.is_empty() {
                return None;
            }
            dimensions = Some(sizes);
            // Then the number of elements.
            d.wrapping_add(4)
        };
        Some(BasicVariable { name, kind, dimensions, value, address, is_local: false, is_resident: false })
    }

    /// Where an array's element is, if the indices are in range.
    pub fn element_address(&self, array: &BasicVariable, indices: &[i64]) -> Option<u32> {
        let dimensions = array.dimensions.as_ref().filter(|d| d.len() == indices.len())?;
        let mut offset = 0i64;
        for (index, highest) in indices.iter().zip(dimensions) {
            if !(0..=*highest).contains(index) {
                return None;
            }
            offset = offset.wrapping_mul(highest + 1).wrapping_add(*index);
        }
        Some(array.element(offset))
    }

    pub fn value(&self, kind: VariableKind, a: u32) -> BasicValue {
        match kind {
            VariableKind::Integer => self.integer(a),
            VariableKind::Real => BasicValue::Real(self.real(a)),
            VariableKind::String => BasicValue::String(self.string(a)),
        }
    }

    pub fn integer(&self, a: u32) -> BasicValue {
        BasicValue::Integer(self.word(a) as i32)
    }

    /// A 5-byte real: the mantissa (4 bytes, its top bit the sign, the 1 it
    /// stands for implied), then the exponent (excess &80).
    fn real(&self, a: u32) -> f64 {
        let exponent = self.byte(a.wrapping_add(4)) as i32;
        if exponent == 0 {
            return 0.0;
        }
        let stored = self.word(a);
        let magnitude = (stored | 0x8000_0000) as f64 * 2f64.powi(exponent - 0x80 - 32);
        if stored & 0x8000_0000 != 0 { -magnitude } else { magnitude }
    }

    /// A string variable's text, from its descriptor: address, length.
    fn string(&self, a: u32) -> String {
        let address = self.word(a);
        let length = self.byte(a.wrapping_add(4)) as u32;
        text((0..length).map(|i| self.byte(address.wrapping_add(i))))
    }

    /// The space a string has: BASIC gives them whole words.
    pub fn capacity(&self, a: u32) -> usize {
        (self.byte(a.wrapping_add(4)) as usize).next_multiple_of(4)
    }

    /// A string at an address, to its CR ($address).
    pub fn string_at(&self, address: u32) -> String {
        text((0..255).map(|i| self.byte(address.wrapping_add(i))).take_while(|b| *b != 0x0D))
    }
}

impl BasicVariable {
    /// The address of the element that many into an array.
    pub fn element(&self, offset: i64) -> u32 {
        let size = if self.kind == VariableKind::Integer { 4 } else { 5 };
        self.address.wrapping_add(offset.wrapping_mul(size) as u32)
    }
}

pub fn encode_real(x: f64) -> [u8; 5] {
    if x == 0.0 || !x.is_finite() {
        return [0; 5];
    }
    let magnitude = x.abs();
    let bits = magnitude.to_bits();
    if bits >> 52 == 0 {
        return [0; 5]; // Far below BASIC's smallest.
    }
    let mut exponent = (bits >> 52) as i32 - 1023 + 1;
    let significand = f64::from_bits(bits & ((1 << 52) - 1) | 1023 << 52);
    let mut mantissa = (significand * 2f64.powi(31)).round();
    if mantissa >= 2f64.powi(32) {
        mantissa /= 2.0;
        exponent += 1;
    }
    if exponent + 0x80 <= 0 {
        return [0; 5];
    }
    let sign = if x < 0.0 { 0x8000_0000 } else { 0 };
    let [a, b, c, d] = (mantissa as u32 & 0x7FFF_FFFF | sign).to_le_bytes();
    [a, b, c, d, (exponent + 0x80).min(0xFF) as u8]
}

/// Writes a scalar's value; false if it's the wrong kind, or a string
/// longer than the space it has.
pub fn set(memc: &mut Memc, workspace: u32, kind: VariableKind, a: u32, value: &BasicValue) -> bool {
    let mut write = |address: u32, bytes: &[u8]| {
        bytes.iter().enumerate().all(|(i, b)| memc.debug_write(address.wrapping_add(i as u32), *b, Space::Logical))
    };
    match (kind, value) {
        (VariableKind::Integer, BasicValue::Integer(n)) => write(a, &n.to_le_bytes()),
        (VariableKind::Integer, BasicValue::Real(x)) => {
            let whole = x.trunc();
            (i32::MIN as f64..=i32::MAX as f64).contains(&whole) && write(a, &(whole as i32).to_le_bytes())
        }
        (VariableKind::Real, _) => value.number().is_some_and(|x| write(a, &encode_real(x))),
        (VariableKind::String, BasicValue::String(s)) => {
            let characters: Vec<u8> = s.chars().map(|c| c as u32 as u8).collect();
            let m = BasicMemory { memc, workspace };
            let (capacity, address) = (m.capacity(a), m.word(a));
            if characters.len() > capacity {
                return false;
            }
            let mut write = |address: u32, bytes: &[u8]| {
                bytes
                    .iter()
                    .enumerate()
                    .all(|(i, b)| memc.debug_write(address.wrapping_add(i as u32), *b, Space::Logical))
            };
            write(address, &characters) && write(a.wrapping_add(4), &[characters.len() as u8])
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::format_real;

    #[test]
    fn reals_print_as_basic_prints_them() {
        for (x, text) in [
            (0.1, "0.1"),
            (1.0, "1"),
            (-2.5, "-2.5"),
            (100.0, "100"),
            (0.05, "5E-2"),
            (1e9, "1E9"),
            (123456789.4, "123456789"),
            (1.0 / 3.0, "0.333333333"),
            (999999999.9, "1E9"),
        ] {
            assert_eq!(format_real(x), text);
        }
    }
}
