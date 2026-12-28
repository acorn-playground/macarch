//! Acorn MEMC (VL86C110) memory controller: RAM and ROM, logical to
//! physical translation (CAM), page protection, ROM overlay at reset and
//! the DMA address generators used by VIDC. The CPU's accesses, which reach
//! the other chips too, are in `bus`.
//!
//! Address map (26-bit):
//!   0000000-1FFFFFF  logically mapped RAM (translated through the CAM)
//!   2000000-2FFFFFF  physically mapped RAM (supervisor only)
//!   3000000-33FFFFF  I/O (IOC and its peripherals; supervisor only)
//!   3400000-37FFFFF  read: low ROM; write: VIDC (34/35) or MEMC DMA/control (36/37)
//!   3800000-3FFFFFF  read: high ROM (RISC OS); write: address translator (CAM)

use crate::arm::clock;
use crate::cache::Arm3Cache;
use crate::ioc::Ioc;
use crate::ring::RingBuffer;
use crate::state::{Reader, StateResult, Writer, corrupt};

const UNMAPPED: u32 = u32::MAX;
const PAGES: usize = 8192;
/// Page table entries: bits 0-23 physical byte offset, 24-25 PPL, bit 26 valid.
const VALID: u32 = 0x0400_0000;

/// A write to the sound DMA registers (or VIDC's sound frequency).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundWrite {
    Start(u32),
    EndNext(u32),
    PointerReset,
    Frequency(u32),
}

impl SoundWrite {
    pub fn describe(self, tick: u64) -> String {
        let t = tick as f64 / 24e6;
        match self {
            SoundWrite::Start(v) => format!("t={t:.4} Sstart={v:05X}"),
            SoundWrite::EndNext(v) => format!("t={t:.4} SendN={v:05X}"),
            SoundWrite::PointerReset => format!("t={t:.4} Sptr reset"),
            SoundWrite::Frequency(v) => format!("t={t:.4} SFR={v:03X}"),
        }
    }
}

/// A write to the address translator.
#[derive(Clone, Copy, Debug)]
pub struct CamWrite {
    address: u32,
    /// The physical page (none: for a slave MEMC that isn't there).
    page: Option<u16>,
    page_size_code: u8,
}

impl std::fmt::Display for CamWrite {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let a = self.address;
        match self.page {
            None => write!(f, "CAM {a:07X} for an absent slave MEMC: ignored"),
            Some(ppn) => {
                let (code, ppl) = (self.page_size_code as u32, (a >> 8) & 3);
                write!(
                    f,
                    "CAM {a:07X} -> ppn {ppn:02X} lpn {:X} ppl {ppl} (pagesize {}K)",
                    decode_lpn(a, code),
                    4 << code
                )
            }
        }
    }
}

/// Where a debugger's address is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Space {
    Logical,
    Physical,
}

pub struct Memc {
    /// An access has been refused since the CPU last asked.
    pub abort: bool,
    pub(crate) privileged: bool,
    ram: Box<[u8]>,
    ram_mask: usize,
    rom: Box<[u8]>,
    rom_mask: usize,
    /// Logical 4 KB page -> descriptor.
    page_table: Box<[u32; PAGES]>,
    /// Raw CAM write addresses, indexed by physical page number (or `UNMAPPED`).
    /// 128 per MEMC: the master's first, then each slave's.
    cam: Vec<u32>,
    /// Write order of each CAM entry; the most recent match wins.
    cam_sequence: Vec<u64>,
    cam_counter: u64,
    /// The A540's arrangement: a master MEMC and up to three slaves, each
    /// with its own 4 MB and its own 128-entry CAM. MEMC's databook (VLSI
    /// VL86C110: "Dual MEMC Systems") has A7 choose between master and
    /// slave translators when they're programmed; the A540's decoding PAL
    /// extends that to four with A7 and A12, whatever the page size (it
    /// can't know it). A physical address's bits 22 and 23 choose which
    /// MEMC's DRAM answers. A CAM write for a MEMC that isn't fitted is
    /// lost. A physical read with no MEMC behind it reads &FF, as
    /// Arculator has it (nothing drives the data bus; the hardware
    /// references don't say). Lookups compare every MEMC's entries and the
    /// MEMCs' aborts are ANDed, so a logical page aborts only when no MEMC
    /// maps it. Other machines have one MEMC, which ignores those bits, so
    /// their physical space repeats every 4 MB or less.
    slave_memcs: bool,
    /// MEMCs fitted (1 to 4).
    pub memc_count: usize,

    // Control register
    pub page_size_code: u32,
    pub low_rom_speed: u32,
    pub high_rom_speed: u32,
    pub refresh_control: u32,
    pub video_dma_enabled: bool,
    pub sound_dma_enabled: bool,
    pub os_mode: bool,
    pub(crate) high_rom_ticks: u64,
    /// The page size that matches the fitted DRAM.
    dram_page_size_code: u32,

    /// After reset ROM is mapped over the whole address space for reads
    /// until an address with A25 set is accessed.
    pub rom_overlay: bool,

    // DMA address generators (byte addresses within physical RAM).
    pub vinit: u32,
    pub vstart: u32,
    pub vend: u32,
    pub cinit: u32,
    pub sstart: u32,
    pub send_next: u32,
    pub send_current: u32,
    pub sptr: u32,
    next_sound_buffer_valid: bool,
    pub vptr: u32,
    pub cptr: u32,

    pub(crate) read_level: u32,
    pub(crate) write_level: u32,

    /// DRAM cycle costs in master clock ticks (8 MHz: 3 and 6; 12 MHz: 2 and 4).
    pub s_cycle: u64,
    pub n_cycle: u64,
    /// The ARM3 cache when one is fitted; `cache_on` mirrors its enable bit.
    pub cache: Option<Box<Arm3Cache>>,
    pub(crate) cache_on: bool,
    /// A faster ARM3 than Acorn fitted (2^`turbo_shift` times 24 MHz):
    /// cycles at the processor clock (cache hits and internal cycles, with
    /// the cache on) cost a fraction of a tick, carried in `sub_ticks` so
    /// the total stays exact and deterministic. Memory, I/O and every
    /// other device keep their real speeds, so games' timers do too.
    pub turbo_shift: u32,
    pub(crate) sub_ticks: u64,

    // Diagnostics
    /// Recent writes to the sound DMA registers, with their times.
    pub sound_log: RingBuffer<(u64, SoundWrite)>,
    pub cam_log: RingBuffer<CamWrite>,
    /// A logical address whose page mapping changes are logged (debugging).
    pub watched_page: Option<u32>,
    pub page_watch_log: Vec<String>,
    /// Physical RAM (first and last byte offsets) whose writes are recorded.
    pub write_watch: Option<(u32, u32)>,
    pub watch_hits: Vec<WatchHit>,
}

/// A write to watched memory.
#[derive(Clone, Copy, Debug)]
pub struct WatchHit {
    pub tick: u64,
    pub pc: u32,
    pub address: u32,
    pub value: u32,
}

fn decode_lpn(a: u32, page_size_code: u32) -> u32 {
    (((a >> 10) & 3) << 11 | (a >> 12) & 0x7FF) >> page_size_code
}

impl Memc {
    /// `ram_size` is a power of two, and the ROM at most 8 MB (the machine
    /// has checked).
    pub fn new(ram_size: usize, rom_image: &[u8], memory_clock_mhz: u64, slave_memcs: bool) -> Self {
        assert!(ram_size.is_power_of_two() && ram_size >= 4096, "RAM size must be a power of two");
        assert!(rom_image.len() <= 8 << 20, "ROM images are at most 8 MB");
        let memc_count = if slave_memcs { (ram_size >> 22).max(1) } else { 1 };
        // High ROM is 8 MB (&3800000-&3FFFFFF); images are mirrored to the
        // next power of two, so a 2 MB ROM appears four times and a 4 MB
        // one (the sockets are wired for it) twice.
        let rom_size = rom_image.len().max(4).next_power_of_two();
        let mut rom = vec![0xFF; rom_size].into_boxed_slice();
        rom[..rom_image.len()].copy_from_slice(rom_image);
        let s_cycle = 24 / memory_clock_mhz;
        Memc {
            abort: false,
            privileged: true,
            ram: vec![0; ram_size].into_boxed_slice(),
            ram_mask: ram_size - 1,
            rom,
            rom_mask: rom_size - 1,
            page_table: vec![0; PAGES].into_boxed_slice().try_into().unwrap(),
            cam: vec![UNMAPPED; 128 * memc_count],
            cam_sequence: vec![0; 128 * memc_count],
            cam_counter: 0,
            slave_memcs,
            memc_count,
            page_size_code: 0,
            low_rom_speed: 0,
            high_rom_speed: 0,
            refresh_control: 0,
            video_dma_enabled: false,
            sound_dma_enabled: false,
            os_mode: false,
            high_rom_ticks: 12,
            // 512 KB uses 4 KB pages, up to 4 MB with 32 KB pages (always
            // 128 physical pages).
            dram_page_size_code: (ram_size >> 19).trailing_zeros().min(3),
            rom_overlay: true,
            vinit: 0,
            vstart: 0,
            vend: 0,
            cinit: 0,
            sstart: 0,
            send_next: 0,
            send_current: 0,
            sptr: 0,
            next_sound_buffer_valid: false,
            vptr: 0,
            cptr: 0,
            read_level: 3,
            write_level: 3,
            s_cycle,
            n_cycle: 2 * s_cycle,
            cache: None,
            cache_on: false,
            turbo_shift: 0,
            sub_ticks: 0,
            sound_log: RingBuffer::new(64),
            cam_log: RingBuffer::new(256),
            watched_page: None,
            page_watch_log: Vec::new(),
            write_watch: None,
            watch_hits: Vec::new(),
        }
    }

    pub fn ram_size(&self) -> usize {
        self.ram.len()
    }

    pub fn ram(&self) -> &[u8] {
        &self.ram
    }

    /// The ROM as it's decoded: mirrored to a power of two.
    pub fn rom(&self) -> &[u8] {
        &self.rom
    }

    /// Physical pages with a logical address, and how many there are.
    pub fn mapped_pages(&self) -> (usize, usize) {
        (self.cam.iter().filter(|e| **e != UNMAPPED).count(), self.cam.len())
    }

    pub fn reset(&mut self) {
        if let Some(c) = &mut self.cache {
            c.reset();
        }
        self.cache_control_changed();
        self.rom_overlay = true;
        self.privileged = true;
        self.os_mode = false;
        self.update_levels();
        self.sound_dma_enabled = false;
        self.video_dma_enabled = false;
        self.set_page_size(0);
        self.low_rom_speed = 0;
        self.high_rom_speed = 0;
        self.high_rom_ticks = 12;
        self.next_sound_buffer_valid = false;
    }

    #[inline(always)]
    pub(crate) fn update_levels(&mut self) {
        (self.read_level, self.write_level) = match (self.privileged, self.os_mode) {
            (true, _) => (3, 3),
            (_, true) => (3, 1),
            _ => (1, 0),
        };
    }

    pub fn cache_control_changed(&mut self) {
        self.cache_on = self.cache.as_ref().is_some_and(|c| c.enabled());
    }

    // MARK: Memory. RAM and ROM are powers of two long, and offsets are
    // masked to them, so no access can be out of bounds.

    #[inline(always)]
    pub(crate) fn ram_word(&self, offset: usize) -> u32 {
        let o = offset & self.ram_mask & !3;
        debug_assert!(o + 4 <= self.ram.len());
        // SAFETY: `o` is a multiple of 4 below the length, itself a multiple of 4.
        u32::from_le_bytes(unsafe { self.ram.as_ptr().add(o).cast::<[u8; 4]>().read() })
    }

    #[inline(always)]
    pub(crate) fn set_ram_word(&mut self, offset: usize, value: u32) {
        let o = offset & self.ram_mask & !3;
        debug_assert!(o + 4 <= self.ram.len());
        // SAFETY: as `ram_word`.
        unsafe { self.ram.as_mut_ptr().add(o).cast::<[u8; 4]>().write(value.to_le_bytes()) }
    }

    #[inline(always)]
    pub(crate) fn ram_byte(&self, offset: usize) -> u8 {
        // SAFETY: masked to the length.
        unsafe { *self.ram.get_unchecked(offset & self.ram_mask) }
    }

    #[inline(always)]
    pub(crate) fn set_ram_byte(&mut self, offset: usize, value: u8) {
        // SAFETY: masked to the length.
        unsafe { *self.ram.get_unchecked_mut(offset & self.ram_mask) = value }
    }

    #[inline(always)]
    pub fn rom_word(&self, address: u32) -> u32 {
        let o = address as usize & self.rom_mask & !3;
        debug_assert!(o + 4 <= self.rom.len());
        // SAFETY: as `ram_word`.
        u32::from_le_bytes(unsafe { self.rom.as_ptr().add(o).cast::<[u8; 4]>().read() })
    }

    #[inline(always)]
    pub(crate) fn rom_byte(&self, address: u32) -> u8 {
        self.rom[address as usize & self.rom_mask]
    }

    /// The RAM behind a logical address, unless it's unmapped or protected
    /// above `level`.
    #[inline(always)]
    pub(crate) fn translate(&self, address: u32, level: u32) -> Option<usize> {
        let e = self.page_table[(address >> 12) as usize & (PAGES - 1)];
        if e & VALID == 0 || (e >> 24) & 3 > level {
            return None;
        }
        Some((e & 0x00FF_FFFF | address & 0xFFF) as usize)
    }

    /// Whether a MEMC answers a physical RAM address (always, without slaves).
    #[inline(always)]
    pub(crate) fn physical_fitted(&self, a: u32) -> bool {
        !self.slave_memcs || ((a >> 22) & 3) < self.memc_count as u32
    }

    /// Where a physically addressed access lands in RAM.
    #[inline(always)]
    pub fn physical_offset(&self, a: u32) -> usize {
        let offset = (a & 0x00FF_FFFF) as usize;
        let offset = if self.page_size_code == self.dram_page_size_code { offset } else { self.dram_offset(offset) };
        offset & self.ram_mask
    }

    /// MEMC multiplexes physical address bits onto the DRAM row and column
    /// lines differently for each page size, and the fitted chips are wired
    /// for the page size that matches them. When software selects another
    /// page size (as RISC OS does while sizing memory) addresses alias in a
    /// way the sizing code relies on. Only five DRAM lines move: row 8 and 9
    /// and column 2, 3 and 9; every other address bit passes straight through.
    fn dram_offset(&self, offset: usize) -> usize {
        // Physical address bit carrying each moving line, per page size
        // (-1: that line is not driven at this page size).
        const WIRING: [[i8; 5]; 4] = [
            // r8  r9  c2  c3  c9
            [-1, -1, 12, 13, -1], // 4 KB
            [12, -1, 19, 13, -1], // 8 KB
            [12, -1, 19, 13, 20], // 16 KB
            [12, 13, 19, 21, 20], // 32 KB
        ];
        let from = WIRING[self.page_size_code as usize & 3];
        let to = WIRING[self.dram_page_size_code as usize & 3];
        let mut result = offset & !(1 << 12 | 1 << 13 | 1 << 19 | 1 << 20 | 1 << 21);
        for (from, to) in from.into_iter().zip(to) {
            if from >= 0 && to >= 0 {
                result |= ((offset >> from) & 1) << to;
            }
        }
        result
    }

    // MARK: Registers

    /// A write to the DMA address generators or the control register.
    pub(crate) fn write_control(&mut self, a: u32, now: u64, ioc: &mut Ioc) {
        let value = ((a >> 2) & 0x7FFF) << 4;
        match (a >> 17) & 7 {
            0 => self.vinit = value,
            1 => self.vstart = value,
            2 => self.vend = value,
            3 => self.cinit = value,
            4 => {
                self.sound_log.append((now, SoundWrite::Start(value)));
                self.sstart = value;
                self.next_sound_buffer_valid = true;
                ioc.set_sound_interrupt(false);
            }
            5 => {
                self.sound_log.append((now, SoundWrite::EndNext(value)));
                self.send_next = value;
            }
            6 => {
                self.sound_log.append((now, SoundWrite::PointerReset));
                self.sound_buffer_swap(ioc);
            }
            _ => {
                let new_page_size = (a >> 2) & 3;
                self.low_rom_speed = (a >> 4) & 3;
                self.high_rom_speed = (a >> 6) & 3;
                self.high_rom_ticks = [12, 9, 6, 6][self.high_rom_speed as usize];
                self.refresh_control = (a >> 8) & 3;
                self.video_dma_enabled = a & 1 << 10 != 0;
                self.sound_dma_enabled = a & 1 << 11 != 0;
                self.os_mode = a & 1 << 12 != 0;
                self.update_levels();
                if new_page_size != self.page_size_code {
                    self.set_page_size(new_page_size);
                }
            }
        }
    }

    /// Called by the sound DMA when the current buffer is exhausted, and by
    /// software writing the Sptr reset register.
    fn sound_buffer_swap(&mut self, ioc: &mut Ioc) {
        if self.next_sound_buffer_valid {
            self.send_current = self.send_next;
            self.next_sound_buffer_valid = false;
        }
        self.sptr = self.sstart;
        ioc.set_sound_interrupt(true);
    }

    // MARK: Address translator

    pub fn set_page_size(&mut self, code: u32) {
        self.page_size_code = code & 3;
        self.rebuild_page_table();
    }

    /// The physical page a CAM write names, or `None` when it's for a MEMC
    /// that isn't fitted.
    fn decode_ppn(&self, a: u32) -> Option<usize> {
        let memc = if self.slave_memcs { (a >> 7) & 1 | ((a >> 12) & 1) << 1 } else { 0 } as usize;
        if memc >= self.memc_count {
            return None;
        }
        let page = match self.page_size_code {
            0 => a & 0x7F,
            1 => (a >> 1) & 0x3F | (a & 1) << 6,
            2 => (a >> 2) & 0x1F | (a & 3) << 5,
            _ => (a >> 3) & 0xF | (a & 1) << 4 | ((a >> 2) & 1) << 5 | ((a >> 1) & 1) << 6,
        };
        Some(page as usize | memc << 7)
    }

    pub(crate) fn write_cam(&mut self, a: u32, now: u64) {
        let page = self.decode_ppn(a);
        self.cam_log.append(CamWrite {
            address: a,
            page: page.map(|p| p as u16),
            page_size_code: self.page_size_code as u8,
        });
        let Some(ppn) = page else { return };
        let old = std::mem::replace(&mut self.cam[ppn], a);
        self.cam_counter = self.cam_counter.wrapping_add(1);
        self.cam_sequence[ppn] = self.cam_counter;
        if old != UNMAPPED {
            self.remap(decode_lpn(old, self.page_size_code), now);
        }
        self.remap(decode_lpn(a, self.page_size_code), now);
    }

    /// Recompute the 4 KB page table slots for one logical page from the CAM.
    /// When several physical pages claim the same logical page the most
    /// recently written entry wins (real hardware produces an undefined
    /// page number; RISC OS POST relies on remapping taking effect).
    fn remap(&mut self, lpn: u32, now: u64) {
        let slots = 1usize << self.page_size_code;
        let page_bytes = 4096usize << self.page_size_code;
        let mut found = None;
        let mut best = 0;
        for (ppn, (&e, &sequence)) in self.cam.iter().zip(&self.cam_sequence).enumerate() {
            if e != UNMAPPED && decode_lpn(e, self.page_size_code) == lpn && sequence >= best {
                found = Some((ppn, (e >> 8) & 3));
                best = sequence;
            }
        }
        let first = lpn as usize * slots;
        if self.watched_page.is_some_and(|w| (w >> 12) as usize / slots == lpn as usize) {
            let to = found.map_or("unmapped".into(), |(ppn, ppl)| format!("ppn {ppn:02X} ppl {ppl}"));
            self.page_watch_log.push(format!("{now} lpn {lpn:X} -> {to}"));
        }
        for k in (0..slots).filter(|k| first + k < PAGES) {
            self.page_table[first + k] = found.map_or(0, |(ppn, ppl)| {
                // Each MEMC's 128 pages lie in its own 4 MB.
                let address = ((ppn >> 7) << 22) + (ppn & 127) * page_bytes + k * 4096;
                self.physical_offset(address as u32) as u32 | ppl << 24 | VALID
            });
        }
    }

    /// A page size change re-interprets the CAM; rebuild from raw writes.
    fn rebuild_page_table(&mut self) {
        let raw: Vec<(u32, u64)> = self.cam.iter().copied().zip(self.cam_sequence.iter().copied()).collect();
        self.cam.fill(UNMAPPED);
        self.page_table.fill(0);
        for (a, sequence) in raw.into_iter().filter(|e| e.0 != UNMAPPED) {
            if let Some(p) = self.decode_ppn(a) {
                self.cam[p] = a;
                self.cam_sequence[p] = sequence;
            }
        }
        let mut done = [false; PAGES];
        for i in 0..self.cam.len() {
            let a = self.cam[i];
            if a != UNMAPPED {
                let l = decode_lpn(a, self.page_size_code);
                if !std::mem::replace(&mut done[l as usize], true) {
                    self.remap(l, 0);
                }
            }
        }
    }

    // MARK: Debugger access (no timing, no side effects)

    /// Translate a logical address for the debugger; `None` if unmapped.
    pub fn debug_translate(&self, address: u32) -> Option<u32> {
        let a = address & 0x03FF_FFFF;
        if a >= 0x0200_0000 {
            return None;
        }
        self.translate(a, 3).map(|p| p as u32)
    }

    pub fn debug_read(&self, address: u32, space: Space) -> Option<u8> {
        let physical = |a| self.physical_fitted(a).then(|| self.ram_byte(self.physical_offset(a)));
        if space == Space::Physical {
            return physical(address);
        }
        let a = address & 0x03FF_FFFF;
        if self.rom_overlay || a >= 0x0380_0000 {
            Some(self.rom_byte(a))
        } else if a < 0x0200_0000 {
            self.debug_translate(a).map(|p| self.ram_byte(p as usize))
        } else if a < 0x0300_0000 {
            physical(a)
        } else {
            None
        }
    }

    pub fn debug_write(&mut self, address: u32, value: u8, space: Space) -> bool {
        let a = address & 0x03FF_FFFF;
        let offset = match space {
            Space::Physical if !self.physical_fitted(address) => return false,
            Space::Physical => self.physical_offset(address),
            Space::Logical if a < 0x0200_0000 => match self.debug_translate(a) {
                Some(p) => p as usize,
                None => return false,
            },
            Space::Logical if a < 0x0300_0000 => self.physical_offset(a),
            Space::Logical => return false,
        };
        self.set_ram_byte(offset, value);
        true
    }

    pub fn debug_read_word(&self, address: u32, space: Space) -> Option<u32> {
        let mut bytes = [0; 4];
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = self.debug_read(address.wrapping_add(i as u32), space)?;
        }
        Some(u32::from_le_bytes(bytes))
    }

    // MARK: DMA helpers (physical RAM, used by VIDC)

    /// DMA addresses pass through the same DRAM multiplexing as the CPU's.
    #[inline(always)]
    pub fn dma_word(&self, byte_address: u32) -> u32 {
        self.ram_word(self.physical_offset(byte_address))
    }

    /// Advance the sound pointer one 16-byte block, swapping buffers at the end.
    pub(crate) fn advance_sound_pointer(&mut self, ioc: &mut Ioc) {
        if self.sptr >= self.send_current {
            self.sound_buffer_swap(ioc);
        } else {
            self.sptr = self.sptr.wrapping_add(16);
        }
    }

    // MARK: Snapshot state

    pub fn save(&self, w: &mut Writer, ticks: u64) {
        w.u64(ticks);
        w.bool(self.abort);
        w.bool(self.privileged);
        w.data(&self.ram);
        w.u32s(&self.cam);
        w.u64s(&self.cam_sequence);
        w.u64(self.cam_counter);
        for e in self.page_table.iter() {
            w.u32(*e);
        }
        for v in [self.page_size_code, self.low_rom_speed, self.high_rom_speed, self.refresh_control] {
            w.u32(v);
        }
        w.bool(self.video_dma_enabled);
        w.bool(self.sound_dma_enabled);
        w.bool(self.os_mode);
        w.u64(self.high_rom_ticks);
        w.bool(self.rom_overlay);
        for v in [
            self.vinit,
            self.vstart,
            self.vend,
            self.cinit,
            self.sstart,
            self.send_next,
            self.send_current,
            self.sptr,
            self.vptr,
            self.cptr,
        ] {
            w.u32(v);
        }
        w.bool(self.next_sound_buffer_valid);
        if let Some(c) = &self.cache {
            c.save(w);
        }
        // Only turbo machines have it, so other snapshots keep their layout.
        if self.turbo_shift > 0 {
            w.u64(self.sub_ticks);
        }
    }

    /// Returns the clock.
    pub fn load(&mut self, r: &mut Reader) -> StateResult<u64> {
        let ticks = r.u64()?;
        self.abort = r.bool()?;
        self.privileged = r.bool()?;
        let size = r.u32()? as usize;
        if size != self.ram.len() {
            return corrupt(format!("RAM size {size} does not match {}", self.ram.len()));
        }
        r.raw_into(&mut self.ram)?;
        self.cam = r.u32s(Some(self.cam.len()))?;
        self.cam_sequence = r.u64s(Some(self.cam_sequence.len()))?;
        self.cam_counter = r.u64()?;
        for e in self.page_table.iter_mut() {
            *e = r.u32()?;
        }
        self.page_size_code = r.u32()? & 3;
        self.low_rom_speed = r.u32()? & 3;
        self.high_rom_speed = r.u32()? & 3;
        self.refresh_control = r.u32()?;
        self.video_dma_enabled = r.bool()?;
        self.sound_dma_enabled = r.bool()?;
        self.os_mode = r.bool()?;
        self.high_rom_ticks = r.u64()?;
        self.rom_overlay = r.bool()?;
        for v in [
            &mut self.vinit,
            &mut self.vstart,
            &mut self.vend,
            &mut self.cinit,
            &mut self.sstart,
            &mut self.send_next,
            &mut self.send_current,
            &mut self.sptr,
            &mut self.vptr,
            &mut self.cptr,
        ] {
            *v = r.u32()?;
        }
        self.next_sound_buffer_valid = r.bool()?;
        if let Some(c) = &mut self.cache {
            c.load(r)?;
        }
        if self.turbo_shift > 0 {
            self.sub_ticks = r.u64()?;
        }
        self.cache_control_changed();
        self.update_levels();
        Ok(ticks)
    }
}

/// Ticks video and sound DMA steal from the CPU for 16 bytes: 1N + 3S.
pub const DMA_BLOCK: u64 = clock::N_CYCLE + 3 * clock::S_CYCLE;
