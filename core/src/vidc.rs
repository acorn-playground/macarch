//! Acorn VIDC1 (VL86C310): video timing, palette, cursor and sound output.
//!
//! Video is generated a raster line at a time from the MEMC video DMA
//! pointer, so palette/register changes take effect at line granularity.

use crate::arm::clock;
use crate::audio::AudioQueue;
use crate::board::Board;
use crate::memc::{DMA_BLOCK, Memc, SoundWrite};
use crate::ring::RingBuffer;
use crate::scheduler::Slot;
use crate::state::{Reader, StateResult, Writer, corrupt};
use std::sync::LazyLock;

const BLACK: u32 = 0xFF00_0000;

/// A rectangle of frame pixels.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(C)]
pub struct Area {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

/// A completed guest video frame (the border/display area as programmed in VIDC).
#[derive(Clone, Debug)]
pub struct VideoFrame {
    pub width: usize,
    pub height: usize,
    /// 0xAARRGGBB pixels, row-major.
    pub pixels: Vec<u32>,
    pub frame_number: u64,
    /// Suggested host pixel scaling to approximate the monitor's aspect ratio.
    pub scale_x: i64,
    pub scale_y: i64,
    pub pixel_clock_mhz: i64,
    pub bits_per_pixel: i64,
    /// Where the display area (the screen memory's pixels) sits in the
    /// frame, inside the border; `None` when there isn't one.
    pub display_area: Option<Area>,
}

const FNV_OFFSET: u64 = 0xCBF2_9CE4_8422_2325;

fn fnv(h: u64, v: u64) -> u64 {
    (h ^ v).wrapping_mul(0x100_0000_01B3)
}

impl VideoFrame {
    pub fn blank() -> VideoFrame {
        VideoFrame {
            width: 640,
            height: 256,
            pixels: vec![BLACK; 640 * 256],
            frame_number: 0,
            scale_x: 1,
            scale_y: 2,
            pixel_clock_mhz: 16,
            bits_per_pixel: 4,
            display_area: None,
        }
    }

    /// FNV-1a hash of the pixel data, stable across runs.
    pub fn checksum(&self) -> u64 {
        picture_checksum(self.width, self.height, &self.pixels)
    }
}

/// A frame's checksum, from its size and pixels.
pub fn picture_checksum(width: usize, height: usize, pixels: &[u32]) -> u64 {
    let h = fnv(fnv(FNV_OFFSET, width as u64), height as u64);
    pixels.iter().fold(h, |h, p| fnv(h, *p as u64))
}

/// VIDC's registers for one direction of the raster (raw, as written).
#[derive(Clone, Copy, Default)]
pub struct Timing {
    pub cycle: u32,
    pub sync_width: u32,
    pub border_start: u32,
    pub display_start: u32,
    pub display_end: u32,
    pub border_end: u32,
    pub cursor_start: u32,
    /// Horizontally, the interlace register; vertically, the cursor's end.
    pub last: u32,
}

impl Timing {
    fn register(&mut self, i: u32) -> &mut u32 {
        match i & 7 {
            0 => &mut self.cycle,
            1 => &mut self.sync_width,
            2 => &mut self.border_start,
            3 => &mut self.display_start,
            4 => &mut self.display_end,
            5 => &mut self.border_end,
            6 => &mut self.cursor_start,
            _ => &mut self.last,
        }
    }
}

/// A register's ten-bit value.
#[inline(always)]
fn field(v: u32) -> i64 {
    ((v >> 14) & 0x3FF) as i64
}

pub struct Vidc {
    // Registers (raw values as written)
    pub palette: [u32; 16],
    pub border: u32,
    pub cursor_palette: [u32; 4],
    pub stereo: [u8; 8],
    pub h: Timing,
    pub v: Timing,
    pub sfr: u32,
    pub control: u32,

    // Derived colour tables (0xAARRGGBB)
    display_colours: [u32; 256],
    border_colour: u32,
    cursor_colours: [u32; 4],

    pub raster: i64,

    // Frame being built, and where it starts, in VIDC's horizontal pixels
    // and raster lines.
    frame_width: usize,
    frame_height: usize,
    frame_buffer: Vec<u32>,
    frame_left: i64,
    frame_top: i64,
    pub frame_count: u64,
    pub last_frame: VideoFrame,

    line_bytes: Box<[u8; 4096]>,

    /// The clock VIDC divides for pixels: 24 MHz, or on IOEB machines
    /// 25.175 or 36 MHz as selected for VGA and SVGA monitors.
    pub base_clock_hz: u64,

    // Sound
    pub audio: AudioQueue,
    /// Where the drives' noises were last filled in while sound DMA was off.
    noise_fill_tick: u64,
    pub sound_bytes_output: u64,
    pub sound_bytes_non_silent: u64,
    pub sound_hash: u64,

    /// When set, every register write is recorded with the frame and raster
    /// line it landed on (diagnostics; off by default).
    pub register_log: Option<RingBuffer<String>>,
}

static LOG_TABLE: LazyLock<[f32; 256]> = LazyLock::new(|| {
    // VIDC 8-bit logarithmic format: bit 0 sign (1 = negative),
    // bits 7-5 chord, bits 4-1 step.
    std::array::from_fn(|b| {
        let magnitude = b >> 1;
        let (chord, step) = (magnitude >> 4, magnitude & 15);
        let linear = (((16 + step) << chord) - 16) as f32 / 4032.0;
        if b & 1 != 0 { -linear } else { linear }
    })
});

fn rgb(v: u32) -> u32 {
    let (r, g, b) = (v & 0xF, (v >> 4) & 0xF, (v >> 8) & 0xF);
    BLACK | (r * 17) << 16 | (g * 17) << 8 | b * 17
}

impl Default for Vidc {
    fn default() -> Self {
        Self::new()
    }
}

impl Vidc {
    pub fn new() -> Self {
        Vidc {
            palette: [0; 16],
            border: 0,
            cursor_palette: [0; 4],
            stereo: [4; 8],
            h: Timing::default(),
            v: Timing::default(),
            sfr: 0,
            control: 0,
            display_colours: [BLACK; 256],
            border_colour: BLACK,
            cursor_colours: [BLACK; 4],
            raster: 0,
            frame_width: 0,
            frame_height: 0,
            frame_buffer: Vec::new(),
            frame_left: 0,
            frame_top: 0,
            frame_count: 0,
            last_frame: VideoFrame::blank(),
            line_bytes: Box::new([0; 4096]),
            base_clock_hz: 24_000_000,
            audio: AudioQueue::default(),
            noise_fill_tick: 0,
            sound_bytes_output: 0,
            sound_bytes_non_silent: 0,
            sound_hash: FNV_OFFSET,
            register_log: None,
        }
    }

    pub fn power_on(&mut self, board: &mut Board) {
        self.raster = 0;
        board.after(Slot::VideoLine, self.line_ticks());
    }

    // MARK: Register writes

    pub fn write_register(&mut self, v: u32, memc: &mut Memc, board: &mut Board) {
        let reg = (v >> 24) & 0xFC;
        let data = v & 0x00FF_FFFF;
        self.log_ioc_events(board);
        if let Some(log) = &mut self.register_log {
            log.append(format!("frame {} line {} reg {reg:02X} = {data:06X}", self.frame_count, self.raster));
        }
        match reg {
            0x00..=0x3C => {
                self.palette[(reg >> 2) as usize] = data & 0x1FFF;
                self.rebuild_display_colour((reg >> 2) as usize);
            }
            0x40 => {
                self.border = data & 0x1FFF;
                self.border_colour = rgb(self.border);
            }
            0x44..=0x4C => {
                let i = ((reg - 0x40) >> 2) as usize;
                self.cursor_palette[i] = data & 0x1FFF;
                self.cursor_colours[i] = rgb(self.cursor_palette[i]);
            }
            0x60..=0x7C => {
                // 0x60 is channel 7; 0x64-0x7C are channels 0-6.
                let i = if reg == 0x60 { 7 } else { (reg - 0x64) >> 2 };
                self.stereo[i as usize] = (data & 7) as u8;
            }
            0x80..=0x9C => *self.h.register(reg >> 2) = data,
            0xA0..=0xBC => *self.v.register(reg >> 2) = data,
            0xC0 => {
                memc.sound_log.append((board.now(), SoundWrite::Frequency(data)));
                self.sfr = data;
                self.sound_dma_enable_changed(memc, board);
            }
            0xE0 => {
                let old = self.bpp_code();
                self.control = data;
                if self.bpp_code() != old {
                    (0..16).for_each(|i| self.rebuild_display_colour(i));
                }
            }
            _ => board.log.append(format!("VIDC write reg {reg:02X} = {data:06X}")),
        }
    }

    fn rebuild_display_colour(&mut self, i: usize) {
        let d = self.palette[i];
        if self.bpp_code() == 3 {
            // 8 bpp: low nibble selects the palette entry, high nibble
            // directly drives R3, G2, G3 and B3.
            for hi in 0..16 {
                let l = (hi as u32) << 4;
                let t = ((l >> 7) & 1) << 11 | ((l >> 5) & 3) << 6 | ((l >> 4) & 1) << 3;
                self.display_colours[hi << 4 | i] = rgb(t | d & 0x737);
            }
        } else {
            self.display_colours[i] = rgb(d);
        }
    }

    // MARK: Derived timing

    pub fn bpp_code(&self) -> usize {
        ((self.control >> 2) & 3) as usize
    }
    pub fn bits_per_pixel(&self) -> i64 {
        1 << self.bpp_code()
    }
    pub fn pixel_clock_mhz(&self) -> i64 {
        [8, 12, 16, 24][(self.control & 3) as usize]
    }
    pub(crate) fn h_cycle_pixels(&self) -> i64 {
        2 * (field(self.h.cycle) + 1)
    }
    pub(crate) fn h_border_start(&self) -> i64 {
        2 * field(self.h.border_start) + 1
    }
    pub(crate) fn h_border_end(&self) -> i64 {
        2 * field(self.h.border_end) + 1
    }
    fn display_offset(&self) -> i64 {
        [19, 11, 7, 5][self.bpp_code()]
    }
    pub(crate) fn h_display_start(&self) -> i64 {
        2 * field(self.h.display_start) + self.display_offset()
    }
    pub(crate) fn h_display_end(&self) -> i64 {
        2 * field(self.h.display_end) + self.display_offset()
    }
    pub(crate) fn h_cursor_start(&self) -> i64 {
        ((self.h.cursor_start >> 13) & 0x7FF) as i64 + 6
    }
    pub(crate) fn v_cycle(&self) -> i64 {
        field(self.v.cycle) + 1
    }
    pub(crate) fn v_border_start(&self) -> i64 {
        field(self.v.border_start) + 1
    }
    pub(crate) fn v_border_end(&self) -> i64 {
        field(self.v.border_end) + 1
    }
    pub(crate) fn v_display_start(&self) -> i64 {
        field(self.v.display_start) + 1
    }
    pub(crate) fn v_display_end(&self) -> i64 {
        field(self.v.display_end) + 1
    }
    pub(crate) fn v_cursor_start(&self) -> i64 {
        field(self.v.cursor_start) + 1
    }
    pub(crate) fn v_cursor_end(&self) -> i64 {
        field(self.v.last) + 1
    }

    fn half_ticks_per_pixel(&self) -> u64 {
        [6, 4, 3, 2][(self.control & 3) as usize]
    }

    /// `pixels` in 24 MHz ticks.
    fn pixel_ticks(&self, pixels: u64) -> u64 {
        pixels * self.half_ticks_per_pixel() * 12_000_000 / self.base_clock_hz
    }

    /// Line duration in 24 MHz ticks.
    pub fn line_ticks(&self) -> u64 {
        let pixels = if self.h.cycle == 0 { 1024 } else { self.h_cycle_pixels() as u64 };
        self.pixel_ticks(pixels).max(64)
    }

    /// Whether horizontal sync is being output (the line's first HSWR pixels).
    pub fn horizontal_sync_active(&self, board: &Board) -> bool {
        let next = board.sched.due_time(Slot::VideoLine);
        if next == u64::MAX {
            return false;
        }
        let position = board.now().wrapping_add(self.line_ticks()).wrapping_sub(next);
        position < self.pixel_ticks(2 * field(self.h.sync_width) as u64 + 1)
    }

    // MARK: Line generation

    /// Puts what the IOC's done since in the register log, when both are
    /// being recorded.
    pub fn log_ioc_events(&mut self, board: &mut Board) {
        if let (Some(trace), Some(log)) = (&mut board.ioc_trace, &mut self.register_log) {
            for (pc, event) in trace.drain(..) {
                log.append(format!("frame {} line {} pc {pc:08X} {event}", self.frame_count, self.raster));
            }
        }
    }

    /// The next raster line. Returns whether it completed the frame.
    pub fn line_event(&mut self, memc: &mut Memc, board: &mut Board) -> bool {
        self.log_ioc_events(board);
        let mut total = self.v_cycle();
        if self.v.cycle == 0 || total < 8 {
            total = 313;
        }

        if self.raster == self.v_display_start() {
            memc.vptr = memc.vinit;
            memc.cptr = memc.cinit;
            board.set_flyback(false);
        }
        if self.raster == self.v_display_end() {
            board.set_flyback(true);
        }

        if self.raster == 0 {
            self.begin_frame();
        }
        self.render_line(self.raster, memc, board);

        self.log_ioc_events(board);
        self.raster += 1;
        let ended = self.raster >= total;
        if ended {
            self.end_frame(board);
            self.raster = 0;
        }
        let next = board.sched.firing_time.wrapping_add(self.line_ticks());
        board.sched.schedule_at(Slot::VideoLine, next);
        ended
    }

    fn begin_frame(&mut self) {
        let (left, right) = (self.h_border_start(), self.h_border_end());
        let (top, bottom) = (self.v_border_start(), self.v_border_end());
        let (mut w, mut h) = (right - left, bottom - top);
        if w <= 0 || h <= 0 || w > 2048 || h > 1024 {
            (w, h) = (0, 0);
        }
        self.frame_left = left;
        self.frame_top = top;
        let (w, h) = (w as usize, h as usize);
        if w != self.frame_width || h != self.frame_height {
            self.frame_width = w;
            self.frame_height = h;
            self.frame_buffer = vec![BLACK; w * h];
        }
    }

    fn end_frame(&mut self, board: &mut Board) {
        self.frame_count = self.frame_count.wrapping_add(1);
        self.fill_drive_noises(board);
        let (pixel_clock_mhz, bits_per_pixel) = (self.pixel_clock_mhz(), self.bits_per_pixel());
        let display_area = self.display_area();
        let scale_y = if self.v_cycle() < 400 { 2 } else { 1 };
        let f = &mut self.last_frame;
        f.frame_number = self.frame_count;
        f.pixel_clock_mhz = pixel_clock_mhz;
        f.bits_per_pixel = bits_per_pixel;
        f.pixels.clear();
        if self.frame_width > 0 && self.frame_height > 0 {
            f.width = self.frame_width;
            f.height = self.frame_height;
            f.pixels.extend_from_slice(&self.frame_buffer);
            f.scale_x = if pixel_clock_mhz <= 8 { 2 } else { 1 };
            f.scale_y = scale_y;
            f.display_area = display_area;
        } else {
            (f.width, f.height, f.scale_x, f.scale_y) = (1, 1, 1, 1);
            f.pixels.push(BLACK);
            f.display_area = None;
        }
    }

    /// The display area within the frame, clipped to it.
    fn display_area(&self) -> Option<Area> {
        let x0 = (self.h_display_start() - self.frame_left).max(0);
        let x1 = (self.h_display_end() - self.frame_left).min(self.frame_width as i64);
        let y0 = (self.v_display_start() - self.frame_top).max(0);
        let y1 = (self.v_display_end() - self.frame_top).min(self.frame_height as i64);
        (x1 > x0 && y1 > y0).then_some(Area { x: x0, y: y0, width: x1 - x0, height: y1 - y0 })
    }

    fn render_line(&mut self, y: i64, memc: &mut Memc, board: &mut Board) {
        let in_display = y >= self.v_display_start() && y < self.v_display_end();
        let start = self.h_display_start();
        let display_pixels = (self.h_display_end() - start).max(0) as usize;

        // Video DMA for this line (consumes RAM bandwidth even if not visible).
        let mut fetched = false;
        if in_display && memc.video_dma_enabled && display_pixels > 0 {
            let bytes = ((display_pixels << self.bpp_code()).div_ceil(8)).min(4096);
            let mut p = memc.vptr;
            for block in self.line_bytes[..bytes.next_multiple_of(16)].chunks_exact_mut(16) {
                for (i, word) in block.chunks_exact_mut(4).enumerate() {
                    word.copy_from_slice(&memc.dma_word(p.wrapping_add(i as u32 * 4)).to_le_bytes());
                }
                p = if p == memc.vend { memc.vstart } else { p.wrapping_add(16) };
            }
            memc.vptr = p;
            fetched = true;
            // DMA steals memory cycles from the CPU: 1N + 3S per 16 bytes.
            board.charge(bytes.div_ceil(16) as u64 * DMA_BLOCK);
        }

        // Cursor DMA: 8 bytes (32 pixels, 2 bpp) per cursor line.
        let in_cursor = y >= self.v_cursor_start() && y < self.v_cursor_end() && in_display;
        let mut cursor = 0u64;
        if in_cursor && memc.video_dma_enabled {
            cursor = memc.dma_word(memc.cptr) as u64 | (memc.dma_word(memc.cptr.wrapping_add(4)) as u64) << 32;
            memc.cptr = memc.cptr.wrapping_add(8);
        }

        let width = self.frame_width;
        let row = y - self.frame_top;
        if width == 0 || row < 0 || row >= self.frame_height as i64 {
            return;
        }
        let (shift, cursor_left) = (self.bpp_code(), self.h_cursor_start() - self.frame_left);
        let row = &mut self.frame_buffer[row as usize * width..][..width];
        row.fill(self.border_colour);
        if in_display {
            // The display's pixels that fall in the frame.
            let offset = start - self.frame_left;
            let first = offset.clamp(0, width as i64) as usize;
            let last = (offset + display_pixels as i64).clamp(first as i64, width as i64) as usize;
            let skip = (-offset).max(0) as usize;
            let row = &mut row[first..last];
            let colours = &self.display_colours;
            let source = &self.line_bytes;
            if !fetched {
                row.fill(colours[0]);
            } else if shift == 3 {
                for (i, c) in row.iter_mut().enumerate() {
                    *c = colours[source[(skip + i) & 4095] as usize];
                }
            } else {
                let mask = (1u8 << (1 << shift)) - 1;
                for (i, c) in row.iter_mut().enumerate() {
                    let bit = (skip + i) << shift;
                    *c = colours[(source[(bit >> 3) & 4095] >> (bit & 7) & mask) as usize];
                }
            }
        }
        if cursor != 0 {
            for i in 0..32 {
                let v = (cursor >> (i * 2) & 3) as usize;
                let x = cursor_left + i;
                if v != 0 && x >= 0 && x < width as i64 {
                    row[x as usize] = self.cursor_colours[v];
                }
            }
        }
    }

    // MARK: Sound

    /// Byte period in ticks (VIDC: SFR+2 µs per byte, 24 MHz clock).
    fn sound_byte_ticks(&self) -> u64 {
        clock::microseconds((self.sfr & 0xFF) as u64 + 2)
    }

    pub fn sound_dma_enable_changed(&mut self, memc: &Memc, board: &mut Board) {
        if memc.sound_dma_enabled && self.sfr & 0x100 != 0 {
            if !board.sched.is_scheduled(Slot::Sound) {
                board.after(Slot::Sound, self.sound_byte_ticks() * 16);
            }
        } else {
            board.sched.cancel(Slot::Sound);
        }
    }

    pub fn sound_event(&mut self, memc: &mut Memc, board: &mut Board) {
        if !memc.sound_dma_enabled {
            return;
        }
        let rate = 1_000_000.0 / ((self.sfr & 0xFF) + 2) as f64;
        for w in 0..4 {
            let word = memc.dma_word(memc.sptr.wrapping_add(w * 4));
            for (b, byte) in word.to_le_bytes().into_iter().enumerate() {
                self.sound_hash = fnv(self.sound_hash, byte as u64);
                if byte > 1 {
                    self.sound_bytes_non_silent = self.sound_bytes_non_silent.wrapping_add(1);
                }
                if self.audio.enabled {
                    let s = LOG_TABLE[byte as usize];
                    let position = self.stereo[(w as usize * 4 + b) & 7] as f32;
                    let right_gain = if position == 0.0 { 0.5 } else { (position - 1.0) / 6.0 };
                    let noise = board.noises.next(rate);
                    self.audio.push(s * (1.0 - right_gain) + noise, s * right_gain + noise, rate);
                }
            }
        }
        self.sound_bytes_output = self.sound_bytes_output.wrapping_add(16);
        board.charge(DMA_BLOCK);
        memc.advance_sound_pointer(&mut board.ioc);
        let next = board.sched.firing_time.wrapping_add(self.sound_byte_ticks() * 16);
        board.sched.schedule_at(Slot::Sound, next);
    }

    /// With sound DMA off there are no samples to mix the drives' noises
    /// into, so they're sent on their own, a frame's worth at a time.
    fn fill_drive_noises(&mut self, board: &mut Board) {
        let now = board.now();
        let since = now.wrapping_sub(std::mem::replace(&mut self.noise_fill_tick, now));
        if board.sched.is_scheduled(Slot::Sound) || board.noises.is_quiet() || !self.audio.enabled {
            return;
        }
        let rate = 20_000.0;
        let count = ((since as f64 * rate / clock::TICKS_PER_SECOND as f64) as usize).min(2_000);
        for _ in 0..count {
            let noise = board.noises.next(rate);
            self.audio.push(noise, noise, rate);
        }
    }

    // MARK: Diagnostics

    /// The pointer's hotspot in frame pixels (top left of the hardware
    /// cursor, relative to the published frame), for scripted input.
    pub fn pointer_position(&self) -> (i64, i64) {
        (self.h_cursor_start() - self.frame_left, self.v_cursor_start() - self.frame_top)
    }

    /// Where the pointer points, in frame pixels: the leftmost visible pixel
    /// of its top visible row (an arrow's tip, a hand's fingertip). RISC OS
    /// pads its pointer images, so this is often well inside
    /// `pointer_position`, which is the image's top-left corner.
    pub fn pointer_hotspot(&self, memc: &Memc) -> (i64, i64) {
        self.pointer_tip(memc)
            .map_or_else(|| self.pointer_position(), |(x, y)| (x - self.frame_left, y - self.frame_top))
    }

    /// Whether the pointer is on the screen: some of it drawn, its tip in
    /// the display area. Programs turn it off by giving it no rows or a
    /// blank image, or by moving it away.
    pub fn pointer_shown(&self, memc: &Memc) -> bool {
        self.pointer_tip(memc).is_some_and(|(x, y)| {
            (self.h_display_start()..self.h_display_end()).contains(&x)
                && (self.v_display_start()..self.v_display_end()).contains(&y)
        })
    }

    /// The pointer's first visible pixel, in VIDC's coordinates.
    fn pointer_tip(&self, memc: &Memc) -> Option<(i64, i64)> {
        let rows = (self.v_cursor_end() - self.v_cursor_start()).clamp(0, 64);
        for row in 0..rows {
            let address = memc.cinit.wrapping_add(row as u32 * 8);
            let bits = memc.dma_word(address) as u64 | (memc.dma_word(address.wrapping_add(4)) as u64) << 32;
            if bits != 0 {
                return Some((self.h_cursor_start() + (bits.trailing_zeros() / 2) as i64, self.v_cursor_start() + row));
            }
        }
        None
    }

    pub fn sound_summary(&self, memc: &Memc, board: &Board) -> Vec<(&'static str, String)> {
        let hex = |v: u32| format!("0x{v:08X}");
        let log: Vec<String> = memc.sound_log.last(24).map(|(t, w)| w.describe(*t)).collect();
        vec![
            ("sfr", format!("{:03X}", self.sfr)),
            ("bytesOutput", self.sound_bytes_output.to_string()),
            ("nonSilent", self.sound_bytes_non_silent.to_string()),
            ("hash", format!("{:016X}", self.sound_hash)),
            ("stereo", self.stereo.map(|s| s.to_string()).join(",")),
            ("scheduled", board.sched.is_scheduled(Slot::Sound).to_string()),
            ("sptr", hex(memc.sptr)),
            ("sendCurrent", hex(memc.send_current)),
            ("sstart", hex(memc.sstart)),
            ("registerLog", log.join(" | ")),
        ]
    }

    pub fn timing_summary(&self) -> Vec<(&'static str, i64)> {
        vec![
            ("hCycle", self.h_cycle_pixels()),
            ("hBorderStart", self.h_border_start()),
            ("hBorderEnd", self.h_border_end()),
            ("hDisplayStart", self.h_display_start()),
            ("hDisplayEnd", self.h_display_end()),
            ("vCycle", self.v_cycle()),
            ("vBorderStart", self.v_border_start()),
            ("vBorderEnd", self.v_border_end()),
            ("vDisplayStart", self.v_display_start()),
            ("vDisplayEnd", self.v_display_end()),
            ("bpp", self.bits_per_pixel()),
            ("pixelClockMHz", self.pixel_clock_mhz()),
            ("cursorX", self.h_cursor_start()),
            ("cursorYStart", self.v_cursor_start()),
            ("cursorYEnd", self.v_cursor_end()),
        ]
    }

    /// Where the current frame starts, in the beam's pixels and lines.
    pub(crate) fn frame_origin(&self) -> (i64, i64) {
        (self.frame_left, self.frame_top)
    }

    // MARK: Snapshot state

    pub fn save(&self, w: &mut Writer) {
        w.u32s(&self.palette);
        w.u32(self.border);
        w.u32s(&self.cursor_palette);
        w.data(&self.stereo);
        for mut t in [self.h, self.v] {
            (0..8).for_each(|i| w.u32(*t.register(i)));
        }
        w.u32(self.sfr);
        w.u32(self.control);
        w.i64(self.raster);
        w.u64(0); // once a fraction of a tick
        w.i64(self.frame_width as i64);
        w.i64(self.frame_height as i64);
        w.i64(self.frame_left);
        w.i64(self.frame_top);
        w.u32s(&self.frame_buffer);
        w.u64(self.frame_count);
        let f = &self.last_frame;
        w.i64(f.width as i64);
        w.i64(f.height as i64);
        w.u32s(&f.pixels);
        w.u64(f.frame_number);
        for v in [f.scale_x, f.scale_y, f.pixel_clock_mhz, f.bits_per_pixel] {
            w.i64(v);
        }
        w.u64(self.sound_bytes_output);
        w.u64(self.sound_bytes_non_silent);
        w.u64(self.sound_hash);
    }

    pub fn load(&mut self, r: &mut Reader) -> StateResult<()> {
        self.palette.copy_from_slice(&r.u32s(Some(16))?);
        self.border = r.u32()?;
        self.cursor_palette.copy_from_slice(&r.u32s(Some(4))?);
        let Ok(stereo) = r.data(8)?.try_into() else { return corrupt("stereo image registers") };
        self.stereo = stereo;
        for t in [&mut self.h, &mut self.v] {
            for i in 0..8 {
                *t.register(i) = r.u32()?;
            }
        }
        self.sfr = r.u32()?;
        self.control = r.u32()?;
        self.raster = r.i64()?;
        r.u64()?;
        let size = |v: i64| usize::try_from(v).ok().filter(|v| *v <= 4096);
        let (w, h) = (size(r.i64()?), size(r.i64()?));
        self.frame_left = r.i64()?;
        self.frame_top = r.i64()?;
        self.frame_buffer = r.u32s(None)?;
        let (Some(w), Some(h)) = (w, h) else { return corrupt("frame buffer size") };
        if self.frame_buffer.len() != w * h {
            return corrupt("frame buffer size");
        }
        self.frame_width = w;
        self.frame_height = h;
        self.frame_count = r.u64()?;
        let (w, h) = (size(r.i64()?), size(r.i64()?));
        let pixels = r.u32s(None)?;
        let frame_number = r.u64()?;
        let (scale_x, scale_y, pixel_clock_mhz, bits_per_pixel) = (r.i64()?, r.i64()?, r.i64()?, r.i64()?);
        let (Some(width), Some(height)) = (w, h) else { return corrupt("last frame size") };
        if pixels.len() != width * height {
            return corrupt("last frame size");
        }
        let display_area =
            if width == self.frame_width && height == self.frame_height { self.display_area() } else { None };
        self.last_frame = VideoFrame {
            width,
            height,
            pixels,
            frame_number,
            scale_x,
            scale_y,
            pixel_clock_mhz,
            bits_per_pixel,
            display_area,
        };
        self.sound_bytes_output = r.u64()?;
        self.sound_bytes_non_silent = r.u64()?;
        self.sound_hash = r.u64()?;
        // Derived lookup tables.
        (0..16).for_each(|i| self.rebuild_display_colour(i));
        self.border_colour = rgb(self.border);
        self.cursor_colours = self.cursor_palette.map(rgb);
        Ok(())
    }
}
