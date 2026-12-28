//! What the ARM3 adds: SWP and CP15. (Its cache is in chips.rs.)

mod common;

use arc_core::arm::Mode;
use common::harness::Harness;

const SWP: u32 = 0xE100_0092;
const SWPB: u32 = 0xE140_0092;

#[test]
fn swaps_a_word_and_a_byte() {
    let mut h = Harness::arm3();
    h.bus.put(0x1000, 0x1122_3344);
    h.cpu.r[1] = 0x1000;
    h.cpu.r[2] = 0xAABB_CCDD;
    h.exec(&[SWP | 1 << 16]); // SWP r0, r2, [r1]
    assert_eq!(h.cpu.r[0], 0x1122_3344);
    assert_eq!(h.bus.word(0x1000), 0xAABB_CCDD);

    h.cpu.r[1] = 0x1001;
    h.exec(&[SWPB | 1 << 16 | 3 << 12]); // SWPB r3, r2, [r1]
    assert_eq!(h.cpu.r[3], 0xCC);
    assert_eq!(h.bus.word(0x1000), 0xAABB_DDDD);
}

#[test]
fn swap_is_undefined_on_the_arm2() {
    let mut h = Harness::new();
    h.cpu.r[1] = 0x1000;
    h.exec(&[SWP | 1 << 16]);
    assert_eq!(h.cpu.pc, 0x04);
}

#[test]
fn cp15_identity_and_control() {
    let mut h = Harness::arm3();
    h.exec(&[0xEE10_0F10]); // MRC p15, 0, r0, c0, c0
    assert_eq!(h.cpu.r[0], 0x4156_0300);
    h.cpu.r[1] = 1;
    h.exec(&[0xEE02_1F10, 0xEE12_4F10]); // MCR c2 (cache on), MRC r4, c2
    assert_eq!(h.cpu.r[4], 1);
    assert!(h.bus.cache.as_ref().unwrap().enabled());
}

#[test]
fn cp15_is_privileged() {
    let mut h = Harness::arm3();
    h.cpu.set_register(&mut h.bus, 15, 0); // user mode
    h.exec(&[0xEE10_0F10]);
    assert_eq!(h.cpu.pc, 0x04, "MRC from user mode is undefined");
    assert_eq!(h.cpu.mode(), Mode::Supervisor);
}
