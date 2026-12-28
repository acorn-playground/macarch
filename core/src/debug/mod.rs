//! The debugger: breakpoints on execute, read or write (ranges, conditions,
//! hit counts, processor-mode qualifiers and log points), stepping by
//! instruction, over, out, scanline, frame or interrupt, an instruction
//! trace, a log, and the profiler.
//!
//! It is created when first used (`Machine::debug`). The CPU is run through
//! it only while something needs it: with nothing set, a run costs one test
//! per CPU slice. Execute breakpoints and steps stop before the instruction
//! runs; read and write watchpoints stop after the instruction that made the
//! access.

pub mod basic;
pub mod basic_expression;
pub mod basic_memory;
pub mod hardware_state;
pub mod profiler;
pub mod reverse;

use crate::arm::{self, Arm2, ArmBus, Mode, PC_MASK, Vector, Watcher, clock};
use crate::bus::Bus;
use crate::machine::{Machine, StopReason as RunStop};
use crate::memc::{Memc, Space};
use crate::ring::RingBuffer;
use arc_media::expr::{self, Expression, ExpressionError};
use arc_media::symbols::SymbolTable;
use basic::{BasicDebugger, BasicStep};
use profiler::Profiler;
use reverse::Replay;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};

/// What a breakpoint is on: some of these.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Kind(pub u8);

impl Kind {
    pub const EXECUTE: Kind = Kind(1);
    pub const READ: Kind = Kind(2);
    pub const WRITE: Kind = Kind(4);
    pub const ACCESS: Kind = Kind(6);

    pub fn meets(self, other: Kind) -> bool {
        self.0 & other.0 != 0
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::EXECUTE => "execute",
            Kind::READ => "read",
            Kind::WRITE => "write",
            _ => "access",
        }
    }
}

fn yes() -> bool {
    true
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Breakpoint {
    pub id: i64,
    pub kind: Kind,
    pub start: u32,
    pub end: u32,
    /// Only in this processor mode (USR, FIQ, IRQ or SVC).
    #[serde(default, skip_serializing_if = "Option::is_none", with = "mode_number")]
    pub mode: Option<Mode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_target: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_message: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub hit_count: i64,
}

/// A mode, as the number in R15.
mod mode_number {
    use super::Mode;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(mode: &Option<Mode>, s: S) -> Result<S::Ok, S::Error> {
        mode.map(|m| m as u32).serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Mode>, D::Error> {
        Ok(Option::<u32>::deserialize(d)?.map(Mode::from_bits))
    }
}

impl Breakpoint {
    pub fn new(kind: Kind, start: u32) -> Self {
        Breakpoint {
            id: 0,
            kind,
            start,
            end: start,
            mode: None,
            condition: None,
            hit_target: None,
            log_message: None,
            enabled: true,
            hit_count: 0,
        }
    }

    fn covers(&self, a: u32) -> bool {
        if self.start <= self.end { (self.start..=self.end).contains(&a) } else { a >= self.start || a <= self.end }
    }

    pub fn describe(&self) -> String {
        let mut s = format!("{} &{:X}", self.kind.name(), self.start);
        if self.end != self.start {
            s += &format!("-&{:X}", self.end);
        }
        if let Some(mode) = self.mode {
            s += &format!(" in {}", mode.name());
        }
        if let Some(condition) = &self.condition {
            s += &format!(" if {condition}");
        }
        if let Some(target) = self.hit_target {
            s += &format!(" from hit {target}");
        }
        if let Some(message) = &self.log_message {
            s += &format!(" log \"{message}\"");
        }
        if !self.enabled {
            s += " (disabled)";
        }
        s + &format!(", hit {} time{}", self.hit_count, if self.hit_count == 1 { "" } else { "s" })
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StopReason {
    Breakpoint {
        id: i64,
        address: u32,
        kind: Kind,
    },
    Stepped,
    Frame,
    Scanline,
    Interrupt(String),
    Requested,
    HistoryStart,
    /// A BASIC breakpoint, on `line`.
    BasicBreakpoint {
        id: i64,
        line: i64,
    },
    /// A BASIC step reached its statement.
    BasicStepped,
    /// A BASIC error (see `BasicDebugger::error`).
    BasicError {
        number: i64,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RunCommand {
    Continue,
    StepInstruction,
    StepOver,
    StepOut,
    RunToAddress(u32),
    NextScanline,
    NextFrame,
    NextInterrupt,
}

#[derive(Clone, Debug)]
pub struct TraceEntry {
    pub ticks: u64,
    pub pc: u32,
    pub instruction: u32,
    /// R0-R14 as visible, then R15 (PC and PSR). (An interrupt's are 0.)
    pub registers: [u32; 16],
    pub interrupt: Option<&'static str>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LogEntry {
    pub ticks: u64,
    pub text: String,
}

/// An address no instruction is at (it isn't aligned).
const NOWHERE: u32 = 1;
const LOG_LIMIT: usize = 1000;

pub struct Debugger {
    pub breakpoints: Vec<Breakpoint>,
    next_id: i64,
    conditions: HashMap<i64, Expression>,
    execute_kinds: bool,
    data_kinds: bool,
    /// The CPU is to be run through here: something's being looked for.
    watching: bool,
    watches_lines: bool,

    stop_reason: Option<StopReason>,
    /// Counts stops, so watchers can tell a new stop from the same one.
    pub stop_count: u64,

    command: Option<RunCommand>,
    arm_mode: u32,
    step_target: u32,
    instructions_since_arm: u64,
    /// The first instruction after a resume does not re-hit its breakpoint.
    resume_address: Option<u32>,
    pending_data_stop: Option<StopReason>,
    video_event: Option<StopReason>,

    pub log: VecDeque<LogEntry>,
    /// Entries ever logged (the log keeps the latest), so watchers can tell what's new.
    pub log_total: u64,
    pub trace: Option<RingBuffer<TraceEntry>>,

    symbols: SymbolTable,
    loaded_symbols: SymbolTable,

    pub profiler: Option<Profiler>,
    pub profiling: bool,

    /// While rewinding, every executed instruction and data access goes here
    /// instead of to breakpoints, the trace or the profiler.
    replay: Option<Replay>,

    /// BASIC programs' breakpoints, steps and errors.
    pub basic: BasicDebugger,
    /// The instructions BASIC's hooks are on (`NOWHERE` when off).
    basic_hooks: (u32, u32),
}

impl Default for Debugger {
    fn default() -> Self {
        Debugger {
            breakpoints: Vec::new(),
            next_id: 1,
            conditions: HashMap::new(),
            execute_kinds: false,
            data_kinds: false,
            watching: false,
            watches_lines: false,
            stop_reason: None,
            stop_count: 0,
            command: None,
            arm_mode: 0,
            step_target: 0,
            instructions_since_arm: 0,
            resume_address: None,
            pending_data_stop: None,
            video_event: None,
            log: VecDeque::new(),
            log_total: 0,
            trace: None,
            symbols: SymbolTable::built_in().clone(),
            loaded_symbols: SymbolTable::new(),
            profiler: None,
            profiling: false,
            replay: None,
            basic: BasicDebugger::default(),
            basic_hooks: (NOWHERE, NOWHERE),
        }
    }
}

/// What expressions are worked out from.
struct Values<'a> {
    cpu: &'a Arm2,
    memc: &'a Memc,
    ticks: u64,
    symbols: &'a SymbolTable,
}

impl expr::Context for Values<'_> {
    fn register(&mut self, name: &str) -> Option<i64> {
        register(self.cpu, self.ticks, name)
    }

    fn read_byte(&mut self, address: u32) -> u8 {
        self.memc.debug_read(address, Space::Logical).unwrap_or(0xFF)
    }

    fn read_word(&mut self, address: u32) -> u32 {
        self.memc.debug_read_word(address & !3, Space::Logical).unwrap_or(0xFFFF_FFFF)
    }

    fn symbol(&mut self, name: &str) -> Option<i64> {
        self.symbols.address(name).map(i64::from)
    }
}

/// The flags in R15 and their names.
const FLAGS: [(char, u32); 6] = [
    ('N', arm::FLAG_N),
    ('Z', arm::FLAG_Z),
    ('C', arm::FLAG_C),
    ('V', arm::FLAG_V),
    ('I', arm::FLAG_I),
    ('F', arm::FLAG_F),
];

pub fn flag_text(psr: u32) -> String {
    FLAGS.iter().map(|&(name, bit)| if psr & bit != 0 { name } else { name.to_ascii_lowercase() }).collect()
}

fn flag(name: &str) -> Option<u32> {
    FLAGS.iter().find(|f| name.len() == 1 && name.starts_with(f.0)).map(|f| f.1)
}

/// R0 to R14 by number.
fn numbered(name: &str) -> Option<usize> {
    name.strip_prefix('R')?.parse().ok().filter(|n| *n <= 14)
}

/// Value of a register, flag or counter by name, for expressions.
pub fn register(cpu: &Arm2, ticks: u64, name: &str) -> Option<i64> {
    Some(match name {
        "PC" => (cpu.pc & PC_MASK) as i64,
        "SP" => cpu.r[13] as i64,
        "LR" => cpu.r[14] as i64,
        "PSR" | "R15" => cpu.r15() as i64,
        "MODE" => (cpu.psr & 3) as i64,
        "CYCLES" => ticks as i64,
        "INSTRUCTIONS" => cpu.instruction_count as i64,
        _ => match flag(name) {
            Some(bit) => (cpu.psr & bit != 0) as i64,
            None => cpu.r[numbered(name)?] as i64,
        },
    })
}

/// Sets R0-R14 (as visible), PC, PSR, MODE or a flag (N Z C V I F). False
/// if there's no such register.
pub fn set_register(cpu: &mut Arm2, bus: &mut Bus, name: &str, value: u32) -> bool {
    let name = name.to_uppercase();
    let pc = cpu.pc & PC_MASK;
    match name.as_str() {
        "PC" => cpu.set_register(bus, 15, value & PC_MASK | cpu.psr),
        "PSR" | "R15" => cpu.set_register(bus, 15, value),
        "SP" => cpu.r[13] = value,
        "LR" => cpu.r[14] = value,
        "MODE" => cpu.set_register(bus, 15, pc | cpu.psr & !3 | value & 3),
        _ => match (flag(&name), numbered(&name)) {
            (Some(bit), _) => cpu.set_register(bus, 15, pc | if value != 0 { cpu.psr | bit } else { cpu.psr & !bit }),
            (_, Some(n)) => cpu.r[n] = value,
            _ => return false,
        },
    }
    true
}

/// Replaces each {expression} in `text` with what `value` makes of it, or
/// {expression?} if that's nothing.
fn interpolate(text: &str, mut value: impl FnMut(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('{')
        && let Some(length) = rest[open..].find('}')
    {
        out += &rest[..open];
        let source = &rest[open + 1..open + length];
        out += &value(source).unwrap_or_else(|| format!("{{{source}?}}"));
        rest = &rest[open + length + 1..];
    }
    out + rest
}

fn check_log(message: &str) -> Result<(), ExpressionError> {
    let mut result = Ok(());
    interpolate(message, |source| {
        if result.is_ok() {
            result = Expression::parse(source).map(|_| ());
        }
        None
    });
    result
}

impl Debugger {
    pub fn is_stopped(&self) -> bool {
        self.stop_reason.is_some()
    }

    pub fn stop_reason(&self) -> Option<&StopReason> {
        self.stop_reason.as_ref()
    }

    /// Whether the CPU has to be run through the debugger.
    pub(crate) fn is_watching(&self) -> bool {
        self.watching
    }

    /// A step or run-to command is under way (`begin`'s).
    pub fn is_running_command(&self) -> bool {
        self.command.is_some() || self.basic.is_stepping()
    }

    /// Watches the CPU and VIDC only when needed.
    pub fn update_hooks(&mut self, memc: &Memc) {
        self.basic_hooks = self.basic.hooks(memc).unwrap_or((NOWHERE, NOWHERE));
        let set = |kind| self.breakpoints.iter().any(|b| b.enabled && b.kind.meets(kind));
        self.execute_kinds = set(Kind::EXECUTE);
        self.data_kinds = set(Kind::ACCESS);
        self.watching = self.breakpoints.iter().any(|b| b.enabled)
            || self.command.is_some()
            || self.trace.is_some()
            || self.profiling
            || self.replay.is_some()
            || self.basic_hooks.0 != NOWHERE;
        self.watches_lines =
            self.profiling || matches!(self.command, Some(RunCommand::NextFrame | RunCommand::NextScanline));
    }

    // MARK: Breakpoints

    /// Adds a breakpoint, giving it its ID.
    pub fn add_breakpoint(&mut self, mut b: Breakpoint, memc: &Memc) -> Result<i64, ExpressionError> {
        let id = self.next_id;
        self.next_id += 1;
        if let Some(c) = &b.condition {
            self.conditions.insert(id, Expression::parse(c)?);
        }
        if let Some(m) = &b.log_message {
            check_log(m)?;
        }
        b.id = id;
        self.breakpoints.push(b);
        self.update_hooks(memc);
        Ok(id)
    }

    /// Replaces the breakpoint with the same ID, if there is one.
    pub fn update_breakpoint(&mut self, b: Breakpoint, memc: &Memc) -> Result<(), ExpressionError> {
        let Some(old) = self.breakpoints.iter_mut().find(|old| old.id == b.id) else { return Ok(()) };
        match &b.condition {
            Some(c) => self.conditions.insert(b.id, Expression::parse(c)?),
            None => self.conditions.remove(&b.id),
        };
        *old = b;
        self.update_hooks(memc);
        Ok(())
    }

    pub fn remove_breakpoint(&mut self, id: i64, memc: &Memc) -> bool {
        let Some(i) = self.breakpoints.iter().position(|b| b.id == id) else { return false };
        self.breakpoints.remove(i);
        self.conditions.remove(&id);
        self.update_hooks(memc);
        true
    }

    pub fn remove_all_breakpoints(&mut self, memc: &Memc) {
        self.breakpoints.clear();
        self.conditions.clear();
        self.update_hooks(memc);
    }

    /// Adds or removes a plain execute breakpoint at `address`.
    pub fn toggle_breakpoint(&mut self, address: u32, memc: &Memc) {
        let plain = |b: &&Breakpoint| {
            b.kind == Kind::EXECUTE
                && (b.start, b.end) == (address, address)
                && b.condition.is_none()
                && b.log_message.is_none()
        };
        match self.breakpoints.iter().find(plain).map(|b| b.id) {
            Some(id) => {
                self.remove_breakpoint(id, memc);
            }
            None => {
                let _ = self.add_breakpoint(Breakpoint::new(Kind::EXECUTE, address & !3), memc);
            }
        }
    }

    /// Whether a breakpoint's place, mode and condition are met now.
    fn meets(&self, b: &Breakpoint, address: u32, kind: Kind, cpu: &Arm2, bus: &Bus) -> bool {
        b.enabled
            && b.kind.meets(kind)
            && b.covers(address)
            && b.mode.is_none_or(|m| m == cpu.mode())
            && self.conditions.get(&b.id).is_none_or(|c| self.value(c, cpu, bus).is_ok_and(|v| v != 0))
    }

    /// Breakpoints of `kind` that fire at `address` now (counting hits).
    fn check(&mut self, address: u32, kind: Kind, cpu: &Arm2, bus: &Bus) -> Option<StopReason> {
        let mut stop = None;
        for i in 0..self.breakpoints.len() {
            if !self.meets(&self.breakpoints[i], address, kind, cpu, bus) {
                continue;
            }
            let b = &mut self.breakpoints[i];
            b.hit_count += 1;
            if b.hit_target.is_some_and(|t| b.hit_count < t) {
                continue;
            }
            let id = b.id;
            if let Some(message) = &self.breakpoints[i].log_message {
                let text = self.interpolate(message, cpu, bus);
                self.append_log(text, bus.ticks());
                continue;
            }
            stop.get_or_insert(StopReason::Breakpoint { id, address, kind });
        }
        stop
    }

    /// Replaces {expr} with its value (&hex), or {expr?} if it fails.
    pub fn interpolate(&self, message: &str, cpu: &Arm2, bus: &Bus) -> String {
        interpolate(message, |source| {
            let v = Expression::parse(source).and_then(|e| self.value(&e, cpu, bus)).ok()?;
            Some(format!("&{:X}", v as u32))
        })
    }

    pub(crate) fn append_log(&mut self, text: String, ticks: u64) {
        self.log.push_back(LogEntry { ticks, text });
        self.log_total += 1;
        if self.log.len() > LOG_LIMIT {
            self.log.pop_front();
        }
    }

    // MARK: Stops and commands

    pub fn resume(&mut self, cpu: &Arm2) {
        self.basic.resumed();
        self.stop_reason = None;
        self.pending_data_stop = None;
        self.video_event = None;
        self.resume_address = Some(cpu.pc);
    }

    pub fn stop(&mut self, reason: StopReason, bus: &mut Bus) {
        if self.stop_reason.is_some() {
            return;
        }
        self.stop_reason = Some(reason);
        self.stop_count += 1;
        self.command = None;
        self.basic.disarm();
        bus.board.sched.stop_at = 0; // end the current CPU slice
        self.update_hooks(&bus.memc);
    }

    /// Starts a command and returns; the machine stops when it completes
    /// (the app's emulation thread keeps running it).
    pub fn begin(&mut self, command: RunCommand, cpu: &Arm2, bus: &Bus) {
        self.resume(cpu);
        self.arm_mode = cpu.psr & 3;
        self.instructions_since_arm = 0;
        self.command = Some(command);
        match command {
            RunCommand::StepOver => {
                let i = bus.memc.debug_read_word(cpu.pc, Space::Logical).unwrap_or(0);
                // BL, or SWI (which runs the OS before returning to pc+4).
                if matches!(i & 0x0F00_0000, 0x0B00_0000 | 0x0F00_0000) {
                    self.step_target = cpu.pc.wrapping_add(4) & PC_MASK;
                } else {
                    self.command = Some(RunCommand::StepInstruction);
                }
            }
            RunCommand::StepOut => self.step_target = cpu.r[14] & PC_MASK,
            RunCommand::RunToAddress(a) => self.step_target = a & PC_MASK,
            _ => {}
        }
        self.update_hooks(&bus.memc);
    }

    /// Starts a BASIC step (from anywhere but a BASIC stop, to the next
    /// statement: Pause in BASIC) and returns.
    pub fn begin_basic(&mut self, step: BasicStep, cpu: &Arm2, bus: &Bus) {
        let origin = self.basic.origin();
        self.resume(cpu);
        self.basic.arm(step, origin);
        self.update_hooks(&bus.memc);
    }

    /// Gives up a command that hasn't stopped the machine.
    pub fn cancel_command(&mut self, memc: &Memc) {
        self.command = None;
        self.basic.disarm();
        self.update_hooks(memc);
    }

    // MARK: Running

    /// The same execution as the CPU's own `run`, one instruction at a time,
    /// looking before and after each. An interrupt is entered first and the
    /// vector's instruction is the next one seen, so it can stop there.
    pub(crate) fn run_cpu(&mut self, cpu: &mut Arm2, bus: &mut Bus, max_instructions: u64) -> Option<RunStop> {
        let mut remaining = max_instructions;
        while bus.ticks() < bus.stop_at() {
            if remaining == 0 {
                return Some(RunStop::InstructionBudget);
            }
            if let Some(vector) = cpu.take_interrupt(bus) {
                self.interrupt_taken(cpu, bus, vector);
                if self.is_stopped() {
                    return Some(RunStop::Stopped);
                }
            }
            if self.before_execute(cpu, bus) {
                return Some(RunStop::Stopped);
            }
            remaining -= 1;
            let (pc, start, mode) = (cpu.pc, bus.ticks(), cpu.mode());
            cpu.execute_one(bus, self);
            self.after_execute(pc, bus.ticks().wrapping_sub(start), mode, bus);
            if self.is_stopped() {
                return Some(RunStop::Stopped);
            }
        }
        None
    }

    /// Before the instruction at the PC runs. True stops the machine there.
    fn before_execute(&mut self, cpu: &Arm2, bus: &mut Bus) -> bool {
        let pc = cpu.pc;
        if self.replay.is_some() {
            self.replaying(pc, Kind::EXECUTE, cpu, bus);
            return false;
        }
        if let Some(trace) = &mut self.trace {
            let registers = std::array::from_fn(|n| cpu.register(n));
            let instruction = bus.memc.debug_read_word(pc, Space::Logical).unwrap_or(0);
            trace.append(TraceEntry { ticks: bus.ticks(), pc, instruction, registers, interrupt: None });
        }
        if let Some(event) = self.video_event.take() {
            self.stop(event, bus);
            return true;
        }
        if (pc == self.basic_hooks.0 || pc == self.basic_hooks.1) && self.resume_address != Some(pc) {
            let outcome = self.basic.executing(pc, cpu, &bus.memc);
            for text in outcome.logged {
                self.append_log(text, bus.ticks());
            }
            if let Some(reason) = outcome.stop {
                self.stop(reason, bus);
                return true;
            }
        }
        if let Some(command) = self.command.filter(|_| self.instructions_since_arm > 0) {
            let mode = cpu.psr & 3;
            let arrived = pc == self.step_target && mode == self.arm_mode;
            let done = match command {
                RunCommand::StepInstruction => true,
                RunCommand::StepOver | RunCommand::RunToAddress(_) => arrived,
                RunCommand::StepOut => arrived || matches!(self.arm_mode, 1 | 2) && mode != self.arm_mode,
                _ => false,
            };
            if done {
                self.stop(StopReason::Stepped, bus);
                return true;
            }
        }
        if self.execute_kinds
            && self.resume_address != Some(pc)
            && let Some(reason) = self.check(pc, Kind::EXECUTE, cpu, bus)
        {
            self.stop(reason, bus);
            return true;
        }
        false
    }

    /// After the instruction at `pc` ran, taking `ticks`.
    fn after_execute(&mut self, pc: u32, ticks: u64, mode: Mode, bus: &mut Bus) {
        self.instructions_since_arm += 1;
        self.resume_address = None;
        if self.replay.is_some() {
            return;
        }
        if self.profiling
            && let Some(p) = &mut self.profiler
        {
            p.count(pc, ticks, matches!(mode, Mode::Irq | Mode::Fiq));
        }
        if let Some(reason) = self.pending_data_stop.take() {
            self.stop(reason, bus);
        }
    }

    /// An IRQ or FIQ has just been taken (the PC is at its vector).
    pub(crate) fn interrupt_taken(&mut self, cpu: &Arm2, bus: &mut Bus, vector: Vector) {
        if self.replay.is_some() {
            return;
        }
        let name = if vector == Vector::Fiq { "FIQ" } else { "IRQ" };
        if let Some(trace) = &mut self.trace {
            let ticks = bus.ticks();
            trace.append(TraceEntry { ticks, pc: cpu.pc, instruction: 0, registers: [0; 16], interrupt: Some(name) });
        }
        if self.command == Some(RunCommand::NextInterrupt) {
            self.stop(StopReason::Interrupt(name.into()), bus);
        }
    }

    /// The raster is at the start of a line (0 is the start of the frame).
    pub(crate) fn video_line(&mut self, line: i64) {
        if !self.watches_lines {
            return;
        }
        if self.profiling
            && line == 0
            && let Some(p) = &mut self.profiler
        {
            p.frames += 1;
        }
        match self.command {
            Some(RunCommand::NextScanline) => self.video_event = Some(StopReason::Scanline),
            Some(RunCommand::NextFrame) if line == 0 => self.video_event = Some(StopReason::Frame),
            _ => {}
        }
    }

    // MARK: Trace and profiler

    /// Keeps the last `capacity` instructions run (0: none).
    pub fn set_tracing(&mut self, capacity: usize, memc: &Memc) {
        self.trace = (capacity > 0).then(|| RingBuffer::new(capacity));
        self.update_hooks(memc);
    }

    pub fn start_profiling(&mut self, memc: &Memc) {
        self.profiler = Some(Profiler::default());
        self.profiling = true;
        self.update_hooks(memc);
    }

    pub fn stop_profiling(&mut self, memc: &Memc) {
        self.profiling = false;
        self.update_hooks(memc);
    }

    // MARK: Symbols

    /// The built-in names and those that have been added.
    pub fn symbols(&self) -> &SymbolTable {
        &self.symbols
    }

    /// Only those that have been added.
    pub fn loaded_symbols(&self) -> &SymbolTable {
        &self.loaded_symbols
    }

    /// Adds names and source lines. A source file's lines replace any it
    /// had before (it has been assembled again).
    pub fn add_symbols(&mut self, added: &SymbolTable) {
        let files = added.source_files();
        for table in [&mut self.loaded_symbols, &mut self.symbols] {
            table.remove_lines(files.iter().map(String::as_str));
            table.merge(added);
        }
    }

    pub fn clear_symbols(&mut self) {
        self.loaded_symbols = SymbolTable::new();
        self.symbols = SymbolTable::built_in().clone();
    }

    /// Takes another machine's breakpoints, symbols, log and trace setting
    /// (after a snapshot restore, a state load or a power cycle).
    pub fn adopt(&mut self, other: &Debugger, memc: &Memc) {
        self.breakpoints = other.breakpoints.clone();
        self.next_id = other.next_id;
        self.conditions = other.conditions.clone();
        self.loaded_symbols = other.loaded_symbols.clone();
        self.symbols = SymbolTable::built_in().clone();
        self.symbols.merge(&self.loaded_symbols);
        self.log = other.log.clone();
        self.log_total = other.log_total;
        if let Some(trace) = &other.trace {
            self.trace = Some(RingBuffer::new(trace.capacity()));
        }
        self.basic.adopt(&other.basic);
        self.update_hooks(memc);
    }

    // MARK: Expressions

    fn value(&self, e: &Expression, cpu: &Arm2, bus: &Bus) -> Result<i64, ExpressionError> {
        e.evaluate(&mut Values { cpu, memc: &bus.memc, ticks: bus.ticks(), symbols: &self.symbols })
    }

    /// A number (&hex, $hex, 0x, %binary, decimal) or an expression.
    /// An expression, or a source line ("hello.s:12") from assembled code.
    pub fn evaluate(&self, text: &str, cpu: &Arm2, bus: &Bus) -> Result<u32, ExpressionError> {
        let text = text.trim();
        if text.contains(':')
            && let Some(a) = self.symbols.address_of_line(text)
        {
            return Ok(a);
        }
        Ok(self.value(&Expression::parse(text)?, cpu, bus)? as u32)
    }
}

impl Watcher<Bus> for Debugger {
    /// A data access by the instruction now executing.
    fn data_access(&mut self, cpu: &Arm2, bus: &mut Bus, address: u32, write: bool) {
        let kind = if write { Kind::WRITE } else { Kind::READ };
        if self.replay.is_some() {
            self.replaying(address, kind, cpu, bus);
        } else if self.data_kinds && self.pending_data_stop.is_none() {
            self.pending_data_stop = self.check(address & 0x03FF_FFFF, kind, cpu, bus);
        }
    }
}

/// How long the debugger's commands let the machine run at a time.
const SLICE: u64 = clock::milliseconds(10);

impl Machine {
    /// Runs `command` until it stops the machine or `max_ticks` pass.
    pub fn run_command(&mut self, command: RunCommand, max_ticks: u64) -> Option<StopReason> {
        self.debug(|d, cpu, bus| d.begin(command, cpu, bus));
        self.run_begun(max_ticks)
    }

    /// Runs a BASIC step until it stops the machine or `max_ticks` pass.
    pub fn run_basic_step(&mut self, step: BasicStep, max_ticks: u64) -> Option<StopReason> {
        self.debug(|d, cpu, bus| d.begin_basic(step, cpu, bus));
        self.run_begun(max_ticks)
    }

    fn run_begun(&mut self, max_ticks: u64) -> Option<StopReason> {
        let mut remaining = max_ticks;
        while remaining > 0 && !self.is_stopped_by_debugger() {
            let start = self.ticks();
            self.run(remaining.min(SLICE));
            remaining = remaining.saturating_sub(self.ticks().wrapping_sub(start).max(1));
        }
        self.debug(|d, _, bus| {
            if !d.is_stopped() {
                d.cancel_command(&bus.memc);
            }
            d.stop_reason().cloned()
        })
    }

    /// Takes on another machine's debugger's settings, if it has one.
    pub fn adopt_debugger(&mut self, other: &Machine) {
        if let Some(theirs) = other.debugger_if_created() {
            self.debug(|d, _, bus| d.adopt(theirs, &bus.memc));
        }
    }

    /// Full-descending stack from R13: (address, word) pairs.
    pub fn stack(&self, count: u32) -> Vec<(u32, Option<u32>)> {
        let sp = self.cpu.r[13] & !3;
        let entry = |i| {
            let a = sp.wrapping_add(i * 4);
            (a, self.bus.memc.debug_read_word(a, Space::Logical))
        };
        (0..count).map(entry).collect()
    }
}
