//! Western Digital WD1772 floppy disc controller with the A3000 drive
//! interface (drive/side/motor from IOC latch A, density/reset from latch B).
//! DRQ and INTRQ are wired to IOC FIQ status bits 0 and 1.

use crate::arm::clock;
use crate::board::Board;
use crate::floppy_drive::{Drive, Drives, LAST_TRACK, next_to_pass, rotational_delay};
use crate::ioc::{fiq, irq_b};
use crate::noise::DriveEvent;
use crate::ring::RingBuffer;
use crate::scheduler::Slot;
use crate::state::{ReadIndex, Reader, StateResult, Writer, corrupt};
use arc_media::crc16;
use arc_media::floppy::SectorHeader;

/// 250 kbit/s MFM
const BYTE: u64 = clock::microseconds(32);
/// 300 rpm
pub const REVOLUTION: u64 = clock::milliseconds(200);
const STEP_RATES_MS: [u64; 4] = [6, 12, 2, 3];
/// The head settling before a verify or a transfer.
const SETTLE: u64 = clock::milliseconds(15);
/// Bytes in a revolution.
const TRACK_BYTES: usize = 6250;

mod st {
    pub const BUSY: u8 = 0x01;
    /// Data request; in type I commands, the index pulse.
    pub const DRQ: u8 = 0x02;
    /// Lost data; in type I commands, track 0.
    pub const LOST_DATA: u8 = 0x04;
    pub const CRC_ERROR: u8 = 0x08;
    pub const NOT_FOUND: u8 = 0x10;
    pub const SPIN_UP: u8 = 0x20;
    pub const WRITE_PROTECT: u8 = 0x40;
    pub const MOTOR_ON: u8 = 0x80;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command {
    Idle,
    Restore,
    Seek,
    Step,
    StepIn,
    StepOut,
    ReadSector,
    WriteSector,
    ReadAddress,
    ReadTrack,
    WriteTrack,
}

impl Command {
    const ALL: [Command; 11] = [
        Command::Idle,
        Command::Restore,
        Command::Seek,
        Command::Step,
        Command::StepIn,
        Command::StepOut,
        Command::ReadSector,
        Command::WriteSector,
        Command::ReadAddress,
        Command::ReadTrack,
        Command::WriteTrack,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Command::Idle => "idle",
            Command::Restore => "restore",
            Command::Seek => "seek",
            Command::Step => "step",
            Command::StepIn => "stepIn",
            Command::StepOut => "stepOut",
            Command::ReadSector => "readSector",
            Command::WriteSector => "writeSector",
            Command::ReadAddress => "readAddress",
            Command::ReadTrack => "readTrack",
            Command::WriteTrack => "writeTrack",
        }
    }
}

pub struct TraceEvent {
    pub tick: u64,
    pub pc: u32,
    pub text: String,
}

impl std::fmt::Display for TraceEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{:012} pc={:07X} {}", self.tick, self.pc, self.text)
    }
}

pub struct Wd1772 {
    /// Original backplane: selected drive's change/empty signal on IOC IRQB4,
    /// cleared by active-low latch A bit 7 when media is present.
    pub original_disc_change_wiring: bool,
    pub selected_drive: Option<usize>,
    pub side: usize,
    pub double_density: bool,

    pub status: u8,
    pub track_register: u8,
    pub sector_register: u8,
    pub data_register: u8,
    command_register: u8,
    pub command: Command,
    step_direction: i64,
    type_i: bool,

    pub motor_on: bool,
    /// When the motor last stopped.
    pub motor_off_tick: u64,
    motor_idle_revolutions: i64,

    // Transfer state
    buffer: Vec<u8>,
    buffer_index: usize,
    pub(crate) phase: i64,
    drq: bool,
    intrq: bool,
    /// ID field matched by the current Read/Write Sector.
    current_sector: Option<SectorHeader>,

    pub trace: RingBuffer<TraceEvent>,
    pub command_count: u64,
}

impl Default for Wd1772 {
    fn default() -> Self {
        Self::new()
    }
}

impl Wd1772 {
    pub fn new() -> Self {
        Wd1772 {
            original_disc_change_wiring: false,
            selected_drive: Some(0),
            side: 0,
            double_density: true,
            status: 0x04,
            track_register: 0,
            sector_register: 1,
            data_register: 0,
            command_register: 0,
            command: Command::Idle,
            step_direction: 1,
            type_i: true,
            motor_on: false,
            motor_off_tick: 0,
            motor_idle_revolutions: 0,
            buffer: Vec::new(),
            buffer_index: 0,
            phase: 0,
            drq: false,
            intrq: false,
            current_sector: None,
            trace: RingBuffer::new(512),
            command_count: 0,
        }
    }

    pub fn busy(&self) -> bool {
        self.status & st::BUSY != 0
    }

    /// Drive activity light (A3000: lit while the drive is selected and its motor runs).
    pub fn light(&self, drive: usize) -> bool {
        self.motor_on && self.selected_drive == Some(drive)
    }

    fn drive<'a>(&self, drives: &'a Drives) -> Option<&'a Drive> {
        self.selected_drive.map(|d| &drives[d])
    }

    fn log(&mut self, board: &Board, text: String) {
        self.trace.append(TraceEvent { tick: board.now(), pc: board.pc, text });
    }

    /// Call when a drive's disc or its change signal has changed.
    pub fn update_disc_changed_line(&self, drives: &Drives, board: &mut Board) {
        if self.original_disc_change_wiring {
            let changed = self.drive(drives).is_some_and(|d| !d.has_disc() || d.disc_changed);
            board.ioc.set_irq_b(irq_b::DISC_CHANGED, changed);
        }
    }

    // MARK: Lines

    fn set_motor(&mut self, on: bool, drives: &Drives, board: &mut Board) {
        if self.motor_on == on {
            return;
        }
        self.motor_on = on;
        if !on {
            self.motor_off_tick = board.now();
        }
        let d = self.selected_drive.unwrap_or(0);
        let event = if on { DriveEvent::StartSpinning } else { DriveEvent::StopSpinning };
        board.drive_event(d, event, drives[d].has_disc());
    }

    fn set_drq(&mut self, on: bool, board: &mut Board) {
        self.drq = on;
        self.status = if on { self.status | st::DRQ } else { self.status & !st::DRQ };
        board.ioc.set_fiq(fiq::FLOPPY_DATA, on);
    }

    fn set_intrq(&mut self, on: bool, board: &mut Board) {
        self.intrq = on;
        board.ioc.set_fiq(fiq::FLOPPY_IRQ, on);
    }

    // MARK: Latches

    pub fn latch_a_changed(&mut self, v: u8, drives: &mut Drives, board: &mut Board) {
        let select = !v & 0x0F;
        self.selected_drive = (select != 0).then_some(select.trailing_zeros() as usize);
        self.side = (v & 0x10 == 0) as usize;
        if let Some(d) = self.selected_drive
            && self.original_disc_change_wiring
            && v & 0x80 == 0
            && drives[d].has_disc()
        {
            drives[d].disc_changed = false;
        }
        self.update_disc_changed_line(drives, board);
    }

    pub fn latch_b_changed(&mut self, v: u8, drives: &Drives, board: &mut Board) {
        self.double_density = v & 0x02 == 0;
        if v & 0x08 == 0 {
            self.log(board, format!("master reset (latch B {v:02X})"));
            self.master_reset(drives, board);
        }
    }

    pub fn master_reset(&mut self, drives: &Drives, board: &mut Board) {
        board.sched.cancel(Slot::Floppy);
        self.command = Command::Idle;
        self.status = 0;
        self.command_register = 0;
        self.sector_register = 1;
        self.set_drq(false, board);
        self.set_intrq(false, board);
        self.update_disc_changed_line(drives, board);
        self.type_i = true;
    }

    // MARK: Register interface

    pub fn read(&mut self, reg: u32, drives: &Drives, board: &mut Board) -> u8 {
        match reg {
            0 => {
                self.set_intrq(false, board);
                self.status_value(drives, board)
            }
            1 => self.track_register,
            2 => self.sector_register,
            _ => {
                self.set_drq(false, board);
                self.data_register
            }
        }
    }

    fn status_value(&self, drives: &Drives, board: &Board) -> u8 {
        let mut s = self.status & !st::MOTOR_ON;
        if self.motor_on {
            s |= st::MOTOR_ON;
        }
        if self.type_i {
            s &= !(st::DRQ | st::LOST_DATA | st::WRITE_PROTECT);
            if let Some(d) = self.drive(drives) {
                if d.head_track == 0 {
                    s |= st::LOST_DATA;
                }
                if d.write_protected() == Some(true) {
                    s |= st::WRITE_PROTECT;
                }
                if d.has_disc() && self.motor_on && board.now() % REVOLUTION < clock::milliseconds(4) {
                    s |= st::DRQ;
                }
            }
        }
        s
    }

    pub fn write(&mut self, reg: u32, v: u8, drives: &Drives, board: &mut Board) {
        match reg {
            0 => self.write_command(v, drives, board),
            1 if !self.busy() => self.track_register = v,
            2 if !self.busy() => self.sector_register = v,
            1 | 2 => {}
            _ => {
                self.data_register = v;
                self.set_drq(false, board);
            }
        }
    }

    fn write_command(&mut self, v: u8, drives: &Drives, board: &mut Board) {
        if v & 0xF0 == 0xD0 {
            self.force_interrupt(v, board);
            return;
        }
        if self.busy() {
            self.log(board, format!("command {v:02X} ignored while busy"));
            return;
        }
        self.command_count = self.command_count.wrapping_add(1);
        self.command_register = v;
        self.set_intrq(false, board);
        self.set_drq(false, board);
        self.status = st::BUSY;
        self.motor_idle_revolutions = 0;
        let spin_up = !self.motor_on && v & 0x08 == 0;
        self.set_motor(true, drives, board);
        self.phase = 0;
        self.command = match v >> 4 {
            0x0 => Command::Restore,
            0x1 => Command::Seek,
            0x2 | 0x3 => Command::Step,
            0x4 | 0x5 => Command::StepIn,
            0x6 | 0x7 => Command::StepOut,
            0x8 | 0x9 => Command::ReadSector,
            0xA | 0xB => Command::WriteSector,
            0xC => Command::ReadAddress,
            0xE => Command::ReadTrack,
            _ => Command::WriteTrack,
        };
        self.type_i = v < 0x80;
        let text = format!(
            "cmd {v:02X} {} drive={} side={} trk={} sec={} data={} head={}",
            self.command.name(),
            self.selected_drive.map_or("none".into(), |d| d.to_string()),
            self.side,
            self.track_register,
            self.sector_register,
            self.data_register,
            self.drive(drives).map_or(-1, |d| d.head_track)
        );
        self.log(board, text);
        board.after(Slot::Floppy, if spin_up { 6 * REVOLUTION } else { clock::microseconds(48) });
    }

    fn force_interrupt(&mut self, v: u8, board: &mut Board) {
        let was_busy = self.busy();
        self.log(board, format!("force interrupt {v:02X} (busy={})", was_busy as u8));
        board.sched.cancel(Slot::Floppy);
        self.status &= !st::BUSY;
        self.set_drq(false, board);
        if !was_busy {
            self.type_i = true;
        }
        self.command = Command::Idle;
        if v & 0x08 != 0 {
            self.set_intrq(true, board);
        }
        self.schedule_motor_off(board);
    }

    // MARK: Command execution

    /// The command's over, with these status bits.
    fn finish(&mut self, extra: u8, drives: &Drives, board: &mut Board) {
        self.status = self.status & !st::BUSY | extra;
        self.set_drq(false, board);
        self.complete(drives, board);
    }

    fn complete(&mut self, drives: &Drives, board: &mut Board) {
        self.set_intrq(true, board);
        let text = format!("done {} status={:02X}", self.command.name(), self.status_value(drives, board));
        self.log(board, text);
        self.command = Command::Idle;
        self.schedule_motor_off(board);
    }

    fn schedule_motor_off(&mut self, board: &mut Board) {
        // Motor turns off after 9 idle revolutions.
        self.phase = -1;
        board.after(Slot::Floppy, 9 * REVOLUTION);
    }

    /// Goes on to `phase` in `delay` ticks.
    fn wait(&mut self, phase: i64, delay: u64, board: &mut Board) {
        self.phase = phase;
        board.after(Slot::Floppy, delay);
    }

    fn step_rate_ms(&self) -> u64 {
        STEP_RATES_MS[(self.command_register & 3) as usize]
    }

    pub fn event(&mut self, drives: &mut Drives, board: &mut Board) {
        match self.command {
            Command::Idle => {
                if self.phase == -1 {
                    self.set_motor(false, drives, board);
                }
            }
            Command::Restore | Command::Seek | Command::Step | Command::StepIn | Command::StepOut => {
                self.type_i_event(drives, board)
            }
            Command::ReadSector | Command::WriteSector => self.sector_event(drives, board),
            Command::ReadAddress => self.read_address_event(drives, board),
            Command::ReadTrack => self.read_track_event(drives, board),
            Command::WriteTrack => self.write_track_event(drives, board),
        }
    }

    fn type_i_event(&mut self, drives: &mut Drives, board: &mut Board) {
        if self.phase == 0 {
            if let Some(d) = self.selected_drive {
                let steps = match self.command {
                    Command::Restore => drives[d].head_track,
                    Command::Seek => (self.data_register as i64 - self.track_register as i64).abs(),
                    _ => 1,
                };
                let event = DriveEvent::SeekStart { steps, step_ms: self.step_rate_ms() as i64 };
                board.drive_event(d, event, drives[d].has_disc());
            }
            self.status |= st::SPIN_UP;
            self.phase = match self.command {
                Command::Restore => {
                    self.track_register = 0xFF;
                    self.data_register = 0;
                    1
                }
                Command::Seek => 1,
                Command::StepIn => {
                    self.step_direction = 1;
                    2
                }
                Command::StepOut => {
                    self.step_direction = -1;
                    2
                }
                _ => 2,
            };
        }
        let step_ticks = clock::milliseconds(self.step_rate_ms());
        if self.phase == 1 {
            // Seek loop: compare track and data registers.
            if self.track_register == self.data_register {
                self.phase = 3;
            } else {
                self.step_direction = if self.data_register > self.track_register { 1 } else { -1 };
                if self.command == Command::Restore && self.drive(drives).is_some_and(|d| d.head_track == 0) {
                    self.track_register = 0;
                    self.phase = 3;
                } else {
                    self.step_track_register();
                    self.step_head(drives);
                    board.after(Slot::Floppy, step_ticks);
                    return;
                }
            }
        }
        if self.phase == 2 {
            // Single step (Step/Step-in/Step-out): update track register if u flag.
            if self.command_register & 0x10 != 0 {
                self.step_track_register();
            }
            self.step_head(drives);
            self.wait(3, step_ticks, board);
            return;
        }
        if self.phase == 3 {
            let d = self.selected_drive.unwrap_or(0);
            board.drive_event(d, DriveEvent::SeekEnd, drives[d].has_disc());
            if self.command_register & 0x04 != 0 {
                self.wait(4, SETTLE, board);
            } else {
                self.finish(0, drives, board);
            }
            return;
        }
        if self.phase == 4 {
            // Verify: an ID field on this track must carry the track register's value.
            let found =
                self.visible_headers(drives).iter().any(|h| h.cylinder == self.track_register && !h.id_crc_error);
            self.finish(if found { 0 } else { st::NOT_FOUND }, drives, board);
        }
    }

    fn step_track_register(&mut self) {
        self.track_register = self.track_register.wrapping_add_signed(self.step_direction as i8);
    }

    fn step_head(&self, drives: &mut Drives) {
        if let Some(d) = self.selected_drive {
            drives[d].head_track = (drives[d].head_track + self.step_direction).clamp(0, LAST_TRACK);
        }
    }

    /// ID fields the controller can read on the current track at its density.
    fn visible_headers(&self, drives: &Drives) -> Vec<SectorHeader> {
        let mut headers = self.drive(drives).map_or_else(Vec::new, |d| d.headers(self.side));
        headers.retain(|h| h.double_density == self.double_density);
        headers
    }

    fn sector_event(&mut self, drives: &mut Drives, board: &mut Board) {
        match self.phase {
            0 if self.command_register & 0x04 != 0 => self.wait(1, SETTLE, board),
            0 | 1 => self.find_sector(drives, board),
            2 => {
                let data = match (self.drive(drives).and_then(Drive::image), &self.current_sector) {
                    (Some(disc), Some(h)) => {
                        if self.command == Command::ReadSector {
                            disc.read_data(h)
                        } else {
                            Vec::new()
                        }
                    }
                    _ => return self.finish(st::NOT_FOUND, drives, board),
                };
                self.buffer = data;
                self.buffer_index = 0;
                if self.command == Command::ReadSector {
                    self.wait(3, BYTE, board);
                } else {
                    self.set_drq(true, board); // first byte must be supplied before the data mark
                    self.wait(5, 11 * BYTE, board);
                }
            }
            3 => {
                // Read: deliver one byte per byte time.
                if self.deliver_byte(board) { board.after(Slot::Floppy, BYTE) } else { self.wait(4, 3 * BYTE, board) }
            }
            4 => {
                if self.command == Command::ReadSector && self.current_sector.as_ref().is_some_and(|h| h.data_crc_error)
                {
                    // Data field CRC error terminates the command.
                    self.finish(st::CRC_ERROR, drives, board);
                } else if self.command_register & 0x10 != 0 {
                    // Multiple sectors: continue with the next sector ID.
                    self.sector_register = self.sector_register.wrapping_add(1);
                    self.phase = 1;
                    self.find_sector(drives, board);
                } else {
                    self.status &= !st::BUSY;
                    self.complete(drives, board);
                }
            }
            5 => {
                if self.drq {
                    self.finish(st::LOST_DATA, drives, board);
                    return;
                }
                self.buffer.push(self.data_register);
                self.set_drq(true, board);
                self.wait(7, BYTE, board);
            }
            7 => {
                if self.drq {
                    self.status |= st::LOST_DATA;
                    self.buffer.push(0);
                } else {
                    self.buffer.push(self.data_register);
                }
                let size = self.current_sector.as_ref().map_or(1024, |h| h.size());
                if self.buffer.len() < size {
                    self.set_drq(true, board);
                    board.after(Slot::Floppy, BYTE);
                } else {
                    self.set_drq(false, board);
                    if let (Some(mut disc), Some(h)) = (self.drive(drives).and_then(Drive::image), &self.current_sector)
                    {
                        disc.write_data(h, &self.buffer);
                    }
                    self.wait(4, 3 * BYTE, board);
                }
            }
            _ => self.finish(st::NOT_FOUND, drives, board),
        }
    }

    /// The next buffered byte, into the data register. Returns whether there
    /// are more.
    fn deliver_byte(&mut self, board: &mut Board) -> bool {
        if self.drq {
            self.status |= st::LOST_DATA;
        }
        self.data_register = self.buffer.get(self.buffer_index).copied().unwrap_or(0x4E);
        self.buffer_index += 1;
        self.set_drq(true, board);
        self.buffer_index < self.buffer.len()
    }

    fn find_sector(&mut self, drives: &Drives, board: &mut Board) {
        let writing = self.command == Command::WriteSector;
        if writing && self.drive(drives).and_then(Drive::write_protected) == Some(true) {
            self.finish(st::WRITE_PROTECT, drives, board);
            return;
        }
        // The ID field must match both the track and sector registers.
        let (track, sector, side) = (self.track_register, self.sector_register, self.side);
        let matches = |h: &SectorHeader| h.cylinder == track && h.id == sector;
        // JFD images omit sectors the imager could not read. Holed Out
        // saves a file into one (track 14 side 1 sector 4), so on the
        // original it was writable: a write to a missing standard sector
        // on a formatted track creates it in the copy-on-write overlay.
        if let Some(d) = self.drive(drives).filter(|d| d.has_disc())
            && writing
            && track as i64 == d.head_track
            && sector < 5
            && !self.visible_headers(drives).iter().any(matches)
        {
            if let Some(mut disc) = d.image() {
                disc.add_sector(side, d.head_track as usize, sector);
            }
            self.log(board, format!("created sector side={side} trk={track} sec={sector}"));
        }
        let headers: Vec<_> = self.visible_headers(drives).into_iter().filter(matches).collect();
        let bad_id = !headers.is_empty();
        match next_to_pass(headers.into_iter().filter(|h| !h.id_crc_error), &board.sched) {
            Some((h, delay)) => {
                self.current_sector = Some(h);
                self.wait(2, delay, board);
            }
            None => {
                // Record not found after searching for 5 revolutions; a
                // matching ID with a bad CRC also reports a CRC error.
                if bad_id {
                    self.status |= st::CRC_ERROR;
                }
                let head = self.drive(drives).map_or(-1, |d| d.head_track);
                self.log(board, format!("RNF side={side} trk={track} sec={sector} head={head}"));
                self.wait(9, 5 * REVOLUTION, board);
            }
        }
    }

    fn read_address_event(&mut self, drives: &Drives, board: &mut Board) {
        match self.phase {
            0 => {
                // Next ID field to pass under the head; none on an unformatted
                // track gives Record Not Found after 6 index pulses.
                let Some((h, delay)) = next_to_pass(self.visible_headers(drives).into_iter(), &board.sched) else {
                    self.wait(9, 6 * REVOLUTION, board);
                    return;
                };
                if h.id_crc_error {
                    self.status |= st::CRC_ERROR;
                }
                self.buffer = id_field(&h)[4..].to_vec();
                self.buffer_index = 0;
                self.wait(1, delay, board);
            }
            1 => {
                if self.deliver_byte(board) {
                    board.after(Slot::Floppy, BYTE);
                } else {
                    // The track address is copied into the sector register.
                    self.sector_register = self.buffer.first().copied().unwrap_or(0);
                    self.wait(2, BYTE, board);
                }
            }
            2 => self.finish(0, drives, board),
            _ => self.finish(st::NOT_FOUND, drives, board),
        }
    }

    fn read_track_event(&mut self, drives: &Drives, board: &mut Board) {
        match self.phase {
            0 => {
                self.buffer = self.synthesize_track(drives);
                self.buffer_index = 0;
                self.wait(1, rotational_delay(&board.sched, 0.0), board);
            }
            1 => {
                self.deliver_byte(board);
                self.wait(if self.buffer_index < TRACK_BYTES { 1 } else { 2 }, BYTE, board);
            }
            _ => self.finish(0, drives, board),
        }
    }

    fn write_track_event(&mut self, drives: &Drives, board: &mut Board) {
        match self.phase {
            0 => match self.drive(drives).and_then(Drive::write_protected) {
                Some(false) => {
                    self.buffer.clear();
                    self.set_drq(true, board);
                    self.wait(1, rotational_delay(&board.sched, 0.0) + 3 * BYTE, board);
                }
                Some(true) => self.finish(st::WRITE_PROTECT, drives, board),
                None => self.finish(0, drives, board),
            },
            1 if self.drq => self.finish(st::LOST_DATA, drives, board),
            1 | 2 => {
                self.phase = 2;
                self.buffer.push(if self.drq { 0x4E } else { self.data_register });
                if self.buffer.len() < TRACK_BYTES {
                    self.set_drq(true, board);
                    board.after(Slot::Floppy, BYTE);
                } else {
                    self.apply_formatted_track(drives, board);
                    self.finish(0, drives, board);
                }
            }
            _ => self.finish(0, drives, board),
        }
    }

    /// Build an approximate MFM track byte stream (gaps, ID fields, data fields).
    fn synthesize_track(&self, drives: &Drives) -> Vec<u8> {
        let headers = self.visible_headers(drives);
        let Some(disc) = self.drive(drives).and_then(Drive::image) else { return Vec::new() };
        // An unformatted track reads back as noise-free gap bytes.
        if headers.is_empty() {
            return Vec::new();
        }
        let mut t = vec![0x4E; 60];
        let gap = |t: &mut Vec<u8>, byte: u8, n: usize| t.resize(t.len() + n, byte);
        for h in &headers {
            // Pad with gap bytes up to the sector's recorded position.
            let start = (h.position * TRACK_BYTES as f64) as i64 - 12;
            if start > t.len() as i64 {
                t.resize(start as usize, 0x4E);
            }
            gap(&mut t, 0x00, 12);
            t.extend(id_field(h));
            gap(&mut t, 0x4E, 22);
            gap(&mut t, 0x00, 12);
            let mut field = vec![0xA1, 0xA1, 0xA1, 0xFB];
            field.extend(disc.read_data(h));
            append_crc(&mut field, h.data_crc_error);
            t.extend(field);
            gap(&mut t, 0x4E, 24);
        }
        t
    }

    /// Interpret a Write Track (format) stream: F5 writes A1 sync, F7 writes CRC.
    fn apply_formatted_track(&mut self, drives: &Drives, board: &Board) {
        let Some(d) = self.drive(drives) else { return };
        let Some(mut disc) = d.image() else { return };
        let track = d.head_track;
        let s = &self.buffer;
        let size = disc.geometry().sector_size;
        let mut pending_id = None;
        let mut i = 0;
        while i < s.len() {
            if s[i] == 0xFE && i + 4 < s.len() {
                pending_id = Some(s[i + 3]);
                i += 5;
            } else if let Some(id) = pending_id.filter(|_| matches!(s[i], 0xFB | 0xF8) && i + size < s.len()) {
                disc.format_sector(self.side, track as usize, id as usize, &s[i + 1..=i + size]);
                pending_id = None;
                i += size + 1;
            } else {
                i += 1;
            }
        }
        drop(disc);
        self.log(board, format!("format track {track} side {}", self.side));
    }

    // MARK: Snapshot state

    pub fn save(&self, w: &mut Writer, drives: &Drives) {
        for d in drives {
            w.i64(d.head_track);
            w.bool(d.has_disc());
            if let Some(disc) = d.image() {
                disc.save_state(w);
            }
        }
        w.i64(self.selected_drive.map_or(-1, |d| d as i64));
        w.i64(self.side as i64);
        w.bool(self.double_density);
        for v in [self.status, self.track_register, self.sector_register, self.data_register, self.command_register] {
            w.u8(v);
        }
        w.string(self.command.name());
        w.i64(self.step_direction);
        w.bool(self.type_i);
        w.bool(self.motor_on);
        w.i64(self.motor_idle_revolutions);
        w.data(&self.buffer);
        w.i64(self.buffer_index as i64);
        w.i64(self.phase);
        w.bool(self.drq);
        w.bool(self.intrq);
        w.bool(self.current_sector.is_some());
        if let Some(h) = &self.current_sector {
            h.save(w);
        }
        w.u64(self.command_count);
    }

    pub fn load(&mut self, r: &mut Reader, drives: &mut Drives) -> StateResult<()> {
        for (i, d) in drives.iter_mut().enumerate() {
            d.head_track = r.index(LAST_TRACK as usize, "head track")? as i64;
            if r.bool()? != d.has_disc() {
                return corrupt(format!("drive {i} media does not match the header"));
            }
            if let Some(mut disc) = d.image() {
                disc.load_state(r)?;
            }
        }
        self.selected_drive = match r.i64()? {
            ..0 => None,
            d @ 0..4 => Some(d as usize),
            d => return corrupt(format!("drive {d}")),
        };
        self.side = r.index(1, "disc side")?;
        self.double_density = r.bool()?;
        self.status = r.u8()?;
        self.track_register = r.u8()?;
        self.sector_register = r.u8()?;
        self.data_register = r.u8()?;
        self.command_register = r.u8()?;
        let name = r.string()?;
        let Some(command) = Command::ALL.into_iter().find(|c| c.name() == name) else {
            return corrupt("floppy command");
        };
        self.command = command;
        self.step_direction = r.i64()?.signum();
        self.type_i = r.bool()?;
        self.motor_on = r.bool()?;
        self.motor_idle_revolutions = r.i64()?;
        self.buffer = r.data(16384)?;
        self.buffer_index = r.index(TRACK_BYTES * 4, "floppy buffer index")?;
        self.phase = r.i64()?;
        self.drq = r.bool()?;
        self.intrq = r.bool()?;
        self.current_sector = if r.bool()? { Some(SectorHeader::load(r)?) } else { None };
        self.command_count = r.u64()?;
        Ok(())
    }
}

/// An ID field as it's on the disc, from its address mark to its CRC.
fn id_field(h: &SectorHeader) -> Vec<u8> {
    let mut id = vec![0xA1, 0xA1, 0xA1, 0xFE, h.cylinder, h.head, h.id, h.size_code];
    append_crc(&mut id, h.id_crc_error);
    id
}

fn append_crc(field: &mut Vec<u8>, bad: bool) {
    let crc = crc16::ccitt(field) ^ if bad { 0xFFFF } else { 0 };
    field.extend(crc.to_be_bytes());
}
