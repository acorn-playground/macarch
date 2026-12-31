//! Floppy drive noises made from nothing: no recordings, only arithmetic.
//!
//! Each drive is a small physical sketch. A motor has a speed that chases
//! its target; its hum and bearing hiss follow that speed, and wobble once
//! a revolution. A head has a list of steps to make, each a knock on a few
//! damped resonators (the carriage, the frame and the case), so a seek's
//! buzz is just its steps at the controller's own rate.

use std::f64::consts::TAU;

/// What a floppy controller tells the drives.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DriveEvent {
    StartSpinning,
    StopSpinning,
    /// The head starts moving `steps` tracks, a step every `step_ms`.
    SeekStart {
        steps: i64,
        step_ms: i64,
    },
    /// The head's stopped.
    SeekEnd,
}

/// Turns a second: 300 rpm.
const SPIN_HZ: f64 = 5.0;
/// Seconds for the motor to get about two thirds of the way to its speed.
const SPIN_UP: f64 = 0.16;
const SPIN_DOWN: f64 = 0.28;
/// The motor's hum at full speed: frequency and level.
const HUM: [(f64, f64); 4] = [(60.0, 0.30), (120.0, 0.42), (240.0, 0.16), (365.0, 0.07)];
/// What a step sets ringing: frequency, seconds to die away, and level.
const BODY: [(f64, f64, f64); 4] =
    [(170.0, 0.011, 0.75), (430.0, 0.007, 0.60), (1240.0, 0.0035, 0.42), (2900.0, 0.0016, 0.25)];
/// The stepper's four phases don't pull quite alike.
const PHASE_PULL: [f64; 4] = [1.0, 0.86, 0.95, 0.80];
/// No drive has more tracks than this to cross.
const MOST_STEPS: i64 = 90;
/// Overall level in the machine's sound, where full scale is 1.
const LEVEL: f64 = 0.055;

/// A damped sine, set going by adding to its state.
#[derive(Clone, Copy, Default)]
struct Ring {
    re: f64,
    im: f64,
}

impl Ring {
    fn next(&mut self, (c, s): (f64, f64)) -> f64 {
        (self.re, self.im) = (self.re * c - self.im * s, self.re * s + self.im * c);
        self.im
    }
}

#[derive(Clone, Default)]
struct Drive {
    // Motor
    on: bool,
    has_disc: bool,
    speed: f64,
    /// Turns since the start, modulo a whole number of them.
    turn: f64,
    hum: [f64; HUM.len()],
    hiss: f64,
    hiss_slow: f64,
    // Head
    steps_left: i64,
    step_gap: f64,
    until_step: f64,
    phase: usize,
    rings: [Ring; BODY.len()],
}

impl Drive {
    fn is_quiet(&self) -> bool {
        !self.on && self.speed == 0.0 && self.steps_left == 0 && self.rings.iter().all(|r| r.re == 0.0 && r.im == 0.0)
    }

    fn knock(&mut self, strength: f64) {
        for (ring, (_, _, level)) in self.rings.iter_mut().zip(BODY) {
            ring.re += level * strength;
        }
    }

    fn next(&mut self, dt: f64, body: &[(f64, f64); BODY.len()], noise: f64) -> f64 {
        self.motor(dt, noise) + self.head(dt, body)
    }

    fn motor(&mut self, dt: f64, noise: f64) -> f64 {
        let (target, time) = if self.on { (1.0, SPIN_UP) } else { (0.0, SPIN_DOWN) };
        self.speed += (target - self.speed) * (dt / time).min(1.0);
        if !self.on && self.speed < 0.004 {
            self.speed = 0.0;
        }
        if self.speed == 0.0 {
            return 0.0;
        }
        self.turn = (self.turn + SPIN_HZ * self.speed * dt).fract();
        let wobble = (TAU * self.turn).sin();
        let mut out = 0.0;
        for (phase, (hz, level)) in self.hum.iter_mut().zip(HUM) {
            *phase = (*phase + hz * self.speed * dt).fract();
            out += (TAU * *phase).sin() * level;
        }
        out *= 0.5 * (1.0 + 0.10 * wobble);
        // Bearing hiss, between about 500 Hz and 2.5 kHz; a disc's liner adds
        // to it, and rubs harder at one point of each turn.
        self.hiss += (noise - self.hiss) * (TAU * 2500.0 * dt).min(1.0);
        self.hiss_slow += (self.hiss - self.hiss_slow) * (TAU * 500.0 * dt).min(1.0);
        let rub = if self.has_disc { 0.30 + 0.28 * (0.5 + 0.5 * wobble).powi(6) } else { 0.14 };
        out += (self.hiss - self.hiss_slow) * rub;
        // Starting and stopping, the motor works harder than it does running.
        let strain = if self.on { 1.0 + 0.6 * (1.0 - self.speed) } else { 1.0 };
        out * self.speed * strain * 0.55
    }

    fn head(&mut self, dt: f64, body: &[(f64, f64); BODY.len()]) -> f64 {
        if self.steps_left > 0 {
            self.until_step -= dt;
            if self.until_step <= 0.0 {
                self.steps_left -= 1;
                self.until_step += self.step_gap;
                self.phase = (self.phase + 1) % 4;
                // The carriage stops with more of a thump than it moves with.
                let last = if self.steps_left == 0 { 1.35 } else { 0.85 };
                self.knock(PHASE_PULL[self.phase] * last);
            }
        }
        let mut out = 0.0;
        for (ring, turn) in self.rings.iter_mut().zip(body) {
            out += ring.next(*turn);
            if ring.re.abs() + ring.im.abs() < 1e-5 {
                *ring = Ring::default();
            }
        }
        out
    }
}

/// The machine's floppy drives, mixed.
pub struct DriveNoises {
    drives: [Drive; 4],
    rate: f64,
    /// Each resonator's turn and decay for one sample at `rate`.
    body: [(f64, f64); BODY.len()],
    random: u32,
}

impl Default for DriveNoises {
    fn default() -> Self {
        DriveNoises { drives: Default::default(), rate: 0.0, body: Default::default(), random: 0x2545_F491 }
    }
}

impl DriveNoises {
    /// Whether there's nothing to hear.
    pub fn is_quiet(&self) -> bool {
        self.drives.iter().all(Drive::is_quiet)
    }

    pub fn event(&mut self, drive: usize, event: DriveEvent, has_disc: bool) {
        let Some(d) = self.drives.get_mut(drive) else { return };
        d.has_disc = has_disc;
        match event {
            DriveEvent::StartSpinning => d.on = true,
            DriveEvent::StopSpinning => d.on = false,
            DriveEvent::SeekStart { steps, step_ms } => {
                d.steps_left = steps.clamp(0, MOST_STEPS);
                d.step_gap = step_ms.clamp(1, 50) as f64 / 1000.0;
                d.until_step = 0.0;
            }
            DriveEvent::SeekEnd => d.steps_left = 0,
        }
    }

    /// The next sample, at `rate` samples a second (which may change).
    pub fn next(&mut self, rate: f64) -> f32 {
        if !(rate >= 1000.0) || self.is_quiet() {
            return 0.0;
        }
        if rate != self.rate {
            self.rate = rate;
            for (turn, (hz, time, _)) in self.body.iter_mut().zip(BODY) {
                let decay = (-1.0 / (time * rate)).exp();
                // Above what this rate can carry, a resonator is left out.
                *turn = if hz < rate * 0.45 {
                    ((TAU * hz / rate).cos() * decay, (TAU * hz / rate).sin() * decay)
                } else {
                    (0.0, 0.0)
                };
            }
        }
        // xorshift32
        self.random ^= self.random << 13;
        self.random ^= self.random >> 17;
        self.random ^= self.random << 5;
        let noise = self.random as f64 / u32::MAX as f64 * 2.0 - 1.0;
        let (dt, body) = (1.0 / rate, self.body);
        let sum: f64 = self.drives.iter_mut().map(|d| if d.is_quiet() { 0.0 } else { d.next(dt, &body, noise) }).sum();
        // Rounded off, not clipped, if several things happen at once.
        (LEVEL * 2.0 * (sum / 2.0).tanh()) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 20_833.0;

    fn peak(n: &mut DriveNoises, seconds: f64) -> f32 {
        (0..(seconds * RATE) as usize).map(|_| n.next(RATE).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn silent_until_something_moves() {
        let mut n = DriveNoises::default();
        assert!(n.is_quiet());
        assert_eq!(peak(&mut n, 0.1), 0.0);
    }

    #[test]
    fn motor_runs_until_stopped_then_dies_away() {
        let mut n = DriveNoises::default();
        n.event(0, DriveEvent::StartSpinning, true);
        assert!(peak(&mut n, 1.0) > 0.005);
        assert!(!n.is_quiet());
        n.event(0, DriveEvent::StopSpinning, true);
        peak(&mut n, 3.0);
        assert!(n.is_quiet());
    }

    #[test]
    fn a_seek_lasts_as_long_as_its_steps() {
        let mut n = DriveNoises::default();
        n.event(0, DriveEvent::SeekStart { steps: 50, step_ms: 6 }, true);
        assert!(peak(&mut n, 0.25) > 0.02);
        assert!(!n.is_quiet());
        peak(&mut n, 0.3);
        assert!(n.is_quiet());
    }

    #[test]
    fn a_seek_can_be_cut_short_and_no_steps_make_no_sound() {
        let mut n = DriveNoises::default();
        n.event(0, DriveEvent::SeekStart { steps: 0, step_ms: 6 }, true);
        assert!(n.is_quiet());
        n.event(0, DriveEvent::SeekStart { steps: 80, step_ms: 12 }, true);
        peak(&mut n, 0.05);
        n.event(0, DriveEvent::SeekEnd, true);
        peak(&mut n, 0.25);
        assert!(n.is_quiet());
    }

    #[test]
    fn stays_in_range_whatever_it_is_given() {
        let mut n = DriveNoises::default();
        for d in 0..6 {
            n.event(d, DriveEvent::StartSpinning, true);
            n.event(d, DriveEvent::SeekStart { steps: i64::MAX, step_ms: -1 }, true);
        }
        for rate in [0.0, f64::NAN, 1_000.0, 4_000.0, 20_833.0, 250_000.0] {
            for _ in 0..5_000 {
                let s = n.next(rate);
                assert!(s.is_finite() && s.abs() <= 2.0 * LEVEL as f32);
            }
        }
    }
}
