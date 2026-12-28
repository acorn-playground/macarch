//! Reading the source: lines into statements.

use super::Diagnostic;
use super::mnemonic::is_opcode;
use crate::host;
use crate::symbols::SourceLocation;
use crate::text::{self, trim};

/// A line of the source.
#[derive(Debug, Clone)]
pub(super) struct Statement {
    pub location: SourceLocation,
    pub label: Option<String>,
    /// The mnemonic or directive, upper case.
    pub op: Option<String>,
    pub operands: String,
    /// INCBIN's bytes.
    pub data: Vec<u8>,
}

impl Statement {
    fn new(location: SourceLocation) -> Self {
        Statement { location, label: None, op: None, operands: String::new(), data: vec![] }
    }
}

/// The source, INCLUDEs and all, and what couldn't be read.
#[derive(Default)]
pub(super) struct Source {
    pub statements: Vec<Statement>,
    pub problems: Vec<Diagnostic>,
}

type R<T> = Result<T, String>;

impl Source {
    pub fn load(&mut self, path: &str, from: Option<SourceLocation>, depth: usize) {
        match host::contents(path) {
            Some(bytes) => self.expand(&text::decode(bytes), path, depth),
            None => self.problems.push(Diagnostic {
                location: from.unwrap_or_else(|| SourceLocation::new(path, 0)),
                message: format!("can't read {path}"),
            }),
        }
    }

    /// Parses the lines, following INCLUDEs. Lines that can't be parsed
    /// become problems, and assembly carries on to find the others.
    pub fn expand(&mut self, source: &str, file: &str, depth: usize) {
        for (i, line) in text::lines(source).into_iter().enumerate() {
            let location = SourceLocation::new(file, i as i64 + 1);
            if let Err(message) = self.line(line, &location, depth) {
                self.problems.push(Diagnostic { location: location.clone(), message });
                // Keep the addresses after it right, if it was meant to be an instruction.
                self.statements.push(Statement { op: Some("NOP".to_string()), ..Statement::new(location) });
            }
        }
    }

    fn line(&mut self, line: &str, location: &SourceLocation, depth: usize) -> R<()> {
        let mut s = parse(line, location)?;
        let beside = |name: String| {
            if name.starts_with('/') { name } else { host::join(host::parent(&location.file), &name) }
        };
        match s.op.as_deref() {
            Some("INCLUDE" | "GET") => {
                if depth >= 16 {
                    return Err("INCLUDEs nest too deeply".to_string());
                }
                let path = beside(quoted(&s.operands)?);
                self.load(&path, Some(location.clone()), depth + 1);
                if s.label.is_some() {
                    self.statements.push(Statement { label: s.label, ..Statement::new(s.location) });
                }
                return Ok(());
            }
            Some("INCBIN" | "BIN") => {
                let path = beside(quoted(&s.operands)?);
                s.data = host::contents(&path).ok_or_else(|| format!("can't read {path}"))?;
            }
            _ => {}
        }
        self.statements.push(s);
        Ok(())
    }
}

/// 'x', a character code, starts at character `i`.
fn is_character_code(c: &[&str], i: usize) -> bool {
    c[i] == "'" && c.get(i + 2) == Some(&"'")
}

/// The text before any comment.
fn strip_comment(s: &str) -> String {
    let c: Vec<&str> = text::characters(s).collect();
    let mut i = 0;
    let mut quote = false;
    while i < c.len() {
        match c[i] {
            "\\" if quote => i += 1,
            "\"" => quote = !quote,
            _ if quote => {}
            "'" if is_character_code(&c, i) => i += 2,
            ";" | "\\" => return c[..i].concat(),
            "/" if c.get(i + 1) == Some(&"/") => return c[..i].concat(),
            _ => {}
        }
        i += 1;
    }
    s.to_string()
}

fn is_name_start(c: &str) -> bool {
    text::is_letter(c) || c == "_"
}

pub(super) fn is_name_character(c: &str) -> bool {
    is_name_start(c) || text::is_number(c)
}

/// Splits off the name a text starts with ("" if it doesn't).
fn name_of(s: &str) -> (&str, &str) {
    if !text::characters(s).next().is_some_and(is_name_start) {
        return ("", s);
    }
    s.split_at(text::characters(s).take_while(|c| is_name_character(c)).map(str::len).sum())
}

/// Splits off the first word, and the spaces after it.
fn word_of(s: &str) -> (&str, &str) {
    let (w, rest) = s.split_at(s.find(char::is_whitespace).unwrap_or(s.len()));
    (w, rest.trim_start())
}

fn parse(line: &str, location: &SourceLocation) -> R<Statement> {
    let line = strip_comment(line);
    let mut s = Statement::new(location.clone());
    let column1 = !line.starts_with(char::is_whitespace);
    let mut rest = line.trim_start();
    if rest.is_empty() {
        return Ok(s);
    }

    // name EQU value, name * value, name = value, name RN 3.
    let (name, after) = name_of(rest);
    if !name.is_empty() {
        let after = after.trim_start();
        let (w, value) = word_of(after);
        let w = w.to_uppercase();
        let constant = after.strip_prefix(['=', '*']).filter(|_| !after.starts_with("=="));
        let found = if w == "EQU" || w == "RN" { Some((w, value)) } else { constant.map(|v| ("EQU".to_string(), v)) };
        if let Some((op, value)) = found {
            s.label = Some(name.to_string());
            s.op = Some(op);
            s.operands = trim(value).to_string();
            return Ok(s);
        }
    }

    // Labels: .name, name:, or a name in column 1.
    if let Some(label) = rest.strip_prefix('.') {
        let (name, after) = name_of(label);
        if name.is_empty() {
            return Err("bad label".to_string());
        }
        s.label = Some(name.to_string());
        rest = after.trim_start_matches(|c: char| c.is_whitespace() || c == ':');
    } else {
        let (w, after) = word_of(rest);
        let is_name = |w: &str| !w.is_empty() && name_of(w).0 == w;
        if let Some(name) = w.strip_suffix(':').filter(|n| is_name(n)) {
            s.label = Some(name.to_string());
            rest = after;
        } else if column1 && is_name(w) && !is_opcode(w) {
            s.label = Some(w.to_string());
            rest = after;
        }
    }
    if rest.is_empty() {
        return Ok(s);
    }
    let (op, operands) = word_of(rest);
    if !is_opcode(op) {
        return Err(format!("unknown instruction {op}"));
    }
    s.op = Some(op.to_uppercase());
    s.operands = trim(operands).to_string();
    Ok(s)
}

/// Operands split at top-level commas (not inside brackets, braces or quotes).
pub(super) fn split(s: &str) -> Vec<String> {
    let c: Vec<&str> = text::characters(s).collect();
    let mut parts = vec![];
    let mut depth = 0;
    let mut quote = false;
    let (mut start, mut i) = (0, 0);
    let part = |from: usize, to: usize| trim(&c[from..to].concat()).to_string();
    while i < c.len() {
        match c[i] {
            "\\" if quote => i += 1,
            "\"" => quote = !quote,
            _ if quote => {}
            "'" if is_character_code(&c, i) => i += 2,
            "[" | "{" | "(" => depth += 1,
            "]" | "}" | ")" => depth -= 1,
            "," if depth == 0 => {
                parts.push(part(start, i));
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    let last = part(start, c.len());
    if !last.is_empty() || !parts.is_empty() {
        parts.push(last);
    }
    parts
}

/// The contents of a "quoted string", with \n \r \t \0 \\ \" escapes
/// (and "" for a quote, as BASIC has it).
pub(super) fn quoted(s: &str) -> R<String> {
    let inside = trim(s).strip_prefix('"').and_then(|s| s.strip_suffix('"'));
    let inside = inside.ok_or("expected a \"string\"")?;
    let mut out = String::new();
    let mut c = text::characters(inside).peekable();
    while let Some(ch) = c.next() {
        match (ch, c.peek().copied()) {
            ("\\", Some(escaped)) => {
                out += match escaped {
                    "n" => "\n",
                    "r" => "\r",
                    "t" => "\t",
                    "0" => "\0",
                    other => other,
                };
                c.next();
            }
            ("\"", Some("\"")) => {
                out.push('"');
                c.next();
            }
            _ => out += ch,
        }
    }
    Ok(out)
}
