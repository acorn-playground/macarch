//! The AT (IDE) task file in the 82C711 of the A5000, A4000 and A3020, with
//! up to two drives. Programmed I/O only, as RISC OS 3.1's ADFS uses it:
//! the data port is 16 bits wide (IOC bank 1 +&7C0), the other registers
//! are bytes at PC port addresses &1F1-&1F7 and &3F6. INTRQ drives IOC IRQ B
//! bit 3. Drives use 512-byte sectors in CHS order, addressed through the
//! geometry the host sets with Initialise Device Parameters (or the drive's
//! own until it does).

use crate::arm::clock;
use crate::board::Board;
use crate::ioc::irq_b;
use crate::scheduler::Slot;
use crate::state::{ReadIndex, Reader, StateResult, Writer};
use arc_media::hard_disc::{HardDiscImage, SharedHardDisc};

/// Status bits.
mod st {
    pub const BUSY: u8 = 0x80;
    pub const READY: u8 = 0x40;
    pub const SEEK_COMPLETE: u8 = 0x10;
    pub const DATA_REQUEST: u8 = 0x08;
    pub const ERROR: u8 = 0x01;
    pub const IDLE: u8 = READY | SEEK_COMPLETE;
}

/// Error bits.
mod err {
    pub const ABORTED: u8 = 0x04;
    pub const ID_NOT_FOUND: u8 = 0x10;
}

const SECTOR_TIME: u64 = clock::microseconds(200);
const COMMAND_TIME: u64 = clock::microseconds(50);
const SECTOR: usize = 512;

pub struct Ide {
    pub drives: [Option<SharedHardDisc>; 2],

    features: u8,
    pub(crate) error: u8,
    sector_count: u8,
    pub(crate) sector_number: u8,
    cylinder_low: u8,
    cylinder_high: u8,
    drive_head: u8,
    pub status: u8,
    control: u8,
    interrupt_pending: bool,

    /// Logical geometry per drive (from Initialise Device Parameters).
    logical_heads: [i64; 2],
    logical_sectors: [i64; 2],

    buffer: Box<[u8; SECTOR]>,
    buffer_pointer: usize,
    pub(crate) command: u8,
    remaining: u32,
}

impl Ide {
    pub fn new(drives: [Option<SharedHardDisc>; 2]) -> Self {
        Ide {
            drives,
            features: 0,
            error: 0,
            sector_count: 0,
            sector_number: 0,
            cylinder_low: 0,
            cylinder_high: 0,
            drive_head: 0xA0,
            status: 0,
            control: 0,
            interrupt_pending: false,
            logical_heads: [0; 2],
            logical_sectors: [0; 2],
            buffer: Box::new([0; SECTOR]),
            buffer_pointer: 0,
            command: 0,
            remaining: 0,
        }
    }

    pub(crate) fn unit(&self) -> usize {
        (self.drive_head >> 4) as usize & 1
    }

    fn image(&self) -> Option<&SharedHardDisc> {
        self.drives[self.unit()].as_ref()
    }

    pub(crate) fn head(&self) -> i64 {
        (self.drive_head & 0x0F) as i64
    }

    pub fn reset(&mut self, board: &mut Board) {
        board.sched.cancel(Slot::Ide);
        self.error = 1; // diagnostic code: no error
        self.sector_count = 1;
        self.sector_number = 1;
        self.cylinder_low = 0;
        self.cylinder_high = 0;
        self.drive_head = 0xA0;
        self.status = if self.image().is_some() { st::IDLE } else { 0 };
        self.buffer_pointer = SECTOR;
        for (u, drive) in self.drives.iter().enumerate() {
            let g = drive.as_ref().map(|d| d.geometry());
            self.logical_heads[u] = g.map_or(0, |g| g.heads);
            self.logical_sectors[u] = g.map_or(0, |g| g.sectors_per_track);
        }
        self.set_interrupt(false, board);
    }

    fn set_interrupt(&mut self, on: bool, board: &mut Board) {
        self.interrupt_pending = on;
        board.ioc.set_irq_b(irq_b::HARD_DISC, on && self.control & 0x02 == 0);
    }

    // MARK: Bus (PC port numbers)

    pub fn read(&mut self, port: u32, board: &mut Board) -> u8 {
        match port {
            0x1F0 => self.read_data(board) as u8,
            0x1F1 => self.error,
            0x1F2 => self.sector_count,
            0x1F3 => self.sector_number,
            0x1F4 => self.cylinder_low,
            0x1F5 => self.cylinder_high,
            0x1F6 => self.drive_head,
            0x1F7 | 0x3F6 => {
                if port == 0x1F7 {
                    self.set_interrupt(false, board);
                }
                if self.image().is_none() { 0 } else { self.status }
            }
            _ => 0xFF,
        }
    }

    pub fn write(&mut self, port: u32, v: u8, board: &mut Board) {
        match port {
            0x1F0 => self.write_data(v as u16, board),
            0x1F1 => self.features = v,
            0x1F2 => self.sector_count = v,
            0x1F3 => self.sector_number = v,
            0x1F4 => self.cylinder_low = v,
            0x1F5 => self.cylinder_high = v,
            0x1F6 => self.drive_head = v | 0xA0,
            0x1F7 => self.start(v, board),
            0x3F6 => {
                if v & 0x04 != 0 && self.control & 0x04 == 0 {
                    self.reset(board);
                }
                self.control = v;
                self.set_interrupt(self.interrupt_pending, board);
            }
            _ => {}
        }
    }

    fn transferring(&self) -> bool {
        self.status & st::DATA_REQUEST != 0 && self.buffer_pointer < SECTOR
    }

    /// The 16-bit data port: two bytes per access, first byte in D0-7.
    pub fn read_data(&mut self, board: &mut Board) -> u16 {
        if !self.transferring() {
            return 0xFFFF;
        }
        let p = self.buffer_pointer;
        let v = u16::from_le_bytes([self.buffer[p], self.buffer[p + 1]]);
        self.buffer_pointer += 2;
        if self.buffer_pointer == SECTOR {
            self.buffer_emptied(board);
        }
        v
    }

    pub fn write_data(&mut self, v: u16, board: &mut Board) {
        if !self.transferring() {
            return;
        }
        let p = self.buffer_pointer;
        self.buffer[p..p + 2].copy_from_slice(&v.to_le_bytes());
        self.buffer_pointer += 2;
        if self.buffer_pointer == SECTOR {
            self.buffer_filled(board);
        }
    }

    // MARK: Commands

    pub(crate) fn cylinder(&self) -> i64 {
        u16::from_be_bytes([self.cylinder_high, self.cylinder_low]) as i64
    }

    /// The current task-file address as a physical sector (cylinder, head,
    /// sector), or `None`.
    fn current_sector(&self) -> Option<(i64, i64, i64)> {
        let g = self.image()?.geometry();
        let (heads, spt) = (self.logical_heads[self.unit()], self.logical_sectors[self.unit()]);
        let s = self.sector_number as i64;
        if s < 1 || s > spt || self.head() >= heads {
            return None;
        }
        let lba = (self.cylinder() * heads + self.head()) * spt + s - 1;
        if lba >= g.sector_count() {
            return None;
        }
        Some((lba / (g.heads * g.sectors_per_track), lba / g.sectors_per_track % g.heads, lba % g.sectors_per_track))
    }

    /// Steps the task file to the next sector (sector, then head, then cylinder).
    fn advance(&mut self) {
        let (heads, spt) = (self.logical_heads[self.unit()], self.logical_sectors[self.unit()]);
        if (self.sector_number as i64) < spt {
            self.sector_number += 1;
            return;
        }
        self.sector_number = 1;
        if self.head() + 1 < heads {
            self.drive_head = self.drive_head & 0xF0 | (self.drive_head + 1) & 0x0F;
        } else {
            self.drive_head &= 0xF0;
            [self.cylinder_high, self.cylinder_low] = (self.cylinder() as u16).wrapping_add(1).to_be_bytes();
        }
    }

    fn start(&mut self, code: u8, board: &mut Board) {
        if self.image().is_none() {
            return;
        }
        board.log.append(format!(
            "IDE command {code:02X} drive {} CHS {}/{}/{} count {}",
            self.unit(),
            self.cylinder(),
            self.head(),
            self.sector_number,
            self.sector_count
        ));
        self.command = code;
        self.error = 0;
        self.set_interrupt(false, board);
        self.remaining = if self.sector_count == 0 { 256 } else { self.sector_count as u32 };
        self.status = st::BUSY;
        board.after(Slot::Ide, COMMAND_TIME);
    }

    fn finish(&mut self, error: u8, board: &mut Board) {
        self.error = error;
        self.status = st::IDLE | if error != 0 { st::ERROR } else { 0 };
        self.set_interrupt(true, board);
    }

    /// The buffer's ready for the host to fill or empty.
    fn request_data(&mut self) {
        self.buffer_pointer = 0;
        self.status = st::IDLE | st::DATA_REQUEST;
    }

    pub fn event(&mut self, board: &mut Board) {
        let Some(image) = self.image().cloned() else { return };
        match self.command {
            0x20 | 0x21 => {
                // Read Sectors
                match self.current_sector().and_then(|(c, h, s)| image.read(c, h, s)) {
                    Some(data) => {
                        self.fill_buffer(&data);
                        self.request_data();
                        self.set_interrupt(true, board);
                    }
                    None => self.finish(err::ID_NOT_FOUND, board),
                }
            }
            // Write Sectors: ask for the first sector's data. Format Track:
            // a sector's worth of interleave table, then blank sectors.
            0x30 | 0x31 | 0x50 => self.request_data(),
            0x40 | 0x41 => {
                // Read Verify
                for _ in 0..self.remaining {
                    if self.current_sector().is_none() {
                        self.finish(err::ID_NOT_FOUND, board);
                        return;
                    }
                    self.advance();
                }
                self.finish(0, board);
            }
            0x10..=0x1F => {
                // Recalibrate
                self.cylinder_low = 0;
                self.cylinder_high = 0;
                self.finish(0, board);
            }
            0x70..=0x7F => {
                // Seek
                let reachable = self.cylinder() < image.geometry().cylinders;
                self.finish(if reachable { 0 } else { err::ID_NOT_FOUND }, board);
            }
            0x90 => {
                // Execute Device Diagnostic
                self.error = 1;
                self.status = st::IDLE;
                self.set_interrupt(true, board);
            }
            0x91 => {
                // Initialise Device Parameters
                self.logical_heads[self.unit()] = self.head() + 1;
                self.logical_sectors[self.unit()] = self.sector_count as i64;
                self.finish(0, board);
            }
            0xEC => {
                // Identify Device
                self.fill_buffer(&identify(&image));
                self.request_data();
                self.set_interrupt(true, board);
            }
            // power management, set features, set multiple
            0xE0..=0xE5 | 0xEF | 0xC6 => self.finish(0, board),
            _ => self.finish(err::ABORTED, board),
        }
    }

    fn fill_buffer(&mut self, data: &[u8]) {
        let n = data.len().min(SECTOR);
        self.buffer[..n].copy_from_slice(&data[..n]);
    }

    /// The host has read the whole buffer.
    fn buffer_emptied(&mut self, board: &mut Board) {
        self.status = st::IDLE;
        if self.command != 0x20 && self.command != 0x21 {
            return;
        }
        self.remaining = self.remaining.wrapping_sub(1);
        self.advance();
        if self.remaining != 0 {
            self.status = st::BUSY;
            board.after(Slot::Ide, SECTOR_TIME);
        }
    }

    /// The host has written a whole sector.
    fn buffer_filled(&mut self, board: &mut Board) {
        let Some(image) = self.image().cloned() else { return };
        self.status = st::BUSY;
        if self.command == 0x50 {
            // Format: every sector of the addressed track becomes blank.
            let blank = vec![0; image.geometry().sector_size as usize];
            let spt = self.logical_sectors[self.unit()];
            self.sector_number = 1;
            for _ in 0..spt.max(1) {
                if let Some((c, h, s)) = self.current_sector() {
                    image.write(c, h, s, &blank);
                }
                if (self.sector_number as i64) < spt {
                    self.sector_number += 1;
                }
            }
            self.finish(0, board);
            return;
        }
        if !self.current_sector().is_some_and(|(c, h, s)| image.write(c, h, s, &self.buffer[..])) {
            self.finish(err::ID_NOT_FOUND, board);
            return;
        }
        self.remaining = self.remaining.wrapping_sub(1);
        self.advance();
        if self.remaining == 0 {
            self.finish(0, board);
        } else {
            self.request_data();
            self.set_interrupt(true, board);
        }
    }

    // MARK: Snapshot

    pub fn save(&self, w: &mut Writer) {
        for v in [
            self.features,
            self.error,
            self.sector_count,
            self.sector_number,
            self.cylinder_low,
            self.cylinder_high,
            self.drive_head,
            self.status,
            self.control,
            self.command,
        ] {
            w.u8(v);
        }
        w.bool(self.interrupt_pending);
        for v in self.logical_heads.into_iter().chain(self.logical_sectors) {
            w.u32(v as u32);
        }
        w.u32(self.buffer_pointer as u32);
        w.u32(self.remaining);
        w.raw(&self.buffer[..]);
    }

    pub fn load(&mut self, r: &mut Reader) -> StateResult<()> {
        for v in [
            &mut self.features,
            &mut self.error,
            &mut self.sector_count,
            &mut self.sector_number,
            &mut self.cylinder_low,
            &mut self.cylinder_high,
            &mut self.drive_head,
            &mut self.status,
            &mut self.control,
            &mut self.command,
        ] {
            *v = r.u8()?;
        }
        self.interrupt_pending = r.bool()?;
        for v in self.logical_heads.iter_mut().chain(&mut self.logical_sectors) {
            *v = r.index32(0xFFFF, "drive geometry")? as i64;
        }
        self.buffer_pointer = r.index32(SECTOR, "IDE buffer index")? & !1;
        self.remaining = r.index32(256, "IDE sector count")? as u32;
        r.raw_into(&mut self.buffer[..])
    }
}

/// The IDENTIFY DEVICE block: geometry, capacity and model name.
fn identify(image: &HardDiscImage) -> Vec<u8> {
    let mut w = [0u16; 256];
    let g = image.geometry();
    let (cylinders, heads, spt) = (g.cylinders as u16, g.heads as u16, g.sectors_per_track as u16);
    w[0] = 0x0040; // fixed drive
    w[1] = cylinders;
    w[3] = heads;
    w[4] = spt.wrapping_mul(512);
    w[5] = 512;
    w[6] = spt;
    let mut text = |s: &str, first: usize, words: usize| {
        let padded = s.bytes().chain(std::iter::repeat(b' ')).take(words * 2).collect::<Vec<_>>();
        for (to, from) in w[first..].iter_mut().zip(padded.chunks_exact(2)) {
            *to = u16::from_be_bytes([from[0], from[1]]);
        }
    };
    text("MACARCH0001", 10, 10);
    text("1.0", 23, 4);
    text("MacArch IDE hard disc", 27, 20);
    w[47] = 0x8001;
    w[49] = 0x0000; // no DMA, no LBA
    w[54] = cylinders;
    w[55] = heads;
    w[56] = spt;
    let sectors = g.sector_count() as u32;
    w[57] = sectors as u16;
    w[58] = (sectors >> 16) as u16;
    w.into_iter().flat_map(u16::to_le_bytes).collect()
}
