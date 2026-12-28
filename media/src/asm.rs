//! An assembler for ARM2, ARM3 and ARM250 code, so programs can be
//! written and debugged on MacArch (VS Code's launch with `source`, the
//! MCP `assemble` tool, `macarch-cli assemble`). The syntax is BBC BASIC
//! V's assembler as a file of its own, with some ObjAsm spellings:
//!
//! ```text
//!         ORG &8000               ; where it loads (the default)
//! .start  ADR R0, message         ; labels: .name, name:, or a name in column 1
//!         SWI "OS_Write0"         ; or SWI OS_Write0, SWI XOS_Write0, SWI &02
//!         SWI OS_NewLine
//!         SWI OS_Exit
//! .message
//!         EQUS "Hello, world!"
//!         EQUB 0
//!         ALIGN
//! ```
//!
//! Instructions: everything the ARM2 has (data processing with S, and P
//! for TSTP and the like; MUL, MLA; LDR/STR with B and T and every
//! addressing mode, `LDR R0, =value` from a literal pool, `LDR R0, label`;
//! LDM/STM with IA IB DA DB FD ED FA EA, ! and ^; B, BL; SWI by name or
//! number; CDP, MRC, MCR, LDC, STC), SWP (ARM3 and ARM250), and ADR,
//! ADRL and NOP. Conditions go before or after the suffixes (ADDEQS or
//! ADDSEQ). An immediate that doesn't fit is tried the other way round
//! (MOV R0, #-1 becomes MVN R0, #0). Registers: R0-R15, PC, LR, SP, the
//! APCS names (a1-a4, v1-v6, sl, fp, ip), and `name RN 5`.
//!
//! Directives: ORG, ENTRY (start here rather than at the first byte),
//! ALIGN \[n\], EQUB/DCB, EQUW/DCW, EQUD/DCD, EQUS/DCS (bytes, words and
//! strings, comma separated), SKIP/SPACE n, LTORG (place the literal pool;
//! otherwise it goes at the end), INCLUDE "file", INCBIN "file", END;
//! and constants: `name EQU value`, `name * value` or `name = value`.
//! Expressions are the debugger's (&hex, $hex, 0x, %binary, 'c', the C
//! operators), with labels, constants, SWI names, and `.` for the address
//! of the current statement. Comments start with ; \ or //.

mod mnemonic;
mod pass;
mod source;

use crate::host;
use crate::symbols::{SourceLocation, SymbolTable};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;

pub use mnemonic::immediate;
use pass::Pass;
use source::Source;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub location: SourceLocation,
    pub message: String,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}: {}", self.location, self.message)
    }
}

/// What went wrong: every error found, with its line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub diagnostics: Vec<Diagnostic>,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for (i, d) in self.diagnostics.iter().enumerate() {
            write!(f, "{}{d}", if i > 0 { "\n" } else { "" })?;
        }
        Ok(())
    }
}

impl std::error::Error for Failure {}

/// An assembled program (or one built some other way: its bytes, and where
/// they load and start).
#[derive(Debug, Clone, Default)]
pub struct Assembly {
    /// Where the code loads.
    pub origin: u32,
    pub bytes: Vec<u8>,
    /// Where it starts: ENTRY, or the origin.
    pub entry: u32,
    /// The labels, and the source line of every instruction.
    pub symbols: SymbolTable,
    pub warnings: Vec<Diagnostic>,
}

impl Assembly {
    pub fn end(&self) -> u32 {
        self.origin.wrapping_add(self.bytes.len() as u32)
    }
}

/// Assembles a file (and the files it includes).
pub fn assemble_file(path: &str) -> Result<Assembly, Failure> {
    let mut source = Source::default();
    source.load(&host::standardized(path), None, 0);
    assemble(source)
}

/// Assembles source text; INCLUDEs are found beside `file`.
pub fn assemble_source(text: &str, file: &str) -> Result<Assembly, Failure> {
    let mut source = Source::default();
    source.expand(text, &host::standardized(file), 0);
    assemble(source)
}

fn assemble(source: Source) -> Result<Assembly, Failure> {
    let mut first = Pass::new(false, HashMap::new(), HashMap::new());
    first.run(&source.statements);
    let mut second = Pass::new(true, first.symbols, first.literal_is_move);
    second.run(&source.statements);
    let mut errors = source.problems;
    errors.append(&mut second.errors);
    errors.sort_by(|a, b| a.location.cmp(&b.location));
    if !errors.is_empty() {
        errors.truncate(100);
        return Err(Failure { diagnostics: errors });
    }
    let mut symbols = SymbolTable::new();
    for (name, value) in &second.labels {
        symbols.add(name, *value);
    }
    for (address, location) in second.lines {
        symbols.add_line(address, location);
    }
    Ok(Assembly {
        origin: second.origin,
        entry: second.entry.unwrap_or(second.origin),
        bytes: second.bytes,
        symbols,
        warnings: second.warnings,
    })
}
