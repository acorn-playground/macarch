//! BBC BASIC V programs as text: listing a tokenised program (as LIST does)
//! and tokenising text (as BASIC does with each line typed in). After
//! MacBeeb's BASIC 2 version, with BASIC V's tokens: &7F OTHERWISE, &C9-&CE
//! WHEN OF ENDCASE ELSE ENDIF ENDWHILE, and two-byte tokens after &C6
//! (functions), &C7 (commands) and &C8 (statements).
//!
//! A program is lines of &0D, the line number (high byte first), the
//! line's length and its tokenised text, ending with &0D &FF.

use crate::error::BasicError;

type R<T> = Result<T, BasicError>;

// What a keyword does to the tokenising after it.

/// Not a keyword if a letter, digit or _ follows (TRUE, but not TRUEX).
const CONDITIONAL: u8 = 0x01;
/// Now in the middle of a statement.
const MIDDLE: u8 = 0x02;
/// Now at the start of a statement.
const START: u8 = 0x04;
/// FN and PROC: the name that follows isn't tokenised.
const NAME: u8 = 0x08;
/// Line numbers follow (GOTO 100): they're encoded.
const NUMBERS: u8 = 0x10;
/// REM and DATA: the rest of the line isn't tokenised.
const REST: u8 = 0x20;
/// PAGE, PTR, TIME, LOMEM, HIMEM: &40 more at the start of a statement
/// (being assigned to).
const PSEUDO: u8 = 0x40;

/// The keywords, the first that matches winning (so ENDPROC comes
/// before END), with their tokens.
#[rustfmt::skip]
const KEYWORDS: [(&str, &[u8], u8); 160] = [
    ("AND", &[0x80], 0), ("ABS", &[0x94], 0), ("ACS", &[0x95], 0), ("ADVAL", &[0x96], 0),
    ("APPEND", &[0xC7, 0x8E], MIDDLE), ("ASC", &[0x97], 0), ("ASN", &[0x98], 0), ("ATN", &[0x99], 0),
    ("AUTO", &[0xC7, 0x8F], NUMBERS), ("BEATS", &[0xC8, 0x9E], MIDDLE), ("BEAT", &[0xC6, 0x8F], CONDITIONAL),
    ("BGET", &[0x9A], CONDITIONAL), ("BPUT", &[0xD5], CONDITIONAL | MIDDLE), ("COLOUR", &[0xFB], MIDDLE),
    ("CALL", &[0xD6], MIDDLE), ("CASE", &[0xC8, 0x8E], MIDDLE), ("CHAIN", &[0xD7], MIDDLE), ("CHR$", &[0xBD], 0),
    ("CIRCLE", &[0xC8, 0x8F], MIDDLE), ("CLEAR", &[0xD8], CONDITIONAL), ("CLOSE", &[0xD9], CONDITIONAL | MIDDLE),
    ("CLG", &[0xDA], CONDITIONAL), ("CLS", &[0xDB], CONDITIONAL), ("COS", &[0x9B], 0),
    ("COUNT", &[0x9C], CONDITIONAL), ("CRUNCH", &[0xC7, 0x90], MIDDLE), ("DATA", &[0xDC], REST),
    ("DEG", &[0x9D], 0), ("DEF", &[0xDD], 0), ("DELETE", &[0xC7, 0x91], NUMBERS), ("DIV", &[0x81], 0),
    ("DIM", &[0xDE], MIDDLE), ("DRAW", &[0xDF], MIDDLE), ("EDIT", &[0xC7, 0x92], MIDDLE),
    ("ELLIPSE", &[0xC8, 0x9D], MIDDLE), ("ENDPROC", &[0xE1], CONDITIONAL), ("ENDCASE", &[0xCB], CONDITIONAL),
    ("ENDIF", &[0xCD], CONDITIONAL), ("ENDWHILE", &[0xCE], CONDITIONAL), ("END", &[0xE0], CONDITIONAL),
    ("ENVELOPE", &[0xE2], MIDDLE), ("ELSE", &[0x8B], START | NUMBERS), ("EVAL", &[0xA0], 0),
    ("ERL", &[0x9E], CONDITIONAL), ("ERROR", &[0x85], START), ("EOF", &[0xC5], CONDITIONAL), ("EOR", &[0x82], 0),
    ("ERR", &[0x9F], CONDITIONAL), ("EXP", &[0xA1], 0), ("EXT", &[0xA2], CONDITIONAL), ("FOR", &[0xE3], MIDDLE),
    ("FALSE", &[0xA3], CONDITIONAL), ("FILL", &[0xC8, 0x90], MIDDLE), ("FN", &[0xA4], NAME),
    ("GOTO", &[0xE5], MIDDLE | NUMBERS), ("GET$", &[0xBE], 0), ("GET", &[0xA5], 0),
    ("GOSUB", &[0xE4], MIDDLE | NUMBERS), ("GCOL", &[0xE6], MIDDLE),
    ("HIMEM", &[0x93], CONDITIONAL | MIDDLE | PSEUDO), ("HELP", &[0xC7, 0x93], CONDITIONAL),
    ("INPUT", &[0xE8], MIDDLE), ("IF", &[0xE7], MIDDLE), ("INKEY$", &[0xBF], 0), ("INKEY", &[0xA6], 0),
    ("INSTALL", &[0xC7, 0x9F], MIDDLE), ("INT", &[0xA8], 0), ("INSTR(", &[0xA7], 0),
    ("LIBRARY", &[0xC8, 0x9B], MIDDLE), ("LIST", &[0xC7, 0x94], NUMBERS), ("LINE", &[0x86], 0),
    ("LOAD", &[0xC7, 0x95], MIDDLE), ("LOMEM", &[0x92], CONDITIONAL | MIDDLE | PSEUDO), ("LOCAL", &[0xEA], MIDDLE),
    ("LEFT$(", &[0xC0], 0), ("LEN", &[0xA9], 0), ("LET", &[0xE9], START), ("LOG", &[0xAB], 0), ("LN", &[0xAA], 0),
    ("LVAR", &[0xC7, 0x96], CONDITIONAL), ("MID$(", &[0xC1], 0), ("MODE", &[0xEB], MIDDLE), ("MOD", &[0x83], 0),
    ("MOUSE", &[0xC8, 0x97], MIDDLE), ("MOVE", &[0xEC], MIDDLE), ("NEXT", &[0xED], MIDDLE),
    ("NEW", &[0xC7, 0x97], CONDITIONAL), ("NOT", &[0xAC], 0), ("OLD", &[0xC7, 0x98], CONDITIONAL),
    ("ON", &[0xEE], MIDDLE), ("OFF", &[0x87], 0), ("OF", &[0xCA], 0), ("ORIGIN", &[0xC8, 0x91], MIDDLE),
    ("OR", &[0x84], 0), ("OPENIN", &[0x8E], 0), ("OPENOUT", &[0xAE], 0), ("OPENUP", &[0xAD], 0),
    ("OSCLI", &[0xFF], MIDDLE), ("OTHERWISE", &[0x7F], START), ("OVERLAY", &[0xC8, 0xA3], MIDDLE),
    ("PRINT", &[0xF1], MIDDLE), ("PAGE", &[0x90], CONDITIONAL | MIDDLE | PSEUDO),
    ("PTR", &[0x8F], CONDITIONAL | MIDDLE | PSEUDO), ("PI", &[0xAF], CONDITIONAL), ("PLOT", &[0xF0], MIDDLE),
    ("POINT(", &[0xB0], 0), ("POINT", &[0xC8, 0x92], MIDDLE), ("PROC", &[0xF2], MIDDLE | NAME),
    ("POS", &[0xB1], CONDITIONAL), ("QUIT", &[0xC8, 0x98], CONDITIONAL), ("RECTANGLE", &[0xC8, 0x93], MIDDLE),
    ("RETURN", &[0xF8], CONDITIONAL), ("REPEAT", &[0xF5], 0), ("REPORT", &[0xF6], CONDITIONAL),
    ("READ", &[0xF3], MIDDLE), ("REM", &[0xF4], REST), ("RUN", &[0xF9], CONDITIONAL), ("RAD", &[0xB2], 0),
    ("RESTORE", &[0xF7], MIDDLE | NUMBERS), ("RIGHT$(", &[0xC2], 0), ("RND", &[0xB3], CONDITIONAL),
    ("RENUMBER", &[0xC7, 0x99], NUMBERS), ("STEP", &[0x88], 0), ("SAVE", &[0xC7, 0x9A], MIDDLE),
    ("SGN", &[0xB4], 0), ("SIN", &[0xB5], 0), ("SQR", &[0xB6], 0), ("SPC", &[0x89], 0), ("STR$", &[0xC3], 0),
    ("STRING$(", &[0xC4], 0), ("SOUND", &[0xD4], MIDDLE), ("STOP", &[0xFA], CONDITIONAL),
    ("STEREO", &[0xC8, 0xA2], MIDDLE), ("SUM", &[0xC6, 0x8E], 0), ("SWAP", &[0xC8, 0x94], MIDDLE),
    ("SYS", &[0xC8, 0x99], MIDDLE), ("TAN", &[0xB7], 0), ("THEN", &[0x8C], START | NUMBERS), ("TO", &[0xB8], 0),
    ("TAB(", &[0x8A], 0), ("TRACE", &[0xFC], MIDDLE | NUMBERS), ("TIME", &[0x91], CONDITIONAL | MIDDLE | PSEUDO),
    ("TINT", &[0xC8, 0x9C], MIDDLE), ("TEMPO", &[0xC8, 0x9F], MIDDLE), ("TEXTLOAD", &[0xC7, 0x9B], MIDDLE),
    ("TEXTSAVE", &[0xC7, 0x9C], MIDDLE), ("TWINO", &[0xC7, 0x9E], MIDDLE), ("TWIN", &[0xC7, 0x9D], MIDDLE),
    ("TRUE", &[0xB9], CONDITIONAL), ("UNTIL", &[0xFD], MIDDLE), ("USR", &[0xBA], 0), ("VDU", &[0xEF], MIDDLE),
    ("VAL", &[0xBB], 0), ("VPOS", &[0xBC], CONDITIONAL), ("VOICES", &[0xC8, 0xA0], MIDDLE),
    ("VOICE", &[0xC8, 0xA1], MIDDLE), ("WIDTH", &[0xFE], MIDDLE), ("WHEN", &[0xC9], MIDDLE),
    ("WHILE", &[0xC8, 0x95], MIDDLE), ("WAIT", &[0xC8, 0x96], MIDDLE),
];

/// A single-byte token's keyword, for listing (pseudo-variables' &40-higher
/// forms too, and ELSE's statement form).
fn name(token: u8) -> Option<&'static str> {
    if token == 0xCC {
        return Some("ELSE");
    }
    let is = |tokens: &[u8], flags: u8| {
        tokens == [token] || (flags & PSEUDO != 0 && tokens[0] + 0x40 == token)
    };
    KEYWORDS.iter().find(|(_, tokens, flags)| is(tokens, *flags)).map(|k| k.0)
}

/// A two-byte token's keyword (INSTALL's statement token too).
fn extended_name(prefix: u8, token: u8) -> Option<&'static str> {
    if (prefix, token) == (0xC8, 0x9A) {
        return Some("INSTALL");
    }
    KEYWORDS.iter().find(|(_, tokens, _)| *tokens == [prefix, token]).map(|k| k.0)
}

// MARK: Listing

/// Whether `bytes` look like a tokenised program: well-formed lines
/// through to the end marker.
pub fn is_program(bytes: &[u8]) -> bool {
    let mut rest = bytes;
    while let [0x0D, high, ..] = rest {
        if *high == 0xFF {
            return true;
        }
        match rest.get(3) {
            Some(&length) if length >= 4 => rest = rest.get(length as usize..).unwrap_or(&[]),
            _ => return false,
        }
    }
    false
}

/// The program as text, a line per line, as LIST shows it (with the
/// line numbers right-aligned in 5 columns if `padded`).
pub fn list(program: &[u8], padded: bool) -> String {
    let mut text = String::new();
    let mut rest = program;
    while let [0x0D, high, low, length, ..] = *rest {
        if high == 0xFF || length < 4 {
            break;
        }
        let number = (high as u32) << 8 | low as u32;
        let (line, after) = rest.split_at((length as usize).min(rest.len()));
        text += &if padded { format!("{number:>5}") } else { number.to_string() };
        text += &list_line(&line[4..]);
        text.push('\n');
        rest = after;
    }
    text
}

pub fn list_line(line: &[u8]) -> String {
    let mut text = String::new();
    let (mut quoted, mut literal) = (false, false);
    let mut i = 0;
    while i < line.len() {
        let byte = line[i];
        i += 1;
        if byte == b'"' {
            quoted = !quoted;
        }
        if quoted || literal || byte < 0x7F {
            text.push(byte as char);
        } else if let (0x8D, Some(&[a, b, c])) = (byte, line.get(i..i + 3).and_then(|n| n.first_chunk())) {
            text += &decode_line_number(a, b, c).to_string();
            i += 3;
        } else {
            let mut word = None;
            if let (0xC6..=0xC8, Some(&next)) = (byte, line.get(i)) {
                word = extended_name(byte, next);
                i += 1;
            } else if byte < 0xC6 || byte > 0xC8 {
                word = name(byte);
            }
            match word {
                Some(w) => text += w,
                None => text.push(byte as char),
            }
            literal = matches!(byte, 0xF4 | 0xDC);
        }
    }
    text
}

// MARK: Line numbers after GOTO etc.

fn encode_line_number(number: u16) -> [u8; 3] {
    let [low, high] = number.to_le_bytes();
    [((low & 0xC0) >> 2 | (high & 0xC0) >> 4) ^ 0x54, low & 0x3F | 0x40, high & 0x3F | 0x40]
}

fn decode_line_number(a: u8, b: u8, c: u8) -> u16 {
    let top = a ^ 0x54;
    u16::from_le_bytes([top << 2 & 0xC0 | b & 0x3F, top << 4 & 0xC0 | c & 0x3F])
}

// MARK: Tokenising

/// The highest line number BASIC takes.
const HIGHEST: u32 = 65279;

/// Tokenises a program's text: a line per line, each starting with
/// its number (lines without one are numbered on from the last, in
/// tens). Blank lines are skipped.
pub fn tokenise(text: &str) -> R<Vec<u8>> {
    let mut program = vec![];
    for line in numbered_lines(text)? {
        let body = tokenise_line(&line.body);
        let length = u8::try_from(body.len() + 4).ok();
        let length = length.ok_or(BasicError::LineTooLong { line_number: line.number as i64 })?;
        program.extend_from_slice(&[0x0D, (line.number >> 8) as u8, line.number as u8, length]);
        program.extend_from_slice(&body);
    }
    program.extend_from_slice(&[0x0D, 0xFF]);
    Ok(program)
}

/// For each line of a program's text with something on it, its place in the
/// text (counting from 1) and its BASIC line number, as `tokenise` numbers
/// them.
pub fn line_numbers(text: &str) -> R<Vec<(usize, u32)>> {
    Ok(numbered_lines(text)?.into_iter().map(|l| (l.text_line, l.number)).collect())
}

struct NumberedLine {
    text_line: usize,
    number: u32,
    /// The text after the number.
    body: Vec<u8>,
}

fn numbered_lines(text: &str) -> R<Vec<NumberedLine>> {
    let mut out = vec![];
    let mut last = 0;
    for (index, line) in text.replace("\r\n", "\n").replace('\r', "\n").split('\n').enumerate() {
        let text_line = index + 1;
        let bytes: Vec<u8> = line.chars().map(|c| c as u32 as u8).skip_while(|&b| b == b' ').collect();
        if bytes.is_empty() {
            continue;
        }
        let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        let number = if digits == 0 {
            last + 10
        } else {
            // (Stops growing once it's too high.)
            bytes[..digits].iter().fold(0, |n, d| (n * 10 + (d - b'0') as u32).min(HIGHEST + 1))
        };
        if number > HIGHEST {
            return Err(BasicError::BadLineNumber { line: text_line as i64 });
        }
        last = number;
        out.push(NumberedLine { text_line, number, body: bytes[digits..].to_vec() });
    }
    Ok(out)
}

fn is_identifier(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'`'
}

/// One line's statements, as BASIC tokenises them.
fn tokenise_line(line: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    let mut rest = line;
    let mut at_start = true;
    let mut line_numbers = false;
    while let Some(&c) = rest.first() {
        // How much of the line goes on as it is.
        let run = |from: usize, of: &dyn Fn(u8) -> bool| from + rest[from..].iter().take_while(|&&c| of(c)).count();
        let plain = match c {
            // A string.
            b'"' => rest[1..].iter().position(|&c| c == b'"').map_or(rest.len(), |i| i + 2),
            b':' => {
                out.push(c);
                rest = &rest[1..];
                at_start = true;
                line_numbers = false;
                continue;
            }
            b' ' => {
                out.push(c);
                rest = &rest[1..];
                continue;
            }
            // A star command.
            b'*' if at_start => rest.len(),
            // Hex.
            b'&' => run(1, &|c| c.is_ascii_digit() || (b'A'..=b'F').contains(&c)),
            b'0'..=b'9' | b'.' => {
                let (digits, after) = rest.split_at(run(0, &|c| c.is_ascii_digit() || c == b'.'));
                let number = std::str::from_utf8(digits).ok().and_then(|d| d.parse::<u64>().ok());
                match number.filter(|&n| line_numbers && n <= HIGHEST as u64) {
                    Some(n) => {
                        out.push(0x8D);
                        out.extend_from_slice(&encode_line_number(n as u16));
                    }
                    None => {
                        out.extend_from_slice(digits);
                        line_numbers = false;
                    }
                }
                rest = after;
                at_start = false;
                continue;
            }
            b',' => {
                out.push(c);
                rest = &rest[1..];
                at_start = false;
                continue;
            }
            _ => {
                if let Some(&(word, tokens, flags)) = KEYWORDS.iter().find(|k| rest.starts_with(k.0.as_bytes()))
                    && !(flags & CONDITIONAL != 0 && rest.get(word.len()).is_some_and(|&c| is_identifier(c)))
                {
                    if flags & PSEUDO != 0 && at_start {
                        out.push(tokens[0] + 0x40);
                    } else if word == "ELSE" && at_start {
                        // ELSE starting a statement: a block IF's.
                        out.push(0xCC);
                    } else {
                        out.extend_from_slice(tokens);
                    }
                    rest = &rest[word.len()..];
                    let as_is = match flags {
                        f if f & REST != 0 => rest.len(),
                        f if f & NAME != 0 => rest.iter().take_while(|&&c| is_identifier(c)).count(),
                        _ => 0,
                    };
                    out.extend_from_slice(&rest[..as_is]);
                    rest = &rest[as_is..];
                    at_start = flags & START != 0 || (at_start && flags & MIDDLE == 0);
                    line_numbers = flags & NUMBERS != 0;
                    continue;
                }
                // A variable's name, or anything else.
                run(0, &is_identifier).max(1)
            }
        };
        out.extend_from_slice(&rest[..plain]);
        rest = &rest[plain..];
        at_start = false;
        line_numbers = false;
    }
    out
}
