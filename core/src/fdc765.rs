//! The floppy controller in the 82C711 (a µPD765 / 82077-compatible core)
//! as wired in the A5000, A4000, A3010 and A3020: registers at PC ports
//! &3F2-&3F7 in IOC bank 1, INT on IOC IRQ B bit 4, DRQ on FIQ bit 0, and
//! data moved by the FIQ handler through the DACK range &3012000-&302A000,
//! where an access at &302A000 also asserts terminal count.
//!
//! Sector timing is simplified: an ID field is found after the rotational
//! delay to it, then each byte is requested once the previous one has been
//! taken and a byte time has passed, so there are no overruns.

use crate::arm::clock;
use crate::board::Board;
use crate::floppy_drive::{Drive, Drives, LAST_TRACK, next_to_pass, rotational_delay};
use crate::ioc::{fiq, irq_a, irq_b};
use crate::noise::DriveEvent;
use crate::scheduler::Slot;
use crate::state::{ReadIndex, Reader, StateResult, Writer};
use crate::wd1772::REVOLUTION;
use arc_media::floppy::SectorHeader;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Phase {
    Command,
    Execution,
    Result,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Job {
    None,
    Seek,
    ReadId,
    Read,
    Write,
    Format,
}

/// The transfer's sector address, as the command block has it.
#[derive(Clone, Copy, Default)]
pub(crate) struct Address {
    pub c: u8,
    pub h: u8,
    pub r: u8,
    pub n: u8,
}

impl Address {
    fn matches(&self, h: &SectorHeader) -> bool {
        h.id == self.r && h.cylinder == self.c && h.head == self.h
    }
}

pub struct Fdc765 {
    /// Digital output register: the drive selected, reset and the motors.
    pub(crate) dor: u8,
    /// Milliseconds a step, from Specify's step rate (at 500 kbit/s).
    step_ms: i64,
    pub(crate) data_rate: u8,
    /// Bytes of the command being collected.
    command_bytes: Vec<u8>,
    results: Vec<u8>,
    result_index: usize,
    pub(crate) phase: Phase,
    /// Seek/recalibrate/reset completions waiting for Sense Interrupt Status
    /// (ST0 and the present cylinder).
    pending_sense: Vec<(u8, u8)>,
    pub(crate) interrupt: bool,
    pub(crate) data_request: bool,
    terminal_count: bool,

    // Transfer in progress.
    pub job: Job,
    unit: usize,
    head: usize,
    pub(crate) address: Address,
    pub(crate) eot: u8,
    multi_track: bool,
    buffer: Vec<u8>,
    buffer_index: usize,
    current: Option<SectorHeader>,
    fill_byte: u8,
    format_sectors: i64,

    /// Bytes moved by DMA in the current command (diagnostics).
    bytes_moved: u32,
    first_dack: u32,
}

impl Default for Fdc765 {
    fn default() -> Self {
        Self::new()
    }
}

impl Fdc765 {
    pub fn new() -> Self {
        Fdc765 {
            dor: 0,
            step_ms: 3,
            data_rate: 2,
            command_bytes: Vec::new(),
            results: Vec::new(),
            result_index: 0,
            phase: Phase::Command,
            pending_sense: Vec::new(),
            interrupt: false,
            data_request: false,
            terminal_count: false,
            job: Job::None,
            unit: 0,
            head: 0,
            address: Address::default(),
            eot: 0,
            multi_track: false,
            buffer: Vec::new(),
            buffer_index: 0,
            current: None,
            fill_byte: 0,
            format_sectors: 0,
            bytes_moved: 0,
            first_dack: 0,
        }
    }

    fn byte_ticks(&self) -> u64 {
        clock::microseconds(match self.data_rate {
            0 => 16,
            1 => 27,
            _ => 32,
        })
    }

    pub fn motor_on(&self) -> bool {
        self.dor & 0xF0 != 0
    }

    pub fn light(&self, drive: usize) -> bool {
        self.dor & (0x10 << drive) != 0
    }

    pub fn reset(&mut self, drives: &Drives, board: &mut Board) {
        board.sched.cancel(Slot::Fdc765);
        self.job = Job::None;
        self.phase = Phase::Command;
        self.command_bytes.clear();
        self.results.clear();
        self.result_index = 0;
        self.data_request = false;
        self.terminal_count = false;
        self.update_lines(board);
        // Leaving reset reports a ready change on each drive (polling).
        self.pending_sense = (0..4).map(|d| (0xC0 | d as u8, drives[d].head_track as u8)).collect();
        self.set_interrupt(true, board);
    }

    fn set_interrupt(&mut self, on: bool, board: &mut Board) {
        self.interrupt = on;
        self.update_lines(board);
    }

    fn update_lines(&self, board: &mut Board) {
        board.ioc.set_irq_b(irq_b::DISC_CHANGED, self.interrupt); // new I/O: floppy INT on IRQ B bit 4
        board.ioc.set_fiq(fiq::FLOPPY_DATA, self.data_request);
    }

    fn selected_motor_on(&self) -> bool {
        self.light((self.dor & 3) as usize)
    }

    /// The selected drive's index hole, once a revolution while its motor
    /// runs, on IOC IRQ A bit 2 (ADFS uses it to tell whether a disc is in).
    fn update_index(&self, board: &mut Board) {
        if !self.selected_motor_on() {
            board.sched.cancel(Slot::FdcIndex);
        } else if !board.sched.is_scheduled(Slot::FdcIndex) {
            let delay = REVOLUTION - board.now() % REVOLUTION;
            board.after(Slot::FdcIndex, delay);
        }
    }

    pub fn index_pulse(&mut self, drives: &Drives, board: &mut Board) {
        if drives[(self.dor & 3) as usize].has_disc() {
            board.set_irq_a(irq_a::PRINTER_ACK); // new I/O: disc index
        }
        if self.selected_motor_on() {
            let next = board.sched.firing_time.wrapping_add(REVOLUTION);
            board.sched.schedule_at(Slot::FdcIndex, next);
        }
    }

    // MARK: Registers (PC port numbers)

    pub fn read(&mut self, port: u32, drives: &Drives, board: &mut Board) -> u8 {
        match port {
            0x3F4 => self.main_status(),
            0x3F5 => self.read_fifo(board),
            // DIR: bit 7 is disc changed (set while the drive is empty)
            0x3F7 => {
                if drives[(self.dor & 3) as usize].has_disc() {
                    0
                } else {
                    0x80
                }
            }
            _ => 0xFF,
        }
    }

    pub fn write(&mut self, port: u32, v: u8, drives: &mut Drives, board: &mut Board) {
        match port {
            0x3F2 => {
                let was_reset = self.dor & 0x04 == 0;
                for (d, drive) in drives.iter().enumerate() {
                    let motor = 0x10 << d;
                    if (self.dor ^ v) & motor != 0 {
                        let event = if v & motor != 0 { DriveEvent::StartSpinning } else { DriveEvent::StopSpinning };
                        board.drive_event(d, event, drive.has_disc());
                    }
                }
                self.dor = v;
                self.update_index(board);
                if v & 0x04 == 0 {
                    board.sched.cancel(Slot::Fdc765);
                    self.data_request = false;
                    self.set_interrupt(false, board);
                } else if was_reset {
                    self.reset(drives, board);
                }
            }
            0x3F4 => {
                // data rate select; bit 7 software reset
                self.data_rate = v & 3;
                if v & 0x80 != 0 {
                    self.reset(drives, board);
                }
            }
            0x3F5 => self.write_fifo(v, drives, board),
            0x3F7 => self.data_rate = v & 3,
            _ => {}
        }
    }

    fn main_status(&self) -> u8 {
        match self.phase {
            Phase::Command if self.command_bytes.is_empty() => 0x80,
            Phase::Command => 0x90,
            Phase::Execution => 0x10,
            Phase::Result => 0xD0,
        }
    }

    fn read_fifo(&mut self, board: &mut Board) -> u8 {
        if self.phase != Phase::Result || self.result_index >= self.results.len() {
            return 0xFF;
        }
        // Reading the result phase acknowledges the interrupt (except after
        // Sense Interrupt Status, which leaves any further ones pending).
        if self.result_index == 0 && self.pending_sense.is_empty() {
            self.set_interrupt(false, board);
        }
        let v = self.results[self.result_index];
        self.result_index += 1;
        if self.result_index == self.results.len() {
            self.phase = Phase::Command;
            self.results.clear();
        }
        v
    }

    /// Parameter bytes each command takes (including the command byte).
    fn length(op: u8) -> usize {
        match op & 0x1F {
            0x03 => 3,                      // Specify
            0x04 | 0x07 => 2,               // Sense Drive Status, Recalibrate
            0x05 | 0x06 | 0x09 | 0x0C => 9, // Write/Read Data (and deleted)
            0x0A => 2,                      // Read ID
            0x0D => 6,                      // Format Track
            0x0F => 3,                      // Seek
            0x12 => 2,                      // Perpendicular Mode
            0x13 => 4,                      // Configure
            _ => 1,                         // Sense Interrupt, Version, Dump, Lock, invalid
        }
    }

    fn write_fifo(&mut self, v: u8, drives: &mut Drives, board: &mut Board) {
        if self.phase != Phase::Command {
            return;
        }
        self.command_bytes.push(v);
        if self.command_bytes.len() >= Self::length(self.command_bytes[0]) {
            let command = std::mem::take(&mut self.command_bytes);
            self.execute(&command, drives, board);
        }
    }

    fn finish(&mut self, results: &[u8], interrupt: bool, board: &mut Board) {
        self.data_request = false;
        self.results = results.to_vec();
        self.result_index = 0;
        self.phase = if results.is_empty() { Phase::Command } else { Phase::Result };
        self.set_interrupt(interrupt, board);
    }

    fn select(&mut self, b: u8) {
        self.unit = (b & 3) as usize;
        self.head = ((b >> 2) & 1) as usize;
    }

    fn st0(&self, code: u8) -> u8 {
        code | (self.head << 2) as u8 | self.unit as u8
    }

    // MARK: Commands

    fn execute(&mut self, cmd: &[u8], drives: &mut Drives, board: &mut Board) {
        let op = cmd[0];
        let track = drives[(cmd.get(1).unwrap_or(&0) & 3) as usize].head_track;
        let bytes: Vec<String> = cmd.iter().map(|b| format!("{b:02X}")).collect();
        board.log.append(format!("FDC command {} (rate {}, track {track})", bytes.join(" "), self.data_rate));
        match op & 0x1F {
            0x03 => {
                // Specify
                self.step_ms = 16 - (cmd[1] >> 4) as i64;
                self.finish(&[], false, board);
            }
            0x04 => {
                // Sense Drive Status
                self.select(cmd[1]);
                let d = &drives[self.unit];
                let mut st3 = self.st0(0x28); // ready, two-sided
                if d.head_track == 0 {
                    st3 |= 0x10;
                }
                if d.write_protected().unwrap_or(true) {
                    st3 |= 0x40;
                }
                self.finish(&[st3], false, board);
            }
            0x07 => {
                // Recalibrate
                self.select(cmd[1]);
                let steps = drives[self.unit].head_track;
                self.seek(0, steps, 0, drives, board);
            }
            0x0F => {
                // Seek
                self.select(cmd[1]);
                let to = (cmd[2] as i64).min(LAST_TRACK);
                self.seek(to, (to - drives[self.unit].head_track).abs(), cmd[2], drives, board);
            }
            0x08 => {
                // Sense Interrupt Status
                if self.pending_sense.is_empty() {
                    self.finish(&[0x80], false, board);
                } else {
                    let (st0, cylinder) = self.pending_sense.remove(0);
                    let more = !self.pending_sense.is_empty();
                    self.finish(&[st0, cylinder], more, board);
                }
            }
            0x05 | 0x06 => {
                // Write Data, Read Data
                self.select(cmd[1]);
                self.multi_track = op & 0x80 != 0;
                self.address = Address { c: cmd[2], h: cmd[3], r: cmd[4], n: cmd[5] };
                self.eot = cmd[6];
                self.terminal_count = false;
                self.phase = Phase::Execution;
                self.job = if op & 0x1F == 0x05 { Job::Write } else { Job::Read };
                self.find_sector(drives, board);
            }
            0x0A => {
                // Read ID
                self.select(cmd[1]);
                self.phase = Phase::Execution;
                self.job = Job::ReadId;
                let next = next_to_pass(self.visible_headers(drives).into_iter(), &board.sched);
                let delay = next.as_ref().map_or(2 * REVOLUTION, |n| n.1);
                self.current = next.map(|n| n.0);
                board.after(Slot::Fdc765, delay);
            }
            0x0D => {
                // Format Track: N SC GPL D, then C H R N per sector by DMA
                self.select(cmd[1]);
                self.address.n = cmd[2];
                self.format_sectors = cmd[3] as i64;
                self.fill_byte = cmd[5];
                self.terminal_count = false;
                self.buffer.clear();
                self.buffer_index = 0;
                self.phase = Phase::Execution;
                self.job = Job::Format;
                let delay = rotational_delay(&board.sched, 0.0);
                board.after(Slot::Fdc765, delay);
            }
            0x10 => self.finish(&[0x90], false, board), // Version: enhanced controller
            0x0E => self.finish(&[0; 10], false, board), // Dump Registers
            0x12 | 0x13 => self.finish(&[], false, board), // Perpendicular, Configure
            0x14 => self.finish(&[if op & 0x80 != 0 { 0x10 } else { 0 }], false, board), // Lock / Unlock
            _ => self.finish(&[0x80], false, board),    // invalid
        }
    }

    /// Moves the head, `steps` tracks, to report `cylinder` as where it is.
    fn seek(&mut self, track: i64, steps: i64, cylinder: u8, drives: &mut Drives, board: &mut Board) {
        let d = &mut drives[self.unit];
        board.drive_event(self.unit, DriveEvent::SeekStart { steps, step_ms: self.step_ms }, d.has_disc());
        d.head_track = track;
        self.pending_sense.push((0x20 | self.unit as u8, cylinder));
        self.phase = Phase::Execution;
        self.job = Job::Seek;
        board.after(Slot::Fdc765, clock::milliseconds(2));
    }

    // MARK: Disc access

    /// ID fields the controller can read: only MFM ones recorded at the
    /// selected data rate (high density tracks hold over 6 KB and need
    /// 500 kbit/s; double density needs 250 or 300).
    fn visible_headers(&self, drives: &Drives) -> Vec<SectorHeader> {
        let mut headers = drives[self.unit].headers(self.head);
        headers.retain(|h| h.double_density);
        let high_density = headers.iter().map(SectorHeader::size).sum::<usize>() > 6400;
        if (self.data_rate == 0) == high_density { headers } else { Vec::new() }
    }

    /// The data transfer result: ST0-ST2, then C H R N of the next sector.
    fn transfer_result(&mut self, code: u8, st1: u8, st2: u8, board: &mut Board) {
        board.sched.cancel(Slot::Fdc765);
        self.job = Job::None;
        let st0 = self.st0(code);
        let Address { c, h, r, n } = self.address;
        board.log.append(format!(
            "FDC result {st0:02X} {st1:02X} {st2:02X}  C{c} H{h} R{r} N{n} ({} bytes, first DACK {:07X}, TC {})",
            self.bytes_moved,
            self.first_dack,
            if self.terminal_count { "yes" } else { "no" }
        ));
        self.bytes_moved = 0;
        self.finish(&[st0, st1, st2, c, h, r, n], true, board);
    }

    /// Looks for sector R on this track; the transfer starts when it arrives.
    fn find_sector(&mut self, drives: &Drives, board: &mut Board) {
        let drive = &drives[self.unit];
        let Some(write_protected) = drive.write_protected() else {
            self.transfer_result(0x48, 0x01, 0, board);
            return;
        };
        let writing = self.job == Job::Write;
        if writing && write_protected {
            self.transfer_result(0x40, 0x02, 0, board);
            return;
        }
        let a = self.address;
        let mut headers = self.visible_headers(drives);
        // As with the WD1772: a write to a missing standard sector on a
        // formatted track creates it (JFD images omit unreadable sectors
        // that were writable on the original, e.g. Holed Out's CMOS backup).
        if writing
            && a.r < 5
            && a.c == drive.head_track as u8
            && !headers.is_empty()
            && !headers.iter().any(|h| a.matches(h))
        {
            if let Some(mut disc) = drive.image() {
                disc.add_sector(self.head, drive.head_track as usize, a.r);
            }
            headers = self.visible_headers(drives);
        }
        let wrong_cylinder = headers.iter().any(|h| h.id == a.r && h.cylinder != a.c);
        match next_to_pass(headers.into_iter().filter(|h| a.matches(h)), &board.sched) {
            Some((h, delay)) => {
                self.buffer_index = 0;
                self.buffer = if writing {
                    vec![0; h.size()]
                } else {
                    drive.image().map_or_else(Vec::new, |disc| disc.read_data(&h))
                };
                self.current = Some(h);
                board.after(Slot::Fdc765, delay);
            }
            None => self.transfer_result(0x40, 0x04, if wrong_cylinder { 0x10 } else { 0 }, board),
        }
    }

    /// Steps R (and the head or cylinder) past the sector just transferred.
    /// Returns false past the end of the track.
    fn next_sector(&mut self) -> bool {
        let a = &mut self.address;
        if a.r != self.eot {
            a.r = a.r.wrapping_add(1);
            return true;
        }
        a.r = 1;
        if self.multi_track {
            if a.h == 0 {
                a.h = 1;
                self.head = 1;
                return true;
            }
            a.h = 0;
            self.head = 0;
        }
        a.c = a.c.wrapping_add(1);
        false
    }

    pub fn event(&mut self, board: &mut Board) {
        match self.job {
            Job::None => {}
            Job::Seek => {
                self.job = Job::None;
                self.finish(&[], true, board);
            }
            Job::ReadId => match &self.current {
                Some(h) => {
                    self.address = Address { c: h.cylinder, h: h.head, r: h.id, n: h.size_code };
                    self.transfer_result(0, 0, 0, board);
                }
                None => self.transfer_result(0x40, 0x01, 0, board),
            },
            Job::Read | Job::Write | Job::Format => {
                self.data_request = true; // the next byte is due
                self.update_lines(board);
            }
        }
    }

    // MARK: DMA (DACK range)

    pub fn dma_read(&mut self, terminal: bool, address: u32, drives: &Drives, board: &mut Board) -> u8 {
        if !self.data_request || self.job != Job::Read {
            if terminal {
                self.terminal_count_between_sectors(board);
            }
            return 0xFF;
        }
        if self.bytes_moved == 0 {
            self.first_dack = address;
        }
        self.bytes_moved += 1;
        self.data_request = false;
        self.update_lines(board);
        let v = self.buffer.get(self.buffer_index).copied().unwrap_or(0);
        self.buffer_index += 1;
        self.terminal_count |= terminal;
        // Terminal count stops the requests; the sector is finished internally.
        if self.buffer_index >= self.buffer.len() || self.terminal_count {
            self.sector_done(drives, board);
        } else {
            board.after(Slot::Fdc765, self.byte_ticks());
        }
        v
    }

    pub fn dma_write(&mut self, v: u8, terminal: bool, drives: &Drives, board: &mut Board) {
        if !self.data_request || !matches!(self.job, Job::Write | Job::Format) {
            if terminal {
                self.terminal_count_between_sectors(board);
            }
            return;
        }
        self.data_request = false;
        self.update_lines(board);
        self.terminal_count |= terminal;
        if self.job == Job::Format {
            self.buffer.push(v);
            if self.buffer.len() == 4 {
                self.format_one(&drives[self.unit], board);
            } else {
                board.after(Slot::Fdc765, self.byte_ticks());
            }
            return;
        }
        if let Some(b) = self.buffer.get_mut(self.buffer_index) {
            *b = v;
        }
        self.buffer_index += 1;
        // On terminal count the rest of the sector is written as zeros.
        if self.buffer_index >= self.buffer.len() || self.terminal_count {
            if let Some(rest) = self.buffer.get_mut(self.buffer_index..) {
                rest.fill(0);
            }
            if let (Some(h), Some(mut disc)) = (&self.current, drives[self.unit].image()) {
                disc.write_data(h, &self.buffer);
            }
            self.sector_done(drives, board);
        } else {
            board.after(Slot::Fdc765, self.byte_ticks());
        }
    }

    /// Terminal count is decoded from the DACK address, so software can
    /// assert it with no byte requested (ADFS does when its buffer list ends
    /// part-way through a multi-sector command). Between sectors that ends
    /// the command at once, normally.
    fn terminal_count_between_sectors(&mut self, board: &mut Board) {
        if matches!(self.job, Job::Read | Job::Write | Job::Format) {
            self.terminal_count = true;
            if self.buffer_index == 0 || self.buffer_index >= self.buffer.len() {
                self.transfer_result(0, 0, 0, board);
            }
        }
    }

    /// A whole sector has moved: stop on terminal count, else go on to the
    /// next sector (a multi-sector transfer) or report the end of the track.
    fn sector_done(&mut self, drives: &Drives, board: &mut Board) {
        let more = self.next_sector();
        if self.terminal_count {
            self.transfer_result(0, 0, 0, board);
        } else if more {
            self.find_sector(drives, board);
        } else {
            self.transfer_result(0x40, 0x80, 0, board); // end of cylinder
        }
    }

    /// One ID (C H R N) has arrived: write that sector blank.
    fn format_one(&mut self, drive: &Drive, board: &mut Board) {
        if let [c, h, r, n] = std::mem::take(&mut self.buffer)[..] {
            self.address = Address { c, h, r, n };
            if let Some(mut disc) = drive.image().filter(|d| !d.write_protected) {
                let blank = vec![self.fill_byte; 128 << (n & 3)];
                disc.format_sector(self.head, drive.head_track as usize, r as usize, &blank);
            }
        }
        self.format_sectors -= 1;
        if self.format_sectors <= 0 || self.terminal_count {
            self.transfer_result(0, 0, 0, board);
        } else {
            board.after(Slot::Fdc765, self.byte_ticks());
        }
    }

    // MARK: Snapshot

    pub fn save(&self, w: &mut Writer, drives: &Drives) {
        w.u8(self.dor);
        w.u8(self.data_rate);
        w.u8(self.phase as u8);
        w.data(&self.command_bytes);
        w.data(&self.results);
        w.u32(self.result_index as u32);
        w.u32(self.pending_sense.len() as u32);
        for p in &self.pending_sense {
            w.u8(p.0);
            w.u8(p.1);
        }
        w.bool(self.interrupt);
        w.bool(self.data_request);
        w.bool(self.terminal_count);
        let Address { c, h, r, n } = self.address;
        for v in [c, h, r, n, self.eot, self.fill_byte] {
            w.u8(v);
        }
        for v in [self.unit, self.head, self.buffer_index, self.format_sectors as usize] {
            w.u32(v as u32);
        }
        w.bool(self.multi_track);
        w.data(&self.buffer);
        w.u8(self.job as u8);
        for d in drives {
            w.u32(d.head_track as u32);
        }
    }

    pub fn load(&mut self, r: &mut Reader, drives: &mut Drives) -> StateResult<()> {
        self.dor = r.u8()?;
        self.data_rate = r.u8()?;
        self.phase = match r.u8()? {
            1 => Phase::Execution,
            2 => Phase::Result,
            _ => Phase::Command,
        };
        self.command_bytes = r.data(1 << 16)?;
        self.results = r.data(1 << 16)?;
        self.result_index = r.u32()? as usize;
        let n = r.index32(1 << 16, "floppy interrupts pending")?;
        self.pending_sense = (0..n).map(|_| Ok((r.u8()?, r.u8()?))).collect::<StateResult<_>>()?;
        self.interrupt = r.bool()?;
        self.data_request = r.bool()?;
        self.terminal_count = r.bool()?;
        self.address = Address { c: r.u8()?, h: r.u8()?, r: r.u8()?, n: r.u8()? };
        self.eot = r.u8()?;
        self.fill_byte = r.u8()?;
        self.unit = r.index32(3, "floppy unit")?;
        self.head = r.index32(1, "floppy head")?;
        self.buffer_index = r.u32()? as usize;
        self.format_sectors = r.u32()? as i64;
        self.multi_track = r.bool()?;
        self.buffer = r.data(1 << 20)?;
        self.job = match r.u8()? {
            1 => Job::Seek,
            2 => Job::ReadId,
            3 => Job::Read,
            4 => Job::Write,
            5 => Job::Format,
            _ => Job::None,
        };
        for d in drives {
            d.head_track = r.index32(LAST_TRACK as usize, "head track")? as i64;
        }
        self.current = None;
        Ok(())
    }
}
