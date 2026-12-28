//! What every device shares: the clock and its events, the interrupt
//! controller, the device log and the floppy drives' noises. Devices are
//! handed the board when they're run, rather than keeping hold of it.

use crate::arm::PC_MASK;
use crate::ioc::Ioc;
use crate::noise::{DriveEvent, DriveNoises};
use crate::ring::RingBuffer;
use crate::scheduler::{Scheduler, Slot};

pub struct Board {
    pub sched: Scheduler,
    pub ioc: Ioc,
    pub log: RingBuffer<String>,
    pub noises: DriveNoises,
    /// The instruction being executed, for the devices' traces.
    pub pc: u32,
    /// IOC timer and interrupt events and the CPU's PC then, when they're
    /// being recorded: VIDC's register log takes them.
    pub ioc_trace: Option<Vec<(u32, String)>>,
}

impl Default for Board {
    fn default() -> Self {
        Self::new()
    }
}

impl Board {
    pub fn new() -> Self {
        Board {
            sched: Scheduler::new(),
            ioc: Ioc::new(),
            log: RingBuffer::new(256),
            noises: DriveNoises::default(),
            pc: 0,
            ioc_trace: None,
        }
    }

    #[inline(always)]
    pub fn now(&self) -> u64 {
        self.sched.ticks
    }

    #[inline(always)]
    pub fn charge(&mut self, ticks: u64) {
        self.sched.ticks = self.sched.ticks.wrapping_add(ticks);
    }

    pub fn after(&mut self, slot: Slot, delay: u64) {
        self.sched.schedule_after(slot, delay);
    }

    /// Records something the IOC did, when that's wanted.
    pub(crate) fn trace_ioc(&mut self, event: impl FnOnce(&Ioc) -> String) {
        if let Some(trace) = &mut self.ioc_trace {
            trace.push((self.pc.wrapping_add(4) & PC_MASK, event(&self.ioc)));
        }
    }

    /// A drive's motor or head has moved.
    pub fn drive_event(&mut self, drive: usize, event: DriveEvent, has_disc: bool) {
        self.noises.event(drive, event, has_disc);
    }
}
