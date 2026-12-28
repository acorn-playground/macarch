//! The floppy drives: their heads and discs, which whichever controller is
//! fitted shares.

use crate::scheduler::Scheduler;
use crate::wd1772::REVOLUTION;
use arc_media::floppy::{FloppyImage, SectorHeader, SharedFloppy};
use std::sync::{Arc, MutexGuard, PoisonError};

/// The furthest track a head reaches.
pub const LAST_TRACK: i64 = 83;

#[derive(Default)]
pub struct Drive {
    disc: Option<SharedFloppy>,
    pub head_track: i64,
    pub disc_changed: bool,
}

impl Drive {
    pub fn disc(&self) -> Option<&SharedFloppy> {
        self.disc.as_ref()
    }

    pub fn has_disc(&self) -> bool {
        self.disc.is_some()
    }

    /// Puts a disc in, or takes it out.
    pub fn set_disc(&mut self, disc: Option<SharedFloppy>) {
        let same = match (&self.disc, &disc) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        };
        self.disc_changed |= !same;
        self.disc = disc;
    }

    /// The disc, for one operation.
    pub fn image(&self) -> Option<MutexGuard<'_, FloppyImage>> {
        self.disc.as_ref().map(|d| d.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn write_protected(&self) -> Option<bool> {
        self.image().map(|d| d.write_protected)
    }

    /// The ID fields on the track under the head, whatever their density.
    pub fn headers(&self, side: usize) -> Vec<SectorHeader> {
        self.image().map_or_else(Vec::new, |d| d.layout(side, self.head_track as usize))
    }
}

pub type Drives = [Drive; 4];

/// Ticks until the given fraction of a revolution passes the head.
pub fn rotational_delay(sched: &Scheduler, to: f64) -> u64 {
    let position = sched.ticks % REVOLUTION;
    let target = (to * REVOLUTION as f64) as u64 % REVOLUTION;
    if target >= position { target - position + 1 } else { REVOLUTION - position + target + 1 }
}

/// The first of these ID fields to pass the head, with its delay.
pub fn next_to_pass(headers: impl Iterator<Item = SectorHeader>, sched: &Scheduler) -> Option<(SectorHeader, u64)> {
    headers.map(|h| (rotational_delay(sched, h.position), h)).map(|(delay, h)| (h, delay)).min_by_key(|h| h.1)
}
