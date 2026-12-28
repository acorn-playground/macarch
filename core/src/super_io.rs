//! The "new I/O" of the A5000, A4000, A3010 and A3020: an 82C711 combined
//! I/O controller in IOC bank 1, addressed by PC port number
//! ((address >> 2) & &3FF), and the IOEB in bank 5.
//!
//!   &1F0-&1F7, &3F6  IDE task file (data port word-wide at bank 1 +&7C0)
//!   &3F2-&3F7        floppy controller (765 core)
//!   &278, &279       printer data and status
//!   &3F0, &3F1       configuration mode (&55 &55 to enter, &AA to leave)
//!
//! Serial ports are not modelled beyond answering the 82C711's presence
//! check (&3FF reads &55).

use crate::board::Board;
use crate::fdc765::Fdc765;
use crate::floppy_drive::Drives;
use crate::ide::Ide;
use crate::state::{Reader, StateResult, Writer};
use crate::vidc::Vidc;
use arc_media::model::MonitorType;

/// The floppy's DMA acknowledge range, and its terminal count address.
const DACK: std::ops::RangeInclusive<u32> = 0x0301_2000..=TERMINAL_COUNT;
const TERMINAL_COUNT: u32 = 0x0302_A000;
/// The IDE data port.
const DATA_PORT: u32 = 0x7C0;

pub struct SuperIo {
    pub fdc: Fdc765,
    pub ide: Option<Ide>,

    config_keys: u32,
    config_index: u8,
    config_registers: [u8; 16],
    printer_data: u8,

    /// IOEB video clock select (0: 24 MHz, 1: 25.175 MHz, 2: 36 MHz).
    pub clock_select: u8,
    sync_invert: bool,
    /// The A3010's joystick ports, read through the IOEB.
    joystick_ports: bool,
    /// The monitor plugged in, which RISC OS 3.1 reads from the ID lines
    /// to pick a screen mode when MonitorType is Auto.
    monitor: MonitorType,
    /// MACARCH_SIO_TRACE=1: every 82C711 and IOEB access to stderr.
    trace: bool,
}

fn port(a: u32) -> u32 {
    (a >> 2) & 0x3FF
}

impl SuperIo {
    pub fn new(ide: Option<Ide>, joystick_ports: bool, monitor: MonitorType) -> Self {
        SuperIo {
            fdc: Fdc765::new(),
            ide,
            config_keys: 0,
            config_index: 0,
            config_registers: [0; 16],
            printer_data: 0,
            clock_select: 0,
            sync_invert: false,
            joystick_ports,
            monitor,
            trace: std::env::var_os("MACARCH_SIO_TRACE").is_some(),
        }
    }

    pub fn reset(&mut self, vidc: &mut Vidc, drives: &Drives, board: &mut Board) {
        self.config_keys = 0;
        self.set_clock(0, vidc);
        self.fdc.reset(drives, board);
        if let Some(ide) = &mut self.ide {
            ide.reset(board);
        }
    }

    // MARK: 82C711 (bank 1)

    pub fn read(&mut self, a: u32, drives: &Drives, board: &mut Board) -> u32 {
        let v = self.read_port(a, drives, board);
        if self.trace {
            eprintln!("SIO read {a:07X} port {:03X} -> {v:02X}", port(a));
        }
        v
    }

    fn read_port(&mut self, a: u32, drives: &Drives, board: &mut Board) -> u32 {
        let p = port(a);
        if let Some(ide) = &mut self.ide
            && a & 0xFFF == DATA_PORT
        {
            return ide.read_data(board) as u32;
        }
        if self.config_keys == 2 && p == 0x3F1 {
            return self.config_registers[(self.config_index & 15) as usize] as u32;
        }
        let v = match p {
            0x1F0..=0x1F7 | 0x3F6 => self.ide.as_mut().map_or(0xFF, |ide| ide.read(p, board)),
            0x3F0..=0x3F7 => self.fdc.read(p, drives, board),
            0x3FF => 0x55, // serial scratch register: the chip is present
            0x279 => 0xDF, // printer: not busy, selected, no error
            _ => 0xFF,
        };
        v as u32
    }

    pub fn write(&mut self, a: u32, bus_value: u32, drives: &mut Drives, board: &mut Board) {
        let p = port(a);
        if self.trace {
            eprintln!("SIO write {a:07X} port {p:03X} = {bus_value:08X}");
        }
        let v = (bus_value >> 16) as u8;
        if let Some(ide) = &mut self.ide
            && a & 0xFFF == DATA_PORT
        {
            ide.write_data((bus_value >> 16) as u16, board);
            return;
        }
        if p == 0x3F0 {
            if self.config_keys < 2 {
                self.config_keys = if v == 0x55 { self.config_keys + 1 } else { 0 };
                if self.config_keys > 0 {
                    return;
                }
            } else {
                if v == 0xAA {
                    self.config_keys = 0;
                } else {
                    self.config_index = v;
                }
                return;
            }
        } else if self.config_keys < 2 {
            self.config_keys = 0;
        }
        if self.config_keys == 2 && p == 0x3F1 {
            self.config_registers[(self.config_index & 15) as usize] = v;
            return;
        }
        match p {
            0x1F0..=0x1F7 | 0x3F6 => {
                if let Some(ide) = &mut self.ide {
                    ide.write(p, v, board);
                }
            }
            0x3F0..=0x3F7 => self.fdc.write(p, v, drives, board),
            0x278 => self.printer_data = v,
            _ => {}
        }
    }

    // MARK: Floppy DMA (DACK range &3012000-&302A000)

    pub fn is_dack(a: u32) -> bool {
        DACK.contains(&a)
    }

    pub fn dma_read(&mut self, a: u32, drives: &Drives, board: &mut Board) -> u32 {
        self.fdc.dma_read(a == TERMINAL_COUNT, a, drives, board) as u32
    }

    pub fn dma_write(&mut self, a: u32, bus_value: u32, drives: &Drives, board: &mut Board) {
        self.fdc.dma_write((bus_value >> 16) as u8, a == TERMINAL_COUNT, drives, board);
    }

    // MARK: IOEB (bank 5)

    pub fn read_ioeb(&self, a: u32, vidc: &Vidc, board: &Board) -> u32 {
        if self.trace {
            eprintln!("IOEB read {a:07X}");
        }
        match a & 0xF8 {
            0x50 => 0x05, // device ID: IOEB
            0x70 => {
                // Monitor ID lines. A standard 15 kHz monitor reads &E with bit 0
                // following horizontal sync; a multisync &B with bit 2 following
                // it; a colour VGA monitor &E with no sync on the lines.
                let sync = vidc.horizontal_sync_active(board) != self.sync_invert;
                match self.monitor {
                    MonitorType::Standard => 0x0E | sync as u32,
                    MonitorType::Multisync => 0x0B | (sync as u32) << 2,
                    MonitorType::Vga => 0x0E,
                }
            }
            0x78 if self.joystick_ports => 0x7F, // A3010 joysticks: nothing pressed
            _ => 0xFF,
        }
    }

    pub fn write_ioeb(&mut self, a: u32, bus_value: u32, vidc: &mut Vidc) {
        if self.trace {
            eprintln!("IOEB write {a:07X} = {bus_value:08X}");
        }
        if a & 0xF8 == 0x48 {
            let v = (bus_value >> 16) as u8;
            self.set_clock(v & 3, vidc);
            self.sync_invert = v & 4 != 0;
        }
    }

    fn set_clock(&mut self, c: u8, vidc: &mut Vidc) {
        self.clock_select = c;
        vidc.base_clock_hz = [24_000_000, 25_175_000, 36_000_000, 24_000_000][(c & 3) as usize];
    }

    // MARK: Snapshot

    pub fn save(&self, w: &mut Writer, drives: &Drives) {
        w.u32(self.config_keys);
        w.u8(self.config_index);
        w.raw(&self.config_registers);
        w.u8(self.printer_data);
        w.u8(self.clock_select);
        w.bool(self.sync_invert);
        self.fdc.save(w, drives);
        if let Some(ide) = &self.ide {
            ide.save(w);
        }
    }

    pub fn load(&mut self, r: &mut Reader, vidc: &mut Vidc, drives: &mut Drives) -> StateResult<()> {
        self.config_keys = r.u32()?.min(2);
        self.config_index = r.u8()?;
        r.raw_into(&mut self.config_registers)?;
        self.printer_data = r.u8()?;
        self.set_clock(r.u8()?, vidc);
        self.sync_invert = r.bool()?;
        self.fdc.load(r, drives)?;
        if let Some(ide) = &mut self.ide {
            ide.load(r)?;
        }
        Ok(())
    }
}
