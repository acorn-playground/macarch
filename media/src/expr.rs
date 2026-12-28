//! Debugger expressions, for breakpoint conditions, log points and
//! addresses (and the assembler's operands):
//!
//! ```text
//! R0 == &41 && [R1] > 3        registers, flags, memory
//! {&8000}                      a 32-bit little-endian word
//! PC >= &3800000 && MODE == 3
//! OS_WriteC_entry              a symbol
//! ```
//!
//! Numbers: &FF or $FF or 0xFF (hex), %1010 (binary), 42 (decimal), 'A'.
//! Names: R0-R15, SP (R13), LR (R14), PC, PSR (R15 with flags), MODE
//! (0 USR, 1 FIQ, 2 IRQ, 3 SVC), the flags N Z C V I F, CYCLES (24 MHz
//! ticks) and INSTRUCTIONS; anything else is looked up as a symbol.
//! [x] reads a byte, {x} a word, through the MEMC as the CPU would.
//! Operators, loosest first: || && == != < > <= >= | ^ & << >> + - * / %
//! and the unary ! - ~. Values are integers; true is non-zero.

use crate::text;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub struct Expression {
    source: String,
    root: Node,
}

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Number(i64),
    Name(String),
    Byte(Box<Node>),
    Word(Box<Node>),
    Unary(&'static str, Box<Node>),
    Binary(&'static str, Box<Node>, Box<Node>),
}

/// Why an expression can't be read, or worked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpressionError(pub String);

impl fmt::Display for ExpressionError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ExpressionError {}

type R<T> = Result<T, ExpressionError>;

fn error<T>(s: impl Into<String>) -> R<T> {
    Err(ExpressionError(s.into()))
}

/// What names and memory mean where an expression is worked out.
pub trait Context {
    /// A register, flag or counter, by its name in capitals.
    fn register(&mut self, name: &str) -> Option<i64>;
    fn read_byte(&mut self, address: u32) -> u8;
    fn read_word(&mut self, address: u32) -> u32;
    fn symbol(&mut self, name: &str) -> Option<i64>;
}

impl Expression {
    pub fn parse(source: &str) -> R<Expression> {
        let mut p = Parser { tokens: lex(source)?, source, position: 0, depth: 0 };
        let root = p.expression(0)?;
        if let Some(t) = p.tokens.get(p.position) {
            return error(format!("unexpected {} in \"{source}\"", t.text));
        }
        Ok(Expression { source: source.to_string(), root })
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn evaluate(&self, c: &mut dyn Context) -> R<i64> {
        eval(&self.root, c)
    }
}

impl fmt::Display for Expression {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.source)
    }
}

// MARK: Lexing

#[derive(Debug, Clone, Copy, PartialEq)]
enum TokenKind {
    Number(i64),
    Name,
    Op(&'static str),
}

#[derive(Debug)]
struct Token {
    kind: TokenKind,
    text: String,
}

const OPERATORS: [&str; 26] = [
    "||", "&&", "==", "!=", "<=", ">=", "<<", ">>", "<", ">", "|", "^", "&", "+", "-", "*", "/", "%", "!", "~", "(",
    ")", "[", "]", "{", "}",
];

fn is_hex(c: &str) -> bool {
    c.len() == 1 && c.as_bytes()[0].is_ascii_hexdigit()
}

fn lex(s: &str) -> R<Vec<Token>> {
    let c: Vec<&str> = text::characters(s).collect();
    let at = |i: usize| c.get(i).copied().unwrap_or("");
    let bad = || ExpressionError(format!("bad number in \"{s}\""));
    let number = |text: String, digits: &str, radix: u32| -> R<Token> {
        let v = i64::from_str_radix(digits, radix).map_err(|_| bad())?;
        Ok(Token { kind: TokenKind::Number(v), text })
    };
    let mut out: Vec<Token> = vec![];
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch.starts_with(char::is_whitespace) {
            i += 1;
            continue;
        }
        let run = |from: usize, of: &dyn Fn(&str) -> bool| from + c[from..].iter().take_while(|c| of(c)).count();
        let after_operand = out.last().is_some_and(|t| match t.kind {
            TokenKind::Op(o) => matches!(o, ")" | "]" | "}"),
            _ => true,
        });
        // & and % start numbers unless they follow an operand.
        if (ch == "&" || ch == "$") && is_hex(at(i + 1)) && (ch == "$" || !after_operand) {
            let j = run(i + 1, &is_hex);
            out.push(number(c[i..j].concat(), &c[i + 1..j].concat(), 16)?);
            i = j;
            continue;
        }
        let is_bit = |c: &str| c == "0" || c == "1";
        if ch == "%" && is_bit(at(i + 1)) && !after_operand {
            let j = run(i + 1, &is_bit);
            out.push(number(c[i..j].concat(), &c[i + 1..j].concat(), 2)?);
            i = j;
            continue;
        }
        // 'A': a character code.
        if ch == "'" && at(i + 2) == "'" && c[i + 1].len() == 1 && c[i + 1].is_ascii() {
            out.push(Token { kind: TokenKind::Number(c[i + 1].as_bytes()[0] as i64), text: c[i..i + 3].concat() });
            i += 3;
            continue;
        }
        if text::is_number(ch) {
            if ch == "0" && matches!(at(i + 1), "x" | "X") {
                let j = run(i + 2, &is_hex);
                out.push(number(c[i..j].concat(), &c[i + 2..j].concat(), 16)?);
                i = j;
                continue;
            }
            let j = run(i, &text::is_number);
            let digits = c[i..j].concat();
            out.push(number(digits.clone(), &digits, 10)?);
            i = j;
            continue;
        }
        let starts_name = |c: &str| text::is_letter(c) || matches!(c, "_" | "." | "@");
        if starts_name(ch) {
            let j = run(i, &|c| starts_name(c) || text::is_number(c));
            out.push(Token { kind: TokenKind::Name, text: c[i..j].concat() });
            i = j;
            continue;
        }
        let two = [ch, at(i + 1)].concat();
        let Some(op) = OPERATORS.iter().find(|&&o| o == two || o == ch) else {
            return error(format!("unexpected {ch} in \"{s}\""));
        };
        out.push(Token { kind: TokenKind::Op(op), text: op.to_string() });
        i += op.len();
    }
    Ok(out)
}

// MARK: Parsing

const LEVELS: [&[&str]; 9] = [
    &["||"],
    &["&&"],
    &["==", "!=", "<", ">", "<=", ">="],
    &["|"],
    &["^"],
    &["&"],
    &["<<", ">>"],
    &["+", "-"],
    &["*", "/", "%"],
];

/// How deep brackets and unary operators may nest.
const DEEPEST: usize = 100;

struct Parser<'a> {
    tokens: Vec<Token>,
    source: &'a str,
    position: usize,
    depth: usize,
}

impl Parser<'_> {
    fn op(&self) -> Option<&'static str> {
        match self.tokens.get(self.position)?.kind {
            TokenKind::Op(o) => Some(o),
            _ => None,
        }
    }

    fn expression(&mut self, level: usize) -> R<Node> {
        if level == LEVELS.len() {
            return self.unary();
        }
        let mut left = self.expression(level + 1)?;
        while let Some(op) = self.op().filter(|o| LEVELS[level].contains(o)) {
            self.position += 1;
            left = Node::Binary(op, Box::new(left), Box::new(self.expression(level + 1)?));
        }
        Ok(left)
    }

    fn unary(&mut self) -> R<Node> {
        self.depth += 1;
        if self.depth > DEEPEST {
            return error("too many brackets inside one another");
        }
        let n = match self.op() {
            Some(op @ ("!" | "-" | "~")) => {
                self.position += 1;
                Node::Unary(op, Box::new(self.unary()?))
            }
            _ => self.primary()?,
        };
        self.depth -= 1;
        Ok(n)
    }

    fn bracketed(&mut self, close: &str) -> R<Box<Node>> {
        let e = self.expression(0)?;
        if self.op() != Some(close) {
            return error(format!("missing {close}"));
        }
        self.position += 1;
        Ok(Box::new(e))
    }

    fn primary(&mut self) -> R<Node> {
        let Some(t) = self.tokens.get(self.position) else { return error("expression ends early") };
        self.position += 1;
        match t.kind {
            TokenKind::Number(v) => Ok(Node::Number(v)),
            TokenKind::Name => Ok(Node::Name(t.text.clone())),
            TokenKind::Op("(") => Ok(*self.bracketed(")")?),
            TokenKind::Op("[") => Ok(Node::Byte(self.bracketed("]")?)),
            TokenKind::Op("{") => Ok(Node::Word(self.bracketed("}")?)),
            TokenKind::Op(op) => error(format!("unexpected {op} in \"{}\"", self.source)),
        }
    }
}

// MARK: Evaluation

fn eval(n: &Node, c: &mut dyn Context) -> R<i64> {
    Ok(match n {
        Node::Number(v) => *v,
        Node::Name(s) => match c.register(&s.to_uppercase()).or_else(|| c.symbol(s)) {
            Some(v) => v,
            None => return error(format!("unknown name {s}")),
        },
        Node::Byte(e) => {
            let a = eval(e, c)? as u32;
            c.read_byte(a) as i64
        }
        Node::Word(e) => {
            let a = eval(e, c)? as u32;
            c.read_word(a) as i64
        }
        Node::Unary(op, e) => {
            let v = eval(e, c)?;
            match *op {
                "!" => (v == 0) as i64,
                "-" => v.wrapping_neg(),
                _ => !(v as u32) as i64,
            }
        }
        Node::Binary("&&", l, r) => (eval(l, c)? != 0 && eval(r, c)? != 0) as i64,
        Node::Binary("||", l, r) => (eval(l, c)? != 0 || eval(r, c)? != 0) as i64,
        Node::Binary(op, l, r) => {
            let (a, b) = (eval(l, c)?, eval(r, c)?);
            match *op {
                "==" => (a == b) as i64,
                "!=" => (a != b) as i64,
                "<" => (a < b) as i64,
                ">" => (a > b) as i64,
                "<=" => (a <= b) as i64,
                ">=" => (a >= b) as i64,
                "|" => a | b,
                "^" => a ^ b,
                "&" => a & b,
                "<<" => {
                    if (0..=62).contains(&b) {
                        a << b
                    } else {
                        0
                    }
                }
                ">>" => {
                    if (0..=62).contains(&b) {
                        a >> b
                    } else {
                        0
                    }
                }
                "+" => a.wrapping_add(b),
                "-" => a.wrapping_sub(b),
                "*" => a.wrapping_mul(b),
                _ if b == 0 => return error("division by zero"),
                "/" => a.wrapping_div(b),
                _ => a.wrapping_rem(b),
            }
        }
    })
}
