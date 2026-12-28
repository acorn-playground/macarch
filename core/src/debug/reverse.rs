//! Debugging backwards, through the rewind history: replay windows of it
//! with nothing stopping it, newest first, and stop at the last moment that
//! matches.

use super::{Debugger, Kind, StopReason};
use crate::arm::{Arm2, ArmBus};
use crate::bus::Bus;
use crate::machine::Machine;
use crate::rewinder::Rewinder;
use crate::snapshot::SnapshotError;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ReverseError {
    NoHistory,
    Snapshot(SnapshotError),
}

impl From<SnapshotError> for ReverseError {
    fn from(e: SnapshotError) -> Self {
        ReverseError::Snapshot(e)
    }
}

impl std::fmt::Display for ReverseError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            ReverseError::NoHistory => write!(f, "there's no rewind history to go back through"),
            ReverseError::Snapshot(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for ReverseError {}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Backwards {
    /// One instruction.
    Step,
    /// To the last time a breakpoint or watchpoint would have hit.
    Continue,
}

struct Position {
    instructions: u64,
    ticks: u64,
    reason: StopReason,
}

/// What a replay's looking for, before the instruction count `now`, and
/// the last found.
pub(super) struct Replay {
    wanted: Backwards,
    now: u64,
    found: Option<Position>,
}

impl Debugger {
    /// An instruction or data access as it replays, with the registers and
    /// instruction count of that moment.
    pub(super) fn replaying(&mut self, address: u32, kind: Kind, cpu: &Arm2, bus: &Bus) {
        let Some(replay) = &self.replay else { return };
        // (A watchpoint stops after the instruction that made the access:
        // the count already includes it.)
        let instructions = cpu.instruction_count;
        if instructions >= replay.now {
            return;
        }
        let reason = match (replay.wanted, kind) {
            (Backwards::Step, Kind::EXECUTE) => Some(StopReason::Stepped),
            (Backwards::Step, _) => None,
            (Backwards::Continue, Kind::EXECUTE) => self.would_hit(address, kind, cpu, bus),
            (Backwards::Continue, _) => self.would_hit(address & 0x03FF_FFFF, kind, cpu, bus),
        };
        if let Some(reason) = reason
            && let Some(replay) = &mut self.replay
        {
            replay.found = Some(Position { instructions, ticks: bus.ticks(), reason });
        }
    }

    /// Whether a breakpoint would stop here, without counting a hit.
    fn would_hit(&self, address: u32, kind: Kind, cpu: &Arm2, bus: &Bus) -> Option<StopReason> {
        let hit = |b: &&super::Breakpoint| b.log_message.is_none() && self.meets(b, address, kind, cpu, bus);
        self.breakpoints.iter().find(hit).map(|b| StopReason::Breakpoint { id: b.id, address, kind })
    }
}

/// Replays the history up to now, window by window from the newest: the last
/// match in the newest window that has one wins.
fn search(m: &Machine, rewinder: &Rewinder, wanted: Backwards) -> Result<Option<Position>, SnapshotError> {
    let (now, now_ticks) = (m.cpu.instruction_count, m.ticks());
    let mut end = now;
    for (i, point) in rewinder.points.iter().enumerate().rev() {
        if point.instructions >= now {
            continue;
        }
        let mut replayed = rewinder.restore(i, m, now_ticks)?;
        replayed.adopt_debugger(m);
        replayed.debug(|d, _, bus| {
            d.replay = Some(Replay { wanted, now, found: None });
            d.update_hooks(&bus.memc);
        });
        if end > replayed.cpu.instruction_count {
            replayed.run_limited(u64::MAX, end - replayed.cpu.instruction_count);
        }
        let found = replayed.debug(|d, _, _| d.replay.take().and_then(|r| r.found));
        if found.is_some() {
            return Ok(found);
        }
        end = point.instructions;
    }
    Ok(None)
}

impl Machine {
    /// Goes back, returning the machine to continue with: stopped there, or
    /// at the start of the history.
    pub fn go_back(&mut self, rewinder: &mut Rewinder, wanted: Backwards) -> Result<Machine, ReverseError> {
        rewinder.collect(self);
        let Some(first) = rewinder.points.front() else { return Err(ReverseError::NoHistory) };
        let start = Position { instructions: first.instructions, ticks: first.ticks, reason: StopReason::HistoryStart };
        let discs: Vec<_> = self.bus.hard_discs().iter().flatten().cloned().collect();
        for d in &discs {
            d.set_suppress_writes(true);
        }
        let found = search(self, rewinder, wanted);
        for d in &discs {
            d.set_suppress_writes(false);
        }
        let to = found?.unwrap_or(start);
        let machine = rewinder.machine_at_instruction(to.instructions, to.ticks, self)?;
        let mut machine = machine.ok_or(ReverseError::NoHistory)?;
        machine.debug(|d, _, bus| d.stop(to.reason, bus));
        Ok(machine)
    }
}
