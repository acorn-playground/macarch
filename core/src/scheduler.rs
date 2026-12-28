//! Deterministic guest-time event scheduler with a fixed set of event slots,
//! and the clock itself: the 24 MHz master tick counter.

use crate::state::{Reader, StateResult, Writer, corrupt};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub enum Slot {
    Timer0,
    Timer1,
    VideoLine,
    KeyboardTx,
    KeyboardRx,
    Floppy,
    Sound,
    Input,
    HardDisc,
    Ide,
    Fdc765,
    FdcIndex,
    Econet,
}

impl Slot {
    pub const ALL: [Slot; 13] = [
        Slot::Timer0,
        Slot::Timer1,
        Slot::VideoLine,
        Slot::KeyboardTx,
        Slot::KeyboardRx,
        Slot::Floppy,
        Slot::Sound,
        Slot::Input,
        Slot::HardDisc,
        Slot::Ide,
        Slot::Fdc765,
        Slot::FdcIndex,
        Slot::Econet,
    ];
}

const NEVER: u64 = u64::MAX;

pub struct Scheduler {
    pub ticks: u64,
    /// The CPU returns as soon as `ticks` gets here.
    pub stop_at: u64,
    due: [u64; Slot::ALL.len()],
    next: u64,
    /// Due time of the event whose handler is running. Periodic devices
    /// schedule their next event from this, not from `ticks`, so time a
    /// handler charges to the bus (DMA cycle stealing) or dispatch latency
    /// does not stretch the period.
    pub firing_time: u64,
}

impl Default for Scheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl Scheduler {
    pub fn new() -> Self {
        Scheduler { ticks: 0, stop_at: 0, due: [NEVER; Slot::ALL.len()], next: NEVER, firing_time: 0 }
    }

    pub fn next(&self) -> u64 {
        self.next
    }

    pub fn schedule_at(&mut self, slot: Slot, time: u64) {
        self.due[slot as usize] = time;
        if time < self.next {
            self.next = time;
            self.stop_at = self.stop_at.min(time);
        } else {
            self.recompute();
        }
    }

    pub fn schedule_after(&mut self, slot: Slot, delay: u64) {
        self.schedule_at(slot, self.ticks.wrapping_add(delay.max(1)));
    }

    pub fn cancel(&mut self, slot: Slot) {
        self.due[slot as usize] = NEVER;
        self.recompute();
    }

    pub fn is_scheduled(&self, slot: Slot) -> bool {
        self.due[slot as usize] != NEVER
    }

    /// When a slot's event is due (`u64::MAX`: it isn't).
    pub fn due_time(&self, slot: Slot) -> u64 {
        self.due[slot as usize]
    }

    fn recompute(&mut self) {
        self.next = self.due.iter().copied().min().unwrap();
    }

    /// Takes the earliest event whose time has come, if any: whoever runs the
    /// machine handles it, then asks again.
    pub fn take_due(&mut self) -> Option<Slot> {
        if self.next > self.ticks {
            return None;
        }
        let mut index = 0;
        for i in 1..self.due.len() {
            if self.due[i] < self.due[index] {
                index = i;
            }
        }
        self.firing_time = std::mem::replace(&mut self.due[index], NEVER);
        self.recompute();
        Some(Slot::ALL[index])
    }

    pub fn save(&self, w: &mut Writer) {
        w.u64s(&self.due);
        w.u64(self.firing_time);
    }

    pub fn load(&mut self, r: &mut Reader) -> StateResult<()> {
        // Snapshots from before a slot existed have fewer; those are idle.
        let saved = r.u64s(None)?;
        if saved.len() > self.due.len() {
            return corrupt(format!("{} scheduler slots", saved.len()));
        }
        self.due = [NEVER; Slot::ALL.len()];
        self.due[..saved.len()].copy_from_slice(&saved);
        self.firing_time = r.u64()?;
        self.recompute();
        Ok(())
    }
}
