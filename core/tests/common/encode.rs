//! A minimal ARM2 instruction encoder: a function for each kind of
//! instruction, with its fields in a struct (`..NEW` for the usual ones).

pub const AL: u32 = 14;
/// MOV R0, R0
pub const NOP: u32 = 0xE1A0_0000;

#[derive(Clone, Copy)]
#[rustfmt::skip]
pub enum Op { And, Eor, Sub, Rsb, Add, Adc, Sbc, Rsc, Tst, Teq, Cmp, Cmn, Orr, Mov, Bic, Mvn }

#[derive(Clone, Copy)]
pub enum Shift {
    Lsl,
    Lsr,
    Asr,
    Ror,
}

/// Data processing with an immediate operand.
pub struct Dpi {
    pub s: bool,
    pub rd: u32,
    pub rn: u32,
    pub imm: u32,
    pub cond: u32,
}

impl Dpi {
    pub const NEW: Dpi = Dpi { s: false, rd: 0, rn: 0, imm: 0, cond: AL };
}

pub fn dpi(op: Op, i: Dpi) -> u32 {
    let (mut value, mut rotation) = (i.imm, 0);
    while value > 0xFF && rotation < 16 {
        value = value.rotate_left(2);
        rotation += 1;
    }
    assert!(value <= 0xFF, "immediate not encodable");
    i.cond << 28 | 1 << 25 | (op as u32) << 21 | (i.s as u32) << 20 | i.rn << 16 | i.rd << 12 | rotation << 8 | value
}

/// Data processing with a register operand, shifted by an amount or by a
/// register (`rs`).
pub struct Dpr {
    pub s: bool,
    pub rd: u32,
    pub rn: u32,
    pub rm: u32,
    pub shift: Shift,
    pub amount: u32,
    pub rs: u32,
    pub cond: u32,
}

impl Dpr {
    pub const NEW: Dpr = Dpr { s: false, rd: 0, rn: 0, rm: 0, shift: Shift::Lsl, amount: 0, rs: 0, cond: AL };

    fn encode(&self, op: Op) -> u32 {
        let fields = (op as u32) << 21 | (self.s as u32) << 20 | self.rn << 16 | self.rd << 12;
        self.cond << 28 | fields | (self.shift as u32) << 5 | self.rm
    }
}

pub fn dpr(op: Op, i: Dpr) -> u32 {
    i.encode(op) | i.amount << 7
}

pub fn dprs(op: Op, i: Dpr) -> u32 {
    i.encode(op) | i.rs << 8 | 1 << 4
}

/// Single data transfer.
pub struct Sdt {
    pub rd: u32,
    pub rn: u32,
    pub offset: i32,
    pub pre: bool,
    pub wb: bool,
    pub byte: bool,
}

impl Sdt {
    pub const NEW: Sdt = Sdt { rd: 0, rn: 0, offset: 0, pre: true, wb: false, byte: false };

    fn encode(&self, load: bool) -> u32 {
        let up = self.offset >= 0;
        let bits = [(self.pre, 24), (up, 23), (self.byte, 22), (self.wb, 21), (load, 20)];
        AL << 28 | 1 << 26 | flags(&bits) | self.rn << 16 | self.rd << 12 | self.offset.unsigned_abs()
    }
}

fn flags(bits: &[(bool, u32)]) -> u32 {
    bits.iter().map(|(on, bit)| (*on as u32) << bit).sum()
}

pub fn ldr(i: Sdt) -> u32 {
    i.encode(true)
}

pub fn str(i: Sdt) -> u32 {
    i.encode(false)
}

/// Block data transfer.
pub struct Bdt<'a> {
    pub rn: u32,
    pub regs: &'a [u32],
    pub pre: bool,
    pub up: bool,
    pub wb: bool,
    pub s: bool,
}

impl Bdt<'_> {
    pub const NEW: Bdt<'static> = Bdt { rn: 0, regs: &[], pre: false, up: true, wb: false, s: false };

    fn encode(&self, load: bool) -> u32 {
        let list = self.regs.iter().fold(0, |list, r| list | 1 << r);
        let bits = [(self.pre, 24), (self.up, 23), (self.s, 22), (self.wb, 21), (load, 20)];
        AL << 28 | 4 << 25 | flags(&bits) | self.rn << 16 | list
    }
}

pub fn ldm(i: Bdt) -> u32 {
    i.encode(true)
}

pub fn stm(i: Bdt) -> u32 {
    i.encode(false)
}

pub struct Branch {
    pub from: u32,
    pub to: u32,
    pub link: bool,
}

impl Branch {
    pub const NEW: Branch = Branch { from: 0, to: 0, link: false };
}

pub fn b(i: Branch) -> u32 {
    let offset = (i.to.wrapping_sub(i.from).wrapping_sub(8) as i32) >> 2;
    AL << 28 | 5 << 25 | (i.link as u32) << 24 | offset as u32 & 0x00FF_FFFF
}

pub fn swi(number: u32) -> u32 {
    AL << 28 | 0xF << 24 | number & 0xFF_FFFF
}

/// Multiply, and (with `rn`) accumulate.
pub struct Mul {
    pub rd: u32,
    pub rm: u32,
    pub rs: u32,
    pub rn: u32,
    pub s: bool,
}

impl Mul {
    pub const NEW: Mul = Mul { rd: 0, rm: 0, rs: 0, rn: 0, s: false };
}

pub fn mul(i: Mul) -> u32 {
    AL << 28 | (i.s as u32) << 20 | i.rd << 16 | i.rs << 8 | 0x90 | i.rm
}

pub fn mla(i: Mul) -> u32 {
    mul(Mul { rn: 0, ..i }) | 1 << 21 | i.rn << 12
}
