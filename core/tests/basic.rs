//! BASIC's expressions, on variables laid out in memory as BASIC V does.

mod common;

use arc_core::debug::basic_expression::BasicExpression;
use arc_core::debug::basic_memory::{BasicMemory, BasicValue, encode_real};
use arc_core::memc::{Memc, Space};

const WORKSPACE: u32 = 0x0200_8700;
const PAGE: u32 = 0x0200_9000;
const HIMEM: u32 = 0x0200_A000;

/// The memory of a BASIC with a few variables: A% (7), x (2.5), s$ ("hi")
/// and a() (whose element 2 is 9).
struct Basic {
    memc: Memc,
    free: u32,
}

impl Basic {
    fn new() -> Basic {
        let mut memc = Memc::new(1 << 20, &[0; 4], 8, false);
        memc.rom_overlay = false;
        memc.set_page_size(1);
        let mut basic = Basic { memc, free: PAGE };
        for (pointer, value) in [(0x94, PAGE), (0x90, PAGE), (0x84, HIMEM)] {
            basic.word(WORKSPACE - pointer, value);
        }
        basic.word(WORKSPACE - 0x100 + 4, 7); // A%
        let text = basic.space(4);
        basic.write(text, b"hi");
        let x = basic.variable("x", 5);
        basic.write(x, &encode_real(2.5));
        let s = basic.variable("s$", 5);
        basic.word(s, text);
        basic.write(s + 4, &[2]);
        // Its one dimension, a 0 to end them, the number of elements, and
        // the elements.
        let block = basic.space(12 + 4 * 5);
        basic.word(block, 4);
        basic.word(block + 8, 4);
        basic.write(block + 12 + 2 * 5, &encode_real(9.0));
        let a = basic.variable("a(", 8);
        basic.word(a.next_multiple_of(4), block);
        basic
    }

    fn write(&mut self, address: u32, bytes: &[u8]) {
        for (a, b) in (address..).zip(bytes) {
            assert!(self.memc.debug_write(a, *b, Space::Logical));
        }
    }

    fn word(&mut self, address: u32, value: u32) {
        self.write(address, &value.to_le_bytes());
    }

    fn space(&mut self, size: u32) -> u32 {
        let at = self.free;
        self.free = (at + size).next_multiple_of(4);
        at
    }

    /// Adds a variable to the list for its first letter, and returns where
    /// its value goes.
    fn variable(&mut self, name: &str, size: u32) -> u32 {
        let length = name.len() as u32;
        let entry = self.space(4 + length + size);
        self.write(entry + 4, &name.as_bytes()[1..]);
        self.word(WORKSPACE - 0x200 + (name.as_bytes()[0] - b'@') as u32 * 4, entry);
        entry + 4 + length
    }

    fn evaluate(&self, source: &str) -> Result<BasicValue, String> {
        let memory = BasicMemory::new(&self.memc, Some(WORKSPACE));
        BasicExpression::parse(source).and_then(|e| e.evaluate(&memory)).map_err(|e| e.0)
    }
}

fn check(cases: &[(&str, BasicValue)]) {
    let basic = Basic::new();
    for (source, value) in cases {
        assert_eq!(basic.evaluate(source).as_ref(), Ok(value), "{source}");
    }
}

use BasicValue::{Integer, Real};

#[test]
fn arithmetic_as_basic() {
    check(&[
        ("1+2*3", Integer(7)),
        ("(1+2)*3", Integer(9)),
        ("7 DIV 2", Integer(3)),
        ("7 MOD 2", Integer(1)),
        ("7/2", Real(3.5)),
        ("2^10", Real(1024.0)),
        ("&FF AND 15", Integer(15)),
        ("-A%", Integer(-7)),
        ("NOT 0", Integer(-1)),
    ]);
}

#[test]
fn comparisons_and_logic() {
    check(&[
        ("A%=7", Integer(-1)),
        ("A%<>7", Integer(0)),
        ("x>2 AND A%<=7", Integer(-1)),
        ("x>3 OR FALSE", Integer(0)),
        ("s$=\"hi\"", Integer(-1)),
        ("s$+\"!\"", BasicValue::String("hi!".into())),
        // (a() holds reals, so its 9 is one.)
        ("a(1+1)", Real(9.0)),
    ]);
}

#[test]
fn errors() {
    assert!(BasicExpression::parse("1+").is_err());
    assert!(BasicExpression::parse("(1").is_err());
    let basic = Basic::new();
    for source in ["nope", "s$+1", "1 DIV 0"] {
        assert!(basic.evaluate(source).is_err(), "{source}");
    }
}

#[test]
fn reals_are_stored_as_basic_v_stores_them() {
    // 1.5 and -2.25 (seen in memory).
    assert_eq!(encode_real(1.5), [0, 0, 0, 0x40, 0x81]);
    assert_eq!(encode_real(-2.25), [0, 0, 0, 0x90, 0x82]);
    let mut basic = Basic::new();
    let x = basic.variable("r", 5);
    for value in [1.0, -2.75, 1e-7, 123456.789, 3e30] {
        basic.write(x, &encode_real(value));
        let Ok(Real(read)) = basic.evaluate("r") else { panic!("r isn't there") };
        assert!((read - value).abs() <= value.abs() * 1e-9, "{value}: {read}");
    }
}
