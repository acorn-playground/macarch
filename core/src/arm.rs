//! ARM2 processor core: original 26-bit programmer's model.
//!
//! R15 holds the PC (bits 25-2) together with the PSR: N Z C V (31-28),
//! I F (27-26) and the mode (1-0). Here the PC and PSR parts are kept apart
//! (`pc`, `psr`) and recombined whenever software observes R15.
//!
//! Execution model: when an instruction at address A executes, `pc` already
//! holds A+4, so reading R15 normally yields `pc + 4` (= A+8, the pipelined
//! value), and A+12 for the cases where the ARM2 has advanced a further stage
//! (register-specified shifts, STR/STM of R15).
//!
//! Differences from later cores that are deliberately modelled:
//!  * no SWP/SWPB unless an ARM3 or ARM250 is modelled (`has_swp`); otherwise
//!    these encodings take the undefined-instruction trap;
//!  * no coprocessors except the ARM3's CP15 (cache control, privileged
//!    MCR/MRC only); every other CDP/LDC/STC/MCR/MRC is undefined;
//!  * no MRS/MSR/CPSR/SPSR (ARMv3) — TST/TEQ/CMP/CMN with S=0 are no-ops;
//!  * LDR into R15 writes only the PC field; LDM with ^ and R15 restores PSR;
//!  * data addresses with any of bits 26-31 set raise the address exception.

use crate::cache::Arm3Cache;
use crate::state::{Reader, StateResult, Writer};

/// The memory/timing interface the ARM2 core drives.
///
/// All addresses are the full 32-bit values placed on the address bus by the
/// CPU; address-exception checking (bits 26-31 set) is done by the CPU before
/// calling these. Implementations charge their own access time to their tick
/// counter and say so when an access is refused (MEMC page fault or privilege):
/// `take_abort` reports it once.
pub trait ArmBus {
    /// Master clock (24 MHz ticks). Advanced by every bus access and by the
    /// CPU for internal cycles.
    fn ticks(&self) -> u64;
    /// The CPU returns from `run` as soon as `ticks() >= stop_at()`.
    fn stop_at(&self) -> u64;
    /// Whether an access has aborted since last asked.
    fn take_abort(&mut self) -> bool;
    /// Mirrors the processor's privileged state (any mode other than USR),
    /// overridden for LDRT/STRT.
    fn set_privileged(&mut self, on: bool);
    /// Interrupt request lines driven by IOC (active high here).
    fn irq_line(&self) -> bool;
    fn fiq_line(&self) -> bool;

    fn read_word(&mut self, address: u32, sequential: bool) -> u32;
    fn read_byte(&mut self, address: u32) -> u32;
    fn write_word(&mut self, address: u32, value: u32, sequential: bool);
    fn write_byte(&mut self, address: u32, value: u8);

    /// Charges `n` internal (I) cycles.
    fn internal_cycles(&mut self, n: u64);
    /// The ARM3's cache controller (CP15), when an ARM3 is fitted.
    fn cp15(&mut self) -> Option<&mut Arm3Cache> {
        None
    }
    /// The ARM3 cache's enable bit (CP15 register 2) changed.
    fn cache_control_changed(&mut self) {}
    /// The instruction at this address is about to run.
    fn executing(&mut self, _address: u32) {}
    /// A SWI is about to be taken (diagnostics only; never alters behaviour).
    fn observe_swi(&mut self, _number: u32, _cpu: &Arm2) {}
}

/// 24 MHz master clock helpers. 8 MHz ARM S-cycle = 3 ticks.
pub mod clock {
    pub const TICKS_PER_SECOND: u64 = 24_000_000;
    pub const S_CYCLE: u64 = 3;
    pub const N_CYCLE: u64 = 6;
    pub const I_CYCLE: u64 = 3;
    pub const fn microseconds(us: u64) -> u64 {
        us * 24
    }
    pub const fn milliseconds(ms: u64) -> u64 {
        ms * 24_000
    }
}

/// What watches the CPU's data accesses: the debugger, or (the usual case,
/// compiled to nothing) nobody.
pub trait Watcher<B> {
    /// The instruction now executing is about to access `address`.
    fn data_access(&mut self, cpu: &Arm2, bus: &mut B, address: u32, write: bool);
}

pub struct NoWatcher;

impl<B> Watcher<B> for NoWatcher {
    #[inline(always)]
    fn data_access(&mut self, _: &Arm2, _: &mut B, _: u32, _: bool) {}
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum Mode {
    User = 0,
    Fiq = 1,
    Irq = 2,
    Supervisor = 3,
}

impl Mode {
    pub fn from_bits(psr: u32) -> Mode {
        match psr & 3 {
            0 => Mode::User,
            1 => Mode::Fiq,
            2 => Mode::Irq,
            _ => Mode::Supervisor,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Mode::User => "USR",
            Mode::Fiq => "FIQ",
            Mode::Irq => "IRQ",
            Mode::Supervisor => "SVC",
        }
    }
}

pub const PC_MASK: u32 = 0x03FF_FFFC;
pub const FLAG_N: u32 = 0x8000_0000;
pub const FLAG_Z: u32 = 0x4000_0000;
pub const FLAG_C: u32 = 0x2000_0000;
pub const FLAG_V: u32 = 0x1000_0000;
pub const FLAG_I: u32 = 0x0800_0000;
pub const FLAG_F: u32 = 0x0400_0000;
const PSR_MASK: u32 = 0xFC00_0003;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum Vector {
    Reset = 0x00,
    Undefined = 0x04,
    Swi = 0x08,
    PrefetchAbort = 0x0C,
    DataAbort = 0x10,
    AddressException = 0x14,
    Irq = 0x18,
    Fiq = 0x1C,
}

impl Vector {
    pub fn name(self) -> &'static str {
        match self {
            Vector::Reset => "reset",
            Vector::Undefined => "undefined",
            Vector::Swi => "swi",
            Vector::PrefetchAbort => "prefetchAbort",
            Vector::DataAbort => "dataAbort",
            Vector::AddressException => "addressException",
            Vector::Irq => "irq",
            Vector::Fiq => "fiq",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CpuStop {
    /// The clock reached the bus's `stop_at`.
    None,
    Budget,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ExceptionRecord {
    pub vector: Vector,
    pub address: u32,
    pub instruction_count: u64,
}

pub struct Arm2 {
    /// Currently visible R0-R14 (index 15 unused; use `r15`).
    pub r: [u32; 16],
    /// Address of the next instruction to fetch (while an instruction is
    /// executing: its address + 4).
    pub pc: u32,
    /// Flags/interrupt mask/mode; PC bits always zero.
    pub psr: u32,

    sequential_fetch: bool,
    // Three-stage pipeline: when the instruction at A executes, the words at
    // A+4 and A+8 have already been fetched, so stores to them are not seen
    // (software, e.g. Elite's loader, relies on this). `pipe_address` is the
    // address of `pipe0`; any PC change away from it refills the pipeline.
    pipe_address: u32,
    pipe0: u32,
    pipe1: u32,
    pipe_abort0: bool,
    pipe_abort1: bool,
    /// Address of the instruction currently/last executed.
    pub current_instruction_address: u32,
    pub last_instruction: u32,
    pub instruction_count: u64,
    /// SWP/SWPB (ARM3 and ARM250).
    pub has_swp: bool,

    /// User-mode R8-R14 (R8-R12 are only authoritative while in FIQ mode).
    user_bank: [u32; 7],
    fiq_bank: [u32; 7],
    irq_bank: [u32; 2],
    svc_bank: [u32; 2],

    // Diagnostics
    pub exception_counts: [u64; 8],
    pub last_exception: Option<ExceptionRecord>,
}

impl Default for Arm2 {
    fn default() -> Self {
        Self::new()
    }
}

impl Arm2 {
    /// A processor just after its first reset.
    pub fn new() -> Self {
        let psr = FLAG_I | FLAG_F | 3;
        let mut r = [0; 16];
        r[14] = psr;
        Arm2 {
            r,
            pc: 0,
            psr,
            sequential_fetch: false,
            pipe_address: 0xFFFF_FFFF,
            pipe0: 0,
            pipe1: 0,
            pipe_abort0: false,
            pipe_abort1: false,
            current_instruction_address: 0,
            last_instruction: 0,
            instruction_count: 0,
            has_swp: false,
            user_bank: [0; 7],
            fiq_bank: [0; 7],
            irq_bank: [0; 2],
            svc_bank: [0; 2],
            exception_counts: [1, 0, 0, 0, 0, 0, 0, 0],
            last_exception: None,
        }
    }

    // MARK: Architectural state access

    pub fn mode(&self) -> Mode {
        Mode::from_bits(self.psr)
    }

    /// R15 as the programmer sees it (PC of next instruction | PSR).
    #[inline(always)]
    pub fn r15(&self) -> u32 {
        (self.pc & PC_MASK) | self.psr
    }

    pub fn reset<B: ArmBus>(&mut self, bus: &mut B) {
        self.exception_counts[0] = self.exception_counts[0].wrapping_add(1);
        let old = self.r15();
        self.set_mode(bus, 3);
        self.r[14] = old;
        self.psr = FLAG_I | FLAG_F | 3;
        self.pc = 0;
        self.sequential_fetch = false;
        self.flush_pipeline();
        bus.set_privileged(true);
    }

    /// Debugger/test read of any register as visible in the current mode.
    pub fn register(&self, n: usize) -> u32 {
        if n == 15 { self.r15() } else { self.r[n] }
    }

    /// Debugger/test write of a register in the current mode.
    pub fn set_register<B: ArmBus>(&mut self, bus: &mut B, n: usize, value: u32) {
        if n == 15 {
            self.pc = value & PC_MASK;
            self.set_psr(bus, value & PSR_MASK);
            self.sequential_fetch = false;
            self.flush_pipeline();
        } else {
            self.r[n] = value;
        }
    }

    /// Registers of a specific bank (for diagnostics). Returns R8-R14 for the
    /// requested mode, regardless of the current mode.
    pub fn banked_registers(&self, m: Mode) -> [u32; 7] {
        let current = self.psr & 3;
        std::array::from_fn(|i| {
            let index = 8 + i;
            if m as u32 == current {
                return self.r[index];
            }
            let shared = index < 13 && m != Mode::Fiq;
            if shared {
                return if current == 1 { self.user_bank[i] } else { self.r[index] };
            }
            match m {
                Mode::Fiq => self.fiq_bank[i],
                Mode::User => self.user_bank[i],
                Mode::Irq => self.irq_bank[index - 13],
                Mode::Supervisor => self.svc_bank[index - 13],
            }
        })
    }

    #[inline(always)]
    fn set_mode<B: ArmBus>(&mut self, bus: &mut B, new_mode: u32) {
        let old_mode = self.psr & 3;
        if old_mode == new_mode {
            return;
        }
        // Save outgoing registers.
        if old_mode == 1 {
            self.fiq_bank.copy_from_slice(&self.r[8..15]);
        } else {
            self.user_bank[..5].copy_from_slice(&self.r[8..13]);
            let top = [self.r[13], self.r[14]];
            match old_mode {
                0 => self.user_bank[5..].copy_from_slice(&top),
                2 => self.irq_bank = top,
                _ => self.svc_bank = top,
            }
        }
        // Load incoming registers.
        if new_mode == 1 {
            self.r[8..15].copy_from_slice(&self.fiq_bank);
        } else {
            self.r[8..13].copy_from_slice(&self.user_bank[..5]);
            let top = match new_mode {
                0 => [self.user_bank[5], self.user_bank[6]],
                2 => self.irq_bank,
                _ => self.svc_bank,
            };
            self.r[13..15].copy_from_slice(&top);
        }
        self.psr = (self.psr & !3) | new_mode;
        bus.set_privileged(new_mode != 0);
    }

    /// Install a complete PSR value (flags, I, F, mode), swapping banks.
    #[inline(always)]
    fn set_psr<B: ArmBus>(&mut self, bus: &mut B, value: u32) {
        self.set_mode(bus, value & 3);
        self.psr = value & PSR_MASK;
    }

    /// Write the PSR portion of R15 obeying the 26-bit privilege rules: in
    /// user mode only N Z C V may change.
    #[inline(always)]
    fn write_psr_from_r15<B: ArmBus>(&mut self, bus: &mut B, value: u32) {
        if self.psr & 3 == 0 {
            self.psr = (self.psr & 0x0FFF_FFFF) | (value & 0xF000_0000);
        } else {
            self.set_psr(bus, value);
        }
    }

    #[inline(always)]
    fn read_user_register(&self, n: usize) -> u32 {
        let m = self.psr & 3;
        if n == 15 {
            return self.r15();
        }
        if n < 8 || m == 0 {
            return self.r[n & 15];
        }
        if m == 1 {
            return self.user_bank[n - 8];
        }
        if n < 13 { self.r[n] } else { self.user_bank[n - 8] }
    }

    #[inline(always)]
    fn write_user_register(&mut self, n: usize, v: u32) {
        let m = self.psr & 3;
        if n < 8 || m == 0 {
            self.r[n & 15] = v;
        } else if m == 1 {
            self.user_bank[n - 8] = v;
        } else if n < 13 {
            self.r[n] = v;
        } else {
            self.user_bank[n - 8] = v;
        }
    }

    // MARK: Exceptions

    fn exception<B: ArmBus>(&mut self, bus: &mut B, vector: Vector, return_address: u32) {
        let index = (vector as u32 >> 2) as usize & 7;
        self.exception_counts[index] = self.exception_counts[index].wrapping_add(1);
        self.last_exception = Some(ExceptionRecord {
            vector,
            address: self.current_instruction_address,
            instruction_count: self.instruction_count,
        });
        let saved = (return_address & PC_MASK) | self.psr;
        let new_mode = match vector {
            Vector::Irq => 2,
            Vector::Fiq => 1,
            _ => 3,
        };
        self.set_mode(bus, new_mode);
        self.r[14] = saved;
        self.psr |= FLAG_I;
        if vector == Vector::Fiq || vector == Vector::Reset {
            self.psr |= FLAG_F;
        }
        self.pc = vector as u32;
        self.sequential_fetch = false;
        bus.internal_cycles(2);
    }

    // MARK: Execution

    /// Execute until the bus's clock reaches its `stop_at` or the instruction
    /// budget is exhausted.
    pub fn run<B: ArmBus>(&mut self, bus: &mut B, max_instructions: u64) -> CpuStop {
        let mut remaining = max_instructions;
        while bus.ticks() < bus.stop_at() {
            if remaining == 0 {
                return CpuStop::Budget;
            }
            remaining -= 1;
            self.step(bus);
        }
        CpuStop::None
    }

    /// Discard prefetched instructions (after an external PC change).
    pub fn flush_pipeline(&mut self) {
        self.pipe_address = 0xFFFF_FFFF;
    }

    /// Execute exactly one instruction (or take one pending interrupt and
    /// execute the first handler instruction).
    #[inline(always)]
    pub fn step<B: ArmBus>(&mut self, bus: &mut B) {
        self.take_interrupt(bus);
        self.execute_one(bus, &mut NoWatcher);
    }

    /// Enters a pending FIQ or IRQ, if one is unmasked.
    #[inline(always)]
    pub fn take_interrupt<B: ArmBus>(&mut self, bus: &mut B) -> Option<Vector> {
        if bus.fiq_line() && self.psr & FLAG_F == 0 {
            self.exception(bus, Vector::Fiq, self.pc.wrapping_add(4));
            Some(Vector::Fiq)
        } else if bus.irq_line() && self.psr & FLAG_I == 0 {
            self.exception(bus, Vector::Irq, self.pc.wrapping_add(4));
            Some(Vector::Irq)
        } else {
            None
        }
    }

    /// Executes the instruction at the PC.
    #[inline(always)]
    pub fn execute_one<B: ArmBus, W: Watcher<B>>(&mut self, bus: &mut B, watcher: &mut W) {
        let address = self.pc;
        self.current_instruction_address = address;
        bus.executing(address);
        if address != self.pipe_address {
            self.pipe0 = bus.read_word(address, false);
            self.pipe_abort0 = bus.take_abort();
            self.pipe1 = bus.read_word(address.wrapping_add(4) & PC_MASK, true);
            self.pipe_abort1 = bus.take_abort();
            self.sequential_fetch = true;
        }
        let instruction = self.pipe0;
        let aborted = self.pipe_abort0;
        // Fetch A+8 before this instruction's own memory accesses.
        self.pipe0 = self.pipe1;
        self.pipe_abort0 = self.pipe_abort1;
        self.pipe1 = bus.read_word(address.wrapping_add(8) & PC_MASK, self.sequential_fetch);
        self.pipe_abort1 = bus.take_abort();
        self.pipe_address = address.wrapping_add(4) & PC_MASK;
        self.last_instruction = instruction;
        self.instruction_count = self.instruction_count.wrapping_add(1);
        if aborted {
            self.exception(bus, Vector::PrefetchAbort, address.wrapping_add(4));
            return;
        }
        self.sequential_fetch = true;
        self.pc = address.wrapping_add(4) & PC_MASK;
        let condition = instruction >> 28;
        if condition != 0xE && (CONDITIONS[condition as usize] >> (self.psr >> 28)) & 1 == 0 {
            return;
        }
        self.execute(bus, watcher, instruction);
    }

    #[inline(always)]
    fn execute<B: ArmBus, W: Watcher<B>>(&mut self, bus: &mut B, watcher: &mut W, i: u32) {
        match (i >> 25) & 7 {
            0 => {
                if i & 0x0FC0_00F0 == 0x0000_0090 {
                    self.multiply(bus, i);
                } else if i & 0x0FB0_0FF0 == 0x0100_0090 && self.has_swp {
                    self.swap(bus, watcher, i);
                } else if i & 0x0E00_0090 == 0x0000_0090 {
                    // SWP (ARM3 only) and ARMv4 halfword encodings.
                    self.undefined(bus);
                } else {
                    self.data_processing(bus, i);
                }
            }
            1 => self.data_processing(bus, i),
            2 => self.single_data_transfer(bus, watcher, i),
            3 => {
                if i & 0x10 != 0 {
                    self.undefined(bus);
                } else {
                    self.single_data_transfer(bus, watcher, i);
                }
            }
            4 => self.block_data_transfer(bus, watcher, i),
            5 => self.branch(i),
            6 => self.undefined(bus), // LDC/STC: no coprocessor fitted
            _ => {
                if i & 0x0100_0000 != 0 {
                    bus.observe_swi(i & 0x00FF_FFFF, self);
                    self.exception(bus, Vector::Swi, self.pc);
                } else if i & 0x10 != 0 && (i >> 8) & 0xF == 15 && self.psr & 3 != 0 && bus.cp15().is_some() {
                    self.coprocessor15(bus, i);
                } else {
                    self.undefined(bus); // CDP/MCR/MRC
                }
            }
        }
    }

    fn undefined<B: ArmBus>(&mut self, bus: &mut B) {
        self.exception(bus, Vector::Undefined, self.pc);
    }

    // MARK: Flags helpers

    #[inline(always)]
    fn set_nz(&mut self, v: u32) {
        self.psr = (self.psr & 0x3FFF_FFFF) | (v & FLAG_N) | ((v == 0) as u32) << 30;
    }

    #[inline(always)]
    fn set_nzc(&mut self, v: u32, c: u32) {
        self.psr = (self.psr & 0x1FFF_FFFF) | (v & FLAG_N) | ((v == 0) as u32) << 30 | c << 29;
    }

    #[inline(always)]
    fn set_nzcv(&mut self, v: u32, c: u32, overflow: u32) {
        self.psr = (self.psr & 0x0FFF_FFFF) | (v & FLAG_N) | ((v == 0) as u32) << 30 | c << 29 | overflow << 28;
    }

    #[inline(always)]
    fn carry(&self) -> u32 {
        (self.psr >> 29) & 1
    }

    // MARK: Shifter

    /// Immediate-amount shift. Returns (value, carry-out).
    #[inline(always)]
    fn shift_immediate(&self, v: u32, kind: u32, amount: u32) -> (u32, u32) {
        match kind {
            0 => {
                if amount == 0 {
                    (v, self.carry())
                } else {
                    (v << amount, (v >> (32 - amount)) & 1)
                }
            }
            1 => {
                // LSR (#0 encodes #32)
                if amount == 0 { (0, v >> 31) } else { (v >> amount, (v >> (amount - 1)) & 1) }
            }
            2 => {
                // ASR (#0 encodes #32)
                if amount == 0 {
                    ((v as i32 >> 31) as u32, v >> 31)
                } else {
                    ((v as i32 >> amount) as u32, (v >> (amount - 1)) & 1)
                }
            }
            _ => {
                // ROR (#0 encodes RRX)
                if amount == 0 {
                    ((self.carry() << 31) | (v >> 1), v & 1)
                } else {
                    (v.rotate_right(amount), (v >> (amount - 1)) & 1)
                }
            }
        }
    }

    /// Register-amount shift (bottom byte of Rs).
    #[inline(always)]
    fn shift_register(&self, v: u32, kind: u32, amount: u32) -> (u32, u32) {
        if amount == 0 {
            return (v, self.carry());
        }
        match kind {
            0 => match amount {
                1..32 => (v << amount, (v >> (32 - amount)) & 1),
                32 => (0, v & 1),
                _ => (0, 0),
            },
            1 => match amount {
                1..32 => (v >> amount, (v >> (amount - 1)) & 1),
                32 => (0, v >> 31),
                _ => (0, 0),
            },
            2 => {
                if amount < 32 {
                    ((v as i32 >> amount) as u32, (v >> (amount - 1)) & 1)
                } else {
                    ((v as i32 >> 31) as u32, v >> 31)
                }
            }
            _ => {
                let a = amount & 31;
                if a == 0 { (v, v >> 31) } else { (v.rotate_right(a), (v >> (a - 1)) & 1) }
            }
        }
    }

    // MARK: Data processing

    #[inline(always)]
    fn data_processing<B: ArmBus>(&mut self, bus: &mut B, i: u32) {
        let opcode = (i >> 21) & 0xF;
        let s = i & 0x0010_0000 != 0;
        let rn = ((i >> 16) & 0xF) as usize;
        let rd = ((i >> 12) & 0xF) as usize;

        let (op2, shifter_carry, a);
        if i & 0x0200_0000 != 0 {
            let rot = (i >> 7) & 0x1E;
            let imm = i & 0xFF;
            if rot == 0 {
                op2 = imm;
                shifter_carry = self.carry();
            } else {
                op2 = imm.rotate_right(rot);
                shifter_carry = op2 >> 31;
            }
            a = if rn == 15 { self.pc.wrapping_add(4) & PC_MASK } else { self.r[rn] };
        } else {
            let rm = (i & 0xF) as usize;
            let kind = (i >> 5) & 3;
            if i & 0x10 == 0 {
                let v = if rm == 15 { (self.pc.wrapping_add(4) & PC_MASK) | self.psr } else { self.r[rm] };
                (op2, shifter_carry) = self.shift_immediate(v, kind, (i >> 7) & 0x1F);
                a = if rn == 15 { self.pc.wrapping_add(4) & PC_MASK } else { self.r[rn] };
            } else {
                bus.internal_cycles(1);
                let rs = ((i >> 8) & 0xF) as usize;
                let amount = (if rs == 15 { self.pc.wrapping_add(8) } else { self.r[rs] }) & 0xFF;
                let v = if rm == 15 { (self.pc.wrapping_add(8) & PC_MASK) | self.psr } else { self.r[rm] };
                (op2, shifter_carry) = self.shift_register(v, kind, amount);
                a = if rn == 15 { self.pc.wrapping_add(8) & PC_MASK } else { self.r[rn] };
            }
        }

        let flags = s && rd != 15;
        let result;
        match opcode {
            0x0 => {
                result = a & op2;
                if flags {
                    self.set_nzc(result, shifter_carry);
                }
            }
            0x1 => {
                result = a ^ op2;
                if flags {
                    self.set_nzc(result, shifter_carry);
                }
            }
            0x2 => {
                result = a.wrapping_sub(op2);
                if flags {
                    self.set_nzcv(result, (a >= op2) as u32, ((a ^ op2) & (a ^ result)) >> 31);
                }
            }
            0x3 => {
                result = op2.wrapping_sub(a);
                if flags {
                    self.set_nzcv(result, (op2 >= a) as u32, ((op2 ^ a) & (op2 ^ result)) >> 31);
                }
            }
            0x4 => {
                result = a.wrapping_add(op2);
                if flags {
                    self.set_nzcv(result, (result < a) as u32, ((a ^ result) & (op2 ^ result)) >> 31);
                }
            }
            0x5 => {
                let sum = a as u64 + op2 as u64 + self.carry() as u64;
                result = sum as u32;
                if flags {
                    self.set_nzcv(result, (sum >> 32) as u32, ((a ^ result) & (op2 ^ result)) >> 31);
                }
            }
            0x6 => {
                let borrow = 1 - self.carry();
                result = a.wrapping_sub(op2).wrapping_sub(borrow);
                if flags {
                    self.set_nzcv(
                        result,
                        (a as u64 >= op2 as u64 + borrow as u64) as u32,
                        ((a ^ op2) & (a ^ result)) >> 31,
                    );
                }
            }
            0x7 => {
                let borrow = 1 - self.carry();
                result = op2.wrapping_sub(a).wrapping_sub(borrow);
                if flags {
                    self.set_nzcv(
                        result,
                        (op2 as u64 >= a as u64 + borrow as u64) as u32,
                        ((op2 ^ a) & (op2 ^ result)) >> 31,
                    );
                }
            }
            0x8..=0xB => {
                // TST TEQ CMP CMN
                if !s {
                    return; // ARM2: no MRS/MSR; behaves as a no-op
                }
                let result = match opcode {
                    0x8 => a & op2,
                    0x9 => a ^ op2,
                    0xA => a.wrapping_sub(op2),
                    _ => a.wrapping_add(op2),
                };
                // TSTP/TEQP/CMPP/CMNP: the result is written to the PSR only.
                if rd == 15 {
                    self.write_psr_from_r15(bus, result);
                    return;
                }
                match opcode {
                    0x8 | 0x9 => self.set_nzc(result, shifter_carry),
                    0xA => self.set_nzcv(result, (a >= op2) as u32, ((a ^ op2) & (a ^ result)) >> 31),
                    _ => self.set_nzcv(result, (result < a) as u32, ((a ^ result) & (op2 ^ result)) >> 31),
                }
                return;
            }
            0xC => {
                result = a | op2;
                if flags {
                    self.set_nzc(result, shifter_carry);
                }
            }
            0xD => {
                result = op2;
                if flags {
                    self.set_nzc(result, shifter_carry);
                }
            }
            0xE => {
                result = a & !op2;
                if flags {
                    self.set_nzc(result, shifter_carry);
                }
            }
            _ => {
                result = !op2;
                if flags {
                    self.set_nzc(result, shifter_carry);
                }
            }
        }

        if rd == 15 {
            if s {
                self.write_psr_from_r15(bus, result);
            }
            self.pc = result & PC_MASK;
            self.sequential_fetch = false;
        } else {
            self.r[rd] = result;
        }
    }

    // MARK: Multiply

    #[inline(always)]
    fn multiply<B: ArmBus>(&mut self, bus: &mut B, i: u32) {
        let rd = ((i >> 16) & 0xF) as usize;
        let rn = ((i >> 12) & 0xF) as usize;
        let rs = ((i >> 8) & 0xF) as usize;
        let rm = (i & 0xF) as usize;
        let value = |n: usize| if n == 15 { self.r15().wrapping_add(4) } else { self.r[n] };
        let s_value = value(rs);
        let mut result = value(rm).wrapping_mul(s_value);
        if i & 0x0020_0000 != 0 {
            result = result.wrapping_add(value(rn));
        }
        // Booth's algorithm, 2 bits per internal cycle with early termination.
        let mut cycles = 1;
        let mut t = s_value >> 2;
        while t != 0 && cycles < 16 {
            cycles += 1;
            t >>= 2;
        }
        bus.internal_cycles(cycles);
        if rd != 15 {
            self.r[rd] = result;
        }
        if i & 0x0010_0000 != 0 {
            self.set_nz(result); // C becomes meaningless on ARM2; left unchanged.
        }
    }

    // MARK: Single data transfer

    #[inline(always)]
    fn single_data_transfer<B: ArmBus, W: Watcher<B>>(&mut self, bus: &mut B, watcher: &mut W, i: u32) {
        let load = i & 0x0010_0000 != 0;
        let write_back_bit = i & 0x0020_0000 != 0;
        let byte = i & 0x0040_0000 != 0;
        let up = i & 0x0080_0000 != 0;
        let pre = i & 0x0100_0000 != 0;
        let rn = ((i >> 16) & 0xF) as usize;
        let rd = ((i >> 12) & 0xF) as usize;

        let offset = if i & 0x0200_0000 == 0 {
            i & 0xFFF
        } else {
            let rm = (i & 0xF) as usize;
            let v = if rm == 15 { (self.pc.wrapping_add(4) & PC_MASK) | self.psr } else { self.r[rm] };
            self.shift_immediate(v, (i >> 5) & 3, (i >> 7) & 0x1F).0
        };
        let base = if rn == 15 { self.pc.wrapping_add(4) & PC_MASK } else { self.r[rn] };
        let offset_address = if up { base.wrapping_add(offset) } else { base.wrapping_sub(offset) };
        let address = if pre { offset_address } else { base };
        let write_back = !pre || write_back_bit;
        let force_user = !pre && write_back_bit && self.psr & 3 != 0;

        self.sequential_fetch = false;
        if address & 0xFC00_0000 != 0 {
            self.exception(bus, Vector::AddressException, self.pc.wrapping_add(4));
            return;
        }
        watcher.data_access(self, bus, address, !load);
        if force_user {
            bus.set_privileged(false);
        }

        if load {
            let value = if byte {
                bus.read_byte(address)
            } else {
                bus.read_word(address, false).rotate_right((address & 3) << 3)
            };
            if force_user {
                bus.set_privileged(true);
            }
            bus.internal_cycles(1);
            if bus.take_abort() {
                self.exception(bus, Vector::DataAbort, self.pc.wrapping_add(4));
                return;
            }
            if write_back {
                self.write_base(rn, offset_address);
            }
            if rd == 15 {
                self.pc = value & PC_MASK;
            } else {
                self.r[rd] = value;
            }
        } else {
            let value = if rd == 15 { (self.pc.wrapping_add(8) & PC_MASK) | self.psr } else { self.r[rd] };
            if byte {
                bus.write_byte(address, value as u8);
            } else {
                bus.write_word(address, value, false);
            }
            if force_user {
                bus.set_privileged(true);
            }
            if bus.take_abort() {
                self.exception(bus, Vector::DataAbort, self.pc.wrapping_add(4));
                return;
            }
            if write_back {
                self.write_base(rn, offset_address);
            }
        }
    }

    #[inline(always)]
    fn write_base(&mut self, rn: usize, value: u32) {
        if rn == 15 {
            self.pc = value & PC_MASK;
            self.sequential_fetch = false;
        } else {
            self.r[rn & 15] = value;
        }
    }

    // MARK: ARM3 extensions

    /// SWP/SWPB: load from [Rn] and store Rm there in one locked transfer.
    fn swap<B: ArmBus, W: Watcher<B>>(&mut self, bus: &mut B, watcher: &mut W, i: u32) {
        let byte = i & 0x0040_0000 != 0;
        let (rn, rd, rm) = (((i >> 16) & 0xF) as usize, ((i >> 12) & 0xF) as usize, (i & 0xF) as usize);
        let address = self.r[rn];
        self.sequential_fetch = false;
        if address & 0xFC00_0000 != 0 {
            self.exception(bus, Vector::AddressException, self.pc.wrapping_add(4));
            return;
        }
        watcher.data_access(self, bus, address, false);
        watcher.data_access(self, bus, address, true);
        let value =
            if byte { bus.read_byte(address) } else { bus.read_word(address, false).rotate_right((address & 3) << 3) };
        if bus.take_abort() {
            self.exception(bus, Vector::DataAbort, self.pc.wrapping_add(4));
            return;
        }
        let source = self.r[rm];
        if byte {
            bus.write_byte(address, source as u8);
        } else {
            bus.write_word(address, source, false);
        }
        if bus.take_abort() {
            self.exception(bus, Vector::DataAbort, self.pc.wrapping_add(4));
            return;
        }
        bus.internal_cycles(1);
        if rd != 15 {
            self.r[rd] = value;
        }
    }

    /// MCR/MRC to CP15: the ARM3 cache controller's registers.
    fn coprocessor15<B: ArmBus>(&mut self, bus: &mut B, i: u32) {
        let n = (i >> 16) & 0xF;
        let rd = ((i >> 12) & 0xF) as usize;
        let source = if rd == 15 { self.r15().wrapping_add(4) } else { self.r[rd] };
        let Some(c) = bus.cp15() else { return };
        if i & 0x0010_0000 != 0 {
            let v = c.read(n);
            if rd == 15 {
                self.psr = (self.psr & 0x0FFF_FFFF) | (v & 0xF000_0000);
            } else {
                self.r[rd] = v;
            }
        } else {
            c.write(n, source);
            if n == 2 {
                bus.cache_control_changed();
            }
        }
        bus.internal_cycles(1);
    }

    // MARK: Block data transfer

    #[inline(always)]
    fn block_data_transfer<B: ArmBus, W: Watcher<B>>(&mut self, bus: &mut B, watcher: &mut W, i: u32) {
        let load = i & 0x0010_0000 != 0;
        let rn = ((i >> 16) & 0xF) as usize;
        let write_back = i & 0x0020_0000 != 0 && rn != 15;
        let s_bit = i & 0x0040_0000 != 0;
        let up = i & 0x0080_0000 != 0;
        let pre = i & 0x0100_0000 != 0;
        let list = i & 0xFFFF;
        let count = list.count_ones();

        let base = if rn == 15 { (self.pc.wrapping_add(4) & PC_MASK) | self.psr } else { self.r[rn] };
        let (start, new_base);
        if up {
            start = if pre { base.wrapping_add(4) } else { base };
            new_base = base.wrapping_add(4 * count);
        } else {
            new_base = base.wrapping_sub(4 * count);
            start = if pre { new_base } else { new_base.wrapping_add(4) };
        }
        self.sequential_fetch = false;

        if start & 0xFC00_0000 != 0 {
            self.exception(bus, Vector::AddressException, self.pc.wrapping_add(4));
            return;
        }
        if count == 0 {
            return;
        }
        for k in 0..count {
            watcher.data_access(self, bus, start.wrapping_add(4 * k), !load);
        }

        let mut aborted = false;
        let mut address = start;
        let mut regs = list;
        let mut first = true;
        if load {
            let restore_psr = s_bit && list & 0x8000 != 0;
            let user_bank_transfer = s_bit && list & 0x8000 == 0;
            if write_back {
                self.r[rn] = new_base;
            }
            while regs != 0 {
                let n = regs.trailing_zeros() as usize;
                regs &= regs - 1;
                let v = bus.read_word(address, !first);
                first = false;
                if bus.take_abort() {
                    aborted = true;
                }
                if !aborted {
                    if n == 15 {
                        if restore_psr {
                            self.write_psr_from_r15(bus, v);
                        }
                        self.pc = v & PC_MASK;
                    } else if user_bank_transfer {
                        self.write_user_register(n, v);
                    } else {
                        self.r[n & 15] = v;
                    }
                }
                address = address.wrapping_add(4);
            }
            bus.internal_cycles(1);
            if aborted {
                // Base is restored to its written-back value after an abort.
                self.r[rn] = if write_back { new_base } else { base };
                self.exception(bus, Vector::DataAbort, self.pc.wrapping_add(4));
            }
        } else {
            let user_bank_transfer = s_bit && self.psr & 3 != 0;
            while regs != 0 {
                let n = regs.trailing_zeros() as usize;
                regs &= regs - 1;
                let v = if n == 15 {
                    (self.pc.wrapping_add(8) & PC_MASK) | self.psr
                } else if user_bank_transfer {
                    self.read_user_register(n)
                } else {
                    self.r[n & 15]
                };
                bus.write_word(address, v, !first);
                if bus.take_abort() {
                    aborted = true;
                }
                if first && write_back {
                    if user_bank_transfer {
                        self.write_user_register(rn, new_base);
                    } else {
                        self.r[rn] = new_base;
                    }
                }
                first = false;
                address = address.wrapping_add(4);
            }
            if aborted {
                self.exception(bus, Vector::DataAbort, self.pc.wrapping_add(4));
            }
        }
    }

    // MARK: Branch

    #[inline(always)]
    fn branch(&mut self, i: u32) {
        let offset = ((i << 8) as i32 >> 6) as u32;
        if i & 0x0100_0000 != 0 {
            self.r[14] = (self.pc & PC_MASK) | self.psr;
        }
        self.pc = self.pc.wrapping_add(4).wrapping_add(offset) & PC_MASK;
        self.sequential_fetch = false;
    }

    // MARK: Snapshot state

    /// (The interrupt lines are IOC's here, but saved with the processor.)
    pub fn save(&self, w: &mut Writer, irq_line: bool, fiq_line: bool) {
        for v in self.r.iter().chain(&self.user_bank).chain(&self.fiq_bank).chain(&self.irq_bank).chain(&self.svc_bank)
        {
            w.u32(*v);
        }
        w.u32(self.pc);
        w.u32(self.psr);
        w.bool(irq_line);
        w.bool(fiq_line);
        w.bool(self.sequential_fetch);
        w.u64(self.instruction_count);
        w.u64s(&self.exception_counts);
        w.u32(self.current_instruction_address);
        w.u32(self.last_instruction);
        w.u32(self.pipe_address);
        w.u32(self.pipe0);
        w.u32(self.pipe1);
        w.bool(self.pipe_abort0);
        w.bool(self.pipe_abort1);
    }

    /// Returns the IRQ and FIQ lines.
    pub fn load(&mut self, r: &mut Reader) -> StateResult<(bool, bool)> {
        for v in self
            .r
            .iter_mut()
            .chain(&mut self.user_bank)
            .chain(&mut self.fiq_bank)
            .chain(&mut self.irq_bank)
            .chain(&mut self.svc_bank)
        {
            *v = r.u32()?;
        }
        self.pc = r.u32()?;
        self.psr = r.u32()?;
        let lines = (r.bool()?, r.bool()?);
        self.sequential_fetch = r.bool()?;
        self.instruction_count = r.u64()?;
        self.exception_counts.copy_from_slice(&r.u64s(Some(8))?);
        self.current_instruction_address = r.u32()?;
        self.last_instruction = r.u32()?;
        self.pipe_address = r.u32()?;
        self.pipe0 = r.u32()?;
        self.pipe1 = r.u32()?;
        self.pipe_abort0 = r.bool()?;
        self.pipe_abort1 = r.bool()?;
        Ok(lines)
    }
}

/// `CONDITIONS[cond]` bit f is set when the condition passes for NZCV = f.
static CONDITIONS: [u16; 16] = conditions();

const fn conditions() -> [u16; 16] {
    let mut table = [0; 16];
    let mut condition = 0;
    while condition < 16 {
        let mut f = 0;
        while f < 16 {
            let (n, z, c, v) = (f & 8 != 0, f & 4 != 0, f & 2 != 0, f & 1 != 0);
            let pass = match condition {
                0 => z,
                1 => !z,
                2 => c,
                3 => !c,
                4 => n,
                5 => !n,
                6 => v,
                7 => !v,
                8 => c && !z,
                9 => !c || z,
                10 => n == v,
                11 => n != v,
                12 => !z && n == v,
                13 => z || n != v,
                14 => true,
                _ => false, // NV: never
            };
            if pass {
                table[condition] |= 1 << f;
            }
            f += 1;
        }
        condition += 1;
    }
    table
}
