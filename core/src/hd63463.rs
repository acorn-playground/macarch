//! Hitachi HD63463 hard disc controller, as fitted to the Archimedes 400
//! series for ST506 drives. Behaviour follows the Hitachi datasheet; the
//! Acorn wiring is:
//!
//!  * 16-bit bus in IOC bank 5: write +&00 command, +&04 parameters; read
//!    +&20 status (on D8-15), +&24 parameters. Parameters are big-endian.
//!  * ADFS selects DMA mode, but there is no DMA controller: DREQ is wired
//!    into the interrupt (IOC IRQ B bit 3, with the chip's own IRQ), and the
//!    handler moves each 256-byte sector with "DACK" accesses (read +&08/&0C,
//!    write +&28/&2C), two data bytes per word, first byte in D0-7.
//!  * Drives answer as units 1 and 2.
//!
//! Seeks complete at once; each sector takes about one 32nd of a 3600 rpm
//! revolution. Sector contents come from `HardDiscImage`s, addressed by the
//! logical cylinder, head and sector of each command (as standard formatting
//! writes them into the ID fields).

use crate::arm::clock;
use crate::board::Board;
use crate::ioc::irq_b;
use crate::scheduler::Slot;
use crate::state::{ReadIndex, Reader, StateResult, Writer};
use arc_media::hard_disc::SharedHardDisc;

/// Status register bits.
mod st {
    pub const BUSY: u8 = 0x80;
    pub const PARAMETER_REJECTION: u8 = 0x40;
    pub const COMMAND_END: u8 = 0x20;
    pub const SEEK_END: u8 = 0x10;
    pub const DRIVE_ERROR: u8 = 0x08;
    pub const ABNORMAL_END: u8 = 0x04;
}

/// Error codes (SSB).
mod err {
    pub const ABORT: u8 = 0x04;
    pub const INVALID_COMMAND: u8 = 0x08;
    pub const NOT_SPECIFIED: u8 = 0x10;
    pub const NOT_READY: u8 = 0x20;
    pub const INVALID_CYLINDER: u8 = 0x2C;
    pub const INVALID_HEAD: u8 = 0x3C;
    pub const TIME_OVER: u8 = 0x58;
}

const COMMAND_DELAY: u64 = clock::microseconds(100);
const SECTOR_TIME: u64 = clock::microseconds(520);
const SECTOR: usize = 256;

pub struct Hd63463 {
    /// Drive images for units 1 and 2.
    pub drives: [Option<SharedHardDisc>; 2],
    pub status: u8,
    pub(crate) ssb: u8,
    params: [u8; 16],
    /// Reading results and writing parameters move separate pointers (ADFS
    /// reads the SSB after an Abort, then writes the next parameters from
    /// the start); each command resets both.
    param_pointer: usize,
    write_pointer: usize,
    buffer: [u8; SECTOR],
    buffer_pointer: usize,
    pub data_request: bool,

    // Specify.
    pub(crate) specified: bool,
    om1: u8,
    cul: u8,
    /// The last cylinder, head and sector.
    pub(crate) nc: u32,
    pub(crate) nh: u32,
    pub(crate) ns: u32,

    pub(crate) cylinder: [u32; 4],

    // Command in progress.
    pub(crate) command: u8,
    unit: usize,
    physical_head: u32,
    logical_cylinder: u32,
    logical_head: u32,
    logical_sector: u32,
    remaining: u32,
    awaiting_first_data: bool,
}

/// A command's error code, for `fail`.
type Outcome<T = ()> = Result<T, u8>;

impl Hd63463 {
    pub fn new(drives: [Option<SharedHardDisc>; 2]) -> Self {
        Hd63463 {
            drives,
            status: 0,
            ssb: 0,
            params: [0; 16],
            param_pointer: 0,
            write_pointer: 0,
            buffer: [0; SECTOR],
            buffer_pointer: 0,
            data_request: false,
            specified: false,
            om1: 0,
            cul: 0,
            nc: 0,
            nh: 0,
            ns: 0,
            cylinder: [0; 4],
            command: 0,
            unit: 0,
            physical_head: 0,
            logical_cylinder: 0,
            logical_head: 0,
            logical_sector: 0,
            remaining: 0,
            awaiting_first_data: false,
        }
    }

    pub fn reset(&mut self, board: &mut Board) {
        self.status = 0;
        self.ssb = 0;
        self.param_pointer = 0;
        self.write_pointer = 0;
        self.buffer_pointer = 0;
        self.data_request = false;
        self.specified = false;
        self.om1 = 0;
        self.cul = 0;
        board.sched.cancel(Slot::HardDisc);
        self.update_interrupt(board);
    }

    fn image(&self, unit: usize) -> Option<&SharedHardDisc> {
        self.drives.get(unit.wrapping_sub(1))?.as_ref()
    }

    // MARK: Bus

    pub fn read(&mut self, reg: u32, board: &mut Board) -> u32 {
        match reg & 0x3C {
            0x20 => (self.status as u32) << 8,
            0x24 => {
                let p = self.param_pointer;
                if p >= 16 {
                    return 0xFFFF;
                }
                self.param_pointer += 2;
                u16::from_be_bytes([self.params[p], self.params[p + 1]]) as u32
            }
            0x08 | 0x0C => {
                let p = self.buffer_pointer;
                if !self.data_request || p >= SECTOR {
                    return 0xFFFF;
                }
                let v = u16::from_le_bytes([self.buffer[p], self.buffer[p + 1]]);
                self.moved_two(board);
                v as u32
            }
            _ => {
                board.log.append(format!("HDC read +{reg:02X}"));
                0xFFFF
            }
        }
    }

    pub fn write(&mut self, reg: u32, v: u16, board: &mut Board) {
        match reg & 0x3C {
            0x00 => self.start_command(v as u8, board),
            0x04 => {
                let p = self.write_pointer;
                if p < 16 {
                    self.params[p..p + 2].copy_from_slice(&v.to_be_bytes());
                    self.write_pointer += 2;
                }
            }
            0x28 | 0x2C => {
                let p = self.buffer_pointer;
                if self.data_request && p < SECTOR {
                    self.buffer[p..p + 2].copy_from_slice(&v.to_le_bytes());
                    self.moved_two(board);
                }
            }
            _ => board.log.append(format!("HDC write +{reg:02X} = {v:04X}")),
        }
    }

    /// The host has moved two bytes through DACK; perhaps the last of a
    /// buffer.
    fn moved_two(&mut self, board: &mut Board) {
        self.buffer_pointer += 2;
        if self.buffer_pointer == SECTOR {
            self.data_request = false;
            self.update_interrupt(board);
            board.after(Slot::HardDisc, SECTOR_TIME);
        }
    }

    fn update_interrupt(&self, board: &mut Board) {
        let pending = self.status & !self.om1 & (st::COMMAND_END | st::SEEK_END | st::DRIVE_ERROR) != 0;
        board.ioc.set_irq_b(irq_b::HARD_DISC, pending || self.data_request);
    }

    // MARK: Commands

    fn start_command(&mut self, code: u8, board: &mut Board) {
        if self.status & st::BUSY != 0 && code < 0xF0 {
            board.log.append(format!("HDC command {code:02X} while busy"));
            return;
        }
        let params: Vec<String> = self.params[..8].iter().map(|b| format!("{b:02X}")).collect();
        board.log.append(format!("HDC command {code:02X} params {}", params.join(" ")));
        self.data_request = false;
        self.command = code;
        self.write_pointer = 0;
        self.param_pointer = 0;
        if code != 0x08 && code < 0xF0 {
            self.ssb = 0;
        }
        let outcome = match code {
            // Recall: back to idle. Polling on/off: seeks here have already ended.
            0x08 | 0x10 | 0x18 => {
                self.status = 0;
                Ok(())
            }
            0xE8 => {
                self.specify();
                Ok(())
            }
            0x28 => self.check_drive(),
            0xC0 | 0xC8 => self.seek(code == 0xC8),
            0x40 | 0x48 | 0x87 => self.begin_transfer(board),
            0xA3 => self.begin_format(board),
            0xF0..=0xFF => {
                // Abort
                board.sched.cancel(Slot::HardDisc);
                self.status = self.status & st::PARAMETER_REJECTION | st::COMMAND_END;
                self.ssb = err::ABORT;
                self.set_results(&[0, err::ABORT]);
                Ok(())
            }
            _ => Err(err::INVALID_COMMAND),
        };
        if let Err(e) = outcome {
            self.fail(e, board);
        }
        self.update_interrupt(board);
    }

    /// Results replace the parameter block, read back from its start.
    fn set_results(&mut self, results: &[u8]) {
        self.params = [0; 16];
        self.params[..results.len()].copy_from_slice(results);
        self.param_pointer = 0;
    }

    /// Error end: SSB, then the command's parameters as they stood.
    fn fail(&mut self, code: u8, board: &mut Board) {
        board.log.append(format!("HDC command {:02X} error {code:02X}", self.command));
        board.sched.cancel(Slot::HardDisc);
        self.ssb = code;
        self.data_request = false;
        self.status = st::ABNORMAL_END | st::COMMAND_END;
        let mut results = [0; 12];
        results[1] = code;
        results[2..].copy_from_slice(&self.params[..10]);
        self.set_results(&results);
        self.update_interrupt(board);
    }

    fn specify(&mut self) {
        let p = &self.params;
        self.om1 = p[1];
        self.cul = p[3];
        self.nc = u16::from_be_bytes([p[4] & 3, p[5]]) as u32;
        self.nh = p[6] as u32;
        self.ns = p[7] as u32;
        self.specified = true;
        self.status = st::PARAMETER_REJECTION;
        self.set_results(&[0, 0]);
    }

    /// Validates US for a drive command.
    fn select_unit(&mut self) -> Outcome {
        if !self.specified {
            return Err(err::NOT_SPECIFIED);
        }
        self.unit = self.params[0] as usize;
        if self.image(self.unit).is_none() || self.cul & (1 << self.unit) == 0 { Err(err::NOT_READY) } else { Ok(()) }
    }

    fn select_head(&mut self) -> Outcome {
        self.physical_head = self.params[1] as u32;
        if self.physical_head > self.nh { Err(err::INVALID_HEAD) } else { Ok(()) }
    }

    fn ready_units(&self) -> u8 {
        (1..=2).filter(|u| self.image(*u).is_some()).map(|u| 1 << u).sum::<u8>() & self.cul
    }

    fn check_drive(&mut self) -> Outcome {
        self.select_unit()?;
        let dst = 0xC0 | if self.cylinder[self.unit] == 0 { 0x20 } else { 0 }; // READY, SCP, TRK0
        self.status = 0;
        self.set_results(&[0, 0, self.unit as u8, 0, dst, 0]);
        Ok(())
    }

    fn seek(&mut self, recalibrate: bool) -> Outcome {
        self.select_unit()?;
        let target = if recalibrate { 0 } else { u16::from_be_bytes([self.params[2] & 3, self.params[3]]) as u32 };
        if target > self.nc {
            return Err(err::INVALID_CYLINDER);
        }
        self.cylinder[self.unit] = target;
        self.status = st::PARAMETER_REJECTION | st::COMMAND_END | st::SEEK_END;
        self.set_results(&[0, 0, self.unit as u8, self.ready_units()]);
        Ok(())
    }

    /// Read Data, Check Data, Write Data: US PHA LCAH LCAL LHA LSA SCNTH SCNTL.
    fn begin_transfer(&mut self, board: &mut Board) -> Outcome {
        self.select_unit()?;
        self.select_head()?;
        let p = &self.params;
        self.logical_cylinder = u16::from_be_bytes([p[2], p[3]]) as u32;
        self.logical_head = p[4] as u32;
        self.logical_sector = p[5] as u32;
        self.remaining = u16::from_be_bytes([p[6], p[7]]) as u32;
        self.begin(self.command == 0x87, board);
        Ok(())
    }

    /// Write Format: US PHA SCNTH SCNTL; the ID list arrives as data.
    fn begin_format(&mut self, board: &mut Board) -> Outcome {
        self.select_unit()?;
        self.select_head()?;
        self.logical_cylinder = self.cylinder[self.unit];
        self.logical_head = self.physical_head;
        self.logical_sector = 0;
        self.remaining = u16::from_be_bytes([self.params[2], self.params[3]]) as u32;
        self.begin(true, board);
        Ok(())
    }

    fn begin(&mut self, awaiting_first_data: bool, board: &mut Board) {
        self.status = st::PARAMETER_REJECTION | st::BUSY;
        self.awaiting_first_data = awaiting_first_data;
        board.after(Slot::HardDisc, COMMAND_DELAY);
    }

    fn request_data(&mut self, board: &mut Board) {
        self.buffer_pointer = 0;
        self.data_request = true;
        self.update_interrupt(board);
    }

    pub fn event(&mut self, board: &mut Board) {
        if let Err(e) = self.transfer(board) {
            self.fail(e, board);
        }
    }

    fn transfer(&mut self, board: &mut Board) -> Outcome {
        let image = self.image(self.unit).ok_or(err::NOT_READY)?.clone();
        let (c, h, s) = (self.logical_cylinder as i64, self.logical_head as i64, self.logical_sector as i64);
        match self.command {
            0x40 | 0x48 => {
                if self.remaining == 0 {
                    self.finish_transfer(board);
                    return Ok(());
                }
                let data = image.read(c, h, s).ok_or(err::TIME_OVER)?;
                self.advance();
                if self.command == 0x40 {
                    let n = data.len().min(SECTOR);
                    self.buffer[..n].copy_from_slice(&data[..n]);
                    self.request_data(board);
                } else {
                    board.after(Slot::HardDisc, SECTOR_TIME);
                }
                return Ok(());
            }
            0x87 | 0xA3 if self.awaiting_first_data => self.awaiting_first_data = false,
            0x87 => {
                if !image.write(c, h, s, &self.buffer) {
                    return Err(err::TIME_OVER);
                }
                self.advance();
            }
            0xA3 => {
                // Each 4-byte ID (LCAH LCAL LHA LSA) formats one sector; the
                // data fields are written blank.
                let blank = vec![0; image.geometry().sector_size as usize];
                for id in self.buffer.chunks_exact(4) {
                    if self.remaining == 0 {
                        break;
                    }
                    if !image.write(c, self.physical_head as i64, id[3] as i64, &blank) {
                        return Err(err::TIME_OVER);
                    }
                    self.remaining -= 1;
                }
            }
            _ => return Ok(()),
        }
        if self.remaining == 0 {
            self.finish_transfer(board)
        } else {
            self.request_data(board)
        }
        Ok(())
    }

    /// Past the last sector of a track the logical sector wraps and the head
    /// advances; the cylinder never changes by itself.
    fn advance(&mut self) {
        self.remaining = self.remaining.wrapping_sub(1);
        self.logical_sector += 1;
        if self.logical_sector > self.ns {
            self.logical_sector = 0;
            self.logical_head += 1;
            self.physical_head += 1;
        }
    }

    fn finish_transfer(&mut self, board: &mut Board) {
        self.data_request = false;
        self.status = st::PARAMETER_REJECTION | st::COMMAND_END;
        let (unit, head) = (self.unit as u8, self.physical_head as u8);
        let [r1, r0] = (self.remaining as u16).to_be_bytes();
        if self.command == 0xA3 {
            self.set_results(&[0, 0, unit, head, r1, r0]);
        } else {
            let [c1, c0] = (self.logical_cylinder as u16).to_be_bytes();
            self.set_results(&[0, 0, unit, head, c1, c0, self.logical_head as u8, self.logical_sector as u8, r1, r0]);
        }
        self.update_interrupt(board);
    }

    // MARK: Snapshot

    pub fn save(&self, w: &mut Writer) {
        w.u8(self.status);
        w.u8(self.ssb);
        w.raw(&self.params);
        w.u32(self.param_pointer as u32);
        w.u32(self.write_pointer as u32);
        w.raw(&self.buffer);
        w.u32(self.buffer_pointer as u32);
        w.bool(self.data_request);
        w.bool(self.specified);
        w.u8(self.om1);
        w.u8(self.cul);
        for v in [self.nc, self.nh, self.ns] {
            w.u32(v);
        }
        for v in self.cylinder {
            w.u32(v);
        }
        for v in [
            self.unit as u32,
            self.physical_head,
            self.logical_cylinder,
            self.logical_head,
            self.logical_sector,
            self.remaining,
        ] {
            w.u32(v);
        }
        w.u8(self.command);
        w.bool(self.awaiting_first_data);
    }

    pub fn load(&mut self, r: &mut Reader) -> StateResult<()> {
        self.status = r.u8()?;
        self.ssb = r.u8()?;
        self.params.copy_from_slice(&r.raw(16)?);
        self.param_pointer = r.index32(16, "hard disc parameter")? & !1;
        self.write_pointer = r.index32(16, "hard disc parameter")? & !1;
        self.buffer.copy_from_slice(&r.raw(SECTOR)?);
        self.buffer_pointer = r.index32(SECTOR, "hard disc buffer index")? & !1;
        self.data_request = r.bool()?;
        self.specified = r.bool()?;
        self.om1 = r.u8()?;
        self.cul = r.u8()?;
        self.nc = r.u32()?;
        self.nh = r.u32()?;
        self.ns = r.u32()?;
        for c in &mut self.cylinder {
            *c = r.u32()?;
        }
        self.unit = r.index32(255, "hard disc unit")?;
        for v in [
            &mut self.physical_head,
            &mut self.logical_cylinder,
            &mut self.logical_head,
            &mut self.logical_sector,
            &mut self.remaining,
        ] {
            *v = r.u32()? & 0xFFFF;
        }
        self.command = r.u8()?;
        self.awaiting_first_data = r.bool()?;
        Ok(())
    }
}
