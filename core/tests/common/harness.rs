//! The CPU by itself, on a flat 1 MB memory.

use arc_core::arm::{Arm2, ArmBus, Mode};
use arc_core::cache::Arm3Cache;

/// Addresses from `abort_from` abort; everything takes 3 ticks.
pub struct TestBus {
    pub ticks: u64,
    pub mem: Vec<u8>,
    pub abort_from: u32,
    pub irq: bool,
    pub fiq: bool,
    /// An ARM3's.
    pub cache: Option<Arm3Cache>,
    abort: bool,
}

impl TestBus {
    fn access(&mut self, address: u32) -> bool {
        self.ticks += 3;
        self.abort |= address >= self.abort_from;
        address < self.abort_from
    }

    pub fn word(&self, address: u32) -> u32 {
        let i = address as usize & !3;
        u32::from_le_bytes(self.mem[i..i + 4].try_into().unwrap())
    }

    pub fn put(&mut self, address: u32, value: u32) {
        let i = address as usize & !3;
        self.mem[i..i + 4].copy_from_slice(&value.to_le_bytes());
    }
}

impl ArmBus for TestBus {
    fn ticks(&self) -> u64 {
        self.ticks
    }
    fn stop_at(&self) -> u64 {
        u64::MAX
    }
    fn take_abort(&mut self) -> bool {
        std::mem::take(&mut self.abort)
    }
    fn set_privileged(&mut self, _on: bool) {}
    fn irq_line(&self) -> bool {
        self.irq
    }
    fn fiq_line(&self) -> bool {
        self.fiq
    }
    fn read_word(&mut self, address: u32, _sequential: bool) -> u32 {
        if self.access(address) { self.word(address) } else { 0 }
    }
    fn read_byte(&mut self, address: u32) -> u32 {
        if self.access(address) { self.mem[address as usize] as u32 } else { 0 }
    }
    fn write_word(&mut self, address: u32, value: u32, _sequential: bool) {
        if self.access(address) {
            self.put(address, value);
        }
    }
    fn write_byte(&mut self, address: u32, value: u8) {
        if self.access(address) {
            self.mem[address as usize] = value;
        }
    }
    fn internal_cycles(&mut self, n: u64) {
        self.ticks += n * 3;
    }
    fn cp15(&mut self) -> Option<&mut Arm3Cache> {
        self.cache.as_mut()
    }
}

pub struct Harness {
    pub bus: TestBus,
    pub cpu: Arm2,
}

impl Harness {
    /// Reset leaves SVC mode, IRQ and FIQ disabled, PC = 0.
    pub fn new() -> Harness {
        let bus = TestBus {
            ticks: 0,
            mem: vec![0; 1 << 20],
            abort_from: 1 << 20,
            irq: false,
            fiq: false,
            cache: None,
            abort: false,
        };
        Harness { bus, cpu: Arm2::new() }
    }

    pub fn arm3() -> Harness {
        let mut h = Harness::new();
        h.cpu.has_swp = true;
        h.bus.cache = Some(Arm3Cache::new());
        h
    }

    /// Places a program and points the PC at it.
    pub fn load_at(&mut self, program: &[u32], at: u32) {
        for (address, word) in (at..).step_by(4).zip(program) {
            self.bus.put(address, *word);
        }
        self.cpu.pc = at;
        self.cpu.flush_pipeline();
    }

    pub fn load(&mut self, program: &[u32]) {
        self.load_at(program, 0x8000);
    }

    pub fn run(&mut self, n: usize) {
        for _ in 0..n {
            self.cpu.step(&mut self.bus);
        }
    }

    /// Executes a straight-line program to its end.
    pub fn exec_at(&mut self, program: &[u32], at: u32) {
        self.load_at(program, at);
        self.run(program.len());
    }

    pub fn exec(&mut self, program: &[u32]) {
        self.exec_at(program, 0x8000);
    }

    pub fn n(&self) -> bool {
        self.cpu.psr & 0x8000_0000 != 0
    }
    pub fn z(&self) -> bool {
        self.cpu.psr & 0x4000_0000 != 0
    }
    pub fn c(&self) -> bool {
        self.cpu.psr & 0x2000_0000 != 0
    }
    pub fn v(&self) -> bool {
        self.cpu.psr & 0x1000_0000 != 0
    }

    pub fn set_flags(&mut self, n: bool, z: bool, c: bool, v: bool) {
        let flags = (n as u32) << 31 | (z as u32) << 30 | (c as u32) << 29 | (v as u32) << 28;
        self.cpu.psr = self.cpu.psr & 0x0FFF_FFFF | flags;
    }

    /// Switches mode as the debugger does (with its registers).
    pub fn enter(&mut self, mode: Mode) {
        let r15 = self.cpu.r15() & !3 | mode as u32;
        self.cpu.set_register(&mut self.bus, 15, r15);
    }
}
