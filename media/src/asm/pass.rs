//! Assembling the statements. This is done twice: the first pass finds
//! where the labels are.

use super::Diagnostic;
use super::mnemonic::{Mnemonic, alternative, data_op, immediate, mnemonic, split_immediate, standard_register};
use super::source::{Statement, is_name_character, quoted, split};
use crate::expr::{Context, Expression};
use crate::swi;
use crate::symbols::SourceLocation;
use crate::text::{self, trim};
use std::collections::{BTreeMap, HashMap};
use std::ops::RangeInclusive;

type R<T> = Result<T, String>;

fn error<T>(s: impl Into<String>) -> R<T> {
    Err(s.into())
}

/// A literal waiting for LTORG or the end: where the LDR is, and the value.
struct Literal {
    offset: usize,
    address: u32,
    value: u32,
    location: SourceLocation,
}

pub(super) struct Pass {
    is_final: bool,
    /// The first pass's symbols.
    previous: HashMap<String, i64>,
    /// Decisions the first pass makes that the second must keep, so
    /// addresses don't move: whether `LDR Rd, =value` became a MOV, by
    /// statement.
    pub literal_is_move: HashMap<usize, bool>,
    pub symbols: HashMap<String, i64>,
    pub labels: BTreeMap<String, u32>,
    aliases: HashMap<String, u32>,
    pub origin: u32,
    pc: u32,
    pub bytes: Vec<u8>,
    pub entry: Option<u32>,
    pub lines: Vec<(u32, SourceLocation)>,
    pub errors: Vec<Diagnostic>,
    pub warnings: Vec<Diagnostic>,
    literals: Vec<Literal>,
    /// The current statement: its address, and whether an expression
    /// used something not defined yet (first pass only).
    here: u32,
    unresolved: bool,
    location: SourceLocation,
}

impl Context for Pass {
    fn register(&mut self, _: &str) -> Option<i64> {
        None
    }
    fn read_byte(&mut self, _: u32) -> u8 {
        0
    }
    fn read_word(&mut self, _: u32) -> u32 {
        0
    }
    fn symbol(&mut self, name: &str) -> Option<i64> {
        if name == "." {
            return Some(self.here as i64);
        }
        let n = name.strip_prefix('.').unwrap_or(name);
        // (What's defined further on is, in the first pass, in the second.)
        let known = self.symbols.get(n).or_else(|| self.previous.get(n)).copied();
        known.or_else(|| swi::number_of_exact(n).map(i64::from)).or_else(|| {
            self.unresolved |= !self.is_final;
            (!self.is_final).then_some(0)
        })
    }
}

/// p15, CP15 or 15 (`letter` "P"); c3, CR3 or 3 (`letter` "C").
fn coprocessor_number(s: &str, long: &str, letter: &str) -> Option<u32> {
    let t = trim(s).to_uppercase();
    let digits = t.strip_prefix(long).or_else(|| t.strip_prefix(letter)).unwrap_or(&t);
    text::number(digits, 10, 15).map(|n| n as u32)
}

fn coprocessor(s: &str) -> R<u32> {
    coprocessor_number(s, "CP", "P").ok_or_else(|| format!("expected a coprocessor (p0-p15), not {s}"))
}

fn coprocessor_register(s: &str) -> R<u32> {
    coprocessor_number(s, "CR", "C").ok_or_else(|| format!("expected a coprocessor register (c0-c15), not {s}"))
}

fn expect(operands: &[String], counts: RangeInclusive<usize>, form: &str) -> R<()> {
    if !counts.contains(&operands.len()) || operands.iter().any(String::is_empty) {
        return error(format!("expected {form}"));
    }
    Ok(())
}

fn is_shift(s: &str) -> bool {
    let t = trim(s).to_uppercase();
    let ends = |rest: &str| text::characters(rest).next().is_none_or(|c| !is_name_character(c));
    ["LSL", "ASL", "LSR", "ASR", "ROR", "RRX"].iter().any(|n| t.strip_prefix(n).is_some_and(ends))
}

/// "[Rn, offset]!" as what's inside the brackets, split, and what's after.
fn bracketed(address: &str) -> R<(Vec<String>, &str)> {
    let inside = address.strip_prefix('[').and_then(|a| a.rsplit_once(']'));
    let (inner, after) = inside.ok_or("missing ]")?;
    Ok((split(inner), trim(after)))
}

/// Sets the up bit (add the offset) for `up`.
fn up_bit(up: bool) -> u32 {
    if up { 0x0080_0000 } else { 0 }
}

impl Pass {
    pub fn new(is_final: bool, previous: HashMap<String, i64>, literal_is_move: HashMap<usize, bool>) -> Self {
        Pass {
            is_final,
            previous,
            literal_is_move,
            symbols: HashMap::new(),
            labels: BTreeMap::new(),
            aliases: HashMap::new(),
            origin: 0x8000,
            pc: 0x8000,
            bytes: vec![],
            entry: None,
            lines: vec![],
            errors: vec![],
            warnings: vec![],
            literals: vec![],
            here: 0,
            unresolved: false,
            location: SourceLocation::new("", 0),
        }
    }

    pub fn run(&mut self, statements: &[Statement]) {
        for (index, s) in statements.iter().enumerate() {
            self.location = s.location.clone();
            self.here = self.pc;
            self.unresolved = false;
            let start = self.bytes.len();
            match self.statement(s, index) {
                Ok(true) => break,
                Ok(false) => {}
                Err(message) => {
                    self.fail(s.location.clone(), message);
                    // Keep addresses where they'd be: an instruction is a word.
                    if self.bytes.len() == start && s.op.as_deref().is_some_and(|op| mnemonic(op).is_some()) {
                        self.emit(0);
                    }
                }
            }
        }
        if let Some(s) = statements.last() {
            self.location = s.location.clone();
        }
        self.flush_literals();
    }

    fn fail(&mut self, location: SourceLocation, message: String) {
        if self.is_final {
            self.errors.push(Diagnostic { location, message });
        }
    }

    fn warn(&mut self, message: impl Into<String>) {
        if self.is_final {
            self.warnings.push(Diagnostic { location: self.location.clone(), message: message.into() });
        }
    }

    // MARK: Output

    fn emit(&mut self, w: u32) {
        self.mark_line();
        self.emit_bytes(&w.to_le_bytes());
    }

    fn emit_bytes(&mut self, b: &[u8]) {
        self.bytes.extend_from_slice(b);
        self.pc = self.pc.wrapping_add(b.len() as u32);
    }

    fn emit_fill(&mut self, count: usize, fill: u8) {
        self.bytes.resize(self.bytes.len() + count, fill);
        self.pc = self.pc.wrapping_add(count as u32);
    }

    /// The code from here on is this line's.
    fn mark_line(&mut self) {
        self.lines.push((self.pc, self.location.clone()));
    }

    fn flush_literals(&mut self) {
        for l in std::mem::take(&mut self.literals) {
            let offset = self.pc as i64 - l.address as i64 - 8;
            self.emit_bytes(&l.value.to_le_bytes());
            if offset.abs() > 4095 {
                self.fail(l.location, "the literal pool is too far away (put an LTORG nearer)".to_string());
                continue;
            }
            let at = &mut self.bytes[l.offset..][..4];
            let mut w = u32::from_le_bytes([at[0], at[1], at[2], at[3]]);
            if offset < 0 {
                w &= !up_bit(true);
            }
            at.copy_from_slice(&(w | offset.unsigned_abs() as u32).to_le_bytes());
        }
    }

    // MARK: Expressions

    fn value(&mut self, s: &str) -> R<i64> {
        let t = trim(s);
        if t.is_empty() {
            return error("missing value");
        }
        Expression::parse(t).and_then(|e| e.evaluate(self)).map_err(|e| e.0)
    }

    fn word(&mut self, s: &str) -> R<u32> {
        Ok(self.value(s)? as u32)
    }

    /// A value that decides how much space something takes, so must be known now.
    fn size(&mut self, s: &str) -> R<i64> {
        let v = self.value(s)?;
        if self.unresolved {
            return error(format!("{s} must be defined before it's used here"));
        }
        Ok(v)
    }

    fn field(&mut self, s: &str, max: i64, what: &str) -> R<u32> {
        match self.value(s)? {
            v if (0..=max).contains(&v) => Ok(v as u32),
            _ => error(format!("{what} must be 0-{max}")),
        }
    }

    /// How far a label is from the PC as an instruction here reads it.
    fn distance(&mut self, s: &str) -> R<u32> {
        Ok(self.word(s)?.wrapping_sub(self.pc.wrapping_add(8)))
    }

    fn define(&mut self, name: &str, v: i64) -> R<()> {
        if self.symbols.contains_key(name) {
            return error(format!("{name} is defined twice"));
        }
        let upper = name.to_uppercase();
        if self.aliases.contains_key(&upper) || standard_register(&upper).is_some() {
            return error(format!("{name} is a register name"));
        }
        self.symbols.insert(name.to_string(), v);
        Ok(())
    }

    fn reg(&self, s: &str) -> R<u32> {
        let t = trim(s).to_uppercase();
        let found = standard_register(&t).or_else(|| self.aliases.get(&t).copied());
        found.ok_or_else(|| format!("expected a register, not {s}"))
    }

    // MARK: Statements

    /// Returns true at END.
    fn statement(&mut self, s: &Statement, index: usize) -> R<bool> {
        let op = s.op.as_deref().unwrap_or("");
        let label = s.label.as_deref().unwrap_or("");
        if !label.is_empty() && op != "EQU" && op != "RN" {
            let pc = self.pc;
            self.define(label, pc as i64)?;
            self.labels.insert(label.to_string(), pc);
            if self.is_final && self.previous.get(label).is_some_and(|&old| old != pc as i64) {
                return error(format!("{label} moved between passes (a size depends on something defined later)"));
            }
        }
        let operands = split(&s.operands);
        match op {
            "" => {}
            "EQU" | "RN" if label.is_empty() => return error(format!("{op} needs a name before it")),
            "EQU" => {
                let v = self.value(&s.operands)?;
                self.define(label, v)?;
            }
            "RN" => {
                let r = self.reg(&s.operands)?;
                self.aliases.insert(label.to_uppercase(), r);
            }
            "ORG" => {
                let v = self.size(&s.operands)? as u32;
                if self.bytes.is_empty() {
                    self.origin = v;
                    self.pc = v;
                } else if v < self.pc {
                    return error("ORG can't go backwards once code is assembled");
                } else if v - self.pc > LARGEST {
                    return error("ORG is too far on from the code before it");
                } else {
                    self.emit_fill((v - self.pc) as usize, 0);
                }
            }
            "ENTRY" => self.entry = Some(self.pc),
            "END" => return Ok(true),
            "LTORG" => self.flush_literals(),
            "ALIGN" => {
                let n = if s.operands.is_empty() { 4 } else { self.size(&s.operands)? };
                if n <= 0 || n & (n - 1) != 0 {
                    return error("ALIGN needs a power of two");
                }
                if n > LARGEST as i64 {
                    return error("ALIGN size out of range");
                }
                self.emit_fill((-(self.pc as i64)).rem_euclid(n) as usize, 0);
            }
            "SKIP" | "SPACE" => {
                let count = operands.first().ok_or("SKIP needs a size")?;
                let n = self.size(count)?;
                if !(0..=0x100_0000).contains(&n) {
                    return error("SKIP size out of range");
                }
                let fill = if let Some(f) = operands.get(1) { self.value(f)? as u8 } else { 0 };
                self.emit_fill(n as usize, fill);
            }
            "INCBIN" | "BIN" => {
                self.mark_line();
                self.emit_bytes(&s.data);
            }
            "EQUB" | "DCB" | "EQUS" | "DCS" => {
                self.mark_line();
                for item in &operands {
                    if item.starts_with('"') {
                        self.emit_bytes(quoted(item)?.as_bytes());
                        continue;
                    }
                    let v = self.value(item)?;
                    if !(-128..=255).contains(&v) {
                        self.warn(format!("{item} doesn't fit in a byte"));
                    }
                    self.emit_bytes(&[v as u8]);
                }
            }
            "EQUW" | "DCW" => {
                self.mark_line();
                for item in &operands {
                    let v = self.value(item)?;
                    if !(-32768..=65535).contains(&v) {
                        self.warn(format!("{item} doesn't fit in 16 bits"));
                    }
                    self.emit_bytes(&(v as u16).to_le_bytes());
                }
            }
            "EQUD" | "DCD" => {
                self.mark_line();
                if self.pc & 3 != 0 {
                    self.warn("EQUD at an address that isn't a multiple of 4 (use ALIGN)");
                }
                for item in &operands {
                    let v = self.word(item)?;
                    self.emit_bytes(&v.to_le_bytes());
                }
            }
            _ => {
                let m = mnemonic(op).ok_or_else(|| format!("unknown instruction {op}"))?;
                if self.pc & 3 != 0 {
                    return error("instructions must be word aligned (use ALIGN after strings)");
                }
                self.instruction(&m, &operands, index)?;
            }
        }
        Ok(false)
    }

    fn instruction(&mut self, m: &Mnemonic, ops: &[String], index: usize) -> R<()> {
        let cond = m.condition << 28;
        match m.base {
            "B" | "BL" => {
                expect(ops, 1..=1, &format!("{} address", m.base))?;
                let offset = self.distance(&ops[0])? as i32;
                if !self.unresolved {
                    if offset & 3 != 0 {
                        return error("branch target isn't word aligned");
                    }
                    if !(-0x200_0000..0x200_0000).contains(&offset) {
                        return error("branch target out of range");
                    }
                }
                let link = if m.base == "BL" { 0x0100_0000 } else { 0 };
                self.emit(cond | 0x0A00_0000 | link | (offset >> 2) as u32 & 0xFF_FFFF);
            }
            "SWI" | "SVC" => {
                expect(ops, 1..=1, "SWI number or name")?;
                let n = if ops[0].starts_with('"') {
                    let name = quoted(&ops[0])?;
                    swi::number(&name).ok_or_else(|| format!("unknown SWI {name} (use its number)"))?
                } else {
                    self.word(&ops[0])?
                };
                if n > 0xFF_FFFF {
                    return error("SWI number out of range");
                }
                self.emit(cond | 0x0F00_0000 | n);
            }
            "NOP" => {
                expect(ops, 0..=0, "no operands")?;
                self.emit(cond | 0x01A0_0000);
            }
            "MUL" | "MLA" => {
                let mla = m.base == "MLA";
                if mla {
                    expect(ops, 4..=4, "Rd, Rm, Rs, Rn")?;
                } else {
                    expect(ops, 3..=3, "Rd, Rm, Rs")?;
                }
                let (rd, rm, rs) = (self.reg(&ops[0])?, self.reg(&ops[1])?, self.reg(&ops[2])?);
                let rn = if mla { 0x0020_0000 | self.reg(&ops[3])? << 12 } else { 0 };
                if rd == rm {
                    self.warn(format!("{} with Rd the same as Rm gives the wrong result on the ARM2", m.base));
                }
                if rd == 15 {
                    self.warn(format!("{} into PC is unpredictable", m.base));
                }
                let s = if m.flags == "S" { 0x0010_0000 } else { 0 };
                self.emit(cond | rn | s | rd << 16 | rs << 8 | 0x90 | rm);
            }
            "SWP" => {
                expect(ops, 3..=3, "Rd, Rm, [Rn]")?;
                let (rd, rm) = (self.reg(&ops[0])?, self.reg(&ops[1])?);
                let rn = trim(&ops[2]).strip_prefix('[').and_then(|a| a.strip_suffix(']')).ok_or("expected [Rn]")?;
                let rn = self.reg(rn)?;
                let b = if m.flags == "B" { 0x0040_0000 } else { 0 };
                self.emit(cond | 0x0100_0090 | b | rn << 16 | rd << 12 | rm);
            }
            "ADR" => {
                expect(ops, 2..=2, "Rd, address")?;
                let rd = self.reg(&ops[0])?;
                let offset = self.distance(&ops[1])?;
                let bits = if let Some(n) = immediate(offset) {
                    0x028F_0000 | n
                } else if let Some(n) = immediate(offset.wrapping_neg()) {
                    0x024F_0000 | n
                } else if self.unresolved {
                    0x028F_0000
                } else {
                    return error("ADR can't reach that address in one instruction (use ADRL)");
                };
                self.emit(cond | bits | rd << 12);
            }
            "ADRL" => {
                expect(ops, 2..=2, "Rd, address")?;
                let rd = self.reg(&ops[0])?;
                let offset = self.distance(&ops[1])? as i32;
                let op = if offset >= 0 { 0x0280_0000 } else { 0x0240_0000 };
                let (a, b) = match split_immediate(offset.unsigned_abs()) {
                    Some(parts) => parts,
                    None if self.unresolved => (0, 0),
                    None => return error("ADRL can't reach that address in two instructions"),
                };
                self.emit(cond | op | 15 << 16 | rd << 12 | a);
                self.emit(cond | op | rd << 16 | rd << 12 | b);
            }
            "LDR" | "STR" => self.single_transfer(m, ops, index)?,
            "LDM" | "STM" => self.block_transfer(m, ops)?,
            "MRC" | "MCR" => {
                expect(ops, 5..=6, "p15, op1, Rd, CRn, CRm[, op2]")?;
                let (cp, op1, rd) = (coprocessor(&ops[0])?, self.field(&ops[1], 7, "op1")?, self.reg(&ops[2])?);
                let (crn, crm) = (coprocessor_register(&ops[3])?, coprocessor_register(&ops[4])?);
                let op2 = if let Some(o) = ops.get(5) { self.field(o, 7, "op2")? } else { 0 };
                let load = if m.base == "MRC" { 0x0010_0000 } else { 0 };
                self.emit(cond | 0x0E00_0010 | op1 << 21 | load | crn << 16 | rd << 12 | cp << 8 | op2 << 5 | crm);
            }
            "CDP" => {
                expect(ops, 5..=6, "p, op1, CRd, CRn, CRm[, op2]")?;
                let (cp, op1) = (coprocessor(&ops[0])?, self.field(&ops[1], 15, "op1")?);
                let crd = coprocessor_register(&ops[2])?;
                let (crn, crm) = (coprocessor_register(&ops[3])?, coprocessor_register(&ops[4])?);
                let op2 = if let Some(o) = ops.get(5) { self.field(o, 7, "op2")? } else { 0 };
                self.emit(cond | 0x0E00_0000 | op1 << 20 | crn << 16 | crd << 12 | cp << 8 | op2 << 5 | crm);
            }
            "LDC" | "STC" => self.coprocessor_transfer(m, ops)?,
            _ => self.data_processing(m, ops)?,
        }
        Ok(())
    }

    // MARK: Data processing

    /// The register form of operand 2: Rm, or Rm with a shift.
    fn shifted_register(&mut self, ops: &[String], allow_register_shift: bool) -> R<u32> {
        let rm = self.reg(ops.first().ok_or("missing operand")?)?;
        match ops {
            [_] => Ok(rm),
            [_, shift] => Ok(rm | self.shift(shift, allow_register_shift)?),
            _ => error("too many operands"),
        }
    }

    /// Bits 4-11 for "LSL #3", "ASR R2", "RRX".
    fn shift(&mut self, s: &str, allow_register: bool) -> R<u32> {
        let t = trim(s);
        let name = text::first_characters(t, 3);
        let rest = trim(&t[name.len()..]);
        let name = name.to_uppercase();
        let kind = match name.as_str() {
            "RRX" if rest.is_empty() => return Ok(3 << 5),
            "RRX" => return error("RRX takes no amount"),
            "LSL" | "ASL" => 0,
            "LSR" => 1,
            "ASR" => 2,
            "ROR" => 3,
            _ => return error(format!("expected a shift (LSL, LSR, ASR, ROR, RRX), not {s}")),
        };
        if let Some(amount) = rest.strip_prefix('#') {
            let n = self.value(amount)?;
            if self.unresolved {
                return Ok(kind << 5);
            }
            match kind {
                0 if !(0..=31).contains(&n) => return error("LSL by 0-31"),
                3 if !(1..=31).contains(&n) => {
                    return error("ROR by 1-31 (RRX for a one-bit rotate through carry)");
                }
                1 | 2 if !(1..=32).contains(&n) => return error(format!("{name} by 1-32")),
                _ => {}
            }
            return Ok((n as u32 & 31) << 7 | kind << 5);
        }
        if !allow_register {
            return error("only a shift by a constant here");
        }
        Ok(self.reg(rest)? << 8 | kind << 5 | 0x10)
    }

    fn data_processing(&mut self, m: &Mnemonic, ops: &[String]) -> R<()> {
        let mut op = data_op(m.base).ok_or_else(|| format!("unknown instruction {}", m.base))?;
        let compare = (8..=11).contains(&op);
        let rd;
        let mut rn = 0;
        let operand2 = if compare {
            expect(ops, 2..=3, "Rn, operand")?;
            rn = self.reg(&ops[0])?;
            rd = if m.flags == "P" { 15 } else { 0 };
            &ops[1..]
        } else if op == 13 || op == 15 {
            expect(ops, 2..=3, "Rd, operand")?;
            rd = self.reg(&ops[0])?;
            &ops[1..]
        } else {
            expect(ops, 2..=4, "Rd, Rn, operand")?;
            rd = self.reg(&ops[0])?;
            // ADD R0, #1 and ADD R0, R1, LSL #2 mean Rd is also Rn.
            if ops.len() == 2 || (ops.len() == 3 && is_shift(&ops[2])) {
                rn = rd;
                &ops[1..]
            } else {
                rn = self.reg(&ops[1])?;
                &ops[2..]
            }
        };
        let bits = if let Some(v) = operand2[0].strip_prefix('#') {
            if operand2.len() > 1 {
                return error("an immediate takes no shift");
            }
            let v = self.word(v)?;
            if let Some(n) = immediate(v) {
                0x0200_0000 | n
            } else if let Some((other, n)) = alternative(op, v) {
                op = other;
                0x0200_0000 | n
            } else if self.unresolved {
                0x0200_0000
            } else {
                return error(format!(
                    "can't make &{v:X} as an immediate (an 8-bit value rotated by an even amount); use LDR R, =value"
                ));
            }
        } else {
            self.shifted_register(operand2, true)?
        };
        let s = if compare || m.flags == "S" { 0x0010_0000 } else { 0 };
        self.emit(m.condition << 28 | op << 21 | s | rn << 16 | rd << 12 | bits);
        Ok(())
    }

    // MARK: Memory

    /// An offset: #value, or [+|-]Rm with a constant shift. Returns the
    /// bits (with I set for a register, and U for one that's added).
    fn offset(&mut self, ops: &[String]) -> R<u32> {
        let Some(first) = ops.first() else { return Ok(up_bit(true)) };
        if let Some(v) = first.strip_prefix('#') {
            if ops.len() > 1 {
                return error("an immediate offset takes no shift");
            }
            let v = self.value(v)?;
            if self.unresolved {
                return Ok(up_bit(true));
            }
            if !(-4095..=4095).contains(&v) {
                return error("offset out of range (±4095)");
            }
            return Ok(up_bit(v >= 0) | v.unsigned_abs() as u32);
        }
        let r = trim(first);
        let mut rest = ops.to_vec();
        rest[0] = r.strip_prefix(['-', '+']).unwrap_or(r).to_string();
        Ok(0x0200_0000 | up_bit(!r.starts_with('-')) | self.shifted_register(&rest, false)?)
    }

    fn single_transfer(&mut self, m: &Mnemonic, ops: &[String], index: usize) -> R<()> {
        if ops.len() < 2 || ops[0].is_empty() || ops[1].is_empty() {
            return error("expected Rd, address");
        }
        let load = m.base == "LDR";
        let rd = self.reg(&ops[0])? << 12;
        let byte = m.flags.contains('B');
        let translate = m.flags.contains('T');
        let cond = m.condition << 28;
        let base = cond | 0x0400_0000 | if byte { 0x0040_0000 } else { 0 } | if load { 0x0010_0000 } else { 0 } | rd;
        let address = trim(&ops[1]);

        if let Some(v) = address.strip_prefix('=') {
            if !load || ops.len() != 2 || translate {
                return error("=value only with LDR Rd, =value");
            }
            let v = self.word(v)?;
            let short = match (immediate(v), immediate(!v)) {
                (Some(n), _) => Some(0x03A0_0000 | n),
                (None, Some(n)) => Some(0x03E0_0000 | n),
                _ => None,
            };
            let possible = !self.unresolved && short.is_some() && !byte;
            if *self.literal_is_move.entry(index).or_insert(possible) {
                self.emit(cond | rd | short.unwrap_or(0x03E0_0000));
            } else {
                let (offset, address, location) = (self.bytes.len(), self.pc, self.location.clone());
                self.literals.push(Literal { offset, address, value: v, location });
                self.emit(base | 0x0180_0000 | 15 << 16);
            }
            return Ok(());
        }

        if address.starts_with('[') {
            let (inner, after) = bracketed(address)?;
            let rn = self.reg(inner.first().ok_or("expected [Rn...]")?)? << 16;
            if ops.len() == 2 {
                // Pre-indexed: [Rn, offset]{!}
                let write_back = match after {
                    "" => 0,
                    "!" => 0x0020_0000,
                    _ => return error(format!("unexpected {after}")),
                };
                if translate {
                    return error("T only with post-indexed addressing ([Rn], offset)");
                }
                let bits = self.offset(&inner[1..])?;
                self.emit(base | rn | 0x0100_0000 | write_back | bits);
            } else {
                // Post-indexed: [Rn], offset
                if inner.len() != 1 || !after.is_empty() {
                    return error("expected [Rn], offset");
                }
                let bits = self.offset(&ops[2..])?;
                self.emit(base | rn | if translate { 0x0020_0000 } else { 0 } | bits);
            }
            return Ok(());
        }

        // A label: PC relative.
        if ops.len() != 2 || translate {
            return error("expected Rd, [Rn...] or Rd, label");
        }
        let offset = self.distance(address)? as i32;
        if !self.unresolved && !(-4095..=4095).contains(&offset) {
            return error(format!("{address} is out of range (±4095 bytes)"));
        }
        let magnitude = if self.unresolved { 0 } else { offset.unsigned_abs() };
        self.emit(base | 0x0100_0000 | 15 << 16 | up_bit(offset >= 0) | magnitude);
        Ok(())
    }

    fn block_transfer(&mut self, m: &Mnemonic, ops: &[String]) -> R<()> {
        expect(ops, 2..=2, "Rn{!}, {registers}{^}")?;
        let load = m.base == "LDM";
        let rn = trim(&ops[0]);
        let write_back = rn.ends_with('!');
        let rn = self.reg(rn.strip_suffix('!').unwrap_or(rn))?;
        let list = trim(&ops[1]);
        let psr = list.ends_with('^');
        let list = trim(list.strip_suffix('^').unwrap_or(list));
        let list = list.strip_prefix('{').and_then(|l| l.strip_suffix('}')).ok_or("expected {registers}")?;
        let mut mask = 0u32;
        for item in split(list).iter().filter(|i| !i.is_empty()) {
            let range = item.trim_start_matches('-');
            let (first, last) = match range.split_once('-') {
                Some((first, last)) if !last.is_empty() => (first, last),
                Some((first, _)) => (first, first),
                None => (range, range),
            };
            let (a, b) = (self.reg(first)?, self.reg(last)?);
            if a > b {
                return error(format!("register range {item} goes backwards"));
            }
            mask |= (a..=b).fold(0, |m, r| m | 1 << r);
        }
        if mask == 0 {
            return error("no registers");
        }
        // Increment or decrement, and before or after.
        let (up, before) = match (m.flags.as_str(), load) {
            ("IB", _) | ("ED", true) | ("FA", false) => (true, true),
            ("DA", _) | ("FA", true) | ("ED", false) => (false, false),
            ("DB", _) | ("EA", true) | ("FD", false) => (false, true),
            _ => (true, false),
        };
        if write_back && load && mask & 1 << rn != 0 {
            self.warn("loading the base register with write-back: the loaded value wins");
        }
        let bit = |on: bool, b: u32| if on { b } else { 0 };
        self.emit(
            m.condition << 28
                | 0x0800_0000
                | bit(before, 0x0100_0000)
                | up_bit(up)
                | bit(psr, 0x0040_0000)
                | bit(write_back, 0x0020_0000)
                | bit(load, 0x0010_0000)
                | rn << 16
                | mask,
        );
        Ok(())
    }

    /// A coprocessor's offset, in words, with U set if it's added.
    fn words(&self, v: i64) -> R<u32> {
        if self.unresolved {
            return Ok(up_bit(true));
        }
        if v % 4 != 0 || !(-1020..=1020).contains(&v) {
            return error("offset must be a multiple of 4 within ±1020");
        }
        Ok(up_bit(v >= 0) | (v.unsigned_abs() / 4) as u32)
    }

    fn constant_words(&mut self, s: Option<&String>) -> R<u32> {
        let Some(s) = s else { return Ok(up_bit(true)) };
        let v = self.value(s.strip_prefix('#').ok_or("coprocessor offsets are #constants")?)?;
        self.words(v)
    }

    fn coprocessor_transfer(&mut self, m: &Mnemonic, ops: &[String]) -> R<()> {
        if ops.len() < 3 {
            return error("expected p, CRd, [Rn, #offset]");
        }
        let (cp, crd) = (coprocessor(&ops[0])?, coprocessor_register(&ops[1])?);
        let address = trim(&ops[2]);
        let place = if address.starts_with('[') {
            let (inner, after) = bracketed(address)?;
            let rn = self.reg(inner.first().ok_or("expected [Rn...]")?)? << 16;
            if ops.len() == 3 {
                let write_back = if after == "!" { 0x0020_0000 } else { 0 };
                rn | 0x0100_0000 | write_back | self.constant_words(inner.get(1))?
            } else {
                rn | 0x0020_0000 | self.constant_words(ops.get(3))?
            }
        } else {
            let offset = self.distance(address)? as i32;
            0x0100_0000 | 15 << 16 | self.words(offset as i64)?
        };
        let long = if m.flags == "L" { 0x0040_0000 } else { 0 };
        let load = if m.base == "LDC" { 0x0010_0000 } else { 0 };
        self.emit(m.condition << 28 | 0x0C00_0000 | long | load | crd << 12 | cp << 8 | place);
        Ok(())
    }
}

/// The most a program can be made to skip at once: what the ARM can address.
const LARGEST: u32 = 0x400_0000;
