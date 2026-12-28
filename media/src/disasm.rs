//! An ARM2 (26-bit) disassembler producing conventional Acorn-style syntax.

use crate::swi;
use crate::symbols::SymbolTable;

const CONDITIONS: [&str; 16] =
    ["EQ", "NE", "CS", "CC", "MI", "PL", "VS", "VC", "HI", "LS", "GE", "LT", "GT", "LE", "", "NV"];
const DATA_OPS: [&str; 16] = [
    "AND", "EOR", "SUB", "RSB", "ADD", "ADC", "SBC", "RSC", "TST", "TEQ", "CMP", "CMN", "ORR", "MOV", "BIC", "MVN",
];
const SHIFTS: [&str; 4] = ["LSL", "LSR", "ASR", "ROR"];

/// The register in the four bits from `at`.
fn reg(i: u32, at: u32) -> String {
    match i >> at & 0xF {
        15 => "PC".to_string(),
        n => format!("R{n}"),
    }
}

/// Small numbers in decimal, others in hex.
fn number(v: u32) -> String {
    if v < 10 { v.to_string() } else { format!("&{v:X}") }
}

fn shift_operand(i: u32) -> String {
    let rm = reg(i, 0);
    let shift = SHIFTS[(i >> 5 & 3) as usize];
    if i & 0x10 != 0 {
        return format!("{rm}, {shift} {}", reg(i, 8));
    }
    match (i >> 7 & 0x1F, shift) {
        (0, "LSL") => rm,
        (0, "ROR") => format!("{rm}, RRX"),
        (0, _) => format!("{rm}, {shift} #32"),
        (amount, _) => format!("{rm}, {shift} #{amount}"),
    }
}

fn branch_target(i: u32, address: u32) -> u32 {
    let offset = ((i << 8) as i32 >> 6) as u32;
    address.wrapping_add(8).wrapping_add(offset) & 0x03FF_FFFC
}

/// With symbols: branch targets show their names.
pub fn disassemble_with(i: u32, address: u32, symbols: &SymbolTable) -> String {
    let mut text = disassemble(i, address);
    if i >> 25 & 7 == 5
        && let Some(name) = symbols.describe(branch_target(i, address))
    {
        text += " ; ";
        text += &name;
    }
    text
}

pub fn disassemble(i: u32, address: u32) -> String {
    let c = CONDITIONS[(i >> 28) as usize];
    let bit = |b: u32| i >> b & 1 != 0;
    let flag = |b: u32, s: &'static str| if bit(b) { s } else { "" };
    let group = i >> 25 & 7;
    // An address in memory: the offset (with its comma) inside the brackets
    // or after them. (After, "#0" keeps it from reading as pre-indexed.)
    let indexed = |offset: String| {
        let rn = reg(i, 16);
        match (bit(24), offset.as_str()) {
            (true, _) => format!("[{rn}{offset}]{}", flag(21, "!")),
            (false, "") => format!("[{rn}], #0"),
            (false, _) => format!("[{rn}]{offset}"),
        }
    };
    let sign = if bit(23) { "" } else { "-" };
    let immediate_offset = |v: u32| if v == 0 { String::new() } else { format!(", #{sign}{}", number(v)) };
    match group {
        0 | 1 => {
            if i & 0x0FC0_00F0 == 0x0000_0090 {
                let (s, rd, rm, rs) = (flag(20, "S"), reg(i, 16), reg(i, 0), reg(i, 8));
                return if bit(21) {
                    format!("MLA{c}{s} {rd}, {rm}, {rs}, {}", reg(i, 12))
                } else {
                    format!("MUL{c}{s} {rd}, {rm}, {rs}")
                };
            }
            if i & 0x0FB0_0FF0 == 0x0100_0090 {
                let b = flag(22, "B");
                return format!("SWP{c}{b} {}, {}, [{}] ; ARM3/ARM250", reg(i, 12), reg(i, 0), reg(i, 16));
            }
            if group == 0 && i & 0x90 == 0x90 {
                return format!("UND{c} &{i:X} ; (halfword: undefined)");
            }
            let operand2 = if bit(25) {
                format!("#{}", number((i & 0xFF).rotate_right(i >> 7 & 0x1E)))
            } else {
                shift_operand(i)
            };
            let (s, rd, rn) = (flag(20, "S"), reg(i, 12), reg(i, 16));
            let op = i >> 21 & 0xF;
            let name = DATA_OPS[op as usize];
            match op {
                8..=11 if !bit(20) => format!("NOP{c} ; {name} with S=0"),
                8..=11 => format!("{name}{c}{} {rn}, {operand2}", if rd == "PC" { "P" } else { "" }),
                13 | 15 => format!("{name}{c}{s} {rd}, {operand2}"),
                _ => format!("{name}{c}{s} {rd}, {rn}, {operand2}"),
            }
        }
        2 | 3 => {
            if group == 3 && bit(4) {
                return format!("UND{c} &{i:X}");
            }
            let (pre, write_back) = (bit(24), bit(21));
            let name = format!(
                "{}{c}{}{}",
                if bit(20) { "LDR" } else { "STR" },
                flag(22, "B"),
                if !pre && write_back { "T" } else { "" }
            );
            let rd = reg(i, 12);
            if bit(25) {
                return format!("{name} {rd}, {}", indexed(format!(", {sign}{}", shift_operand(i))));
            }
            let offset = i & 0xFFF;
            if i >> 16 & 0xF == 15 && pre && !write_back {
                let pc = address.wrapping_add(8);
                let target = if bit(23) { pc.wrapping_add(offset) } else { pc.wrapping_sub(offset) };
                return format!("{name} {rd}, &{:X}", target & 0x03FF_FFFF);
            }
            format!("{name} {rd}, {}", indexed(immediate_offset(offset)))
        }
        4 => {
            let mut list: Vec<String> = vec![];
            let mut n = 0;
            while n < 16 {
                if !bit(n) {
                    n += 1;
                    continue;
                }
                let last = n + (i >> n & 0xFFFF & (0xFFFF >> n)).trailing_ones() - 1;
                if last > n + 1 {
                    list.push(format!("{}-{}", reg(n, 0), reg(last, 0)));
                    n = last + 1;
                } else {
                    list.push(reg(n, 0));
                    n += 1;
                }
            }
            format!(
                "{}{c}{}{} {}{}, {{{}}}{}",
                if bit(20) { "LDM" } else { "STM" },
                if bit(23) { "I" } else { "D" },
                if bit(24) { "B" } else { "A" },
                reg(i, 16),
                flag(21, "!"),
                list.join(","),
                flag(22, "^")
            )
        }
        5 => format!("B{}{c} &{:X}", flag(24, "L"), branch_target(i, address)),
        6 => {
            // LDC/STC: undefined on these machines (no such coprocessor).
            let name = if bit(20) { "LDC" } else { "STC" };
            let (cp, crd) = (i >> 8 & 0xF, i >> 12 & 0xF);
            let address = indexed(immediate_offset((i & 0xFF) * 4));
            format!("{name}{c}{} p{cp}, c{crd}, {address} ; no coprocessor", flag(22, "L"))
        }
        _ => {
            if bit(24) {
                let n = i & 0x00FF_FFFF;
                return format!("SWI{c} {}", swi::name(n).unwrap_or_else(|| format!("&{n:X}")));
            }
            let (cp, crn, crd, crm) = (i >> 8 & 0xF, i >> 16 & 0xF, i >> 12 & 0xF, i & 0xF);
            let op2 = match i >> 5 & 7 {
                0 => String::new(),
                n => format!(", {n}"),
            };
            if bit(4) {
                let name = if bit(20) { "MRC" } else { "MCR" };
                let note = if cp == 15 { "ARM3 cache control" } else { "no coprocessor" };
                return format!("{name}{c} p{cp}, {}, {}, c{crn}, c{crm}{op2} ; {note}", i >> 21 & 7, reg(i, 12));
            }
            format!("CDP{c} p{cp}, {}, c{crd}, c{crn}, c{crm}{op2} ; no coprocessor", i >> 20 & 0xF)
        }
    }
}
