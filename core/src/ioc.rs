//! Acorn IOC (VL86C410): interrupt controller, four 16-bit 2 MHz timers,
//! keyboard serial link (KART) and control port (I2C, flyback). The I/O
//! bank decoding, which reaches the other devices, is the bus's.

use crate::arm::clock;
use crate::board::Board;
use crate::keyboard::Keyboard;
use crate::rtc::Pcf8583;
use crate::scheduler::Slot;
use crate::state::{Reader, StateResult, Writer};

pub mod irq_a {
    pub const PRINTER_BUSY: u8 = 0x01;
    pub const SERIAL_RING: u8 = 0x02;
    pub const PRINTER_ACK: u8 = 0x04;
    pub const VSYNC: u8 = 0x08;
    pub const POWER_ON: u8 = 0x10;
    pub const TIMER0: u8 = 0x20;
    pub const TIMER1: u8 = 0x40;
    pub const FORCE: u8 = 0x80;
}

pub mod irq_b {
    pub const PODULE_FIQ: u8 = 0x01;
    pub const SOUND: u8 = 0x02;
    pub const SERIAL: u8 = 0x04;
    pub const HARD_DISC: u8 = 0x08;
    pub const DISC_CHANGED: u8 = 0x10;
    pub const PODULE: u8 = 0x20;
    pub const KEYBOARD_TX: u8 = 0x40;
    pub const KEYBOARD_RX: u8 = 0x80;
}

pub mod fiq {
    pub const FLOPPY_DATA: u8 = 0x01;
    pub const FLOPPY_IRQ: u8 = 0x02;
    pub const ECONET: u8 = 0x04;
    pub const FORCE: u8 = 0x80;
}

#[derive(Clone, Copy, Debug)]
pub struct Timer {
    pub latch: u16,
    pub period_latch: u16,
    pub output: u16,
    pub load_tick: u64,
}

impl Default for Timer {
    fn default() -> Self {
        Timer { latch: 0xFFFF, period_latch: 0xFFFF, output: 0, load_tick: 0 }
    }
}

/// 2 MHz.
const TICKS_PER_TIMER_COUNT: u64 = 12;

impl Timer {
    fn period(&self) -> u64 {
        (self.period_latch as u64 + 1) * TICKS_PER_TIMER_COUNT
    }

    pub fn count(&self, now: u64) -> u16 {
        let elapsed = now.wrapping_sub(self.load_tick) / TICKS_PER_TIMER_COUNT;
        (self.period_latch as u64 - elapsed % (self.period_latch as u64 + 1)) as u16
    }
}

pub struct Ioc {
    pub irq_a_status: u8,
    pub irq_a_mask: u8,
    pub irq_b_status: u8,
    pub irq_b_mask: u8,
    pub fiq_status: u8,
    pub fiq_mask: u8,
    pub control: u8,
    pub timers: [Timer; 4],
    tx_byte: u8,
    rx_byte: u8,
    rx_pending: u8,
    pub latch_a: u8,
    pub latch_b: u8,
    /// The interrupt lines to the CPU.
    pub irq_line: bool,
    pub fiq_line: bool,
    /// Times each interrupt has been raised (IRQ A, IRQ B, FIQ).
    pub counts: [u64; 24],
}

impl Default for Ioc {
    fn default() -> Self {
        Self::new()
    }
}

impl Ioc {
    pub fn new() -> Self {
        Ioc {
            irq_a_status: irq_a::FORCE | irq_a::POWER_ON,
            irq_a_mask: 0,
            irq_b_status: irq_b::KEYBOARD_TX,
            irq_b_mask: 0,
            fiq_status: fiq::FORCE,
            fiq_mask: 0,
            control: 0xFF,
            timers: [Timer::default(); 4],
            tx_byte: 0,
            rx_byte: 0,
            rx_pending: 0,
            latch_a: 0xFF,
            latch_b: 0xFF,
            irq_line: false,
            fiq_line: false,
            counts: [0; 24],
        }
    }

    /// IOC is not reset by the reset button on the A3000 beyond its masks.
    pub fn reset(&mut self) {
        self.irq_a_mask = 0;
        self.irq_b_mask = 0;
        self.fiq_mask = 0;
        self.irq_a_status &= !irq_a::POWER_ON;
        self.update_interrupts();
    }

    // MARK: Interrupt lines

    #[inline(always)]
    pub fn update_interrupts(&mut self) {
        self.irq_line = (self.irq_a_status & self.irq_a_mask) | (self.irq_b_status & self.irq_b_mask) != 0;
        self.fiq_line = self.fiq_status & self.fiq_mask != 0;
    }

    fn set_irq_a(&mut self, bits: u8) {
        self.irq_a_status |= bits;
        self.count(0, bits);
        self.update_interrupts();
    }

    fn count(&mut self, group: usize, bits: u8) {
        let n = &mut self.counts[group + bits.trailing_zeros() as usize];
        *n = n.wrapping_add(1);
    }

    pub fn set_irq_b(&mut self, bits: u8, on: bool) {
        if on {
            if self.irq_b_status & bits == 0 {
                self.count(8, bits);
            }
            self.irq_b_status |= bits;
        } else {
            self.irq_b_status &= !bits;
        }
        self.update_interrupts();
    }

    pub fn set_fiq(&mut self, bits: u8, on: bool) {
        if on {
            if self.fiq_status & bits == 0 {
                self.count(16, bits);
            }
            self.fiq_status |= bits;
        } else {
            self.fiq_status &= !bits;
        }
        self.update_interrupts();
    }

    pub fn set_sound_interrupt(&mut self, on: bool) {
        self.set_irq_b(irq_b::SOUND, on);
    }

    /// Byte time: timer 3 sets the KART bit rate at (latch+1)*16 µs per bit; 11 bits per byte.
    fn keyboard_byte_ticks(&self) -> u64 {
        let us = self.timers[3].latch.wrapping_add(1) as u64 * 16 * 11;
        clock::microseconds(us.max(100))
    }

    // MARK: Snapshot state

    pub fn save(&self, w: &mut Writer) {
        for v in [
            self.irq_a_status,
            self.irq_a_mask,
            self.irq_b_status,
            self.irq_b_mask,
            self.fiq_status,
            self.fiq_mask,
            self.control,
            self.tx_byte,
            self.rx_byte,
            self.rx_pending,
            self.latch_a,
            self.latch_b,
        ] {
            w.u8(v);
        }
        for t in &self.timers {
            w.u16(t.latch);
            w.u16(t.period_latch);
            w.u16(t.output);
            w.u64(t.load_tick);
        }
    }

    pub fn load(&mut self, r: &mut Reader) -> StateResult<()> {
        for v in [
            &mut self.irq_a_status,
            &mut self.irq_a_mask,
            &mut self.irq_b_status,
            &mut self.irq_b_mask,
            &mut self.fiq_status,
            &mut self.fiq_mask,
            &mut self.control,
            &mut self.tx_byte,
            &mut self.rx_byte,
            &mut self.rx_pending,
            &mut self.latch_a,
            &mut self.latch_b,
        ] {
            *v = r.u8()?;
        }
        for t in &mut self.timers {
            *t = Timer { latch: r.u16()?, period_latch: r.u16()?, output: r.u16()?, load_tick: r.u64()? };
        }
        Ok(())
    }
}

/// What needs the clock as well.
impl Board {
    pub fn power_on_ioc(&mut self) {
        let now = self.now();
        let ioc = &mut self.ioc;
        ioc.irq_a_status = irq_a::FORCE | irq_a::POWER_ON;
        ioc.irq_b_status = irq_b::KEYBOARD_TX;
        ioc.fiq_status = fiq::FORCE;
        ioc.irq_a_mask = 0;
        ioc.irq_b_mask = 0;
        ioc.fiq_mask = 0;
        ioc.control = 0xFF;
        ioc.timers = [Timer { load_tick: now, ..Timer::default() }; 4];
        self.schedule_timer(0);
        self.schedule_timer(1);
        self.sched.cancel(Slot::KeyboardRx);
        self.sched.cancel(Slot::KeyboardTx);
        self.ioc.rx_pending = 0;
        self.ioc.update_interrupts();
    }

    pub fn set_irq_a(&mut self, bits: u8) {
        if let Some(t) = &mut self.ioc_trace {
            t.push(format!("IRQA set {bits:02X}"));
        }
        self.ioc.set_irq_a(bits);
    }

    pub fn set_flyback(&mut self, on: bool) {
        if on {
            self.ioc.control |= 0x80;
            self.set_irq_a(irq_a::VSYNC);
        } else {
            self.ioc.control &= !0x80;
        }
    }

    pub fn read_ioc(&mut self, reg: u32, keyboard: &mut Keyboard, rtc: &Pcf8583) -> u8 {
        let ioc = &mut self.ioc;
        let timer = ((reg >> 4) & 3) as usize;
        match reg {
            0x00 => {
                let mut v = ioc.control & 0xFC;
                if rtc.sda() && ioc.control & 1 != 0 {
                    v |= 1;
                }
                v | (ioc.control & 2)
            }
            0x04 => {
                ioc.irq_b_status &= !irq_b::KEYBOARD_RX;
                ioc.update_interrupts();
                let b = ioc.rx_byte;
                self.pump_keyboard(keyboard);
                b
            }
            0x10 => ioc.irq_a_status,
            0x14 => ioc.irq_a_status & ioc.irq_a_mask,
            0x18 => ioc.irq_a_mask,
            0x20 => ioc.irq_b_status,
            0x24 => ioc.irq_b_status & ioc.irq_b_mask,
            0x28 => ioc.irq_b_mask,
            0x30 => ioc.fiq_status,
            0x34 => ioc.fiq_status & ioc.fiq_mask,
            0x38 => ioc.fiq_mask,
            0x40 | 0x50 | 0x60 | 0x70 => ioc.timers[timer].output as u8,
            0x44 | 0x54 | 0x64 | 0x74 => (ioc.timers[timer].output >> 8) as u8,
            _ => {
                self.log.append(format!("IOC read internal reg {reg:02X}"));
                0xFF
            }
        }
    }

    pub fn write_ioc(&mut self, reg: u32, v: u8, rtc: &mut Pcf8583) {
        let now = self.now();
        let ioc = &mut self.ioc;
        let timer = ((reg >> 4) & 3) as usize;
        match reg {
            0x00 => {
                ioc.control = (ioc.control & 0xC0) | (v & 0x3F);
                // C3-C5 appear inverted in the FIQ status register.
                ioc.fiq_status = (ioc.fiq_status & !0x38) | (!v & 0x38);
                rtc.write(v & 1 != 0, v & 2 != 0, now);
                ioc.update_interrupts();
            }
            0x04 => {
                ioc.tx_byte = v;
                ioc.irq_b_status &= !irq_b::KEYBOARD_TX;
                ioc.update_interrupts();
                let delay = ioc.keyboard_byte_ticks();
                self.after(Slot::KeyboardTx, delay);
            }
            0x14 => {
                ioc.irq_a_status &= !(v & 0x7C);
                ioc.update_interrupts();
            }
            0x18 => {
                ioc.irq_a_mask = v;
                ioc.update_interrupts();
            }
            0x28 => {
                ioc.irq_b_mask = v;
                ioc.update_interrupts();
            }
            0x38 => {
                ioc.fiq_mask = v;
                ioc.update_interrupts();
            }
            0x40 | 0x50 | 0x60 | 0x70 => {
                let t = &mut ioc.timers[timer];
                t.latch = (t.latch & 0xFF00) | v as u16;
            }
            0x44 | 0x54 | 0x64 | 0x74 => {
                let t = &mut ioc.timers[timer];
                t.latch = (t.latch & 0x00FF) | (v as u16) << 8;
            }
            0x48 | 0x58 | 0x68 | 0x78 => {
                let t = &mut ioc.timers[timer];
                t.period_latch = t.latch;
                t.load_tick = now;
                if let Some(trace) = &mut self.ioc_trace {
                    trace.push(format!("timer {timer} GO latch={}", t.latch));
                }
                if timer < 2 {
                    self.schedule_timer(timer);
                }
            }
            0x4C | 0x5C | 0x6C | 0x7C => {
                let t = &mut ioc.timers[timer];
                t.output = t.count(now);
            }
            _ => self.log.append(format!("IOC write internal reg {reg:02X} = {v:02X}")),
        }
    }

    // MARK: Timers

    fn schedule_timer(&mut self, t: usize) {
        let slot = if t == 0 { Slot::Timer0 } else { Slot::Timer1 };
        let timer = &self.ioc.timers[t];
        if timer.period_latch == 0 {
            self.sched.cancel(slot);
        } else {
            self.sched.schedule_at(slot, timer.load_tick.wrapping_add(timer.period()));
        }
    }

    pub fn timer_expired(&mut self, t: usize) {
        let timer = &mut self.ioc.timers[t];
        timer.load_tick = timer.load_tick.wrapping_add(timer.period());
        timer.period_latch = timer.latch;
        self.set_irq_a(if t == 0 { irq_a::TIMER0 } else { irq_a::TIMER1 });
        self.schedule_timer(t);
    }

    // MARK: Keyboard serial link

    pub fn keyboard_tx_done(&mut self, keyboard: &mut Keyboard) {
        self.ioc.irq_b_status |= irq_b::KEYBOARD_TX;
        self.ioc.update_interrupts();
        if let Some(problem) = keyboard.receive(self.ioc.tx_byte) {
            self.log.append(problem);
        }
        self.pump_keyboard(keyboard);
    }

    pub fn keyboard_rx_done(&mut self) {
        let ioc = &mut self.ioc;
        ioc.rx_byte = ioc.rx_pending;
        ioc.irq_b_status |= irq_b::KEYBOARD_RX;
        ioc.count(8, irq_b::KEYBOARD_RX);
        ioc.update_interrupts();
    }

    /// Start transmitting the keyboard's next byte if the link is free.
    pub fn pump_keyboard(&mut self, keyboard: &mut Keyboard) {
        if self.sched.is_scheduled(Slot::KeyboardRx) || self.ioc.irq_b_status & irq_b::KEYBOARD_RX != 0 {
            return;
        }
        let Some(b) = keyboard.next_byte_to_send() else { return };
        keyboard.byte_sent();
        self.ioc.rx_pending = b;
        let delay = self.ioc.keyboard_byte_ticks();
        self.after(Slot::KeyboardRx, delay);
    }
}
