//! In place of the drives' noises, when they're left out: silent drives.

/// What a floppy controller tells the drives.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DriveEvent {
    StartSpinning,
    StopSpinning,
    SeekStart { steps: i64, step_ms: i64 },
    SeekEnd,
}

#[derive(Default)]
pub struct DriveNoises;

impl DriveNoises {
    pub fn is_quiet(&self) -> bool {
        true
    }

    pub fn event(&mut self, _drive: usize, _event: DriveEvent, _has_disc: bool) {}

    pub fn next(&mut self, _rate: f64) -> f32 {
        0.0
    }
}
