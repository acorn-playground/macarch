//! Everything the CPU can reach: MEMC's address decoding and access times,
//! the I/O space behind it, and what the machine notices as SWIs go past.
//! These are the emulator's hottest paths, so the RAM, ROM and cache cases
//! are inlined into the CPU's loop and the rest kept out of line.

use crate::arm::{Arm2, ArmBus, Mode, clock};
use crate::board::Board;
use crate::cache::Arm3Cache;
use crate::cmos::CmosRules;
use crate::econet::EconetModule;
use crate::floppy_drive::Drives;
use crate::hd63463::Hd63463;
use crate::ioc::fiq;
use crate::keyboard::Keyboard;
use crate::memc::{Memc, Space, WatchHit};
use crate::ring::RingBuffer;
use crate::rtc::Pcf8583;
use crate::scheduler::Slot;
use crate::super_io::SuperIo;
use crate::vidc::Vidc;
use crate::wd1772::Wd1772;
use arc_media::hard_disc::SharedHardDisc;
use std::collections::{HashMap, HashSet};

const ADDRESS: u32 = 0x03FF_FFFF;
const LOGICAL_END: u32 = 0x0200_0000;
const PHYSICAL_END: u32 = 0x0300_0000;
const IO_END: u32 = 0x0340_0000;
const ROM_START: u32 = 0x0380_0000;

pub struct Bus {
    pub board: Board,
    pub memc: Memc,
    pub vidc: Vidc,
    pub keyboard: Keyboard,
    pub rtc: Pcf8583,
    /// The floppy drives, whichever controller has them.
    pub drives: Drives,
    pub fdc: Wd1772,
    /// The ST506 controller on 400-series machines.
    pub hdc: Option<Hd63463>,
    /// The 82C711 and IOEB of the A5000 family (its floppy controller
    /// replaces the WD1772).
    pub super_io: Option<SuperIo>,
    /// The Econet module, when one's fitted.
    pub econet: Option<EconetModule>,
    pub cmos: CmosRules,
    pub swis: SwiWatch,
}

impl Bus {
    /// Fitted hard disc images by drive, whichever controller has them.
    pub fn hard_discs(&self) -> &[Option<SharedHardDisc>] {
        match (&self.hdc, &self.super_io) {
            (Some(h), _) => &h.drives,
            (_, Some(SuperIo { ide: Some(ide), .. })) => &ide.drives,
            _ => &[],
        }
    }

    #[inline(always)]
    fn charge(&mut self, ticks: u64) {
        self.board.sched.ticks = self.board.sched.ticks.wrapping_add(ticks);
    }

    #[inline(always)]
    fn access_cycle(&self, sequential: bool) -> u64 {
        if sequential { self.memc.s_cycle } else { self.memc.n_cycle }
    }

    // MARK: Memory

    #[inline(always)]
    fn read_word_memory(&mut self, address: u32, sequential: bool) -> u32 {
        if self.memc.rom_overlay {
            self.memc.rom_overlay = address & LOGICAL_END == 0;
            if self.memc.rom_overlay {
                self.charge(self.memc.high_rom_ticks);
                return self.memc.rom_word(address);
            }
        }
        let a = address & ADDRESS;
        if a < LOGICAL_END {
            self.charge(self.access_cycle(sequential));
            return match self.memc.translate(a, self.memc.read_level) {
                Some(p) => self.memc.ram_word(p),
                None => self.abort(0),
            };
        }
        if a >= ROM_START {
            self.charge(self.memc.high_rom_ticks);
            return self.memc.rom_word(a);
        }
        self.read_word_slow(a, sequential)
    }

    #[inline(always)]
    fn abort(&mut self, v: u32) -> u32 {
        self.memc.abort = true;
        v
    }

    #[inline(never)]
    fn read_word_slow(&mut self, a: u32, sequential: bool) -> u32 {
        if a < PHYSICAL_END {
            self.charge(self.access_cycle(sequential));
            if !self.memc.privileged {
                return self.abort(0);
            }
            if !self.memc.physical_fitted(a) {
                return 0xFFFF_FFFF;
            }
            return self.memc.ram_word(self.memc.physical_offset(a));
        }
        if a < IO_END {
            return if self.memc.privileged { self.read_io(a) } else { self.abort(0) };
        }
        // Low ROM: no expansion ROMs fitted on A3000.
        self.charge(12);
        0
    }

    #[inline(always)]
    fn read_byte_memory(&mut self, address: u32) -> u32 {
        if self.memc.rom_overlay {
            self.memc.rom_overlay = address & LOGICAL_END == 0;
            if self.memc.rom_overlay {
                self.charge(self.memc.high_rom_ticks);
                return self.memc.rom_byte(address) as u32;
            }
        }
        let a = address & ADDRESS;
        if a < LOGICAL_END {
            self.charge(self.memc.n_cycle);
            return match self.memc.translate(a, self.memc.read_level) {
                Some(p) => self.memc.ram_byte(p) as u32,
                None => self.abort(0),
            };
        }
        if a >= ROM_START {
            self.charge(self.memc.high_rom_ticks);
            return self.memc.rom_byte(a) as u32;
        }
        self.read_byte_slow(a)
    }

    #[inline(never)]
    fn read_byte_slow(&mut self, a: u32) -> u32 {
        if a < PHYSICAL_END {
            self.charge(self.memc.n_cycle);
            if !self.memc.privileged {
                return self.abort(0);
            }
            if !self.memc.physical_fitted(a) {
                return 0xFF;
            }
            return self.memc.ram_byte(self.memc.physical_offset(a)) as u32;
        }
        if a < IO_END {
            return if self.memc.privileged { self.read_io(a) & 0xFF } else { self.abort(0) };
        }
        self.charge(12);
        0
    }

    #[inline(never)]
    fn write_slow(&mut self, a: u32, value: u32, sequential: bool, byte: bool) {
        if a < PHYSICAL_END {
            self.charge(self.access_cycle(sequential));
            if !self.memc.privileged {
                self.abort(0);
                return;
            }
            if !self.memc.physical_fitted(a) {
                return;
            }
            let offset = self.memc.physical_offset(a);
            self.check_watch(offset as u32, value);
            if byte {
                self.memc.set_ram_byte(offset, value as u8);
            } else {
                self.memc.set_ram_word(offset, value);
            }
            return;
        }
        if !self.memc.privileged {
            self.charge(self.memc.n_cycle);
            self.abort(0);
            return;
        }
        if a < IO_END {
            self.write_io(a, value);
            return;
        }
        self.charge(self.memc.s_cycle);
        let now = self.board.now();
        if a < 0x0360_0000 {
            self.vidc.write_register(value, &mut self.memc, &mut self.board);
        } else if a < ROM_START {
            self.memc.write_control(a, now, &mut self.board.ioc);
            if (a >> 17) & 7 == 7 {
                self.vidc.sound_dma_enable_changed(&self.memc, &mut self.board);
            }
        } else {
            self.memc.write_cam(a, now);
        }
    }

    #[inline(always)]
    fn check_watch(&mut self, physical: u32, value: u32) {
        if let Some((first, last)) = self.memc.write_watch
            && (first..=last).contains(&physical)
        {
            let hit = WatchHit { tick: self.board.now(), pc: self.board.pc, address: physical, value };
            self.memc.watch_hits.push(hit);
        }
    }

    // MARK: ARM3 cache timing

    #[inline(always)]
    fn processor_cycles(&mut self, n: u64) {
        let m = &mut self.memc;
        if m.turbo_shift == 0 {
            self.board.charge(n);
            return;
        }
        m.sub_ticks = m.sub_ticks.wrapping_add(n);
        self.board.charge(m.sub_ticks >> m.turbo_shift);
        m.sub_ticks &= (1 << m.turbo_shift) - 1;
    }

    /// Whether an access goes through the cache (which is on).
    #[inline(always)]
    fn cacheable(&self, a: u32) -> bool {
        !self.memc.rom_overlay && self.memc.cache.as_ref().is_some_and(|c| c.is_cacheable(a))
    }

    /// A cacheable read that hits costs one processor cycle; a miss fetches
    /// the 16-byte line (one N and three S memory cycles) and fills it.
    #[inline(always)]
    fn cache_timing(&mut self, a: u32, start: u64) {
        let Some(c) = &mut self.memc.cache else { return };
        if c.contains(a) {
            self.board.sched.ticks = start;
            self.processor_cycles(1);
        } else {
            c.fill(a);
            let first = self.board.now().wrapping_sub(start);
            let m = &self.memc;
            // Synchronising to the memory clock, then the line fill.
            let rest = 3 * if a >= ROM_START { m.high_rom_ticks } else { m.s_cycle };
            self.board.sched.ticks = start.wrapping_add(m.s_cycle + first + rest);
        }
    }

    #[inline(always)]
    fn read_cached(&mut self, address: u32, sequential: bool, byte: bool) -> u32 {
        let a = address & ADDRESS;
        if !self.cacheable(a) {
            // Synchronise to the memory clock.
            self.charge(self.memc.s_cycle);
            return if byte { self.read_byte_memory(address) } else { self.read_word_memory(address, sequential) };
        }
        let start = self.board.now();
        let v = if byte { self.read_byte_memory(address) } else { self.read_word_memory(address, false) };
        if !self.memc.abort {
            self.cache_timing(a, start);
        }
        v
    }

    /// Writes go straight through to memory, after synchronising to its
    /// clock; one to a disruptive area (such as the CAM) flushes the cache.
    #[inline(always)]
    fn note_write(&mut self, a: u32) {
        self.charge(self.memc.s_cycle);
        if let Some(c) = &mut self.memc.cache
            && c.is_disruptive(a)
        {
            c.flush();
        }
    }

    // MARK: I/O (&3000000-&33FFFFF)

    /// MEMC stretches I/O cycles; modelled as one N cycle for fast
    /// accesses and two for the slower IOC cycle types.
    fn io_cycle(&mut self, a: u32) {
        self.charge(if (a >> 19) & 3 == 2 { clock::N_CYCLE } else { 2 * clock::N_CYCLE });
    }

    /// Address bit 21 selects IOC's own registers in bank 0; the new I/O
    /// chips are addressed with it clear as well (the 82C711 at &3010000).
    fn io_answers(&self, a: u32) -> bool {
        a & 0x0020_0000 != 0 || self.super_io.is_some() && (a >> 16) & 7 != 0
    }

    fn read_io(&mut self, a: u32) -> u32 {
        self.io_cycle(a);
        let Bus { board, drives, .. } = self;
        if let Some(sio) = &mut self.super_io
            && SuperIo::is_dack(a)
        {
            return sio.dma_read(a, drives, board);
        }
        if !self.io_answers(a) {
            return 0xFFFF_FFFF;
        }
        let Bus { board, drives, .. } = self;
        let register = a & 0x7C;
        match (a >> 16) & 7 {
            0 => board.read_ioc(register, &mut self.keyboard, &self.rtc) as u32,
            1 => match &mut self.super_io {
                Some(sio) => sio.read(a, drives, board),
                None => self.fdc.read((a >> 2) & 3, drives, board) as u32,
            },
            2 if self.econet.is_some() => self.with_econet(0, |e, now| e.read((a >> 2) & 3, now)) as u32,
            5 => {
                if let Some(sio) = &self.super_io {
                    return sio.read_ioeb(a, &self.vidc, board);
                }
                if let Some(hdc) = &mut self.hdc
                    && matches!(register, 0x08 | 0x0C | 0x20 | 0x24)
                {
                    return hdc.read(register, board);
                }
                board.log.append(format!("IOC read bank 5 reg {register:02X}"));
                0xFFFF_FFFF
            }
            bank => {
                board.log.append(format!("IOC read bank {bank} addr {a:07X}"));
                0xFFFF_FFFF
            }
        }
    }

    fn write_io(&mut self, a: u32, bus_value: u32) {
        self.io_cycle(a);
        let Bus { board, drives, .. } = self;
        if let Some(sio) = &mut self.super_io
            && SuperIo::is_dack(a)
        {
            sio.dma_write(a, bus_value, drives, board);
            return;
        }
        if !self.io_answers(a) {
            return;
        }
        let Bus { board, drives, .. } = self;
        // Peripheral data bus BD0-15 is driven from ARM D16-31.
        let v = (bus_value >> 16) as u8;
        let register = a & 0x7C;
        match (a >> 16) & 7 {
            0 => {
                board.write_ioc(register, v, &mut self.rtc);
                if let Some(address) = self.rtc.take_written() {
                    self.cmos_written(address);
                }
            }
            1 => match &mut self.super_io {
                Some(sio) => sio.write(a, bus_value, drives, board),
                None => self.fdc.write((a >> 2) & 3, v, drives, board),
            },
            2 if self.econet.is_some() => self.with_econet((), |e, now| e.write((a >> 2) & 3, v, now)),
            5 => match (register, &mut self.super_io, &mut self.hdc) {
                (_, Some(sio), _) => sio.write_ioeb(a, bus_value, &mut self.vidc),
                (0x18, ..) => {
                    board.ioc.latch_b = v;
                    self.fdc.latch_b_changed(v, drives, board);
                }
                (0x40, ..) => {
                    board.ioc.latch_a = v;
                    self.fdc.latch_a_changed(v, drives, board);
                }
                (0x00 | 0x04 | 0x28 | 0x2C, _, Some(hdc)) => hdc.write(register, (bus_value >> 16) as u16, board),
                _ => board.log.append(format!("IOC write bank 5 reg {register:02X} = {v:02X}")),
            },
            bank => board.log.append(format!("IOC write bank {bank} addr {a:07X} = {v:02X}")),
        }
    }

    /// Does something to the Econet module, then tells the FIQ line and the
    /// scheduler what it wants of them.
    pub fn with_econet<T>(&mut self, absent: T, f: impl FnOnce(&mut EconetModule, u64) -> T) -> T {
        let now = self.board.now();
        let Some(econet) = &mut self.econet else { return absent };
        let result = f(econet, now);
        self.board.ioc.set_fiq(fiq::ECONET, econet.adlc.irq);
        match econet.next_event() {
            u64::MAX => self.board.sched.cancel(Slot::Econet),
            next => self.board.sched.schedule_at(Slot::Econet, next),
        }
        result
    }

    // MARK: Events

    /// A device's event is due. Returns whether a frame has been completed.
    pub fn event(&mut self, slot: Slot) -> bool {
        let Bus { board, drives, keyboard, .. } = self;
        match slot {
            Slot::Timer0 => board.timer_expired(0),
            Slot::Timer1 => board.timer_expired(1),
            Slot::VideoLine => {
                let ended = self.vidc.line_event(&mut self.memc, board);
                if ended {
                    board.pump_keyboard(keyboard);
                }
                return ended;
            }
            Slot::KeyboardTx => board.keyboard_tx_done(keyboard),
            Slot::KeyboardRx => board.keyboard_rx_done(),
            Slot::Floppy => self.fdc.event(drives, board),
            Slot::Sound => self.vidc.sound_event(&mut self.memc, board),
            Slot::HardDisc => {
                if let Some(h) = &mut self.hdc {
                    h.event(board);
                }
            }
            Slot::Ide => {
                if let Some(SuperIo { ide: Some(ide), .. }) = &mut self.super_io {
                    ide.event(board);
                }
            }
            Slot::Fdc765 => {
                if let Some(sio) = &mut self.super_io {
                    sio.fdc.event(board);
                }
            }
            Slot::FdcIndex => {
                if let Some(sio) = &mut self.super_io {
                    sio.fdc.index_pulse(drives, board);
                }
            }
            Slot::Econet => self.with_econet((), |e, now| e.advance(now)),
            // The machine's own.
            Slot::Input => {}
        }
        false
    }

    pub fn pump_keyboard(&mut self) {
        self.board.pump_keyboard(&mut self.keyboard);
    }
}

impl ArmBus for Bus {
    #[inline(always)]
    fn ticks(&self) -> u64 {
        self.board.sched.ticks
    }

    #[inline(always)]
    fn stop_at(&self) -> u64 {
        self.board.sched.stop_at
    }

    #[inline(always)]
    fn take_abort(&mut self) -> bool {
        std::mem::take(&mut self.memc.abort)
    }

    #[inline(always)]
    fn set_privileged(&mut self, on: bool) {
        self.memc.privileged = on;
        self.memc.update_levels();
    }

    #[inline(always)]
    fn irq_line(&self) -> bool {
        self.board.ioc.irq_line
    }

    #[inline(always)]
    fn fiq_line(&self) -> bool {
        self.board.ioc.fiq_line
    }

    #[inline(always)]
    fn read_word(&mut self, address: u32, sequential: bool) -> u32 {
        if self.memc.cache_on {
            self.read_cached(address, sequential, false)
        } else {
            self.read_word_memory(address, sequential)
        }
    }

    #[inline(always)]
    fn read_byte(&mut self, address: u32) -> u32 {
        if self.memc.cache_on { self.read_cached(address, false, true) } else { self.read_byte_memory(address) }
    }

    #[inline(always)]
    fn write_word(&mut self, address: u32, value: u32, sequential: bool) {
        let a = address & ADDRESS;
        if self.memc.cache_on {
            self.note_write(a);
        }
        if a >= LOGICAL_END {
            self.write_slow(a, value, sequential, false);
            return;
        }
        self.charge(self.access_cycle(sequential));
        let Some(p) = self.memc.translate(a, self.memc.write_level) else {
            self.abort(0);
            return;
        };
        if self.memc.write_watch.is_some() {
            self.check_watch((p & (self.memc.ram_size() - 1)) as u32, value);
        }
        self.memc.set_ram_word(p, value);
    }

    #[inline(always)]
    fn write_byte(&mut self, address: u32, value: u8) {
        let a = address & ADDRESS;
        if self.memc.cache_on {
            self.note_write(a);
        }
        if a >= LOGICAL_END {
            // The ARM2 drives a byte store onto all four byte lanes.
            self.write_slow(a, value as u32 * 0x0101_0101, false, true);
            return;
        }
        self.charge(self.memc.n_cycle);
        let Some(p) = self.memc.translate(a, self.memc.write_level) else {
            self.abort(0);
            return;
        };
        if self.memc.write_watch.is_some() {
            self.check_watch((p & (self.memc.ram_size() - 1)) as u32, value as u32);
        }
        self.memc.set_ram_byte(p, value);
    }

    #[inline(always)]
    fn internal_cycles(&mut self, n: u64) {
        if self.memc.cache_on { self.processor_cycles(n) } else { self.charge(n * self.memc.s_cycle) }
    }

    fn cp15(&mut self) -> Option<&mut Arm3Cache> {
        self.memc.cache.as_deref_mut()
    }

    fn cache_control_changed(&mut self) {
        self.memc.cache_control_changed();
    }

    #[inline(always)]
    fn executing(&mut self, address: u32) {
        self.board.pc = address;
    }

    fn observe_swi(&mut self, number: u32, cpu: &Arm2) {
        self.swis.observe(number, cpu, &self.memc, self.board.now());
    }
}

/// What programs have asked of the OS: counts, a log of chosen SWIs, the
/// text they've printed, and whether they're waiting to read something.
pub struct SwiWatch {
    pub recording: bool,
    pub counts: HashMap<u32, u64>,
    /// SWI numbers (X bit ignored) whose calls are logged with R0-R4.
    pub filter: HashSet<u32>,
    pub log: RingBuffer<String>,
    pub text: RingBuffer<u8>,
    /// OS_Byte 129 (INKEY) calls: programs polling the keyboard.
    pub keyboard_polls: u64,
    /// The blocking read SWI (OS_ReadC, OS_ReadLine, Wimp_Poll) last called
    /// from user mode.
    blocking_read: Option<u32>,
    /// The character of the OS_WriteI just called, until the next SWI.
    pending_write_i: Option<u8>,
}

impl Default for SwiWatch {
    fn default() -> Self {
        SwiWatch {
            recording: true,
            counts: HashMap::new(),
            filter: HashSet::new(),
            log: RingBuffer::new(512),
            text: RingBuffer::new(8192),
            keyboard_polls: 0,
            blocking_read: None,
            pending_write_i: None,
        }
    }
}

const WIMP_POLL: u32 = 0x400C7;
const WIMP_POLL_IDLE: u32 = 0x400E1;

impl SwiWatch {
    fn observe(&mut self, number: u32, cpu: &Arm2, memc: &Memc, now: u64) {
        if !self.recording {
            return;
        }
        let number = number & !0x20000; // ignore the X bit
        *self.counts.entry(number).or_default() += 1;
        let r = &cpu.r;
        if self.filter.contains(&number) {
            self.log.append(format!(
                "t={:.3} pc={:08X} SWI &{number:X} r0={:08X} r1={:08X} r2={:08X} r3={:08X} r4={:08X}",
                now as f64 / clock::TICKS_PER_SECOND as f64,
                cpu.current_instruction_address,
                r[0],
                r[1],
                r[2],
                r[3],
                r[4]
            ));
        }
        // Reading the keyboard or waiting in the Wimp: the call blocks until
        // there's input, so being inside it means waiting for input.
        // Only calls from user mode count: OS_ReadLine itself calls OS_ReadC
        // from supervisor mode for each character.
        // Wimp_PollIdle is a timed wait (the desktop's start-up splash uses
        // it), so it doesn't count.
        if cpu.mode() == Mode::User && matches!(number, 0x04 | 0x0E | WIMP_POLL) {
            self.blocking_read = Some(number);
        }
        if number == WIMP_POLL_IDLE {
            self.blocking_read = None;
        }
        if number == 0x06 && r[0] == 129 {
            self.keyboard_polls = self.keyboard_polls.wrapping_add(1);
        }
        // OS_WriteI's handler prints with OS_WriteC: that character is
        // captured once.
        let write_i = self.pending_write_i.take();
        let text = &mut self.text;
        let mut string = |start: u32, length: u32, terminated: bool| {
            for i in 0..length.min(256) {
                match memc.debug_read(start.wrapping_add(i), Space::Logical) {
                    Some(b) if b != 0 || !terminated => text.append(b),
                    _ => break,
                }
            }
        };
        match number {
            // OS_WriteC
            0x00 => {
                let c = r[0] as u8;
                if !(write_i == Some(c) && cpu.mode() == Mode::Supervisor) {
                    text.append(c);
                }
            }
            // OS_WriteI
            0x100..=0x1FF => {
                text.append(number as u8);
                self.pending_write_i = Some(number as u8);
            }
            // OS_WriteS: string follows the SWI instruction
            0x01 => string(cpu.current_instruction_address.wrapping_add(4), 256, true),
            // OS_WriteN: R1 bytes from R0
            0x46 => string(r[0], r[1], false),
            // OS_Write0
            0x02 => string(r[0], 256, true),
            _ => {}
        }
    }

    /// Whether that read is the Wimp's (Wimp_Poll) rather than a prompt's.
    pub fn blocking_read_is_wimp(&self) -> bool {
        self.blocking_read == Some(WIMP_POLL)
    }

    /// Whether the CPU is inside a blocking read now: in the SWI (not back in
    /// the caller's mode). Interrupt handlers don't count either way (`None`).
    pub fn inside_blocking_read(&mut self, mode: Mode) -> Option<bool> {
        match mode {
            Mode::Fiq | Mode::Irq => None,
            Mode::User => {
                self.blocking_read = None;
                Some(false)
            }
            Mode::Supervisor => Some(self.blocking_read.is_some()),
        }
    }

    /// Printable rendering of recent OS text output (VDU stream, control codes removed).
    pub fn recent_text(&self) -> String {
        let mut s = String::new();
        for &b in self.text.iter() {
            match b {
                10 | 13 if !s.ends_with('\n') => s.push('\n'),
                32..127 => s.push(b as char),
                _ => {}
            }
        }
        s
    }
}
