//! Moves RISC OS's pointer to a spot on the screen, for a Mac cursor the
//! machine follows without capturing it. The Archimedes mouse only counts
//! movement, and how far a count moves the pointer depends on the mode and
//! on *Configure MouseStep, so this steers: once a frame it looks at where
//! the hardware pointer is, sends the counts that should close the gap, and
//! learns from how far the last ones moved it.
//!
//! It steers only for a while after the target moves, so a program that
//! puts the pointer somewhere itself isn't fought. While the hardware
//! pointer is off (games that draw their own), movement is passed on as
//! counts instead.

use crate::machine::Machine;

/// Frames to keep steering after the target last moved.
const STEER_FRAMES: u32 = 50;

/// Counts sent and not yet seen to move the pointer, and where it was.
#[derive(Clone, Copy)]
struct Sent {
    dx: i64,
    dy: i64,
    from: (i64, i64),
    frames: u32,
}

pub struct PointerFollower {
    /// Where the pointer should be, in frame pixels; `None` to leave it be.
    target: Option<(i64, i64)>,
    frames_left: u32,
    /// Pixels a count moves the pointer, across and down, as last seen.
    pub gain: (f64, f64),
    sent: Option<Sent>,
}

impl Default for PointerFollower {
    fn default() -> Self {
        PointerFollower { target: None, frames_left: 0, gain: (1.0, 1.0), sent: None }
    }
}

impl PointerFollower {
    pub fn set_target(&mut self, target: Option<(i64, i64)>) {
        if target.is_some() && target != self.target {
            self.frames_left = STEER_FRAMES;
        }
        self.target = target;
    }

    pub fn target(&self) -> Option<(i64, i64)> {
        self.target
    }

    /// Called once a frame.
    pub fn frame(&mut self, m: &mut Machine) {
        let Some(target) = self.target.filter(|_| m.bus.vidc.pointer_shown(&m.bus.memc)) else {
            self.sent = None;
            return;
        };
        let p = m.bus.vidc.pointer_hotspot(&m.bus.memc);
        if let Some(sent) = &mut self.sent {
            // Wait for RISC OS to take the counts and move the pointer.
            let waiting = m.bus.keyboard.mouse_waiting();
            let moved = (p.0 - sent.from.0, p.1 - sent.from.1);
            if (waiting || moved == (0, 0)) && sent.frames < 4 {
                sent.frames += 1;
                return;
            }
            self.gain = (learn(self.gain.0, moved.0, sent.dx), learn(self.gain.1, moved.1, -sent.dy));
            self.sent = None;
        }
        if self.frames_left == 0 {
            return;
        }
        self.frames_left -= 1;
        let (dx, dy) = (counts(target.0 - p.0, self.gain.0), -counts(target.1 - p.1, self.gain.1));
        if (dx, dy) == (0, 0) {
            self.frames_left = 0;
            return;
        }
        m.mouse_move(dx, dy);
        self.sent = Some(Sent { dx, dy, from: p, frames: 0 });
    }
}

/// Movement while the hardware pointer is off, in counts (+y up).
pub fn move_by(m: &mut Machine, dx: i64, dy: i64) {
    if !m.bus.vidc.pointer_shown(&m.bus.memc) && (dx, dy) != (0, 0) {
        m.mouse_move(dx, dy);
    }
}

fn counts(error: i64, gain: f64) -> i64 {
    ((error as f64 / gain).round() as i64).clamp(-256, 256)
}

/// A new estimate of pixels a count, from a move big enough to tell
/// and not stopped short by the edge of the screen.
fn learn(gain: f64, moved: i64, counts: i64) -> f64 {
    if counts.abs() < 4 || moved == 0 || (moved > 0) != (counts > 0) {
        return gain;
    }
    let seen = moved as f64 / counts as f64;
    ((gain + seen) / 2.0).clamp(0.125, 8.0)
}
