//! Machines on one Econet line, run in lockstep on the caller's thread:
//! each runs a quantum, then the line delivers what they sent. Runs repeat
//! exactly. The apps' network hosts do the same with their stations'
//! threads; this is for tests and tools.

use super::{EconetLine, LineStation, Stations, TICKS_PER_SECOND};
use crate::machine::Machine;

pub struct EconetNetwork {
    pub line: EconetLine,
    pub machines: Vec<Box<Machine>>,
}

struct ByIndex<'a>(&'a mut [Box<Machine>]);

impl Stations for ByIndex<'_> {
    fn get(&mut self, id: usize) -> Option<&mut dyn LineStation> {
        self.0.get_mut(id).map(|m| m.as_mut() as &mut dyn LineStation)
    }
}

impl EconetNetwork {
    pub fn new(clock_rate: Option<u64>) -> Self {
        EconetNetwork { line: EconetLine::new(clock_rate), machines: Vec::new() }
    }

    /// Plugs in a machine with an Econet module. Returns its index.
    pub fn add(&mut self, mut machine: Box<Machine>) -> usize {
        if !machine.powered_on {
            machine.power_on();
        }
        let id = self.machines.len();
        if machine.bus.econet.is_some() {
            self.line.attach(id, machine.as_mut());
        }
        self.machines.push(machine);
        id
    }

    /// Runs every machine for `ticks` of network time.
    pub fn run(&mut self, ticks: u64) {
        let mut left = ticks;
        while left > 0 {
            let quantum = left.min(self.line.delay);
            self.line.begin_quantum(&mut ByIndex(&mut self.machines));
            for machine in &mut self.machines {
                machine.run(quantum);
            }
            self.line.end_quantum(quantum, &mut ByIndex(&mut self.machines));
            left -= quantum;
        }
    }

    pub fn run_seconds(&mut self, seconds: f64) {
        self.run((seconds * TICKS_PER_SECOND as f64) as u64);
    }
}
