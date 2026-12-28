//! Names for addresses, and the source lines that made the code at them.

use crate::host;
use crate::text;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::OnceLock;

/// A line of a source file.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SourceLocation {
    pub file: String,
    pub line: i64,
}

impl SourceLocation {
    pub fn new(file: impl Into<String>, line: i64) -> Self {
        SourceLocation { file: file.into(), line }
    }
}

impl fmt::Display for SourceLocation {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}:{}", host::last_component(&self.file), self.line)
    }
}

/// Names for addresses: the built-in ones (exception vectors, the I/O
/// chips' registers) and any loaded from label files or the assembler,
/// which also says which source line made the code at each address.
#[derive(Debug, Clone, Default)]
pub struct SymbolTable {
    by_name: BTreeMap<String, u32>,
    by_address: BTreeMap<u32, Vec<String>>,
    lines: BTreeMap<u32, SourceLocation>,
    /// File, then line, then the addresses that line made.
    by_line: BTreeMap<String, BTreeMap<i64, Vec<u32>>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    Unreadable(String),
    Empty(String),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            LoadError::Unreadable(p) => write!(f, "can't read {p}"),
            LoadError::Empty(p) => write!(f, "no symbols found in {p}"),
        }
    }
}

impl std::error::Error for LoadError {}

impl SymbolTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.by_name.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    /// Every name and its address, by name.
    pub fn by_name(&self) -> &BTreeMap<String, u32> {
        &self.by_name
    }

    pub fn by_address(&self) -> &BTreeMap<u32, Vec<String>> {
        &self.by_address
    }

    /// The line that made the code at each address.
    pub fn lines(&self) -> &BTreeMap<u32, SourceLocation> {
        &self.lines
    }

    pub fn add(&mut self, name: &str, address: u32) {
        if let Some(old) = self.by_name.insert(name.to_string(), address)
            && let Some(names) = self.by_address.get_mut(&old)
        {
            names.retain(|n| n != name);
        }
        self.by_address.entry(address).or_default().push(name.to_string());
    }

    pub fn merge(&mut self, other: &SymbolTable) {
        for (n, &a) in &other.by_name {
            self.add(n, a);
        }
        for (&a, l) in &other.lines {
            self.add_line(a, l.clone());
        }
    }

    // MARK: Source lines

    pub fn add_line(&mut self, address: u32, location: SourceLocation) {
        if let Some(old) = self.lines.get(&address)
            && let Some(made) = self.by_line.get_mut(&old.file).and_then(|f| f.get_mut(&old.line))
        {
            made.retain(|&a| a != address);
        }
        self.by_line.entry(location.file.clone()).or_default().entry(location.line).or_default().push(address);
        self.lines.insert(address, location);
    }

    pub fn source_files(&self) -> BTreeSet<String> {
        self.by_line.keys().cloned().collect()
    }

    pub fn remove_lines<'a>(&mut self, files: impl IntoIterator<Item = &'a str>) {
        for f in files {
            for a in self.by_line.remove(f).into_iter().flat_map(BTreeMap::into_values).flatten() {
                self.lines.remove(&a);
            }
        }
    }

    /// The source line that made the code at `address`.
    pub fn location(&self, address: u32) -> Option<&SourceLocation> {
        self.lines.get(&address)
    }

    /// The code a source line made: the line itself, or if it made none
    /// (a comment, a label) the next one that did, within 20 lines. `file`
    /// is a full path, or just a file name when only one loaded file has it.
    pub fn addresses(&self, file: &str, line: i64) -> Option<(i64, Vec<u32>)> {
        let table = self.by_line.get(&host::tidied(file)).or_else(|| self.by_line.get(file)).or_else(|| {
            let name = host::last_component(file);
            let mut matches = self.by_line.iter().filter(|(f, _)| host::last_component(f) == name);
            let first = matches.next()?;
            matches.next().is_none().then_some(first.1)
        })?;
        let (l, a) = table.range(line..line.saturating_add(20)).find(|(_, a)| !a.is_empty())?;
        let mut a = a.clone();
        a.sort_unstable();
        Some((*l, a))
    }

    /// "file.s:12" (a source line with code) to its first address.
    pub fn address_of_line(&self, text: &str) -> Option<u32> {
        let (file, line) = text.rsplit_once(':')?;
        if file.is_empty() {
            return None;
        }
        self.addresses(file, line.parse().ok()?)?.1.first().copied()
    }

    /// A name's address: as it's written if there's one, else in any case.
    pub fn address(&self, name: &str) -> Option<u32> {
        self.by_name.get(name).copied().or_else(|| {
            let l = name.to_lowercase();
            self.by_name.iter().find(|(n, _)| n.to_lowercase() == l).map(|(_, &a)| a)
        })
    }

    pub fn names(&self, address: u32) -> &[String] {
        self.by_address.get(&address).map_or(&[], |n| n)
    }

    /// The nearest name at or below `address` (less than `range` below),
    /// with the offset.
    pub fn nearest(&self, address: u32, range: u32) -> Option<(&str, u32)> {
        self.by_address
            .range(..=address)
            .rev()
            .take_while(|(a, _)| address - **a < range)
            .find_map(|(a, n)| Some((n.first()?.as_str(), address - a)))
    }

    /// "name" or "name+&10" for an address, if one is near (within 4 KB).
    pub fn describe(&self, address: u32) -> Option<String> {
        self.nearest(address, 4096).map(|(n, o)| if o == 0 { n.to_string() } else { format!("{n}+&{o:X}") })
    }

    // MARK: Built in

    /// The exception vectors and the I/O chips' registers.
    pub fn built_in() -> &'static SymbolTable {
        static TABLE: OnceLock<SymbolTable> = OnceLock::new();
        TABLE.get_or_init(|| {
            let mut t = SymbolTable::new();
            let vectors = [
                "Reset",
                "UndefinedInstruction",
                "SWIVector",
                "PrefetchAbort",
                "DataAbort",
                "AddressException",
                "IRQVector",
                "FIQVector",
            ];
            for (i, n) in vectors.iter().enumerate() {
                t.add(&format!("Vector_{n}"), i as u32 * 4);
            }
            let ioc = [
                ("Control", 0x00),
                ("KbdData", 0x04),
                ("IRQStatusA", 0x10),
                ("IRQRequestA", 0x14),
                ("IRQMaskA", 0x18),
                ("IRQStatusB", 0x20),
                ("IRQRequestB", 0x24),
                ("IRQMaskB", 0x28),
                ("FIQStatus", 0x30),
                ("FIQRequest", 0x34),
                ("FIQMask", 0x38),
            ];
            for (n, o) in ioc {
                t.add(&format!("IOC_{n}"), 0x0320_0000 + o);
            }
            for timer in 0..4 {
                for (i, n) in ["Low", "High", "Go", "Latch"].iter().enumerate() {
                    t.add(&format!("IOC_Timer{timer}{n}"), 0x0320_0040 + timer * 0x10 + i as u32 * 4);
                }
            }
            for (n, a) in [
                ("FDC_WD1772", 0x0321_0000),
                ("Latches", 0x0335_0000),
                ("VIDC", 0x0340_0000),
                ("MEMC_Vinit", 0x0360_0000),
                ("MEMC_Vstart", 0x0362_0000),
                ("MEMC_Vend", 0x0364_0000),
                ("MEMC_Cinit", 0x0366_0000),
                ("MEMC_Sstart", 0x0368_0000),
                ("MEMC_SendN", 0x036A_0000),
                ("MEMC_Sptr", 0x036C_0000),
                ("MEMC_Control", 0x036E_0000),
            ] {
                t.add(n, a);
            }
            t
        })
    }

    // MARK: Loading

    /// A label file: lines such as `name = &8000`, `name: &8000`,
    /// `name EQU &8000`, `.name &8000`, or nm output (`00008000 T name`).
    pub fn load(path: &str) -> Result<SymbolTable, LoadError> {
        let bytes = host::contents(path).ok_or_else(|| LoadError::Unreadable(path.to_string()))?;
        let t = Self::parse(&text::decode(bytes));
        if t.is_empty() { Err(LoadError::Empty(path.to_string())) } else { Ok(t) }
    }

    pub fn parse(source: &str) -> SymbolTable {
        let mut t = SymbolTable::new();
        for line in text::lines(source) {
            if let Some((name, address)) = parse_line(text::trim(line)) {
                t.add(name, address);
            }
        }
        t
    }
}

fn number(s: &str) -> Option<u32> {
    let t = text::trim(s.split(';').next().unwrap_or(""));
    if let Some(h) = t.strip_prefix(['&', '$']) {
        return text::hex32(h);
    }
    if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return text::hex32(h);
    }
    text::number(t, 10, u32::MAX as u64).map(|v| v as u32)
}

fn is_name(s: &str) -> bool {
    let first = |c: &str| text::is_letter(c) || c == "_";
    text::characters(s).next().is_some_and(first)
        && text::characters(s).all(|c| first(c) || text::is_number(c) || c == "$" || c == ".")
}

fn parse_line(line: &str) -> Option<(&str, u32)> {
    if line.is_empty() || line.starts_with([';', '#']) {
        return None;
    }
    let parts: Vec<&str> = line.split([' ', '\t']).filter(|p| !p.is_empty()).collect();
    // nm: 00008000 T name
    if parts.len() == 3
        && text::characters(parts[1]).count() == 1
        && let Some(a) = text::hex32(parts[0])
        && is_name(parts[2])
    {
        return Some((parts[2], a));
    }
    // name = value, name: value
    if let Some(eq) = line.find(['=', ':']) {
        let name = text::trim(&line[..eq]);
        if is_name(name)
            && let Some(a) = number(&line[eq + 1..])
        {
            return Some((name, a));
        }
    }
    // name EQU value, .name value
    if parts.len() >= 3
        && (parts[1].eq_ignore_ascii_case("EQU") || parts[1] == "*")
        && is_name(parts[0])
        && let Some(a) = number(parts[2])
    {
        return Some((parts[0], a));
    }
    let name = parts.first()?.strip_prefix('.')?;
    (parts.len() >= 2 && is_name(name)).then(|| number(parts[1]))?.map(|a| (name, a))
}
