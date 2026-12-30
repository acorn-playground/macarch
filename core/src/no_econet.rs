//! In place of Econet, when it's left out: a module that can't be made, so no
//! machine ever has one.

use std::convert::Infallible;

pub struct EconetModule {
    pub adlc: Adlc,
    pub station: u8,
    never: Infallible,
}

pub struct Adlc {
    pub irq: bool,
}

impl EconetModule {
    /// `Machine::new` refuses a station number before it gets here.
    pub fn new(_station: u8) -> Self {
        unreachable!("built without Econet")
    }

    pub fn reset(&mut self, _now: u64) {
        match self.never {}
    }

    pub fn next_event(&self) -> u64 {
        match self.never {}
    }

    pub fn read(&mut self, _register: u32, _now: u64) -> u8 {
        match self.never {}
    }

    pub fn write(&mut self, _register: u32, _value: u8, _now: u64) {
        match self.never {}
    }

    pub fn advance(&mut self, _now: u64) {
        match self.never {}
    }
}
