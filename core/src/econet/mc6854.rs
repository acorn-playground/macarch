//! The Motorola MC6854 (MC68B54) ADLC, as Acorn's Econet module uses it:
//! the registers, three-byte FIFOs and status as the CPU sees them, with the
//! transmitter and receiver working a byte at a time against the line.
//!
//! From MacBeeb (GPLv3, the same author), where it was checked against what
//! Acorn's DNFS and ANFS do with it. MacBeeb's sources: the datasheet's
//! register model, MAME's mc6854 (BSD-3-Clause, Antoine Mine) for the FIFOs
//! and fields, and BeebEm's Econet.cpp (GPLv2+, Rob O'Donnell and Mike Wyatt)
//! for prioritised status and which changes interrupt. The Archimedes takes
//! the same module as the BBC Master (A3000 TRM p.21), so the wiring of /CTS
//! and /DCD is the same. The line carries whole bytes and flags, not bits:
//! zero insertion, NRZI and the CRC's value aren't modelled, but a frame's
//! check bytes take their time, so timing is a byte's.

use super::Symbol;
use std::collections::VecDeque;

mod cr1 {
    pub const ADDRESS_CONTROL: u8 = 0x01;
    pub const RIE: u8 = 0x02;
    pub const TIE: u8 = 0x04;
    pub const RDSR: u8 = 0x08;
    pub const TDSR: u8 = 0x10;
    pub const DISCONTINUE: u8 = 0x20;
    pub const RX_RESET: u8 = 0x40;
    pub const TX_RESET: u8 = 0x80;
}

mod cr2 {
    pub const PSE: u8 = 0x01;
    pub const TWO_BYTE: u8 = 0x02;
    pub const FLAG_IDLE: u8 = 0x04;
    pub const FRAME_COMPLETE: u8 = 0x08;
    pub const TX_LAST: u8 = 0x10;
    pub const CLEAR_RX: u8 = 0x20;
    pub const CLEAR_TX: u8 = 0x40;
    pub const RTS: u8 = 0x80;
}

pub mod sr1 {
    pub const RDA: u8 = 0x01;
    pub const S2RQ: u8 = 0x02;
    pub const LOOP: u8 = 0x04;
    pub const FD: u8 = 0x08;
    pub const CTS: u8 = 0x10;
    pub const TU: u8 = 0x20;
    pub const TDRA: u8 = 0x40;
    pub const IRQ: u8 = 0x80;
}

pub mod sr2 {
    pub const AP: u8 = 0x01;
    pub const FV: u8 = 0x02;
    pub const IDLE: u8 = 0x04;
    pub const ABORT: u8 = 0x08;
    pub const ERROR: u8 = 0x10;
    pub const DCD: u8 = 0x20;
    pub const OVERRUN: u8 = 0x40;
    pub const RDA: u8 = 0x80;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TxEntry {
    pub byte: u8,
    pub last: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TxState {
    /// No frame: flags or nothing.
    Idle,
    /// In a frame: the next FIFO byte goes out.
    Data,
    /// The check bytes to send, then the closing flag.
    Check(u8),
    ClosingFlag,
    /// The closing flag's out: the frame's complete.
    Complete,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RxEntry {
    pub byte: u8,
    pub address: bool,
    /// The frame's last byte, and whether the frame was good.
    pub end: Option<FrameEnd>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FrameEnd {
    Valid,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RxState {
    /// Out of step: waiting for a flag.
    Hunting,
    /// After a flag: the next byte is a frame's address.
    Synchronised,
    /// In a frame.
    Frame,
    /// Discarding the rest of a frame (CR1's discontinue).
    Discarding,
}

/// The ADLC. Times are network ticks (24 MHz, the Archimedes' clock).
pub struct Mc6854 {
    // Registers
    pub cr1: u8,
    pub cr2: u8,
    pub cr3: u8,
    pub cr4: u8,
    /// The status registers as the CPU reads them now.
    pub sr1: u8,
    pub sr2: u8,

    // Inputs and outputs
    /// /DCD: high when there's no clock on the network.
    pub no_clock: bool,
    /// /CTS: high when it mustn't transmit (no clock, a collision, or RTS
    /// off, as the module wires it).
    pub not_clear_to_send: bool,
    /// Bit-time in ticks, from the network's clock (120 at 200 kbit/s).
    pub bit_time: u64,
    /// Ticks the line takes to bring a symbol in (the network's delay; a
    /// real line's is a few microseconds). What arrives is that late, so the
    /// receiver counts idle from when it was enabled plus this: otherwise a
    /// reply that's prompt on the line looks late.
    pub line_delay: u64,
    /// The IRQ output, and how many times it's gone on.
    pub irq: bool,
    pub irq_count: u64,
    /// What the transmitter has put on the line, when RTS let it out.
    pub transmitted: Vec<(u64, Symbol)>,

    // Transmitter
    pub tx_fifo: VecDeque<TxEntry>,
    pub tx_state: TxState,
    /// When the transmitter next puts a byte-time on the line.
    next_tx_time: Option<u64>,
    underrun: bool,
    frame_complete: bool,

    // Receiver
    pub rx_fifo: VecDeque<RxEntry>,
    pub rx_state: RxState,
    /// The last three byte-times of a frame, held back from the FIFO (`None`
    /// for a check byte).
    pipeline: VecDeque<Option<u8>>,
    /// The oldest in the pipeline is the frame's address.
    pipeline_starts_frame: bool,
    /// A frame ended with the FIFO already empty.
    pending_end: Option<FrameEnd>,
    frame_valid: bool,
    frame_error: bool,
    abort_received: bool,
    overrun: bool,
    dcd_latched: bool,
    flag_detected: bool,
    /// When the line last carried anything (end of the last symbol).
    line_quiet_since: u64,
    /// When the receiver came out of reset.
    receiver_enabled_at: u64,
    idle_known: bool,

    /// A collision raised /CTS: it shows until the CPU clears it.
    cts_latched: bool,
    collision: bool,

    // Interrupts
    /// The status bits (SR1, SR2) that went up since the CPU last dealt
    /// with them, and which keep IRQ asserted while they stay up.
    causes: (u8, u8),
    shown: (u8, u8),
}

impl Default for Mc6854 {
    fn default() -> Self {
        Self::new()
    }
}

impl Mc6854 {
    pub fn new() -> Self {
        let mut chip = Mc6854 {
            cr1: 0xC0,
            cr2: 0,
            cr3: 0,
            cr4: 0,
            sr1: 0,
            sr2: 0,
            no_clock: true,
            not_clear_to_send: true,
            bit_time: 120,
            line_delay: 0,
            irq: false,
            irq_count: 0,
            transmitted: Vec::new(),
            tx_fifo: VecDeque::new(),
            tx_state: TxState::Idle,
            next_tx_time: None,
            underrun: false,
            frame_complete: false,
            rx_fifo: VecDeque::new(),
            rx_state: RxState::Hunting,
            pipeline: VecDeque::new(),
            pipeline_starts_frame: false,
            pending_end: None,
            frame_valid: false,
            frame_error: false,
            abort_received: false,
            overrun: false,
            dcd_latched: false,
            flag_detected: false,
            line_quiet_since: 0,
            receiver_enabled_at: 0,
            idle_known: false,
            cts_latched: false,
            collision: false,
            causes: (0, 0),
            shown: (0, 0),
        };
        chip.reset(0);
        chip
    }

    fn byte_time(&self) -> u64 {
        self.bit_time * 8
    }

    /// The line quiet for this long is idle: 15 bits.
    fn idle_time(&self) -> u64 {
        self.bit_time * 15
    }

    /// RTS as it reaches the line: it stays on until a frame in progress
    /// has its closing flag, as the datasheet says.
    pub fn rts_out(&self) -> bool {
        self.cr2 & cr2::RTS != 0 || self.tx_state != TxState::Idle || !self.tx_fifo.is_empty()
    }

    /// Power on or reset: both sections reset, everything clear.
    pub fn reset(&mut self, now: u64) {
        self.cr1 = cr1::RX_RESET | cr1::TX_RESET;
        self.cr2 = 0;
        self.cr3 = 0;
        self.cr4 = 0;
        self.reset_transmitter();
        self.reset_receiver();
        self.dcd_latched = self.no_clock;
        self.causes = (0, 0);
        self.shown = (0, 0);
        self.update(now);
    }

    fn reset_transmitter(&mut self) {
        self.tx_fifo.clear();
        self.tx_state = TxState::Idle;
        self.next_tx_time = None;
        self.underrun = false;
        self.frame_complete = false;
    }

    fn reset_receiver(&mut self) {
        self.pipeline.clear();
        self.rx_fifo.clear();
        self.rx_state = RxState::Hunting;
        self.pending_end = None;
        self.clear_receiver_status();
    }

    fn clear_receiver_status(&mut self) {
        self.frame_valid = false;
        self.frame_error = false;
        self.abort_received = false;
        self.overrun = false;
        self.flag_detected = false;
    }

    // MARK: The line's state

    /// The clock's there or not, and its rate; whether a collision is on
    /// the line.
    pub fn set_line(&mut self, clock: bool, bit_time: u64, collision: bool, now: u64) {
        self.bit_time = bit_time.max(1);
        if clock == self.no_clock {
            self.no_clock = !clock;
            if self.no_clock {
                self.dcd_latched = true;
                // No clock, no frame.
                if self.rx_state == RxState::Frame {
                    self.abort_received = true;
                }
                self.rx_state = RxState::Hunting;
            }
        }
        self.collision = collision;
        self.cts_latched |= collision;
        self.update_cts();
        if clock {
            self.schedule_transmitter(now);
        }
        self.update(now);
    }

    /// /CTS, as the module's collision detection makes it: high without a
    /// clock, in a collision, or while /RTS is off (it stays on to the end
    /// of a frame).
    fn update_cts(&mut self) {
        self.not_clear_to_send = self.no_clock || self.collision || !self.rts_out();
    }

    // MARK: CPU interface

    pub fn read(&mut self, register: u32, now: u64) -> u8 {
        match register & 3 {
            0 => self.sr1,
            1 => self.sr2,
            _ => {
                if self.cr1 & cr1::RX_RESET != 0 {
                    return 0;
                }
                let Some(entry) = self.rx_fifo.pop_front() else { return 0 };
                if let Some(end) = entry.end {
                    self.finish_frame(end);
                }
                self.update(now);
                entry.byte
            }
        }
    }

    /// What reading `register` would give, without reading it.
    pub fn peek(&self, register: u32) -> u8 {
        match register & 3 {
            0 => self.sr1,
            1 => self.sr2,
            _ => self.rx_fifo.front().map_or(0, |e| e.byte),
        }
    }

    pub fn write(&mut self, register: u32, value: u8, now: u64) {
        match register & 3 {
            0 => {
                let was_rx_reset = self.cr1 & cr1::RX_RESET != 0;
                self.cr1 = value;
                if value & cr1::DISCONTINUE != 0 {
                    self.rx_fifo.clear();
                    self.pending_end = None;
                    if self.rx_state == RxState::Frame {
                        self.rx_state = RxState::Discarding;
                    }
                }
                if value & cr1::RX_RESET != 0 {
                    self.reset_receiver();
                    self.clear_causes(sr1::RDA | sr1::S2RQ | sr1::FD, 0xFF);
                } else if was_rx_reset {
                    self.receiver_enabled_at = now;
                    self.rx_state = RxState::Hunting;
                }
                if value & cr1::TX_RESET != 0 {
                    self.reset_transmitter();
                    self.clear_causes(sr1::TU | sr1::TDRA | sr1::CTS, 0);
                } else {
                    self.schedule_transmitter(now);
                }
            }
            1 if self.cr1 & cr1::ADDRESS_CONTROL != 0 => self.cr3 = value,
            1 => {
                self.cr2 = value & !(cr2::TX_LAST | cr2::CLEAR_RX | cr2::CLEAR_TX);
                if value & cr2::TX_LAST != 0
                    && let Some(entry) = self.tx_fifo.back_mut()
                {
                    entry.last = true;
                }
                if value & cr2::CLEAR_RX != 0 {
                    self.clear_receiver_status();
                    self.dcd_latched = self.no_clock;
                    self.clear_causes(sr1::S2RQ | sr1::FD, 0x7F);
                }
                if value & cr2::CLEAR_TX != 0 {
                    self.underrun = false;
                    self.frame_complete = false;
                    self.cts_latched = false;
                    self.clear_causes(sr1::TU | sr1::TDRA | sr1::CTS, 0);
                }
                self.update_cts();
                self.schedule_transmitter(now);
            }
            3 if self.cr1 & cr1::ADDRESS_CONTROL != 0 => {
                self.cr4 = value;
                if value & 0x20 != 0 {
                    self.abort_transmission(now);
                }
            }
            r => self.push(value, r == 3, now),
        }
        self.update(now);
    }

    // MARK: Transmitter

    fn push(&mut self, byte: u8, last: bool, now: u64) {
        // A full FIFO loses the byte (the CPU should have waited for TDRA).
        if self.cr1 & cr1::TX_RESET == 0 && self.tx_fifo.len() < 3 {
            self.tx_fifo.push_back(TxEntry { byte, last });
            self.schedule_transmitter(now);
        }
    }

    fn abort_transmission(&mut self, now: u64) {
        if self.tx_state != TxState::Idle {
            self.emit(Symbol::Abort, self.next_tx_time.unwrap_or(now));
        }
        self.tx_state = TxState::Idle;
        self.tx_fifo.clear();
    }

    /// Starts the transmitter's byte clock if it has anything to do.
    fn schedule_transmitter(&mut self, now: u64) {
        if self.next_tx_time.is_none() && self.transmitter_busy() {
            // It starts on the next bit.
            self.next_tx_time = Some(now + self.bit_time);
        }
    }

    fn filling_with_flags(&self) -> bool {
        self.cr2 & cr2::RTS != 0 && self.cr2 & cr2::FLAG_IDLE != 0
    }

    fn transmitter_busy(&self) -> bool {
        self.cr1 & cr1::TX_RESET == 0
            && !self.no_clock
            && (self.tx_state != TxState::Idle || !self.tx_fifo.is_empty() || self.filling_with_flags())
    }

    /// One byte-time of transmission.
    fn transmit(&mut self, time: u64) {
        if self.tx_state == TxState::Complete {
            self.frame_complete = true;
            self.tx_state = TxState::Idle;
        }
        match self.tx_state {
            TxState::Idle => {
                if !self.tx_fifo.is_empty() {
                    // The opening flag.
                    self.emit(Symbol::Flag, time);
                    self.tx_state = TxState::Data;
                } else if self.filling_with_flags() {
                    self.emit(Symbol::Flag, time);
                }
            }
            TxState::Data => match self.tx_fifo.pop_front() {
                None => {
                    self.underrun = true;
                    self.emit(Symbol::Abort, time);
                    self.tx_state = TxState::Idle;
                }
                Some(entry) => {
                    self.emit(Symbol::Byte(entry.byte), time);
                    if entry.last {
                        self.tx_state = TxState::Check(2);
                    }
                }
            },
            TxState::Check(left) => {
                self.emit(Symbol::Check, time);
                self.tx_state = if left > 1 { TxState::Check(left - 1) } else { TxState::ClosingFlag };
            }
            TxState::ClosingFlag => {
                self.emit(Symbol::Flag, time);
                // Another frame waiting starts straight away (its opening flag
                // is this closing one).
                if self.tx_fifo.is_empty() {
                    self.tx_state = TxState::Complete;
                } else {
                    self.frame_complete = true;
                    self.tx_state = TxState::Data;
                }
            }
            TxState::Complete => {}
        }
        self.next_tx_time = self.transmitter_busy().then(|| time + self.byte_time());
    }

    fn emit(&mut self, symbol: Symbol, time: u64) {
        if self.rts_out() {
            self.transmitted.push((time, symbol));
            // The receiver hears the line it's driving: it isn't idle until
            // 15 bits after the station's own closing flag. RISC OS leaves
            // its receiver running while it sends a scout, then takes idle
            // as "not listening".
            self.line_quiet_since = self.line_quiet_since.max(time + self.byte_time());
        }
    }

    // MARK: Receiver

    /// A symbol's first bit is on the line: it's not idle.
    pub fn line_busy(&mut self, time: u64) {
        self.line_quiet_since = self.line_quiet_since.max(time + self.byte_time());
        self.update(time);
    }

    /// A symbol from the line, at `time` (when its last bit's in).
    pub fn receive(&mut self, symbol: Symbol, time: u64) {
        self.line_quiet_since = time;
        if self.cr1 & cr1::RX_RESET == 0 && !self.no_clock {
            self.take_in(symbol);
        }
        self.update(time);
    }

    fn take_in(&mut self, symbol: Symbol) {
        let byte = match symbol {
            Symbol::Flag => {
                self.flag_detected |= self.cr3 & 0x10 != 0;
                if self.rx_state == RxState::Frame {
                    // What's still in the shift register: the last byte, if the
                    // last two were the check bytes.
                    match self.pipeline.make_contiguous() {
                        &mut [Some(byte), None, None] => self.store(RxEntry {
                            byte,
                            address: self.pipeline_starts_frame,
                            end: Some(FrameEnd::Valid),
                        }),
                        _ => self.end_frame(FrameEnd::Error),
                    }
                }
                self.pipeline.clear();
                self.rx_state = RxState::Synchronised;
                return;
            }
            Symbol::Abort | Symbol::Garbage => {
                if self.rx_state == RxState::Frame {
                    if symbol == Symbol::Abort {
                        self.abort_received = true;
                    } else {
                        self.end_frame(FrameEnd::Error);
                    }
                }
                self.pipeline.clear();
                self.rx_state = RxState::Hunting;
                return;
            }
            Symbol::Byte(b) => Some(b),
            Symbol::Check => None,
        };
        match self.rx_state {
            RxState::Synchronised => {
                self.pipeline.clear();
                self.pipeline.push_back(byte);
                self.pipeline_starts_frame = true;
                self.rx_state = RxState::Frame;
            }
            RxState::Frame => {
                self.pipeline.push_back(byte);
                // A byte reaches the FIFO three byte-times after it arrives
                // (two check bytes and the closing flag could follow it).
                if self.pipeline.len() > 3 {
                    match self.pipeline.pop_front().flatten() {
                        Some(byte) => self.store(RxEntry { byte, address: self.pipeline_starts_frame, end: None }),
                        None => {
                            // A check byte with data after it: not a frame.
                            self.end_frame(FrameEnd::Error);
                            self.rx_state = RxState::Hunting;
                        }
                    }
                    self.pipeline_starts_frame = false;
                }
            }
            RxState::Hunting | RxState::Discarding => {}
        }
    }

    fn store(&mut self, entry: RxEntry) {
        // Nothing more until the last frame's status has been seen.
        if self.frame_valid || self.pending_end.is_some() || self.rx_fifo.iter().any(|e| e.end.is_some()) {
            return;
        }
        if self.rx_fifo.len() < 3 {
            self.rx_fifo.push_back(entry);
        } else {
            self.overrun = true;
        }
    }

    fn end_frame(&mut self, end: FrameEnd) {
        match self.rx_fifo.back_mut().filter(|e| e.end.is_none()) {
            Some(entry) => entry.end = Some(end),
            None => self.pending_end = Some(end),
        }
    }

    fn finish_frame(&mut self, end: FrameEnd) {
        match end {
            FrameEnd::Valid => self.frame_valid = true,
            FrameEnd::Error => self.frame_error = true,
        }
    }

    // MARK: Time

    /// When something next happens without the CPU (`u64::MAX`: nothing
    /// will): a byte-time of transmission, or the line going idle.
    pub fn next_event_time(&self) -> u64 {
        self.next_tx_time.unwrap_or(u64::MAX).min(self.idle_deadline())
    }

    /// When the line will have been quiet for 15 bits (the receiver's idle).
    fn idle_deadline(&self) -> u64 {
        if self.receiving() && !self.idle_known { self.idle_from() + self.idle_time() } else { u64::MAX }
    }

    fn receiving(&self) -> bool {
        self.cr1 & cr1::RX_RESET == 0 && !self.no_clock
    }

    /// When the line went quiet, as the receiver can tell.
    fn idle_from(&self) -> u64 {
        self.line_quiet_since.max(self.receiver_enabled_at + self.line_delay)
    }

    /// Runs whatever's due by `now`.
    pub fn advance(&mut self, now: u64) {
        while let Some(time) = self.next_tx_time.filter(|t| *t <= now) {
            self.transmit(time);
        }
        self.update(now);
    }

    // MARK: Status

    fn update(&mut self, now: u64) {
        let idle = self.receiving() && now >= self.idle_from() + self.idle_time();
        if idle && !self.idle_known && self.rx_state == RxState::Frame {
            // Idle in a frame is an abort.
            self.abort_received = true;
        }
        if idle {
            self.rx_state = RxState::Hunting;
        }
        self.idle_known = idle;

        self.update_cts();
        if self.rx_fifo.is_empty()
            && let Some(end) = self.pending_end.take()
        {
            self.finish_frame(end);
        }

        let flag = |on: bool, bit: u8| if on { bit } else { 0 };
        let head = self.rx_fifo.front().copied();
        let last_at_head = head.and_then(|h| h.end);
        let two_byte = self.cr2 & cr2::TWO_BYTE != 0;
        let mut s2 = flag(head.is_some_and(|h| h.address), sr2::AP)
            | flag(self.frame_valid || last_at_head == Some(FrameEnd::Valid), sr2::FV)
            | flag(self.frame_error || last_at_head == Some(FrameEnd::Error), sr2::ERROR)
            | flag(idle, sr2::IDLE)
            | flag(self.abort_received, sr2::ABORT)
            | flag(self.dcd_latched || self.no_clock, sr2::DCD)
            | flag(self.overrun, sr2::OVERRUN)
            | flag(head.is_some_and(|h| !two_byte || self.rx_fifo.len() >= 2 || h.end.is_some()), sr2::RDA);
        if self.cr2 & cr2::PSE != 0 {
            if s2 & (sr2::FV | sr2::ABORT | sr2::ERROR | sr2::DCD | sr2::OVERRUN) != 0 {
                s2 &= !(sr2::AP | sr2::IDLE | sr2::RDA);
            } else if s2 & sr2::IDLE != 0 {
                s2 &= !(sr2::AP | sr2::RDA);
            } else if s2 & sr2::AP != 0 {
                s2 &= !sr2::RDA;
            }
        }

        let mut s1 = flag(s2 & sr2::RDA != 0, sr1::RDA)
            | flag(s2 & 0x7F != 0, sr1::S2RQ)
            | flag(self.flag_detected, sr1::FD)
            | flag(self.not_clear_to_send || self.cts_latched, sr1::CTS)
            | flag(self.underrun, sr1::TU);
        let tdra = if self.cr2 & cr2::FRAME_COMPLETE != 0 {
            self.frame_complete
        } else {
            self.cr1 & cr1::TX_RESET == 0 && s1 & sr1::CTS == 0 && self.tx_fifo.len() <= if two_byte { 1 } else { 2 }
        };
        s1 |= flag(tdra, sr1::TDRA);

        // Interrupts: a status bit going up, with its section's interrupts
        // enabled, asserts IRQ until the bit goes down or the CPU clears it.
        self.causes.0 = (self.causes.0 | s1 & !self.shown.0) & s1;
        self.causes.1 = (self.causes.1 | s2 & !self.shown.1) & s2;
        self.shown = (s1, s2);
        let receiver_dma = self.cr1 & cr1::RDSR != 0;
        let transmitter_dma = self.cr1 & cr1::TDSR != 0;
        let (mut mask1, mut mask2) = (0, 0);
        // TDRA and RDA are levels, as the datasheet has them: IRQ stays on
        // while the FIFO wants serving, whatever's been cleared. RISC OS
        // clears TX status as it raises RTS to turn the line round, then
        // enables TIE and waits for TDRA, which is already up.
        let mut level = false;
        if self.cr1 & cr1::RIE != 0 {
            mask1 |= sr1::FD | flag(!receiver_dma, sr1::RDA);
            mask2 = 0x7F;
            level |= !receiver_dma && s1 & sr1::RDA != 0;
        }
        if self.cr1 & cr1::TIE != 0 {
            mask1 |= sr1::CTS | sr1::TU | flag(!transmitter_dma, sr1::TDRA);
            level |= !transmitter_dma && self.cr2 & cr2::FRAME_COMPLETE == 0 && s1 & sr1::TDRA != 0;
        }
        let asserted = level || self.causes.0 & mask1 != 0 || self.causes.1 & mask2 != 0;
        self.sr1 = s1 | flag(asserted, sr1::IRQ);
        self.sr2 = s2;
        if asserted && !self.irq {
            self.irq_count += 1;
        }
        self.irq = asserted;
    }

    /// The CPU's cleared these: they no longer cause interrupts, even if
    /// they stay up (a level like DCD or idle doesn't interrupt again).
    fn clear_causes(&mut self, bits1: u8, bits2: u8) {
        self.causes.0 &= !bits1;
        self.causes.1 &= !bits2;
    }
}
