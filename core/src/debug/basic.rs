//! Debugging BBC BASIC programs: breakpoints on lines, stepping by
//! statement, stopping on errors, and the program's calls and variables.
//! (After MacBeeb's.)
//!
//! It works by the interpreter's own code (see `basic_memory`): a hook on the
//! instruction each statement is dispatched from, and one where BASIC's
//! error handling starts. The hooks are on only while a BASIC breakpoint,
//! step or error stop is set.

use super::basic_expression::{BasicExpression, BasicExpressionError};
use super::basic_memory::{
    self, BasicInterpreter, BasicLine, BasicLocation, BasicMemory, BasicValue, BasicVariable, VariableKind,
};
use super::{StopReason, interpolate, yes};
use crate::arm::{Arm2, Mode, PC_MASK};
use crate::memc::Memc;
use arc_media::basic as bbc_basic;
use serde::{Deserialize, Serialize};
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};

/// A breakpoint on a program line.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BasicBreakpoint {
    pub id: i64,
    pub line: i64,
    /// Only this statement in the line (1 for the first). Without one, it
    /// stops as the line is entered: not at each statement in it, but
    /// again each time a loop goes back to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement: Option<i64>,
    /// A BASIC expression: only stop (or log) when it's true (not 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// Only stop once hit this many times.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_target: Option<i64>,
    /// Log this (with {expression} replaced by its value) instead of
    /// stopping.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_message: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub hit_count: i64,
}

impl BasicBreakpoint {
    pub fn new(line: i64) -> Self {
        BasicBreakpoint {
            id: 0,
            line,
            statement: None,
            condition: None,
            hit_target: None,
            log_message: None,
            enabled: true,
            hit_count: 0,
        }
    }
}

/// How far a BASIC step goes.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BasicStep {
    /// To the next statement, into PROCs and FNs.
    Into,
    /// To the next statement in this PROC or FN (or its caller's, once it
    /// returns).
    Over,
    /// Until this PROC or FN returns.
    Out,
}

/// The error a BASIC program stopped on.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct BasicError {
    pub number: i64,
    pub message: String,
    pub location: BasicLocation,
    /// Whether the program has an ON ERROR handler for it.
    pub trapped: bool,
}

/// A PROC or FN call being run, or the main program.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct BasicFrame {
    /// "PROCname" or "FNname", or `None` for the main program.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Where it is: the statement running, or for a caller, the call.
    /// `None` when that's a command typed in, not a program line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<BasicLocation>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ErrorStop {
    #[default]
    Off,
    /// Errors without an ON ERROR to handle them (Escape too, and STOP).
    Untrapped,
    /// Every error, before ON ERROR sees it.
    All,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LoadError {
    /// BASIC isn't running (or isn't in the ROM).
    NoBasic,
    /// BASIC is running a program.
    Running,
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            LoadError::NoBasic => "BASIC isn't running: press F12 and type BASIC",
            LoadError::Running => "a BASIC program is running: stop it first (Escape)",
        })
    }
}

impl std::error::Error for LoadError {}

/// What came of looking at a statement or an error.
#[derive(Default)]
pub(super) struct Outcome {
    pub logged: Vec<String>,
    pub stop: Option<StopReason>,
}

/// The program's lines as last read, and PAGE and TOP then.
struct Lines {
    page: u32,
    top: u32,
    lines: Vec<BasicLine>,
}

#[derive(Default)]
pub struct BasicDebugger {
    /// The BASIC in the ROM (looked for once).
    found: OnceCell<Option<BasicInterpreter>>,
    pub breakpoints: Vec<BasicBreakpoint>,
    last_id: i64,
    conditions: HashMap<i64, BasicExpression>,
    pub error_stop: ErrorStop,

    /// Where the machine stopped in BASIC (until it resumes).
    pub stop: Option<BasicLocation>,
    /// The error, if it stopped on one.
    pub error: Option<BasicError>,
    /// The stop's depth (see `BasicMemory::frame_key`), at a statement.
    stop_key: Option<u32>,
    /// A step in progress, from a stop at that depth (or from anywhere).
    step: Option<(BasicStep, Option<u32>)>,
    /// Per call depth: the last statement started, so a line's breakpoint
    /// stops only on entering it.
    last_statements: HashMap<u32, BasicLocation>,
    line_cache: RefCell<Option<Lines>>,
}

/// (After changing what it looks for, the debugger's `update_hooks` is to
/// be called.)
impl BasicDebugger {
    pub fn interpreter(&self, memc: &Memc) -> Option<&BasicInterpreter> {
        self.found.get_or_init(|| BasicInterpreter::find(memc)).as_ref()
    }

    // MARK: Breakpoints

    /// Adds a breakpoint, giving it its ID.
    pub fn add(&mut self, mut b: BasicBreakpoint) -> Result<i64, BasicExpressionError> {
        let condition = b.condition.as_deref().map(BasicExpression::parse).transpose()?;
        self.last_id += 1;
        b.id = self.last_id;
        b.hit_count = 0;
        self.conditions.extend(condition.map(|c| (b.id, c)));
        self.breakpoints.push(b);
        Ok(self.last_id)
    }

    /// Replaces a breakpoint (same ID), keeping its hit count.
    pub fn update(&mut self, b: BasicBreakpoint) -> Result<(), BasicExpressionError> {
        let Some(old) = self.breakpoints.iter_mut().find(|old| old.id == b.id) else { return Ok(()) };
        match &b.condition {
            Some(c) => self.conditions.insert(b.id, BasicExpression::parse(c)?),
            None => self.conditions.remove(&b.id),
        };
        *old = BasicBreakpoint { hit_count: old.hit_count, ..b };
        Ok(())
    }

    pub fn remove(&mut self, id: i64) {
        self.breakpoints.retain(|b| b.id != id);
        self.conditions.remove(&id);
    }

    pub fn remove_all(&mut self) {
        self.breakpoints.clear();
        self.conditions.clear();
    }

    /// Takes on another machine's breakpoints and error stop.
    pub(super) fn adopt(&mut self, other: &BasicDebugger) {
        self.breakpoints = other.breakpoints.clone();
        self.last_id = other.last_id;
        self.conditions = other.conditions.clone();
        self.error_stop = other.error_stop;
        self.found = other.found.clone();
    }

    // MARK: Hooks

    fn watches_statements(&self) -> bool {
        self.step.is_some() || self.breakpoints.iter().any(|b| b.enabled)
    }

    /// The addresses to call `executing` at (the same one twice if only
    /// one is needed); `None` when none are.
    pub(super) fn hooks(&self, memc: &Memc) -> Option<(u32, u32)> {
        let (statements, errors) = (self.watches_statements(), self.error_stop != ErrorStop::Off);
        if !statements && !errors {
            return None;
        }
        let i = self.interpreter(memc)?;
        Some((
            if statements { i.statement } else { i.error_handler },
            if errors { i.error_handler } else { i.statement },
        ))
    }

    /// An instruction with a hook is about to run.
    pub(super) fn executing(&mut self, address: u32, cpu: &Arm2, memc: &Memc) -> Outcome {
        let Some(i) = self.interpreter(memc) else { return Outcome::default() };
        if address == i.statement && self.watches_statements() {
            self.statement(cpu, memc)
        } else if address == i.error_handler && self.error_stop != ErrorStop::Off {
            Outcome { stop: self.error_raised(cpu, memc), ..Outcome::default() }
        } else {
            Outcome::default()
        }
    }

    fn statement(&mut self, cpu: &Arm2, memc: &Memc) -> Outcome {
        let mut outcome = Outcome::default();
        // Spaces, colons, ends of lines and the ELSE of a one-line IF are
        // skipped past, not statements.
        if matches!(cpu.r[10] & 0xFF, 0x20 | 0x3A | 0x0D | 0x8B) {
            return outcome;
        }
        // Commands typed in aren't stopped in.
        let Some(location) = self.location(cpu.r[12].wrapping_sub(1), memc) else { return outcome };
        let key = self.memory(memc).frame_key(cpu.r[13]);
        // Deeper calls have returned.
        self.last_statements.retain(|k, _| *k >= key);
        let last = self.last_statements.insert(key, location);

        if let Some((step, from)) = self.step {
            let done = match (step, from) {
                (BasicStep::Into, _) | (_, None) => true,
                (_, Some(from)) => key > from || step == BasicStep::Over && key == from,
            };
            if done {
                outcome.stop = Some(StopReason::BasicStepped);
                self.stopped_at(location, Some(key));
                return outcome;
            }
        }

        for i in 0..self.breakpoints.len() {
            let b = &self.breakpoints[i];
            if !b.enabled || b.line != location.line || b.statement.is_some_and(|s| s != location.statement) {
                continue;
            }
            // Running on through the line (or statement) isn't entering it.
            if let Some(last) = last
                && last.line == location.line
                && location.address > last.address
                && (b.statement.is_none() || last.statement == location.statement)
            {
                continue;
            }
            if let Some(condition) = self.conditions.get(&b.id)
                && condition.is_true(&self.memory(memc)) != Ok(true)
            {
                continue;
            }
            let b = &mut self.breakpoints[i];
            b.hit_count += 1;
            if b.hit_target.is_some_and(|t| b.hit_count < t) {
                continue;
            }
            let id = b.id;
            if let Some(message) = &self.breakpoints[i].log_message {
                outcome.logged.push(self.interpolate(message, memc));
                continue;
            }
            outcome.stop = Some(StopReason::BasicBreakpoint { id, line: location.line });
            self.stopped_at(location, Some(key));
            break;
        }
        outcome
    }

    fn error_raised(&mut self, cpu: &Arm2, memc: &Memc) -> Option<StopReason> {
        let m = self.memory(memc);
        let report = cpu.r[14] & PC_MASK;
        let number = m.word(report) as i64;
        // Error 0 (STOP, and fatal errors) can't be trapped; the handler is
        // BASIC's own, in the ROM, when the program has none.
        let trapped = number != 0 && m.error_handler() < 0x0200_0000;
        if trapped && self.error_stop != ErrorStop::All {
            return None;
        }
        let location = self.location(cpu.r[12].wrapping_sub(2), memc)?;
        let characters = (0..255).map(|i| m.byte(report.wrapping_add(4 + i))).take_while(|b| *b != 0);
        let message = basic_memory::text(characters);
        self.stopped_at(location, None);
        self.error = Some(BasicError { number, message, location, trapped });
        Some(StopReason::BasicError { number })
    }

    fn stopped_at(&mut self, location: BasicLocation, key: Option<u32>) {
        self.stop = Some(location);
        self.stop_key = key;
        self.error = None;
    }

    // MARK: Running

    /// Starts a step from where BASIC stopped (from anywhere else, all go
    /// to the next statement).
    pub(super) fn arm(&mut self, step: BasicStep, from: Option<u32>) {
        self.step = Some((step, from));
    }

    pub(super) fn origin(&self) -> Option<u32> {
        self.stop.and(self.stop_key)
    }

    /// Any stop ends a step.
    pub(super) fn disarm(&mut self) {
        self.step = None;
    }

    /// The machine resumed.
    pub(super) fn resumed(&mut self) {
        self.stop = None;
        self.error = None;
        self.stop_key = None;
    }

    pub fn is_stepping(&self) -> bool {
        self.step.is_some()
    }

    // MARK: The program

    fn memory<'a>(&self, memc: &'a Memc) -> BasicMemory<'a> {
        BasicMemory::new(memc, self.interpreter(memc).map(|i| i.workspace))
    }

    /// Does something with the program's lines, read again if PAGE or TOP
    /// has moved.
    fn with_lines<T>(&self, m: &BasicMemory, f: impl FnOnce(&[BasicLine]) -> T) -> T {
        let (page, top) = (m.page(), m.top());
        let mut cache = self.line_cache.borrow_mut();
        let cached = match cache.take() {
            Some(c) if (c.page, c.top) == (page, top) => c,
            _ => Lines { page, top, lines: m.lines() },
        };
        f(&cache.insert(cached).lines)
    }

    /// The program line and statement `address` is in, if it's in one.
    pub fn location(&self, address: u32, memc: &Memc) -> Option<BasicLocation> {
        let m = self.memory(memc);
        if !(m.page()..m.top()).contains(&address) {
            return None;
        }
        for _ in 0..2 {
            // The last line starting before it.
            let line = self.with_lines(&m, |lines| {
                let after = lines.partition_point(|l| l.start < address);
                after.checked_sub(1).map(|i| lines[i])
            });
            // Edited in place (TOP the same)? Then look again.
            if let Some(line) = line.filter(|l| m.is_line(l)) {
                return (address < line.text().end).then(|| m.location(address, &line));
            }
            *self.line_cache.borrow_mut() = None;
        }
        None
    }

    /// Whether BASIC is waiting at its prompt for a command (rather than
    /// running a program).
    pub fn is_at_prompt(&self, cpu: &Arm2, memc: &Memc) -> bool {
        // Reading the line: in the OS (not USR mode), called from the
        // command loop.
        self.interpreter(memc).is_some_and(|i| {
            cpu.mode() != Mode::User && cpu.banked_registers(Mode::User)[6] & PC_MASK == i.prompt_return
        })
    }

    /// Whether BASIC is the program running (at its prompt or not).
    pub fn is_running(&self, cpu: &Arm2, memc: &Memc) -> bool {
        let user = cpu.banked_registers(Mode::User);
        let pc = if cpu.mode() == Mode::User { cpu.pc } else { user[6] } & PC_MASK;
        self.interpreter(memc).is_some_and(|i| i.code.contains(&pc) && user[0] == i.workspace)
    }

    /// Puts a tokenised program at PAGE, as LOAD would.
    pub fn load(&self, program: &[u8], memc: &mut Memc) {
        use crate::memc::Space::Logical;
        let m = self.memory(memc);
        let (page, workspace) = (m.page(), m.workspace);
        let mut write = |address: u32, bytes: &[u8]| {
            for (i, b) in bytes.iter().enumerate() {
                memc.debug_write(address.wrapping_add(i as u32), *b, Logical);
            }
        };
        write(page, program);
        let top = page.wrapping_add(program.len() as u32);
        // TOP, and where the variables start.
        let start = top.wrapping_add(3) & !3;
        write(workspace - 0x90, &top.to_le_bytes());
        write(workspace - 0x8C, &start.to_le_bytes());
        write(workspace - 0x88, &start.to_le_bytes());
        *self.line_cache.borrow_mut() = None;
    }

    /// Loads a program (as `load`) if BASIC is at its prompt.
    pub fn load_at_prompt(&self, program: &[u8], cpu: &Arm2, memc: &mut Memc) -> Result<(), LoadError> {
        if !self.is_at_prompt(cpu, memc) {
            return Err(if self.is_running(cpu, memc) { LoadError::Running } else { LoadError::NoBasic });
        }
        self.load(program, memc);
        Ok(())
    }

    /// The program as LIST shows it, a line at a time.
    pub fn listing(&self, memc: &Memc) -> Vec<(i64, String)> {
        let m = self.memory(memc);
        let list = |line: &BasicLine| (line.number, bbc_basic::list_line(&m.bytes(line.text())));
        self.with_lines(&m, |lines| lines.iter().map(list).collect())
    }

    /// The calls being run, innermost first, ending with the main
    /// program; empty unless stopped in BASIC.
    pub fn call_stack(&self, cpu: &Arm2, memc: &Memc) -> Vec<BasicFrame> {
        if self.stop.is_none() {
            return Vec::new();
        }
        let m = self.memory(memc);
        let mut location = self.stop;
        let mut frames = Vec::new();
        for call in m.calls(cpu.r[13]) {
            let name = m.callee(&call).unwrap_or_else(|| if call.token == 0xF2 { "PROC?" } else { "FN?" }.into());
            frames.push(BasicFrame { name: Some(name), location });
            location = self.location(call.caller, memc);
        }
        frames.push(BasicFrame { name: None, location });
        frames
    }

    // MARK: Variables

    /// The program's variables (with those LOCAL to the PROC or FN it's
    /// stopped in marked).
    pub fn variables(&self, cpu: &Arm2, memc: &Memc) -> Vec<BasicVariable> {
        let m = self.memory(memc);
        let mut variables = m.variables();
        let calls = if self.stop.is_some() { m.calls(cpu.r[13]) } else { Vec::new() };
        let Some(innermost) = calls.first() else { return variables };
        // LOCALs are saved in the frame, by their values' addresses;
        // parameters are named in the DEF.
        let saved = m.locals(innermost);
        let definition = m.callee(innermost).and_then(|name| {
            self.with_lines(&m, |lines| lines.iter().find(|l| m.definition(l).as_ref() == Some(&name)).copied())
        });
        let parameters: HashSet<String> = definition.iter().flat_map(|line| m.parameters(line)).collect();
        for v in &mut variables {
            v.is_local = saved.contains(&v.address) || parameters.contains(&v.name);
        }
        variables
    }

    /// An array's elements, from `first` (in the order BASIC stores them:
    /// the last index changing fastest).
    pub fn elements(&self, array: &BasicVariable, first: i64, count: i64, memc: &Memc) -> Vec<(Vec<i64>, BasicValue)> {
        let Some(dimensions) = &array.dimensions else { return Vec::new() };
        let m = self.memory(memc);
        let total = dimensions.iter().fold(1i64, |n, highest| n.saturating_mul(highest + 1));
        let element = |offset| {
            let mut indices = Vec::new();
            let mut rest = offset;
            for highest in dimensions.iter().rev() {
                indices.insert(0, rest % (highest + 1));
                rest /= highest + 1;
            }
            (indices, m.value(array.kind, array.element(offset)))
        };
        (first.max(0)..first.saturating_add(count).min(total)).map(element).collect()
    }

    /// Evaluates a BASIC expression with the program's variables.
    pub fn evaluate(&self, source: &str, memc: &Memc) -> Result<BasicValue, BasicExpressionError> {
        BasicExpression::parse(source)?.evaluate(&self.memory(memc))
    }

    /// Sets a variable (or with `indices`, an array element) to an
    /// expression's value.
    pub fn set(&self, name: &str, indices: Option<&[i64]>, to: &str, memc: &mut Memc) -> Result<(), String> {
        let value = self.evaluate(to, memc).map_err(|e| e.0)?;
        let m = self.memory(memc);
        let variable = m.variables().into_iter().find(|v| v.name == name);
        let variable = variable.ok_or_else(|| format!("no variable {name}"))?;
        let address = match indices {
            Some(indices) => m.element_address(&variable, indices).ok_or_else(|| {
                let list: Vec<String> = indices.iter().map(i64::to_string).collect();
                format!("{name} has no element ({})", list.join(","))
            })?,
            None if variable.dimensions.is_some() => {
                return Err(format!("{name} is an array: give the element's indices"));
            }
            None => variable.address,
        };
        let (workspace, capacity) = (m.workspace, m.capacity(address));
        if basic_memory::set(memc, workspace, variable.kind, address, &value) {
            Ok(())
        } else if variable.kind == VariableKind::String {
            Err(format!(
                "a string can't be set to a number, or made longer than the space BASIC gave it ({capacity} characters)"
            ))
        } else {
            Err("a number can't be set to a string (or it's too big)".into())
        }
    }

    /// Replaces each {expression} in `text` with its value.
    fn interpolate(&self, text: &str, memc: &Memc) -> String {
        interpolate(text, |source| {
            Some(match self.evaluate(source, memc).ok()? {
                BasicValue::String(s) => s,
                v => v.to_string(),
            })
        })
    }
}
