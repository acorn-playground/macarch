//! The complete machine: ARM2 + MEMC + IOC + VIDC + WD1772 + keyboard +
//! CMOS, and what later models have besides.

use crate::arm::{Arm2, ArmBus, CpuStop, clock};
use crate::board::Board;
use crate::bus::{Bus, SwiWatch};
use crate::cache::Arm3Cache;
use crate::cmos::CmosRules;
use crate::configuration::MachineConfiguration;
use crate::debug::Debugger;
use crate::econet::EconetModule;
#[cfg(feature = "econet")]
use crate::econet::{LineState, LineStation, Symbol};
use crate::fdc765;
use crate::floppy_drive::Drives;
use crate::hd63463::Hd63463;
use crate::ide::Ide;
use crate::keyboard::{self, Keyboard};
use crate::memc::Memc;
use crate::rtc::Pcf8583;
use crate::scheduler::Slot;
use crate::state::{Reader, StateResult, Writer, corrupt};
use crate::super_io::SuperIo;
use crate::vidc::{Vidc, VideoFrame};
use crate::wd1772::Wd1772;
use arc_media::floppy::SharedFloppy;
use arc_media::hard_disc::{HardDiscImage, SharedHardDisc};
use arc_media::model::{CpuType, MachineModel};
use arc_media::rom::RomImage;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, PoisonError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MachineError {
    NoRom,
    Rom(String),
    BadConfiguration(String),
    /// A hard disc image can't be used.
    HardDisc(String),
}

impl std::fmt::Display for MachineError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            MachineError::NoRom => write!(f, "No RISC OS ROM configured. Supply a ROM image (file or directory)."),
            MachineError::BadConfiguration(s) => write!(f, "Bad configuration: {s}"),
            MachineError::Rom(s) | MachineError::HardDisc(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for MachineError {}

/// Scheduled input events (guest-time ordered).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct InputEvent {
    pub tick: u64,
    #[serde(flatten)]
    pub action: InputAction,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InputAction {
    KeyDown(u8),
    KeyUp(u8),
    MouseMove(i64, i64),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(i32)]
pub enum StopReason {
    Completed,
    /// The debugger has stopped the machine (see `Debugger::stop_reason`).
    Stopped,
    InstructionBudget,
    FrameLimit,
}

/// A run in progress: `Machine::advance` takes it from one completed frame
/// to the next.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Run {
    target: u64,
    instructions_left: u64,
    refused: bool,
}

/// The A3000's keyboard LEDs and floppy drive light.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Lights {
    pub caps_lock: bool,
    pub num_lock: bool,
    pub scroll_lock: bool,
    pub drive: bool,
}

/// A machine on a network leaves its power-on reset a little after the
/// others, by its station number: 97 µs a station. Real machines
/// switched on together never start in the same instant, but emulated
/// ones would, and identical machines then do everything at exactly
/// the same time, network transmissions too, so they collide for ever.
/// (Stations up to 103 apart are at least 97 µs apart on any
/// centisecond tick, longer than a byte takes to cross the line.)
const POWER_ON_SKEW_PER_STATION: u64 = 2_328;

pub struct Machine {
    pub configuration: MachineConfiguration,
    pub rom: Arc<RomImage>,
    pub cpu: Arm2,
    pub bus: Bus,
    pub powered_on: bool,
    pub reset_count: i64,
    input_queue: Vec<InputEvent>,
    /// Every live input (key, button, mouse movement) as it arrives, when
    /// it's being recorded, so a rewind can replay it on the same tick.
    pub recorded_inputs: Option<Vec<InputEvent>>,
    /// Nominal end of the last run. The CPU stops at the first instruction
    /// boundary at or after a target, so relative runs count from here rather
    /// than from the overshoot; otherwise splitting a run would shift time.
    run_target: u64,
    /// Until then, time passes but the CPU waits.
    cpu_held_until: u64,
    /// The debugger, once anything has used it.
    debugger: Option<Box<Debugger>>,

    /// Watch writes to the physical RAM behind this logical range (its
    /// address and length), resolved whenever runs start (so the watch
    /// follows the page once mapped).
    pub watch_logical: Option<(u32, u32)>,
    /// The system font found in the ROM, for reading the screen as text.
    pub(crate) system_font: Option<crate::screen_text::Font>,
}

impl Machine {
    /// Loads the configuration's ROM and hard discs from their files.
    pub fn from_files(configuration: MachineConfiguration) -> Result<Self, MachineError> {
        if configuration.rom_paths.is_empty() {
            return Err(MachineError::NoRom);
        }
        let rom = RomImage::load(&configuration.rom_paths).map_err(|e| MachineError::Rom(e.to_string()))?;
        Self::new(configuration, Arc::new(rom), None)
    }

    /// `hard_discs`, when given, are already-open images to fit (by drive)
    /// instead of opening the configuration's.
    pub fn new(
        configuration: MachineConfiguration,
        rom: Arc<RomImage>,
        hard_discs: Option<&[Option<SharedHardDisc>]>,
    ) -> Result<Self, MachineError> {
        let bad = |why: String| Err(MachineError::BadConfiguration(why));
        let model = configuration.model;
        if !model.ram_choices().contains(&configuration.ram_kb) {
            let choices: Vec<String> = model.ram_choices().iter().map(|kb| format!("{kb} KB")).collect();
            return bad(format!("{} takes {} of RAM", model.display_name(), choices.join(", ")));
        }
        if !model.cpu_choices().contains(&configuration.cpu) {
            return bad(format!("{} cannot be fitted with an {}", model.display_name(), configuration.cpu.name()));
        }
        if rom.data.len() > 8 << 20 {
            return Err(MachineError::Rom("ROM images are at most 8 MB".into()));
        }

        let mut memc = Memc::new(
            configuration.ram_kb * 1024,
            &rom.data,
            model.memory_clock_mhz() as u64,
            model == MachineModel::A540,
        );
        let mut cpu = Arm2::new();
        if configuration.cpu.is_arm3() {
            cpu.has_swp = true;
            memc.cache = Some(Box::new(Arm3Cache::new()));
            memc.turbo_shift = configuration.cpu.turbo_shift();
        }
        if configuration.cpu == CpuType::Arm250 {
            cpu.has_swp = true;
        }

        // Hard disc images: the ones passed in, or opened from the configuration.
        let mut images: [Option<SharedHardDisc>; 2] = [None, None];
        for (i, image) in images.iter_mut().enumerate().take(model.hard_disc_slots()) {
            *image = match (hard_discs, configuration.hard_discs.get(i)) {
                (Some(open), _) => open.get(i).cloned().flatten(),
                (None, Some(Some(path))) => {
                    let disc = HardDiscImage::open(path, model.hard_disc_sector_size() as i64);
                    Some(Arc::new(disc.map_err(|e| MachineError::HardDisc(e.to_string()))?))
                }
                _ => None,
            };
        }
        let (mut hdc, mut super_io) = (None, None);
        if model.has_st506() {
            hdc = Some(Hd63463::new(images));
        } else if model.has_new_io() {
            let ide = model.has_ide().then(|| Ide::new(images));
            super_io = Some(SuperIo::new(ide, model == MachineModel::A3010, configuration.monitor_type()));
        }

        let mut econet = None;
        if let Some(station) = configuration.econet_station {
            let Some(station) = u8::try_from(station).ok().filter(|s| (1..=254).contains(s)) else {
                return bad("Econet station numbers go from 1 to 254".into());
            };
            if cfg!(not(feature = "econet")) {
                return bad("This was built without Econet".into());
            }
            if !model.takes_econet() {
                return bad(format!("The {} has no Econet header", model.display_name()));
            }
            econet = Some(EconetModule::new(station));
        }

        let mut fdc = Wd1772::new();
        // A3000 and the later 82C711 machines use different change-signal wiring.
        fdc.original_disc_change_wiring = model != MachineModel::A3000 && !model.has_new_io();
        let settings = configuration.cmos_settings.clone();
        let sets_cmos = model.hard_disc_slots() > 0 || econet.is_some() || !settings.is_empty();
        let cmos = CmosRules {
            hard_disc_interface: model.hard_disc_slots() > 0,
            ide: model.has_ide(),
            settings,
            during_reset: sets_cmos && !configuration.power_on_keys.is_empty(),
            ..CmosRules::default()
        };
        let mut machine = Machine {
            cpu,
            bus: Bus {
                board: Board::new(),
                memc,
                vidc: Vidc::new(),
                keyboard: Keyboard::new(),
                rtc: Pcf8583::new(configuration.rtc_epoch),
                drives: Drives::default(),
                fdc,
                hdc,
                super_io,
                econet,
                cmos,
                swis: SwiWatch::default(),
            },
            powered_on: false,
            reset_count: 0,
            input_queue: Vec::new(),
            recorded_inputs: None,
            run_target: 0,
            cpu_held_until: 0,
            debugger: None,
            watch_logical: None,
            system_font: None,
            rom,
            configuration,
        };
        if let Some(cmos) = machine.configuration.cmos_path.as_ref().and_then(|p| std::fs::read(p).ok())
            && cmos.len() >= 240
        {
            machine.load_cmos(&cmos);
        }
        Ok(machine)
    }

    // MARK: Power / reset

    pub fn power_on(&mut self) {
        let bus = &mut self.bus;
        bus.board.sched.ticks = 0;
        self.run_target = 0;
        bus.memc.reset();
        bus.board.power_on_ioc();
        bus.vidc.power_on(&mut bus.board);
        self.reset_peripherals();
        self.bus.configure_cmos();
        self.cpu.reset(&mut self.bus);
        self.cpu_held_until = self.bus.econet.as_ref().map_or(0, |e| e.station as u64 * POWER_ON_SKEW_PER_STATION);
        self.powered_on = true;
        self.bus.rtc.epoch_ticks = 0;
        let keys = self.configuration.power_on_keys.clone();
        for &k in &keys {
            self.bus.keyboard.key_down(k);
        }
        if !keys.is_empty() {
            // RISC OS clears memory before it reads the keyboard, so with
            // more than 4 MB keys must be held longer (measured on an A540:
            // under 5 s at 8 MB, under 8 s at 16 MB).
            let ram_kb = self.configuration.ram_kb as i64;
            let mut ms = self.configuration.power_on_keys_ms.max(if ram_kb > 4096 { 2000 + ram_kb / 2 } else { 0 });
            // RISC OS 3.1x's self-test, given a ROM bigger than its 2 MB that
            // isn't a mirror of it (one with an extension ROM after it, in
            // sockets wired for 4 MB), tests for 31 s longer before RISC OS
            // reads the keyboard, on every model. (ArcLibre's, from RISC OS
            // 3.60, doesn't.)
            let rom = &self.rom;
            let (first, second) = rom.data.split_at(rom.data.len() / 2);
            if rom.data.len() > 2 << 20 && rom.version_string.starts_with("RISC OS 3") && first != second {
                ms += 32_000;
            }
            let tick = clock::milliseconds(ms.max(0) as u64);
            for k in keys {
                self.schedule(InputEvent { tick, action: InputAction::KeyUp(k) });
            }
        }
    }

    fn reset_peripherals(&mut self) {
        let Bus { board, drives, vidc, fdc, hdc, super_io, .. } = &mut self.bus;
        fdc.master_reset(drives, board);
        if let Some(h) = hdc {
            h.reset(board);
        }
        if let Some(sio) = super_io {
            sio.reset(vidc, drives, board);
        }
        self.bus.with_econet((), |e, now| e.reset(now));
    }

    /// Reset button: restarts the CPU and MEMC but keeps RAM, CMOS and media.
    pub fn reset(&mut self) {
        self.reset_count += 1;
        self.bus.configure_cmos();
        self.bus.memc.reset();
        self.bus.board.ioc.reset();
        self.reset_peripherals();
        self.cpu.reset(&mut self.bus);
    }

    // MARK: Execution

    pub fn ticks(&self) -> u64 {
        self.bus.board.now()
    }

    /// Nominal guest time reached by the last run (excludes instruction
    /// overshoot, which is at most one instruction plus DMA); script times
    /// relative to "now" should count from this. Ticks advanced by other
    /// means (single-stepping) move it forward.
    pub fn nominal_ticks(&self) -> u64 {
        if self.ticks() <= self.run_target.wrapping_add(24_000) { self.run_target } else { self.ticks() }
    }

    pub fn seconds(&self) -> f64 {
        self.ticks() as f64 / clock::TICKS_PER_SECOND as f64
    }

    /// Starts a run until the guest clock reaches `target` ticks, or
    /// `max_instructions` have run.
    pub fn begin_run(&mut self, target: u64, max_instructions: u64) -> Run {
        if !self.powered_on {
            self.power_on();
        }
        let refused = self.is_stopped_by_debugger();
        if !refused {
            self.run_target = target;
        }
        Run { target, instructions_left: max_instructions, refused }
    }

    /// Runs on until a frame has been completed (`None`: call again) or the
    /// run ends. What a host does between the two happens at the same
    /// moment of guest time however long its runs are.
    pub fn advance(&mut self, run: &mut Run) -> Option<StopReason> {
        if run.refused {
            return Some(StopReason::Stopped);
        }
        let target = run.target;
        while self.ticks() < target.min(self.cpu_held_until) {
            if self.dispatch() {
                return None;
            }
            self.bus.board.sched.ticks = target.min(self.cpu_held_until).min(self.bus.board.sched.next());
        }
        while self.ticks() < target {
            if let Some((address, count)) = self.watch_logical
                && let Some(p) = self.bus.memc.debug_translate(address)
            {
                self.bus.memc.write_watch = Some((p, p.wrapping_add(count).wrapping_sub(1)));
            }
            if self.dispatch() {
                return None;
            }
            let sched = &mut self.bus.board.sched;
            sched.stop_at = target.min(sched.next());
            if sched.ticks >= sched.stop_at {
                continue;
            }
            let before = self.cpu.instruction_count;
            let stop = self.run_cpu(run.instructions_left);
            if run.instructions_left != u64::MAX {
                let done = self.cpu.instruction_count.wrapping_sub(before);
                run.instructions_left = run.instructions_left.saturating_sub(done);
            }
            // Stopped early: time now runs on from here, not from the target.
            if let Some(stop) = stop.or((run.instructions_left == 0).then_some(StopReason::InstructionBudget)) {
                self.run_target = self.ticks();
                return Some(stop);
            }
        }
        if self.dispatch() { None } else { Some(StopReason::Completed) }
    }

    fn run_cpu(&mut self, max_instructions: u64) -> Option<StopReason> {
        if let Some(d) = self.debugger.as_mut().filter(|d| d.is_watching()) {
            return d.run_cpu(&mut self.cpu, &mut self.bus, max_instructions);
        }
        match self.cpu.run(&mut self.bus, max_instructions) {
            CpuStop::None => None,
            CpuStop::Budget => Some(StopReason::InstructionBudget),
        }
    }

    /// Handles every event that's due, stopping when one has completed a
    /// frame (returning true).
    fn dispatch(&mut self) -> bool {
        if self.bus.board.ioc_trace.is_some() {
            // (As if from the instruction before the one that's next.)
            self.bus.board.pc = self.cpu.pc.wrapping_sub(4);
        }
        while let Some(slot) = self.bus.board.sched.take_due() {
            match slot {
                Slot::Input => self.process_input(),
                Slot::VideoLine => {
                    if let Some(d) = &mut self.debugger {
                        d.video_line(self.bus.vidc.raster);
                    }
                }
                _ => {}
            }
            if self.bus.event(slot) {
                return true;
            }
        }
        false
    }

    /// Run until the guest clock reaches `target` ticks.
    pub fn run_until(&mut self, target: u64) -> StopReason {
        self.run_limited(target, u64::MAX)
    }

    pub fn run_limited(&mut self, target: u64, max_instructions: u64) -> StopReason {
        let mut run = self.begin_run(target, max_instructions);
        loop {
            if let Some(reason) = self.advance(&mut run) {
                return reason;
            }
        }
    }

    pub fn run(&mut self, ticks: u64) -> StopReason {
        // Count from the nominal end of the last run, not the overshoot.
        self.run_until(self.nominal_ticks().wrapping_add(ticks))
    }

    pub fn run_seconds(&mut self, seconds: f64) -> StopReason {
        self.run((seconds * clock::TICKS_PER_SECOND as f64) as u64)
    }

    /// Run until `n` more video frames have completed (bounded by `max_seconds` guest time).
    pub fn run_frames(&mut self, n: u64, max_seconds: f64) -> StopReason {
        let target = self.bus.vidc.frame_count.wrapping_add(n);
        let limit = self.ticks().wrapping_add((max_seconds * clock::TICKS_PER_SECOND as f64) as u64);
        while self.bus.vidc.frame_count < target {
            if self.ticks() >= limit {
                return StopReason::FrameLimit;
            }
            let reason = self.run_until(limit.min(self.ticks().wrapping_add(24_000)));
            if reason != StopReason::Completed {
                return reason;
            }
        }
        StopReason::Completed
    }

    /// Executes `n` instructions (stepping into interrupts), as the
    /// debugger's Step Into does.
    pub fn step(&mut self, n: usize) -> StopReason {
        if !self.powered_on {
            self.power_on();
        }
        for _ in 0..n {
            self.run_command(crate::debug::RunCommand::StepInstruction, clock::TICKS_PER_SECOND);
        }
        if self.is_stopped_by_debugger() { StopReason::Stopped } else { StopReason::Completed }
    }

    // MARK: Debugger

    /// Does something with the debugger, created when first used, and the
    /// machine it's looking at.
    pub fn debug<T>(&mut self, f: impl FnOnce(&mut Debugger, &mut Arm2, &mut Bus) -> T) -> T {
        f(self.debugger.get_or_insert_default(), &mut self.cpu, &mut self.bus)
    }

    /// The debugger if anything has used it (so checks don't create one).
    pub fn debugger_if_created(&self) -> Option<&Debugger> {
        self.debugger.as_deref()
    }

    /// Runs return at once while the debugger holds the machine stopped.
    pub fn is_stopped_by_debugger(&self) -> bool {
        self.debugger.as_ref().is_some_and(|d| d.is_stopped())
    }

    /// After stopping on an instruction count: deliver what is due on this
    /// tick and enter a pending interrupt, as the next run would before the
    /// instruction, so the PC shows where execution really goes next.
    pub(crate) fn settle_before_instruction(&mut self) {
        while self.dispatch() {}
        if let Some(vector) = self.cpu.take_interrupt(&mut self.bus)
            && let Some(d) = &mut self.debugger
        {
            d.interrupt_taken(&self.cpu, &mut self.bus, vector);
        }
    }

    // MARK: Input

    fn live_input(&mut self, action: InputAction) {
        let tick = self.ticks();
        if let Some(recorded) = &mut self.recorded_inputs {
            recorded.push(InputEvent { tick, action });
        }
        self.input(action);
        self.bus.pump_keyboard();
    }

    fn input(&mut self, action: InputAction) {
        let keyboard = &mut self.bus.keyboard;
        match action {
            InputAction::KeyDown(k) => keyboard.key_down(k),
            InputAction::KeyUp(k) => keyboard.key_up(k),
            InputAction::MouseMove(dx, dy) => keyboard.mouse_move(dx, dy),
        }
    }

    pub fn key_down(&mut self, code: u8) {
        self.live_input(InputAction::KeyDown(code));
    }

    pub fn key_up(&mut self, code: u8) {
        self.live_input(InputAction::KeyUp(code));
    }

    pub fn mouse_move(&mut self, dx: i64, dy: i64) {
        self.live_input(InputAction::MouseMove(dx, dy));
    }

    /// Queue an input event at an absolute guest tick (reproducible scripts).
    pub fn schedule(&mut self, event: InputEvent) {
        let after = self.input_queue.partition_point(|e| e.tick <= event.tick);
        self.input_queue.insert(after, event);
        let first = self.input_queue[0].tick.max(self.ticks());
        self.bus.board.sched.schedule_at(Slot::Input, first);
    }

    /// Type a string with key down/up events spaced `interval_ms` apart.
    pub fn schedule_typing(&mut self, text: &str, starting_at: Option<u64>, interval_ms: u64) {
        const SHIFT: u8 = 0x4C;
        let mut tick = starting_at.unwrap_or(self.ticks().wrapping_add(24_000));
        let step = interval_ms * 24_000;
        let mut event = |action, delay: u64| {
            self.schedule(InputEvent { tick, action });
            tick += delay;
        };
        for (code, shift) in text.chars().filter_map(keyboard::key_for_character) {
            if shift {
                event(InputAction::KeyDown(SHIFT), step / 2);
            }
            event(InputAction::KeyDown(code), step);
            event(InputAction::KeyUp(code), step / 2);
            if shift {
                event(InputAction::KeyUp(SHIFT), step / 2);
            }
        }
    }

    pub fn pending_input_events(&self) -> usize {
        self.input_queue.len()
    }

    fn process_input(&mut self) {
        let due = self.input_queue.partition_point(|e| e.tick <= self.ticks());
        for event in self.input_queue.drain(..due).collect::<Vec<_>>() {
            self.input(event.action);
        }
        self.bus.pump_keyboard();
        if let Some(next) = self.input_queue.first() {
            self.bus.board.sched.schedule_at(Slot::Input, next.tick);
        }
    }

    /// Whether the CPU is inside a blocking read now (see `SwiWatch`).
    pub fn inside_blocking_read(&mut self) -> Option<bool> {
        self.bus.swis.inside_blocking_read(self.cpu.mode())
    }

    /// A floppy motor running or a hard disc command in progress.
    pub fn discs_busy(&self) -> bool {
        const BUSY: u8 = 0x80;
        let b = &self.bus;
        let floppy = match &b.super_io {
            Some(sio) => {
                sio.fdc.motor_on()
                    || sio.fdc.job != fdc765::Job::None
                    || sio.ide.as_ref().is_some_and(|ide| ide.status & BUSY != 0)
            }
            None => b.fdc.motor_on || b.fdc.busy(),
        };
        floppy || b.hdc.as_ref().is_some_and(|h| h.status & BUSY != 0 || h.data_request)
    }

    // MARK: Media

    /// Puts a disc in a drive, or (`None`) takes it out, quietly.
    pub fn set_floppy(&mut self, disc: Option<SharedFloppy>, drive: usize) {
        self.bus.drives[drive].set_disc(disc);
        self.bus.fdc.update_disc_changed_line(&self.bus.drives, &mut self.bus.board);
    }

    pub fn insert_floppy(&mut self, disc: SharedFloppy, drive: usize) {
        let what = {
            let d = disc.lock().unwrap_or_else(PoisonError::into_inner);
            let (path, format) = (d.source_path().unwrap_or("image"), &d.geometry().format_name);
            format!("{path} {format} sha256={:.16}", d.sha256())
        };
        self.set_floppy(Some(disc), drive);
        self.bus.board.log.append(format!("floppy {drive}: inserted {what}"));
    }

    pub fn eject_floppy(&mut self, drive: usize) {
        self.set_floppy(None, drive);
        self.bus.board.log.append(format!("floppy {drive}: ejected"));
    }

    /// Whether the floppy drives have been still for `seconds`, so a disc's
    /// files can be changed under RISC OS without catching it part way
    /// through a transfer.
    pub fn floppy_is_idle(&self, seconds: f64) -> bool {
        let fdc = &self.bus.fdc;
        !fdc.motor_on && self.ticks().wrapping_sub(fdc.motor_off_tick) >= clock::milliseconds((seconds * 1000.0) as u64)
    }

    /// Says the disc in `drive` has changed, as taking it out and putting
    /// it back would: after its files are changed from outside.
    pub fn note_floppy_changed(&mut self, drive: usize) {
        self.bus.drives[drive].disc_changed = true;
        self.bus.fdc.update_disc_changed_line(&self.bus.drives, &mut self.bus.board);
        self.bus.board.log.append(format!("floppy {drive}: changed"));
    }

    // MARK: CMOS

    pub fn cmos(&self) -> &[u8; 256] {
        &self.bus.rtc.ram
    }

    pub fn load_cmos(&mut self, data: &[u8]) {
        let n = data.len().min(256);
        self.bus.rtc.ram[..n].copy_from_slice(&data[..n]);
    }

    // MARK: Looking

    pub fn current_frame(&self) -> &VideoFrame {
        &self.bus.vidc.last_frame
    }

    pub fn recent_text(&self) -> String {
        self.bus.swis.recent_text()
    }

    pub fn lights(&self) -> Lights {
        // Keyboard LED command bits: 0 Caps Lock, 1 Num Lock, 2 Scroll Lock.
        let leds = self.bus.keyboard.leds;
        Lights {
            caps_lock: leds & 1 != 0,
            num_lock: leds & 2 != 0,
            scroll_lock: leds & 4 != 0,
            drive: match &self.bus.super_io {
                Some(sio) => sio.fdc.light(0),
                None => self.bus.fdc.light(0),
            },
        }
    }

    // MARK: Snapshot state

    pub(crate) fn save_machine_state(&self, w: &mut Writer) {
        w.bool(self.powered_on);
        w.i64(self.reset_count);
        w.u64(self.run_target);
        w.u32(self.input_queue.len() as u32);
        for e in &self.input_queue {
            w.u64(e.tick);
            match e.action {
                InputAction::KeyDown(k) => {
                    w.u8(0);
                    w.u8(k);
                }
                InputAction::KeyUp(k) => {
                    w.u8(1);
                    w.u8(k);
                }
                InputAction::MouseMove(x, y) => {
                    w.u8(2);
                    w.i64(x);
                    w.i64(y);
                }
            }
        }
    }

    pub(crate) fn load_machine_state(&mut self, r: &mut Reader) -> StateResult<()> {
        self.powered_on = r.bool()?;
        self.reset_count = r.i64()?;
        self.run_target = r.u64()?;
        let n = r.u32()?;
        if n >= 1 << 20 {
            return corrupt(format!("input queue length {n}"));
        }
        self.input_queue.clear();
        for _ in 0..n {
            let tick = r.u64()?;
            let action = match r.u8()? {
                0 => InputAction::KeyDown(r.u8()?),
                1 => InputAction::KeyUp(r.u8()?),
                2 => InputAction::MouseMove(r.i64()?, r.i64()?),
                _ => return corrupt("input event kind"),
            };
            self.input_queue.push(InputEvent { tick, action });
        }
        Ok(())
    }
}

/// On an Econet line, through its module. (Only machines with one are.)
#[cfg(feature = "econet")]
impl LineStation for Machine {
    fn station(&self) -> u8 {
        self.bus.econet.as_ref().map_or(0, |e| e.station)
    }

    fn local_time(&self) -> u64 {
        self.ticks()
    }

    fn plug_in(&mut self, delay: u64) {
        if let Some(e) = &mut self.bus.econet {
            e.plug_in(delay);
        }
    }

    fn unplug(&mut self) {
        self.bus.with_econet((), |e, now| e.unplug(now));
    }

    fn set_line(&mut self, line: LineState) {
        self.bus.with_econet((), |e, now| e.set_line(line, now));
    }

    fn take_outbox(&mut self) -> Vec<(u64, Symbol)> {
        self.bus.econet.as_mut().map_or_else(Vec::new, EconetModule::take_outbox)
    }

    fn deliver(&mut self, symbols: &[(u64, Symbol)]) {
        self.bus.with_econet((), |e, _| e.deliver(symbols));
    }
}

// Nothing in a machine is tied to a thread: it may be run on one and looked
// at from another, one at a time.
const _: () = {
    const fn sendable<T: Send>() {}
    sendable::<Machine>();
};

/// Reads the clock without the rest of `ArmBus`.
impl Bus {
    pub fn seconds(&self) -> f64 {
        self.ticks() as f64 / clock::TICKS_PER_SECOND as f64
    }
}
