//! The assembler and the disassembler.

mod common;

use arc_media::asm::{assemble_file, assemble_source};
use arc_media::disasm::disassemble;
use arc_media::symbols::SourceLocation;
use common::{Temp, words};

fn assembled(source: &str) -> Vec<u32> {
    words(&assemble_source(source, "source.s").unwrap_or_else(|e| panic!("{source}: {e}")).bytes)
}

fn failure(source: &str) -> String {
    assemble_source(source, "source.s").err().map(|e| e.to_string()).unwrap_or_default()
}

#[test]
fn encodings() {
    let cases = [
        ("MOV R0, #1", 0xE3A0_0001),
        ("MOVS R0, R1", 0xE1B0_0001),
        ("MOV R0, #-1", 0xE3E0_0000), // as MVN R0, #0
        ("ADDEQS R1, R2, #&FF000000", 0x0292_14FF),
        ("ADDSEQ R1, R2, #&FF000000", 0x0292_14FF),
        ("ADD R0, R0, #-4", 0xE240_0004), // as SUB
        ("ADD R0, #1", 0xE280_0001),      // Rd is Rn
        ("SUB R0, R1, R2, LSL #2", 0xE041_0102),
        ("ORR R0, R1, R2, ROR R3", 0xE181_0372),
        ("MOV R0, R1, RRX", 0xE1A0_0061),
        ("MOV R0, R1, LSR #32", 0xE1A0_0021),
        ("CMP R0, #-1", 0xE370_0001), // as CMN
        ("TEQP PC, #0", 0xE33F_F000),
        ("TST R0, #3", 0xE310_0003),
        ("MUL R0, R1, R2", 0xE000_0291),
        ("MLAS R0, R1, R2, R3", 0xE030_3291),
        ("LDR R0, [R1]", 0xE591_0000),
        ("LDR R0, [R1, #4]!", 0xE5B1_0004),
        ("LDRB R0, [R1, #-4]", 0xE551_0004),
        ("STR R0, [R1], #4", 0xE481_0004),
        ("LDRBT R0, [R1], #1", 0xE4F1_0001),
        ("LDR R0, [R1, -R2, LSL #2]", 0xE711_0102),
        ("STR R0, [R1], R2", 0xE681_0002),
        ("STMFD R13!, {R0-R3, R14}", 0xE92D_400F),
        ("LDMFD R13!, {R0-R3, PC}^", 0xE8FD_800F),
        ("LDMIA R0, {R1}", 0xE890_0002),
        ("STMEQIB R0, {R1, R2}", 0x0980_0006),
        ("SWI OS_WriteC", 0xEF00_0000),
        ("SWI \"XOS_Write0\"", 0xEF02_0002),
        ("SWI OS_WriteI+'A'", 0xEF00_0141),
        ("SWINE &400C7", 0x1F04_00C7),
        ("SWP R0, R1, [R2]", 0xE102_0091),
        ("SWPB R0, R1, [R2]", 0xE142_0091),
        ("MCR p15, 0, R0, c2, c0", 0xEE02_0F10),
        ("MRC p15, 0, R1, c0, c0", 0xEE10_1F10),
        ("NOP", 0xE1A0_0000),
        ("MOV a1, sp", 0xE1A0_000D),
    ];
    for (text, expected) in cases {
        assert_eq!(assembled(&format!(" {text}"))[0], expected, "{text}");
    }
}

#[test]
fn branches_labels_and_data() {
    let w = assembled(
        r#"
        ORG &9000
.start  B later         ; forward
loop:   SUBS R0, R0, #1
        BNE loop
        BL start
later   BLE loop
        ADR R1, text
        LDR R2, value
text    EQUS "Hi", 0
        ALIGN
value   EQUD &12345678, start
count   EQU 3
        EQUW count, -1
"#,
    );
    assert_eq!(w[0], 0xEA00_0002); // B &9010
    assert_eq!(w[2], 0x1AFF_FFFD); // BNE &9004
    assert_eq!(w[3], 0xEBFF_FFFB); // BL &9000
    assert_eq!(w[4], 0xDAFF_FFFB); // BLE &9004
    assert_eq!(w[5], 0xE28F_1000); // ADR R1, &901C (from &9014)
    assert_eq!(w[6], 0xE59F_2000); // LDR R2, &9020 (from &9018)
    assert_eq!(w[7], 0x0000_6948); // "Hi\0" and a pad byte
    assert_eq!(w[8], 0x1234_5678);
    assert_eq!(w[9], 0x9000);
    assert_eq!(w[10], 0xFFFF_0003);
}

#[test]
fn literal_pool() {
    let w = assembled(
        "
        LDR R0, =&12345678
        LDR R1, =&FF
        LDR R2, =later
        MOV PC, R14
        LTORG
later   LDR R3, =&ABCDEF01
",
    );
    assert_eq!(w[0], 0xE59F_0008); // LDR R0, [PC, #8]  -> &8010
    assert_eq!(w[1], 0xE3A0_10FF); // a MOV
    assert_eq!(w[2], 0xE59F_2004); // -> &8014
    assert_eq!(w[4], 0x1234_5678);
    assert_eq!(w[5], 0x8018);
    assert_eq!(w[6], 0xE51F_3004); // LDR R3, [PC, #-4]: the pool is just after it
    assert_eq!(w[7], 0xABCD_EF01);
}

#[test]
fn entry_symbols_and_lines() {
    let source = "; a comment
        ORG &A000
data    EQUD 0
        ENTRY
.main   MOV R0, #0

        SWI OS_Exit
";
    let a = assemble_source(source, "/tmp/prog.s").unwrap();
    assert_eq!(a.origin, 0xA000);
    assert_eq!(a.entry, 0xA004);
    assert_eq!(a.symbols.address("main"), Some(0xA004));
    assert_eq!(a.symbols.location(0xA004), Some(&SourceLocation::new("/tmp/prog.s", 5)));
    assert_eq!(a.symbols.addresses("prog.s", 6).map(|(line, _)| line), Some(7)); // a blank line: the next with code
    assert_eq!(a.symbols.address_of_line("prog.s:7"), Some(0xA008));
}

#[test]
fn errors_have_lines() {
    let e = failure("    MOV R0, #&101\n    FOO R1\n    B nowhere\n    LDR R0, [R1, #5000]");
    assert!(e.contains("source.s:1: can't make &101"), "{e}");
    assert!(e.contains("source.s:2: unknown instruction FOO"), "{e}");
    let e = failure(" B nowhere\n LDR R0, [R1, #5000]\n MUL R0, R0, R1\n");
    assert!(e.contains("source.s:1: unknown name nowhere"), "{e}");
    assert!(e.contains("source.s:2: offset out of range"), "{e}");
    assert!(failure(" SWI \"OS_Nonsense\"").contains("unknown SWI"));
    assert!(failure("x EQU 1\nx EQU 2").contains("defined twice"));
    // (The Swift stopped the program here.)
    assert!(failure(" EQU 1").contains("EQU needs a name before it"));
}

#[test]
fn includes() {
    let dir = Temp::new();
    let defs = dir.write("defs.s", "value EQU 42\n        MOV R1, #value\n");
    dir.write("blob.bin", [1, 2, 3]);
    let main = dir.write("main.s", " INCLUDE \"defs.s\"\n MOV R0, #value\n INCBIN \"blob.bin\"\n");
    let a = assemble_file(&main).unwrap();
    assert_eq!(a.bytes[..8], [42, 0x10, 0xA0, 0xE3, 42, 0x00, 0xA0, 0xE3]);
    assert!(a.bytes.ends_with(&[1, 2, 3]));
    let file = &a.symbols.location(0x8000).unwrap().file;
    assert_eq!(file.trim_start_matches("/private"), defs.trim_start_matches("/private"));
}

/// Whatever the disassembler prints, the assembler takes back to an
/// instruction that disassembles the same.
#[test]
fn round_trips_the_disassembler() {
    // SplitMix, seeded, so a failure happens again. (Swift's UInt32.random
    // over the whole range takes the low 32 bits.)
    let mut state = 0x4152_4D32u64;
    let mut next = || {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let z = (state ^ state >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let z = (z ^ z >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ z >> 31) as u32
    };
    let mut checked = 0;
    for _ in 0..100_000 {
        let w = next();
        let text = disassemble(w, 0x8000);
        if text.starts_with("UND") || text.starts_with("NOP") || text.contains("{}") {
            continue;
        }
        // Branches and PC-relative loads that wrap round the address space.
        if w >> 25 & 7 == 5 {
            let target = 0x8008 + ((w << 8) as i32 >> 6);
            if !(0..0x400_0000).contains(&target) {
                continue;
            }
        }
        let code = text.split(';').next().unwrap();
        let back = assembled(&format!(" ORG &8000\n {code}"));
        assert_eq!(disassemble(back[0], 0x8000), text, "{w:08X}");
        checked += 1;
    }
    assert!(checked > 75_000, "{checked}");
}

/// (ARM2Tests' testDisassembler and DebuggerTests' testSWINamesInDisassembly.)
#[test]
fn disassembler() {
    assert_eq!(disassemble(0xE3A0_0001, 0), "MOV R0, #1");
    assert_eq!(disassemble(0xEB00_03FE, 0x8000), "BL &9000");
    assert_eq!(disassemble(0xE8FD_800F, 0), "LDMIA R13!, {R0-R3,PC}^");
    assert_eq!(disassemble(0xEF02_0010, 0), "SWI XOS_GetEnv");
    // TEQP PC, #&C000003: &C3 rotated right by 6.
    assert_eq!(disassemble(0xE33F_F3C3, 0), "TEQP PC, #&C000003");
    assert_eq!(disassemble(0xEF00_0000, 0), "SWI OS_WriteC");
    assert_eq!(disassemble(0xEF06_00C7, 0), "SWI XWimp_Poll");
    assert_eq!(disassemble(0xEF00_0141, 0), "SWI OS_WriteI+'A'");
}
