//! What the machine's doing, as data for tools to show.

use crate::arm::{FLAG_F, FLAG_I, Mode, Vector};
use crate::debug::flag_text;
use crate::machine::Machine;
use crate::memc::Space;
use arc_media::disasm::disassemble;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MachineStatus {
    pub model: &'static str,
    pub cpu: &'static str,
    #[serde(rename = "ramKB")]
    pub ram_kb: usize,
    pub rom_version: String,
    #[serde(rename = "romSHA256")]
    pub rom_sha256: String,
    pub powered_on: bool,
    pub guest_ticks: u64,
    pub guest_seconds: f64,
    pub instructions: u64,
    pub pc: String,
    pub mode: &'static str,
    pub irq_disabled: bool,
    pub fiq_disabled: bool,
    pub frame_count: u64,
    pub display: BTreeMap<&'static str, i64>,
    pub floppies: Vec<FloppyStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_exception: Option<String>,
    pub recent_device_log: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FloppyStatus {
    pub drive: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub modified: bool,
    pub write_protected: bool,
    pub head_track: i64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterDump {
    pub registers: BTreeMap<String, String>,
    pub r15: String,
    pub pc: String,
    pub flags: String,
    pub mode: &'static str,
    pub irq_disabled: bool,
    pub fiq_disabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub banked: Option<BTreeMap<&'static str, Vec<String>>>,
    pub disassembly: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsSummary {
    pub exception_counts: BTreeMap<&'static str, u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_exception: Option<String>,
    pub interrupt_counts: BTreeMap<&'static str, u64>,
    #[serde(rename = "iocIRQA")]
    pub ioc_irq_a: String,
    #[serde(rename = "iocIRQB")]
    pub ioc_irq_b: String,
    #[serde(rename = "iocFIQ")]
    pub ioc_fiq: String,
    pub memc: BTreeMap<&'static str, String>,
    pub floppy_commands: u64,
    pub recent_floppy_trace: Vec<String>,
    #[serde(rename = "topSWIs")]
    pub top_swis: BTreeMap<String, u64>,
    pub recent_text: String,
    pub device_log: Vec<String>,
    pub keyboard: String,
    pub sound: BTreeMap<&'static str, String>,
}

fn hex32(v: u32) -> String {
    format!("0x{v:08X}")
}

const VECTORS: [Vector; 8] = [
    Vector::Reset,
    Vector::Undefined,
    Vector::Swi,
    Vector::PrefetchAbort,
    Vector::DataAbort,
    Vector::AddressException,
    Vector::Irq,
    Vector::Fiq,
];

/// As `Ioc::counts` has them.
const INTERRUPTS: [&str; 24] = [
    "A0 printerBusy",
    "A1 ring",
    "A2 printerAck",
    "A3 vsync",
    "A4 powerOn",
    "A5 timer0",
    "A6 timer1",
    "A7 force",
    "B0 poduleFIQ",
    "B1 sound",
    "B2 serial",
    "B3 hd",
    "B4 discChanged",
    "B5 podule",
    "B6 kbdTx",
    "B7 kbdRx",
    "F0 floppyDRQ",
    "F1 floppyIRQ",
    "F2 econet",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7 force",
];

impl Machine {
    fn last_exception(&self) -> Option<String> {
        self.cpu
            .last_exception
            .map(|e| format!("{} at {} (instruction #{})", e.vector.name(), hex32(e.address), e.instruction_count))
    }

    pub fn status(&self) -> MachineStatus {
        let (c, cpu) = (&self.configuration, &self.cpu);
        MachineStatus {
            model: c.model.name(),
            cpu: c.cpu.name(),
            ram_kb: c.ram_kb,
            rom_version: self.rom.version_string.clone(),
            rom_sha256: self.rom.sha256.clone(),
            powered_on: self.powered_on,
            guest_ticks: self.ticks(),
            guest_seconds: self.seconds(),
            instructions: cpu.instruction_count,
            pc: hex32(cpu.pc),
            mode: cpu.mode().name(),
            irq_disabled: cpu.psr & FLAG_I != 0,
            fiq_disabled: cpu.psr & FLAG_F != 0,
            frame_count: self.bus.vidc.frame_count,
            display: self.bus.vidc.timing_summary().into_iter().collect(),
            floppies: self.floppy_status(),
            last_exception: self.last_exception(),
            recent_device_log: self.bus.board.log.last(10).cloned().collect(),
        }
    }

    pub fn floppy_status(&self) -> Vec<FloppyStatus> {
        let status = |(drive, d): (usize, &crate::floppy_drive::Drive)| {
            let empty = FloppyStatus { drive, head_track: d.head_track, ..FloppyStatus::default() };
            match d.image() {
                None => (drive == 0).then_some(empty),
                Some(disc) => Some(FloppyStatus {
                    path: disc.source_path().map(str::to_string),
                    format: Some(disc.geometry().format_name.clone()),
                    sha256: Some(disc.sha256().to_string()),
                    modified: disc.is_modified(),
                    write_protected: disc.write_protected,
                    ..empty
                }),
            }
        };
        self.bus.drives.iter().enumerate().filter_map(status).collect()
    }

    pub fn register_dump(&self, banked: bool) -> RegisterDump {
        let cpu = &self.cpu;
        let bank = |m: Mode| {
            let registers = cpu.banked_registers(m);
            (m.name(), registers.iter().enumerate().map(|(i, v)| format!("r{}={}", i + 8, hex32(*v))).collect())
        };
        let modes = [Mode::User, Mode::Fiq, Mode::Irq, Mode::Supervisor];
        let instruction = self.bus.memc.debug_read_word(cpu.pc, Space::Logical).unwrap_or(0);
        RegisterDump {
            registers: (0..15).map(|i| (format!("r{i}"), hex32(cpu.r[i]))).collect(),
            r15: hex32(cpu.r15()),
            pc: hex32(cpu.pc),
            flags: flag_text(cpu.psr)[..4].to_string(),
            mode: cpu.mode().name(),
            irq_disabled: cpu.psr & FLAG_I != 0,
            fiq_disabled: cpu.psr & FLAG_F != 0,
            banked: banked.then(|| modes.into_iter().map(bank).collect()),
            disassembly: format!("{}: {}", hex32(cpu.pc), disassemble(instruction, cpu.pc)),
        }
    }

    pub fn disassemble(&self, address: u32, count: u32) -> Vec<String> {
        let line = |i: u32| {
            let a = address.wrapping_add(i.wrapping_mul(4));
            match self.bus.memc.debug_read_word(a, Space::Logical) {
                Some(w) => format!("{}: {w:08X}  {}", hex32(a), disassemble(w, a)),
                None => format!("{}: <unmapped>", hex32(a)),
            }
        };
        (0..count).map(line).collect()
    }

    pub fn diagnostics(&self) -> DiagnosticsSummary {
        let b = &self.bus;
        let (ioc, memc) = (&b.board.ioc, &b.memc);
        let mut swis: Vec<(u32, u64)> = b.swis.counts.iter().map(|(k, v)| (*k, *v)).collect();
        swis.sort_by_key(|(k, v)| (std::cmp::Reverse(*v), *k));
        swis.truncate(200);
        let interrupts = |status: u8, mask: u8| format!("status={status:02X} mask={mask:02X}");
        let latches: Vec<String> = ioc.timers.iter().map(|t| t.latch.to_string()).collect();
        let text = self.recent_text();
        let recent = text.char_indices().rev().nth(1499).map_or(0, |(i, _)| i);
        DiagnosticsSummary {
            exception_counts: VECTORS.iter().map(|v| v.name()).zip(self.cpu.exception_counts).collect(),
            last_exception: self.last_exception(),
            interrupt_counts: INTERRUPTS.into_iter().zip(ioc.counts).filter(|(_, n)| *n > 0).collect(),
            ioc_irq_a: interrupts(ioc.irq_a_status, ioc.irq_a_mask),
            ioc_irq_b: interrupts(ioc.irq_b_status, ioc.irq_b_mask),
            ioc_fiq: interrupts(ioc.fiq_status, ioc.fiq_mask),
            memc: BTreeMap::from([
                ("pageSize", format!("{}KB", 4 << memc.page_size_code)),
                ("osMode", memc.os_mode.to_string()),
                ("videoDMA", memc.video_dma_enabled.to_string()),
                ("soundDMA", memc.sound_dma_enabled.to_string()),
                ("romOverlay", memc.rom_overlay.to_string()),
                ("vinit", hex32(memc.vinit)),
                ("vstart", hex32(memc.vstart)),
                ("vend", hex32(memc.vend)),
                ("cinit", hex32(memc.cinit)),
                ("highROMSpeed", memc.high_rom_speed.to_string()),
                ("iocTimerLatches", latches.join(",")),
            ]),
            floppy_commands: b.fdc.command_count,
            recent_floppy_trace: b.fdc.trace.last(16).map(ToString::to_string).collect(),
            top_swis: swis.into_iter().map(|(k, v)| (format!("&{k:X}"), v)).collect(),
            recent_text: text[recent..].to_string(),
            device_log: b.board.log.last(20).cloned().collect(),
            keyboard: b.keyboard.describe(),
            sound: b.vidc.sound_summary(memc, &b.board).into_iter().collect(),
        }
    }
}
