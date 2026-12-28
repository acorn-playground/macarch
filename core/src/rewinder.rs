//! Rewind history: snapshots taken as the machine runs, with thumbnails.
//!
//! Emulation is deterministic, so going back to any moment is restoring the
//! latest point at or before it and running forward to it, replaying the
//! live inputs (keys, buttons, mouse) recorded on their ticks. Points are
//! compressed snapshots (about 200 KB each); the default keeps two a second
//! for the last minute. Anything else from outside (discs, pokes, register
//! changes) should take a point of its own, so no replay crosses it.

use crate::arm::clock::TICKS_PER_SECOND;
use crate::machine::{InputEvent, Machine};
use crate::snapshot::SnapshotError;
use crate::vidc::VideoFrame;
use arc_media::hard_disc::SharedHardDisc;
use std::collections::VecDeque;
use std::sync::Arc;

pub const THUMBNAIL_WIDTH: usize = 208;
pub const THUMBNAIL_HEIGHT: usize = 144;

pub struct Point {
    pub ticks: u64,
    state: Vec<u8>,
    /// `THUMBNAIL_WIDTH` x `THUMBNAIL_HEIGHT` pixels, 0xAARRGGBB.
    pub thumbnail: Vec<u32>,
    /// Hard disc sector writes so far (hard discs are not rewound).
    hard_disc_writes: u64,
    /// Instructions executed by then, and the input log's length.
    pub instructions: u64,
    input_index: usize,
}

pub struct Rewinder {
    pub interval: u64,
    pub capacity: usize,
    pub points: VecDeque<Point>,
    /// Live inputs, oldest first; `input_base` is the index of the first.
    inputs: Vec<InputEvent>,
    input_base: usize,
}

impl Default for Rewinder {
    fn default() -> Self {
        Self::new(0.5, 120)
    }
}

impl Rewinder {
    pub fn new(interval_seconds: f64, capacity: usize) -> Self {
        let interval = (interval_seconds * TICKS_PER_SECOND as f64) as u64;
        Rewinder { interval, capacity, points: VecDeque::new(), inputs: Vec::new(), input_base: 0 }
    }

    pub fn earliest_ticks(&self) -> Option<u64> {
        self.points.front().map(|p| p.ticks)
    }

    /// Take a point if one is due. Call between runs.
    pub fn capture_if_due(&mut self, m: &mut Machine) {
        if self.points.back().is_none_or(|last| m.nominal_ticks() >= last.ticks.wrapping_add(self.interval)) {
            self.capture(m);
        }
    }

    /// Takes a point now.
    pub fn capture(&mut self, m: &mut Machine) {
        self.collect(m);
        let input_index = self.input_base + self.inputs.len();
        let instructions = m.cpu.instruction_count;
        if self.points.back().is_some_and(|last| last.instructions == instructions && last.input_index == input_index) {
            return;
        }
        self.points.push_back(Point {
            ticks: m.nominal_ticks(),
            state: m.snapshot("rewind", 1),
            thumbnail: thumbnail(m.current_frame()),
            hard_disc_writes: hard_disc_writes(m),
            instructions,
            input_index,
        });
        while self.points.len() > self.capacity {
            self.points.pop_front();
        }
        // Inputs before the oldest point can no longer be replayed.
        if let Some(first) = self.points.front()
            && first.input_index > self.input_base
        {
            self.inputs.drain(..first.input_index - self.input_base);
            self.input_base = first.input_index;
        }
    }

    pub fn reset(&mut self) {
        self.points.clear();
        self.input_base += self.inputs.len();
        self.inputs.clear();
    }

    /// Records `m`'s live inputs (call when a machine joins the timeline),
    /// taking in any since last asked.
    pub fn collect(&mut self, m: &mut Machine) {
        self.inputs.append(m.recorded_inputs.get_or_insert_default());
    }

    /// Recorded inputs from point `i` up to and including `ticks`.
    fn inputs_from(&self, i: usize, ticks: u64) -> impl Iterator<Item = &InputEvent> {
        let from = self.points[i].input_index.saturating_sub(self.input_base);
        self.inputs[from.min(self.inputs.len())..].iter().take_while(move |e| e.tick <= ticks)
    }

    /// A fresh machine at point `i`, with its later inputs (to `ticks`) queued.
    pub(crate) fn restore(&self, i: usize, current: &Machine, ticks: u64) -> Result<Machine, SnapshotError> {
        let discs = |media: &crate::snapshot::SnapshotMedia| current.bus.drives.get(media.drive)?.disc().cloned();
        let hard_discs: Vec<Option<SharedHardDisc>> = current.bus.hard_discs().to_vec();
        let mut m = Machine::restore(&self.points[i].state, Arc::clone(&current.rom), discs, Some(&hard_discs))?;
        for event in self.inputs_from(i, ticks) {
            m.schedule(*event);
        }
        Ok(m)
    }

    /// Drops the history after a point the timeline now continues from.
    fn truncate(&mut self, i: usize, ticks: u64) {
        self.points.truncate(i + 1);
        let keep = self.inputs.iter().take_while(|e| e.tick <= ticks).count();
        self.inputs.truncate(keep);
    }

    /// The last point at or before `ticks`, or the first of all.
    fn point_at(&self, ticks: u64) -> Option<usize> {
        let earlier = self.points.iter().rposition(|p| p.ticks <= ticks);
        earlier.or(if self.points.is_empty() { None } else { Some(0) })
    }

    /// Whether the hard discs have been written since the point a rewind
    /// to `ticks` would restore. Hard discs keep their contents, so RISC OS
    /// would then find the disc changed under its feet.
    pub fn hard_disc_changed(&self, ticks: u64, current: &Machine) -> bool {
        self.point_at(ticks).is_some_and(|i| self.points[i].hard_disc_writes != hard_disc_writes(current))
    }

    /// A machine at guest time `ticks` (clamped to the history), built from
    /// the nearest earlier point and run forward. `current` lends its discs,
    /// hard discs and ROM. Later points are dropped: the timeline continues from here.
    pub fn machine_at(&mut self, ticks: u64, current: &mut Machine) -> Result<Option<Machine>, SnapshotError> {
        self.collect(current);
        let Some(i) = self.point_at(ticks) else { return Ok(None) };
        let start = self.points[i].ticks;
        let target = ticks.max(start);
        let mut m = self.restore(i, current, target)?;
        // Breakpoints come along only once there: replaying must not stop.
        if target > start {
            m.run(target - start);
        }
        m.adopt_debugger(current);
        self.truncate(i, target);
        self.collect(&mut m);
        Ok(Some(m))
    }

    /// A machine just before instruction number `n` (as counted by the CPU)
    /// was executed, with any interrupt taken first as it was then.
    pub fn machine_at_instruction(
        &mut self,
        n: u64,
        ticks: u64,
        current: &mut Machine,
    ) -> Result<Option<Machine>, SnapshotError> {
        self.collect(current);
        let Some(i) = self.points.iter().rposition(|p| p.instructions <= n) else { return Ok(None) };
        let mut m = self.restore(i, current, ticks)?;
        if n > m.cpu.instruction_count {
            m.run_limited(u64::MAX, n - m.cpu.instruction_count);
        }
        m.adopt_debugger(current);
        m.settle_before_instruction();
        self.truncate(i, ticks);
        self.collect(&mut m);
        Ok(Some(m))
    }
}

fn hard_disc_writes(m: &Machine) -> u64 {
    m.bus.hard_discs().iter().flatten().fold(0, |n, d| n.wrapping_add(d.write_count()))
}

/// Nearest-neighbour reduction of a frame, keeping its display aspect.
fn thumbnail(f: &VideoFrame) -> Vec<u32> {
    let (tw, th) = (THUMBNAIL_WIDTH as f64, THUMBNAIL_HEIGHT as f64);
    let mut out = vec![0xFF00_0000; THUMBNAIL_WIDTH * THUMBNAIL_HEIGHT];
    if f.width <= 1 || f.height <= 1 {
        return out;
    }
    let (fw, fh) = (f.width as f64, f.height as f64);
    let aspect = (fw * f.scale_x as f64) / (fh * f.scale_y as f64);
    let (mut w, mut h) = (tw, tw / aspect);
    if h > th {
        (w, h) = (th * aspect, th);
    }
    let (x0, y0) = ((tw - w) / 2.0, (th - h) / 2.0);
    for (y, row) in out.chunks_exact_mut(THUMBNAIL_WIDTH).enumerate() {
        let v = (y as f64 + 0.5 - y0) / h;
        if !(0.0..1.0).contains(&v) {
            continue;
        }
        let source = &f.pixels[(v * fh) as usize * f.width..][..f.width];
        for (x, pixel) in row.iter_mut().enumerate() {
            let u = (x as f64 + 0.5 - x0) / w;
            if (0.0..1.0).contains(&u) {
                *pixel = source[(u * fw) as usize];
            }
        }
    }
    out
}
