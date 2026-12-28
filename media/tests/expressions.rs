//! Debugger expressions, over a stand-in for the machine. (After
//! DebuggerTests' testExpressions, which has the real one.)

use arc_media::expr::{Context, Expression, ExpressionError};

struct Stand;

impl Context for Stand {
    fn register(&mut self, name: &str) -> Option<i64> {
        match name {
            "R5" => Some(0x41),
            "PC" => Some(0x200_1000),
            "MODE" => Some(3),
            _ => None,
        }
    }
    fn read_byte(&mut self, address: u32) -> u8 {
        address as u8
    }
    fn read_word(&mut self, _: u32) -> u32 {
        0xE3A0_0000
    }
    fn symbol(&mut self, name: &str) -> Option<i64> {
        (name == "Vector_IRQVector").then_some(0x18)
    }
}

fn evaluate(source: &str) -> Result<i64, ExpressionError> {
    Expression::parse(source)?.evaluate(&mut Stand)
}

#[test]
fn expressions() {
    for (source, value) in [
        ("R5 == &41 && MODE == 3", 1),
        ("{&2001000} & &FF", 0),
        ("[&2001007]", 7),
        ("(PC - &2001000) / 4 + %101", 5),
        ("Vector_IRQVector + 4", 0x1C),
        ("-1 & &FF", 0xFF),
        ("1 + 2 * 3 << 1", 14),
        ("'A' == $41 || nosuchname", 1),
        ("~0", 0xFFFF_FFFF),
    ] {
        assert_eq!(evaluate(source), Ok(value), "{source}");
    }
    for source in ["R5 +", "nosuchname", "", "1 / 0", "(1", &"(".repeat(100_000)] {
        assert!(evaluate(source).is_err(), "{source:.20}");
    }
}
