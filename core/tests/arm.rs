//! The ARM2 by itself, on a flat memory with no machine around it.

mod common;

use arc_core::arm::Mode;
use common::encode::*;
use common::harness::Harness;

// MARK: Reset

#[test]
fn reset_state() {
    let h = Harness::new();
    assert_eq!(h.cpu.mode(), Mode::Supervisor);
    assert_eq!(h.cpu.pc, 0);
    assert_eq!(h.cpu.psr & 0x0C00_0000, 0x0C00_0000, "I and F set on reset");
}

// MARK: Data processing arithmetic and flags

#[test]
fn add_flags() {
    let mut h = Harness::new();
    h.cpu.r[1] = 0xFFFF_FFFF;
    h.cpu.r[2] = 1;
    h.exec(&[dpr(Op::Add, Dpr { s: true, rd: 0, rn: 1, rm: 2, ..Dpr::NEW })]);
    assert_eq!(h.cpu.r[0], 0);
    assert!(h.z());
    assert!(h.c());
    assert!(!h.v());
    assert!(!h.n());

    h.cpu.r[1] = 0x7FFF_FFFF;
    h.cpu.r[2] = 1;
    h.exec(&[dpr(Op::Add, Dpr { s: true, rd: 0, rn: 1, rm: 2, ..Dpr::NEW })]);
    assert_eq!(h.cpu.r[0], 0x8000_0000);
    assert!(h.n());
    assert!(h.v());
    assert!(!h.c());
    assert!(!h.z());
}

#[test]
fn sub_and_compare_flags() {
    let mut h = Harness::new();
    h.cpu.r[1] = 5;
    h.cpu.r[2] = 5;
    h.exec(&[dpr(Op::Cmp, Dpr { s: true, rn: 1, rm: 2, ..Dpr::NEW })]);
    assert!(h.z());
    assert!(h.c(), "no borrow sets C");
    assert!(!h.v());

    h.cpu.r[1] = 4;
    h.cpu.r[2] = 5;
    h.exec(&[dpr(Op::Sub, Dpr { s: true, rd: 0, rn: 1, rm: 2, ..Dpr::NEW })]);
    assert_eq!(h.cpu.r[0], 0xFFFF_FFFF);
    assert!(h.n());
    assert!(!h.c(), "borrow clears C");

    h.cpu.r[1] = 0x8000_0000;
    h.cpu.r[2] = 1;
    h.exec(&[dpr(Op::Sub, Dpr { s: true, rd: 0, rn: 1, rm: 2, ..Dpr::NEW })]);
    assert_eq!(h.cpu.r[0], 0x7FFF_FFFF);
    assert!(h.v());
    assert!(h.c());
}

#[test]
fn adc_sbc_rsc_carry_chains() {
    let mut h = Harness::new();
    // 64-bit add: (R1:R0) = (0x1:0xFFFFFFFF) + (0x0:0x1)
    h.cpu.r[0] = 0xFFFF_FFFF;
    h.cpu.r[1] = 1;
    h.cpu.r[2] = 1;
    h.cpu.r[3] = 0;
    h.exec(&[
        dpr(Op::Add, Dpr { s: true, rd: 0, rn: 0, rm: 2, ..Dpr::NEW }),
        dpr(Op::Adc, Dpr { s: true, rd: 1, rn: 1, rm: 3, ..Dpr::NEW }),
    ]);
    assert_eq!(h.cpu.r[0], 0);
    assert_eq!(h.cpu.r[1], 2);

    // 64-bit subtract: (0x2:0x0) - (0x0:0x1) = (0x1:0xFFFFFFFF)
    h.cpu.r[0] = 0;
    h.cpu.r[1] = 2;
    h.cpu.r[2] = 1;
    h.cpu.r[3] = 0;
    h.exec(&[
        dpr(Op::Sub, Dpr { s: true, rd: 0, rn: 0, rm: 2, ..Dpr::NEW }),
        dpr(Op::Sbc, Dpr { s: true, rd: 1, rn: 1, rm: 3, ..Dpr::NEW }),
    ]);
    assert_eq!(h.cpu.r[0], 0xFFFF_FFFF);
    assert_eq!(h.cpu.r[1], 1);

    // RSC with carry clear: op2 - Rn - 1
    h.set_flags(false, false, false, false);
    h.cpu.r[1] = 3;
    h.exec(&[dpi(Op::Rsc, Dpi { rd: 0, rn: 1, imm: 10, ..Dpi::NEW })]);
    assert_eq!(h.cpu.r[0], 6);
    // SBC with zero result and carry boundary: 0 - 0 - 1 with C clear
    h.set_flags(false, false, false, false);
    h.cpu.r[1] = 0;
    h.exec(&[dpi(Op::Sbc, Dpi { s: true, rd: 0, rn: 1, imm: 0, ..Dpi::NEW })]);
    assert_eq!(h.cpu.r[0], 0xFFFF_FFFF);
    assert!(!h.c());
    h.set_flags(false, false, true, false);
    h.exec(&[dpi(Op::Sbc, Dpi { s: true, rd: 0, rn: 1, imm: 0, ..Dpi::NEW })]);
    assert_eq!(h.cpu.r[0], 0);
    assert!(h.c());
    assert!(h.z());
}

#[test]
fn logical_ops_preserve_overflow_and_use_shifter_carry() {
    let mut h = Harness::new();
    h.set_flags(false, false, false, true);
    h.cpu.r[1] = 0x8000_0001;
    h.exec(&[dpr(Op::Mov, Dpr { s: true, rd: 0, rm: 1, shift: Shift::Lsr, amount: 1, ..Dpr::NEW })]);
    assert_eq!(h.cpu.r[0], 0x4000_0000);
    assert!(h.c(), "carry out = bit 0");
    assert!(h.v(), "V unaffected by logical ops");
}

#[test]
fn immediate_rotation_carry() {
    let mut h = Harness::new();
    h.set_flags(false, false, false, false);
    // MOVS R0, #0xF0000000 (rotated immediate sets C from bit 31)
    h.exec(&[dpi(Op::Mov, Dpi { s: true, rd: 0, imm: 0xF000_0000, ..Dpi::NEW })]);
    assert_eq!(h.cpu.r[0], 0xF000_0000);
    assert!(h.c());
    assert!(h.n());
    // Unrotated immediate leaves C unchanged
    h.exec(&[dpi(Op::Mov, Dpi { s: true, rd: 0, imm: 1, ..Dpi::NEW })]);
    assert!(h.c());
}

// MARK: Shifter special cases

#[test]
fn immediate_shift_special_encodings() {
    let mut h = Harness::new();
    h.cpu.r[1] = 0x8000_0000;
    // LSR #0 means LSR #32
    h.exec(&[dpr(Op::Mov, Dpr { s: true, rd: 0, rm: 1, shift: Shift::Lsr, amount: 0, ..Dpr::NEW })]);
    assert_eq!(h.cpu.r[0], 0);
    assert!(h.c());
    assert!(h.z());
    // ASR #0 means ASR #32
    h.exec(&[dpr(Op::Mov, Dpr { s: true, rd: 0, rm: 1, shift: Shift::Asr, amount: 0, ..Dpr::NEW })]);
    assert_eq!(h.cpu.r[0], 0xFFFF_FFFF);
    assert!(h.c());
    // ROR #0 means RRX
    h.set_flags(false, false, true, false);
    h.cpu.r[1] = 0x0000_0002;
    h.exec(&[dpr(Op::Mov, Dpr { s: true, rd: 0, rm: 1, shift: Shift::Ror, amount: 0, ..Dpr::NEW })]);
    assert_eq!(h.cpu.r[0], 0x8000_0001);
    assert!(!h.c());
    // LSL #0 leaves C unchanged
    h.set_flags(false, false, true, false);
    h.exec(&[dpr(Op::Mov, Dpr { s: true, rd: 0, rm: 1, shift: Shift::Lsl, amount: 0, ..Dpr::NEW })]);
    assert_eq!(h.cpu.r[0], 2);
    assert!(h.c());
}

#[test]
fn register_shift_amounts() {
    let mut h = Harness::new();
    let mut shift = |v: u32, kind: Shift, amount: u32, carry_in: bool| {
        h.set_flags(false, false, carry_in, false);
        h.cpu.r[1] = v;
        h.cpu.r[2] = amount;
        h.exec(&[dprs(Op::Mov, Dpr { s: true, rd: 0, rm: 1, shift: kind, rs: 2, ..Dpr::NEW })]);
        (h.cpu.r[0], h.c())
    };
    assert_eq!(shift(0x1234, Shift::Lsl, 0, true), (0x1234, true));
    assert_eq!(shift(1, Shift::Lsl, 32, false), (0, true));
    assert_eq!(shift(1, Shift::Lsl, 33, false), (0, false));
    assert_eq!(shift(0x8000_0000, Shift::Lsr, 32, false), (0, true));
    assert_eq!(shift(0x8000_0000, Shift::Lsr, 40, false), (0, false));
    assert_eq!(shift(0x8000_0000, Shift::Asr, 200, false), (0xFFFF_FFFF, true));
    assert_eq!(shift(0x8000_0001, Shift::Ror, 32, false), (0x8000_0001, true));
    assert_eq!(shift(0x0000_0003, Shift::Ror, 33, false), (0x8000_0001, true));
    // Only the bottom byte of Rs counts
    assert_eq!(shift(1, Shift::Lsl, 0x101, false), (2, false));
}

// MARK: R15 semantics

#[test]
fn pc_read_is_address_plus8_and_plus12_for_register_shift() {
    let mut h = Harness::new();
    h.cpu.r[2] = 0;
    h.exec(&[dpr(Op::Mov, Dpr { rd: 0, rm: 15, ..Dpr::NEW })]);
    // Rm=R15 includes the PSR bits (SVC mode, I+F set)
    assert_eq!(h.cpu.r[0], 0x8008 | 0x0C00_0003);
    h.exec(&[dprs(Op::Add, Dpr { rd: 0, rn: 15, rm: 2, shift: Shift::Lsl, rs: 2, ..Dpr::NEW })]);
    assert_eq!(h.cpu.r[0], 0x800C, "Rn=PC with register shift reads PC+12 without PSR");
    h.exec(&[dpi(Op::Add, Dpi { rd: 0, rn: 15, imm: 0, ..Dpi::NEW })]);
    assert_eq!(h.cpu.r[0], 0x8008, "Rn=PC excludes PSR");
}

#[test]
fn str_pc_stores_plus12_with_psr() {
    let mut h = Harness::new();
    h.cpu.r[1] = 0x1000;
    h.exec(&[str(Sdt { rd: 15, rn: 1, ..Sdt::NEW })]);
    assert_eq!(h.bus.word(0x1000), 0x800C | 0x0C00_0003);
}

#[test]
fn mov_pc_without_s_does_not_change_psr() {
    let mut h = Harness::new();
    h.set_flags(false, true, false, false);
    h.cpu.r[14] = 0x9000 | 0xF000_0000; // flags in the value must be ignored
    h.load(&[dpr(Op::Mov, Dpr { rd: 15, rm: 14, ..Dpr::NEW })]);
    h.run(1);
    assert_eq!(h.cpu.pc, 0x9000);
    assert!(h.z());
    assert!(!h.n());
    assert_eq!(h.cpu.mode(), Mode::Supervisor);
}

#[test]
fn movs_pc_restores_full_psr_in_privileged_mode() {
    let mut h = Harness::new();
    // Return to user mode with N set and interrupts enabled.
    h.cpu.r[14] = 0x8000_0000 | 0xA000 | 0; // USR mode
    h.load(&[dpr(Op::Mov, Dpr { s: true, rd: 15, rm: 14, ..Dpr::NEW })]);
    h.run(1);
    assert_eq!(h.cpu.pc, 0xA000);
    assert_eq!(h.cpu.mode(), Mode::User);
    assert!(h.n());
    assert_eq!(h.cpu.psr & 0x0C00_0000, 0, "I and F cleared");
}

#[test]
fn movs_pc_in_user_mode_only_changes_flags() {
    let mut h = Harness::new();
    h.enter(Mode::User);
    h.cpu.psr &= !0x0C00_0000;
    h.cpu.r[14] = 0xF000_0000 | 0x0C00_0000 | 0xA000 | 3; // tries to set I, F and SVC
    h.load(&[dpr(Op::Mov, Dpr { s: true, rd: 15, rm: 14, ..Dpr::NEW })]);
    h.run(1);
    assert_eq!(h.cpu.mode(), Mode::User);
    assert_eq!(h.cpu.psr & 0x0C00_0000, 0);
    assert!(h.n() && h.z() && h.c() && h.v());
}

#[test]
fn teqp_changes_mode_and_banks() {
    let mut h = Harness::new();
    h.cpu.r[13] = 0x5555; // SVC R13
    // TEQP PC, #0x0C000002 -> IRQ mode with I and F set (PC operand has no PSR)
    h.exec(&[dpi(Op::Teq, Dpi { s: true, rd: 15, rn: 15, imm: 0x0C00_0002, ..Dpi::NEW })]);
    assert_eq!(h.cpu.mode(), Mode::Irq);
    assert_ne!(h.cpu.r[13], 0x5555);
    h.cpu.r[13] = 0x6666;
    h.exec(&[dpi(Op::Teq, Dpi { s: true, rd: 15, rn: 15, imm: 0x0C00_0003, ..Dpi::NEW })]);
    assert_eq!(h.cpu.mode(), Mode::Supervisor);
    assert_eq!(h.cpu.r[13], 0x5555);
    assert_eq!(h.cpu.banked_registers(Mode::Irq)[5], 0x6666);
}

#[test]
fn fiq_banks_r8_to_r14() {
    let mut h = Harness::new();
    for i in 8..=14 {
        h.cpu.r[i] = i as u32
    }
    h.exec(&[dpi(Op::Teq, Dpi { s: true, rd: 15, rn: 15, imm: 0x0C00_0001, ..Dpi::NEW })]);
    assert_eq!(h.cpu.mode(), Mode::Fiq);
    for i in 8..=14 {
        h.cpu.r[i] = 100 + i as u32
    }
    h.exec(&[dpi(Op::Teq, Dpi { s: true, rd: 15, rn: 15, imm: 0x0C00_0003, ..Dpi::NEW })]);
    for i in 8..=12 {
        assert_eq!(h.cpu.r[i], i as u32, "R{i} restored")
    }
    assert_eq!(h.cpu.banked_registers(Mode::Fiq), std::array::from_fn(|i| 108 + i as u32));
}

#[test]
fn tst_without_s_is_no_op_on_arm2() {
    let mut h = Harness::new();
    h.set_flags(false, true, false, false);
    h.cpu.r[0] = 0x1234;
    // Encoding of MRS R0, CPSR on ARMv3: TST with S=0. ARM2 must ignore it.
    h.exec(&[0xE10F_0000]);
    assert_eq!(h.cpu.r[0], 0x1234);
    assert!(h.z());
    assert_eq!(h.cpu.exception_counts[1], 0);
}

// MARK: Conditions

#[test]
fn all_condition_codes() {
    let mut h = Harness::new();
    for flags in 0..16 {
        let [n, z, c, v] = [8, 4, 2, 1].map(|bit| flags & bit != 0);
        let expected: [bool; 16] =
            [z, !z, c, !c, n, !n, v, !v, c && !z, !c || z, n == v, n != v, !z && n == v, z || n != v, true, false];
        for cond in 0..16 {
            h.set_flags(n, z, c, v);
            h.cpu.r[0] = 0;
            h.exec(&[dpi(Op::Mov, Dpi { rd: 0, imm: 1, cond: (cond), ..Dpi::NEW })]);
            assert_eq!(h.cpu.r[0] == 1, expected[cond as usize], "cond {} flags {}", cond, flags);
        }
    }
}

// MARK: Loads and stores

#[test]
fn unaligned_load_rotates() {
    let mut h = Harness::new();
    h.bus.put(0x1000, 0x4433_2211);
    h.cpu.r[1] = 0x1001;
    h.exec(&[ldr(Sdt { rd: 0, rn: 1, ..Sdt::NEW })]);
    assert_eq!(h.cpu.r[0], 0x1144_3322);
    h.cpu.r[1] = 0x1003;
    h.exec(&[ldr(Sdt { rd: 0, rn: 1, ..Sdt::NEW })]);
    assert_eq!(h.cpu.r[0], 0x3322_1144);
    h.exec(&[ldr(Sdt { rd: 0, rn: 1, byte: true, ..Sdt::NEW })]);
    assert_eq!(h.cpu.r[0], 0x44);
}

#[test]
fn indexing_and_writeback() {
    let mut h = Harness::new();
    h.bus.put(0x1000, 0xAAAA);
    h.bus.put(0x1004, 0xBBBB);
    h.cpu.r[1] = 0x1000;
    h.exec(&[ldr(Sdt { rd: 0, rn: 1, offset: 4, pre: false, ..Sdt::NEW })]); // post-indexed: always writes back
    assert_eq!(h.cpu.r[0], 0xAAAA);
    assert_eq!(h.cpu.r[1], 0x1004);
    h.exec(&[ldr(Sdt { rd: 0, rn: 1, offset: -4, pre: true, wb: true, ..Sdt::NEW })]);
    assert_eq!(h.cpu.r[0], 0xAAAA);
    assert_eq!(h.cpu.r[1], 0x1000);
    h.exec(&[ldr(Sdt { rd: 0, rn: 1, offset: 4, ..Sdt::NEW })]);
    assert_eq!(h.cpu.r[0], 0xBBBB);
    assert_eq!(h.cpu.r[1], 0x1000);
    // Load into the base register with writeback: loaded value wins.
    h.exec(&[ldr(Sdt { rd: 1, rn: 1, offset: 4, pre: false, ..Sdt::NEW })]);
    assert_eq!(h.cpu.r[1], 0xAAAA);
}

#[test]
fn byte_store_and_register_offset() {
    let mut h = Harness::new();
    h.cpu.r[0] = 0x1234_56AB;
    h.cpu.r[1] = 0x1000;
    h.cpu.r[2] = 2;
    // STRB R0, [R1, R2, LSL #1]
    let i: u32 = 0xE7C1_0082;
    h.exec(&[i]);
    assert_eq!(h.bus.mem[0x1004], 0xAB);
    assert_eq!(h.bus.mem[0x1005], 0);
}

#[test]
fn ldr_pc_keeps_flags() {
    let mut h = Harness::new();
    h.set_flags(true, false, true, false);
    h.bus.put(0x1000, 0x0000_9000 | 0x4000_0003); // Z set + SVC bits in loaded value
    h.cpu.r[1] = 0x1000;
    h.load(&[ldr(Sdt { rd: 15, rn: 1, ..Sdt::NEW })]);
    h.run(1);
    assert_eq!(h.cpu.pc, 0x9000);
    assert!(h.n());
    assert!(h.c());
    assert!(!h.z());
}

#[test]
fn address_exception() {
    let mut h = Harness::new();
    h.cpu.r[1] = 0x0400_0000;
    h.load(&[ldr(Sdt { rd: 0, rn: 1, ..Sdt::NEW })]);
    h.run(1);
    assert_eq!(h.cpu.pc, 0x14);
    assert_eq!(h.cpu.mode(), Mode::Supervisor);
    assert_eq!(h.cpu.r[14] & 0x03FF_FFFC, 0x8008);
}

#[test]
fn data_abort() {
    let mut h = Harness::new();
    h.bus.abort_from = 0x80000;
    h.cpu.r[1] = 0x90000;
    h.cpu.r[0] = 0x77;
    h.load(&[ldr(Sdt { rd: 0, rn: 1, ..Sdt::NEW })]);
    h.run(1);
    assert_eq!(h.cpu.pc, 0x10);
    assert_eq!(h.cpu.r[0], 0x77, "destination not written on abort");
    assert_eq!(h.cpu.r[14] & 0x03FF_FFFC, 0x8008);
}

#[test]
fn prefetch_abort() {
    let mut h = Harness::new();
    h.bus.abort_from = 0x80000;
    h.cpu.pc = 0x90000;
    h.run(1);
    assert_eq!(h.cpu.pc, 0x0C);
    assert_eq!(h.cpu.r[14] & 0x03FF_FFFC, 0x90004);
}

// MARK: Block transfers

#[test]
fn block_transfer_addressing_modes() {
    let mut h = Harness::new();
    for (pre, up, first) in
        [(false, true, (0x1000)), (true, true, 0x1004), (false, false, 0x0FF8), (true, false, 0x0FF4)]
    {
        h.bus.mem = vec![0; 1 << 20];
        h.cpu.r[0] = 0x1000;
        h.cpu.r[1] = 1;
        h.cpu.r[2] = 2;
        h.cpu.r[3] = 3;
        h.exec(&[stm(Bdt { rn: 0, regs: &[1, 2, 3], pre, up, wb: true, ..Bdt::NEW })]);
        assert_eq!(h.bus.word(first), 1);
        assert_eq!(h.bus.word(first + 4), 2);
        assert_eq!(h.bus.word(first + 8), 3);
        assert_eq!(h.cpu.r[0], if up { 0x100C } else { 0x0FF4 });
        // Reload with the matching LDM
        h.cpu.r[1] = 0;
        h.cpu.r[2] = 0;
        h.cpu.r[3] = 0;
        h.exec(&[ldm(Bdt { rn: 0, regs: &[1, 2, 3], pre: !pre, up: !up, wb: true, ..Bdt::NEW })]);
        assert_eq!([h.cpu.r[1], h.cpu.r[2], h.cpu.r[3]], [1, 2, 3]);
        assert_eq!(h.cpu.r[0], 0x1000);
    }
}

#[test]
fn stm_base_in_list_first_stores_original() {
    let mut h = Harness::new();
    h.cpu.r[1] = 0x1000;
    h.cpu.r[2] = 0x22;
    h.exec(&[stm(Bdt { rn: 1, regs: &[1, 2], wb: true, ..Bdt::NEW })]);
    assert_eq!(h.bus.word(0x1000), 0x1000, "base first in list: original value");
    h.cpu.r[2] = 0x2000;
    h.cpu.r[1] = 0x11;
    h.exec(&[stm(Bdt { rn: 2, regs: &[1, 2], wb: true, ..Bdt::NEW })]);
    assert_eq!(h.bus.word(0x2004), 0x2008, "base not first: written-back value");
}

#[test]
fn ldm_with_psr_restore() {
    let mut h = Harness::new();
    h.bus.put(0x1000, 0x55);
    h.bus.put(0x1004, 0x2000_0000 | 0xB000 | 0); // C set, USR mode
    h.cpu.r[0] = 0x1000;
    h.load(&[ldm(Bdt { rn: 0, regs: &[1, 15], s: true, ..Bdt::NEW })]);
    h.run(1);
    assert_eq!(h.cpu.pc, 0xB000);
    assert_eq!(h.cpu.mode(), Mode::User);
    assert!(h.c());
    assert_eq!(h.cpu.r[1], 0x55);

    // Without ^ only the PC is loaded.
    let mut h2 = Harness::new();
    h2.bus.put(0x1000, 0xF000_0000 | 0xB000 | 0);
    h2.cpu.r[0] = 0x1000;
    h2.load(&[ldm(Bdt { rn: 0, regs: &[15], ..Bdt::NEW })]);
    h2.run(1);
    assert_eq!(h2.cpu.pc, 0xB000);
    assert_eq!(h2.cpu.mode(), Mode::Supervisor);
    assert!(!h2.n());
}

#[test]
fn user_bank_transfers() {
    let mut h = Harness::new();
    h.enter(Mode::User);
    h.cpu.r[13] = 0xAAAA;
    h.cpu.r[14] = 0xBBBB;
    h.enter(Mode::Supervisor);
    h.cpu.r[13] = 0x1000;
    h.cpu.r[14] = 0xCCCC;
    h.exec(&[stm(Bdt { rn: 13, regs: &[13, 14], s: true, ..Bdt::NEW })]);
    assert_eq!(h.bus.word(0x1000), 0xAAAA);
    assert_eq!(h.bus.word(0x1004), 0xBBBB);
    h.bus.put(0x1000, 0x1111);
    h.bus.put(0x1004, 0x2222);
    h.exec(&[ldm(Bdt { rn: 13, regs: &[13, 14], s: true, ..Bdt::NEW })]);
    assert_eq!(h.cpu.r[13], 0x1000, "SVC R13 untouched");
    assert_eq!(h.cpu.r[14], 0xCCCC);
    assert_eq!(h.cpu.banked_registers(Mode::User)[5], 0x1111);
    assert_eq!(h.cpu.banked_registers(Mode::User)[6], 0x2222);
}

#[test]
fn stm_r15_stores_pc_plus12_and_psr() {
    let mut h = Harness::new();
    h.cpu.r[0] = 0x1000;
    h.exec(&[stm(Bdt { rn: 0, regs: &[15], ..Bdt::NEW })]);
    assert_eq!(h.bus.word(0x1000), 0x800C | 0x0C00_0003);
}

// MARK: Branches and exceptions

#[test]
fn branch_and_link() {
    let mut h = Harness::new();
    h.set_flags(false, true, false, false);
    h.load(&[b(Branch { from: 0x8000, to: 0x9000, link: true, ..Branch::NEW })]);
    h.run(1);
    assert_eq!(h.cpu.pc, 0x9000);
    assert_eq!(h.cpu.r[14], 0x8004 | 0x4000_0000 | 0x0C00_0003);
    h.load_at(&[b(Branch { from: 0x9000, to: 0x8000, ..Branch::NEW })], 0x9000);
    h.run(1);
    assert_eq!(h.cpu.pc, 0x8000);
}

#[test]
fn swi_entry() {
    let mut h = Harness::new();
    h.enter(Mode::User);
    h.cpu.psr &= !0x0C00_0000;
    h.set_flags(false, false, true, false);
    h.load(&[swi(0x10)]);
    h.run(1);
    assert_eq!(h.cpu.pc, 0x08);
    assert_eq!(h.cpu.mode(), Mode::Supervisor);
    assert_eq!(h.cpu.r[14], 0x8004 | 0x2000_0000, "next instruction + old PSR (USR, C)");
    assert_ne!(h.cpu.psr & 0x0800_0000, 0, "IRQs disabled");
    assert_eq!(h.cpu.psr & 0x0400_0000, 0, "FIQ unchanged");
}

#[test]
fn undefined_instructions_on_arm2() {
    for instr in [
        0xE100_0091, // SWP R0, R1, [R0] (ARM3+)
        0xEE00_0F10, // MCR p15
        0xEC90_0100, // LDC
        0xE1D0_00B0, // LDRH (ARMv4)
        0xE600_0010,
    ] {
        // undefined space
        let mut h = Harness::new();
        h.load(&[instr]);
        h.run(1);
        assert_eq!(h.cpu.pc, 0x04, "{instr:08X} should be undefined");
        assert_eq!(h.cpu.r[14] & 0x03FF_FFFC, 0x8004);
    }
}

#[test]
fn irq_entry_and_return_address() {
    let mut h = Harness::new();
    h.cpu.psr &= !0x0C00_0000;
    h.load(&[NOP, NOP]);
    h.run(1);
    h.bus.irq = true;
    h.run(1); // takes IRQ then executes the first handler instruction at 0x18
    assert_eq!(h.cpu.mode(), Mode::Irq);
    assert_eq!(h.cpu.r[14] & 0x03FF_FFFC, 0x8008, "SUBS PC, R14, #4 returns to 0x8004");
    assert_eq!(h.cpu.pc, 0x1C);
}

#[test]
fn fiq_priority_and_masking() {
    let mut h = Harness::new();
    h.cpu.psr &= !0x0C00_0000;
    h.load(&[NOP]);
    h.bus.irq = true;
    h.bus.fiq = true;
    h.run(1);
    assert_eq!(h.cpu.mode(), Mode::Fiq);
    assert_ne!(h.cpu.psr & 0x0C00_0000, 0x0000_0000);
    // Masked: nothing taken
    let mut h2 = Harness::new();
    h2.load(&[NOP]);
    h2.bus.irq = true;
    h2.run(1);
    assert_eq!(h2.cpu.pc, 0x8004);
}

// MARK: Multiply

#[test]
fn multiply() {
    let mut h = Harness::new();
    h.cpu.r[1] = 0xFFFF_FFFF;
    h.cpu.r[2] = 3;
    h.exec(&[mul(Mul { rd: 0, rm: 1, rs: 2, s: true, ..Mul::NEW })]);
    assert_eq!(h.cpu.r[0], 0xFFFF_FFFD);
    assert!(h.n());
    h.cpu.r[3] = 5;
    h.exec(&[mla(Mul { rd: 0, rm: 1, rs: 2, rn: 3, s: true, ..Mul::NEW })]);
    assert_eq!(h.cpu.r[0], 2);
    assert!(!h.n());
    assert!(!h.z());
    h.cpu.r[2] = 0;
    h.exec(&[mul(Mul { rd: 0, rm: 1, rs: 2, s: true, ..Mul::NEW })]);
    assert!(h.z());
}

#[test]
fn multiply_timing_early_termination() {
    let mut h = Harness::new();
    h.cpu.r[1] = 7;
    h.cpu.r[2] = 1;
    h.load(&[mul(Mul { rd: 0, rm: 1, rs: 2, ..Mul::NEW })]);
    let t0 = h.bus.ticks;
    h.run(1);
    let small = h.bus.ticks - t0;
    h.cpu.r[2] = 0x8000_0000;
    h.load(&[mul(Mul { rd: 0, rm: 1, rs: 2, ..Mul::NEW })]);
    let t1 = h.bus.ticks;
    h.run(1);
    let large = h.bus.ticks - t1;
    assert!(large > small);
}

// MARK: Pipeline

/// Regression (Elite loader): a store to the very next instruction is not
/// seen, because the ARM2 has already fetched it.
#[test]
fn store_to_next_instruction_does_not_take_effect() {
    let mut h = Harness::new();
    h.cpu.r[0] = 0;
    h.cpu.r[4] = dpi(Op::Mov, Dpi { rd: 0, imm: 2, ..Dpi::NEW });
    h.cpu.r[5] = 0x8004;
    h.load(&[
        str(Sdt { rd: 4, rn: 5, ..Sdt::NEW }),
        dpi(Op::Mov, Dpi { rd: 0, imm: 1, ..Dpi::NEW }),
        dpi(Op::Mov, Dpi { rd: 1, imm: 0, ..Dpi::NEW }),
    ]);
    h.run(2);
    assert_eq!(h.cpu.r[0], 1, "old (prefetched) instruction executed");
    assert_eq!(h.bus.word(0x8004), dpi(Op::Mov, Dpi { rd: 0, imm: 2, ..Dpi::NEW }), "memory was updated");
    // After a branch back the modified instruction is fetched afresh.
    h.load_at(&[b(Branch { from: 0x8008, to: 0x8004, ..Branch::NEW })], 0x8008);
    h.cpu.pc = 0x8008;
    h.run(2);
    assert_eq!(h.cpu.r[0], 2);
}

#[test]
fn store_two_instructions_ahead_also_not_seen() {
    let mut h = Harness::new();
    h.cpu.r[4] = dpi(Op::Mov, Dpi { rd: 0, imm: 2, ..Dpi::NEW });
    h.cpu.r[5] = 0x8008;
    h.load(&[
        str(Sdt { rd: 4, rn: 5, ..Sdt::NEW }),
        NOP,
        dpi(Op::Mov, Dpi { rd: 0, imm: 1, ..Dpi::NEW }),
        dpi(Op::Mov, Dpi { rd: 3, imm: 9, ..Dpi::NEW }),
    ]);
    h.run(3);
    assert_eq!(h.cpu.r[0], 1);
    h.run(1);
    assert_eq!(h.cpu.r[3], 9);
}
