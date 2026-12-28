//! BASIC expressions, for breakpoint conditions and watching values (after
//! MacBeeb's):
//! numbers (&hex too), strings, variables and array elements, ? ! and $
//! indirection, PAGE, TOP, LOMEM, HIMEM, ERR, ERL, TRUE and FALSE, and
//! BASIC's operators, with its precedence:
//!   ^, then * / DIV MOD, + -, = <> < > <= >=, AND, OR EOR.
//! No functions: evaluating mustn't run any BASIC.

use super::basic_memory::{BasicMemory, BasicValue, is_name_character};

#[derive(Clone, Debug)]
pub struct BasicExpression {
    pub source: String,
    root: Node,
}

/// Why an expression can't be read, or worked out.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct BasicExpressionError(pub String);

impl std::fmt::Display for BasicExpressionError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BasicExpressionError {}

type Result<T> = std::result::Result<T, BasicExpressionError>;

fn error<T>(why: impl Into<String>) -> Result<T> {
    Err(BasicExpressionError(why.into()))
}

#[derive(Clone, Debug)]
enum Node {
    Value(BasicValue),
    Variable(String),
    Element(String, Vec<Node>),
    Pseudo(&'static str),
    Unary(&'static str, Box<Node>),
    Binary(&'static str, Box<Node>, Box<Node>),
}

const WORD_OPERATORS: [&str; 6] = ["AND", "DIV", "EOR", "MOD", "NOT", "OR"];
const PSEUDO_VARIABLES: [&str; 8] = ["PAGE", "TOP", "LOMEM", "HIMEM", "ERL", "ERR", "TRUE", "FALSE"];
const SYMBOLS: [&str; 17] =
    ["<>", "<=", ">=", "+", "-", "*", "/", "^", "=", "<", ">", "(", ")", "?", "!", "$", ","];

const LEVELS: [&[&str]; 6] =
    [&["OR", "EOR"], &["AND"], &["=", "<>", "<", ">", "<=", ">="], &["+", "-"], &["*", "/", "DIV", "MOD"], &["^"]];

/// The deepest brackets and unary operators nest.
const DEEPEST: usize = 200;

impl BasicExpression {
    pub fn parse(source: &str) -> Result<BasicExpression> {
        let mut parser = Parser { tokens: tokenise(source)?, index: 0, depth: 0 };
        let root = parser.binary(0)?;
        match parser.tokens.get(parser.index) {
            Some(token) => error(format!("unexpected {} in {source}", token.text())),
            None => Ok(BasicExpression { source: source.into(), root }),
        }
    }

    pub fn evaluate(&self, memory: &BasicMemory) -> Result<BasicValue> {
        evaluate(&self.root, memory)
    }

    pub fn is_true(&self, memory: &BasicMemory) -> Result<bool> {
        match self.evaluate(memory)?.number() {
            Some(n) => Ok(n != 0.0),
            None => error("a condition must be a number"),
        }
    }
}

// MARK: Evaluating

fn variable(name: &str, m: &BasicMemory) -> Option<BasicValue> {
    if let &[c @ b'@'..=b'Z', b'%'] = name.as_bytes() {
        return Some(m.integer(m.resident(c)));
    }
    m.variables().into_iter().find(|v| v.name == name)?.value
}

fn element(name: &str, indices: &[i64], m: &BasicMemory) -> Option<BasicValue> {
    let array = m.variables().into_iter().find(|v| v.name == name)?;
    Some(m.value(array.kind, m.element_address(&array, indices)?))
}

fn evaluate(node: &Node, m: &BasicMemory) -> Result<BasicValue> {
    use BasicValue::*;
    match node {
        Node::Value(v) => Ok(v.clone()),
        Node::Variable(name) => variable(name, m).map_or_else(|| error(format!("no such variable: {name}")), Ok),
        Node::Element(name, indices) => {
            let value = |n| Ok(integer(&evaluate(n, m)?)? as i64);
            let indices = indices.iter().map(value).collect::<Result<Vec<_>>>()?;
            element(name, &indices, m).map_or_else(
                || {
                    let list: Vec<_> = indices.iter().map(i64::to_string).collect();
                    error(format!("no such element: {name}{})", list.join(",")))
                },
                Ok,
            )
        }
        Node::Pseudo(name) => Ok(Integer(match *name {
            "PAGE" => m.page() as i32,
            "TOP" => m.top() as i32,
            "LOMEM" => m.lomem() as i32,
            "HIMEM" => m.himem() as i32,
            "ERL" => m.erl() as i32,
            "ERR" => m.err() as i32,
            "TRUE" => -1,
            _ => 0,
        })),
        Node::Unary(op, operand) => {
            let v = evaluate(operand, m)?;
            Ok(match (*op, &v) {
                ("-", Integer(n)) if *n != i32::MIN => Integer(-n),
                ("-", _) => Real(-number(&v)?),
                ("+", _) => {
                    number(&v)?;
                    v
                }
                ("NOT", _) => Integer(!integer(&v)?),
                ("?", _) => Integer(m.byte(integer(&v)? as u32) as i32),
                ("!", _) => m.integer(integer(&v)? as u32),
                _ => String(m.string_at(integer(&v)? as u32)),
            })
        }
        Node::Binary(op, l, r) => binary(op, evaluate(l, m)?, evaluate(r, m)?),
    }
}

fn number(v: &BasicValue) -> Result<f64> {
    v.number().map_or_else(|| error("type mismatch: a string isn't a number"), Ok)
}

fn integer(v: &BasicValue) -> Result<i32> {
    if let BasicValue::Integer(n) = v {
        return Ok(*n);
    }
    let x = number(v)?.trunc();
    if !(-2_147_483_648.0..=4_294_967_295.0).contains(&x) {
        return error("too big for an integer");
    }
    Ok(x as i64 as i32)
}

fn compare<T: PartialOrd>(op: &str, a: T, b: T) -> Option<BasicValue> {
    let truth = match op {
        "=" => a == b,
        "<>" => a != b,
        "<" => a < b,
        ">" => a > b,
        "<=" => a <= b,
        ">=" => a >= b,
        _ => return None,
    };
    Some(BasicValue::Integer(if truth { -1 } else { 0 }))
}

fn binary(op: &str, l: BasicValue, r: BasicValue) -> Result<BasicValue> {
    use BasicValue::*;
    match (&l, &r) {
        (String(a), String(b)) => {
            return match compare(op, a, b) {
                Some(v) => Ok(v),
                None if op == "+" => Ok(String(format!("{a}{b}"))),
                None => error(format!("type mismatch: {op} of strings")),
            };
        }
        (String(_), _) => return error("type mismatch: comparing a string with a number"),
        (_, String(_)) => return error("type mismatch: comparing a number with a string"),
        _ => {}
    }
    match op {
        "AND" => return Ok(Integer(integer(&l)? & integer(&r)?)),
        "OR" => return Ok(Integer(integer(&l)? | integer(&r)?)),
        "EOR" => return Ok(Integer(integer(&l)? ^ integer(&r)?)),
        "DIV" | "MOD" => {
            let (a, b) = (integer(&l)?, integer(&r)?);
            if b == 0 {
                return error("division by zero");
            }
            return Ok(Integer(if op == "DIV" { a.wrapping_div(b) } else { a.wrapping_rem(b) }));
        }
        _ => {}
    }
    if let (Integer(x), Integer(y)) = (&l, &r) {
        let result = match op {
            "+" => x.checked_add(*y),
            "-" => x.checked_sub(*y),
            "*" => x.checked_mul(*y),
            _ => None,
        };
        if let Some(n) = result {
            return Ok(Integer(n));
        }
    }
    let (a, b) = (number(&l)?, number(&r)?);
    if let Some(v) = compare(op, a, b) {
        return Ok(v);
    }
    Ok(Real(match op {
        "+" => a + b,
        "-" => a - b,
        "*" => a * b,
        "/" if b == 0.0 => return error("division by zero"),
        "/" => a / b,
        _ => a.powf(b),
    }))
}

// MARK: Parsing

#[derive(Clone, Debug)]
enum Token {
    /// A number or string, and how it was written.
    Value(BasicValue, String),
    Pseudo(&'static str),
    Name(String),
    Op(&'static str),
}

impl Token {
    fn text(&self) -> &str {
        match self {
            Token::Value(_, text) | Token::Name(text) => text,
            Token::Pseudo(text) | Token::Op(text) => text,
        }
    }
}

fn is_name(c: char) -> bool {
    c.is_ascii() && is_name_character(c as u8)
}

/// How much of the start of `s` is made of such characters.
fn span(s: &str, of: impl Fn(char) -> bool) -> usize {
    s.find(|c| !of(c)).unwrap_or(s.len())
}

/// The digits, point and exponent `s` starts with.
fn number_length(s: &str) -> usize {
    let digits = span(s, |c| c.is_ascii_digit() || c == '.');
    let Some(rest) = s[digits..].strip_prefix(['E', 'e']) else { return digits };
    let signed = rest.strip_prefix(['+', '-']).unwrap_or(rest);
    match span(signed, |c| c.is_ascii_digit()) {
        0 => digits,
        exponent => digits + 1 + (rest.len() - signed.len()) + exponent,
    }
}

fn tokenise(source: &str) -> Result<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut s = source;
    while let Some(c) = s.chars().next() {
        let length = if c == ' ' {
            1
        } else if c == '"' {
            let mut text = String::new();
            let mut at = 1;
            loop {
                let Some(end) = s[at..].find('"') else { return error(format!("missing \" in {source}")) };
                text += &s[at..at + end];
                at += end + 1;
                // Two quotes are one in the string.
                if !s[at..].starts_with('"') {
                    break;
                }
                text.push('"');
                at += 1;
            }
            let written = format!("\"{text}\"");
            tokens.push(Token::Value(BasicValue::String(text), written));
            at
        } else if c == '&' {
            let digits = span(&s[1..], |c| c.is_ascii_hexdigit());
            let Ok(n) = u32::from_str_radix(&s[1..1 + digits], 16) else {
                return error(format!("bad hex number in {source}"));
            };
            tokens.push(Token::Value(BasicValue::Integer(n as i32), s[..1 + digits].into()));
            1 + digits
        } else if c.is_ascii_digit() || c == '.' {
            let length = number_length(s);
            let text = &s[..length];
            let value = match (text.parse(), text.parse()) {
                (Ok(n), _) => BasicValue::Integer(n),
                (_, Ok(x)) => BasicValue::Real(x),
                _ => return error(format!("bad number {text}")),
            };
            tokens.push(Token::Value(value, text.into()));
            length
        } else if let Some(word) = WORD_OPERATORS.into_iter().find(|w| s.starts_with(w)) {
            // As BASIC does, a keyword at the start of a name is the
            // keyword (ORDER is OR DER).
            tokens.push(Token::Op(word));
            word.len()
        } else if let Some(word) = PSEUDO_VARIABLES.into_iter().find(|w| s.starts_with(w)) {
            tokens.push(Token::Pseudo(word));
            word.len()
        } else if is_name(c) {
            let mut length = span(s, is_name);
            if s[length..].starts_with(['%', '$']) {
                length += 1;
            }
            tokens.push(Token::Name(s[..length].into()));
            length
        } else if let Some(op) = SYMBOLS.into_iter().find(|o| s.starts_with(o)) {
            tokens.push(Token::Op(op));
            op.len()
        } else {
            return error(format!("unexpected {c} in {source}"));
        };
        s = &s[length..];
    }
    Ok(tokens)
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
    depth: usize,
}

impl Parser {
    fn take(&mut self, ops: &[&str]) -> Option<&'static str> {
        match self.tokens.get(self.index) {
            Some(Token::Op(op)) if ops.contains(op) => {
                self.index += 1;
                Some(op)
            }
            _ => None,
        }
    }

    fn close(&mut self) -> Result<()> {
        if self.take(&[")"]).is_some() { Ok(()) } else { error("missing )") }
    }

    fn binary(&mut self, level: usize) -> Result<Node> {
        let Some(ops) = LEVELS.get(level) else { return self.unary() };
        let mut node = self.binary(level + 1)?;
        while let Some(op) = self.take(ops) {
            node = Node::Binary(op, Box::new(node), Box::new(self.binary(level + 1)?));
        }
        Ok(node)
    }

    fn unary(&mut self) -> Result<Node> {
        self.depth += 1;
        if self.depth > DEEPEST {
            return error("too complicated");
        }
        let node = match self.take(&["-", "+", "NOT", "?", "!", "$"]) {
            Some(op) => Node::Unary(op, Box::new(self.unary()?)),
            None => self.primary()?,
        };
        self.depth -= 1;
        Ok(node)
    }

    fn primary(&mut self) -> Result<Node> {
        let Some(token) = self.tokens.get(self.index).cloned() else { return error("expression ends early") };
        self.index += 1;
        match token {
            Token::Value(v, _) => Ok(Node::Value(v)),
            Token::Pseudo(name) => Ok(Node::Pseudo(name)),
            Token::Name(name) => {
                if self.take(&["("]).is_none() {
                    return Ok(Node::Variable(name));
                }
                let mut indices = vec![self.binary(0)?];
                while self.take(&[","]).is_some() {
                    indices.push(self.binary(0)?);
                }
                self.close()?;
                Ok(Node::Element(name + "(", indices))
            }
            Token::Op("(") => {
                let node = self.binary(0)?;
                self.close()?;
                Ok(node)
            }
            Token::Op(op) => error(format!("unexpected {op}")),
        }
    }
}
