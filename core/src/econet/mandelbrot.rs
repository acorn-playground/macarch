//! Follows a Distributed Mandelbrot render from the frames on the line:
//! who's working, what they've been given, what they've sent back, and
//! the picture so far. It only watches. The picture is made of the counts
//! the workers sent, for the tiles the coordinator accepted; a tile that
//! wasn't accepted stays missing, and nothing is ever worked out here.
//! (After MacBeeb's.)
//!
//! Feed it every frame, in order (`EconetTrace`'s ids); it pairs each
//! data frame with its scout itself. Times are the network's ticks.

use crate::arm::clock::TICKS_PER_SECOND;
use arc_media::econet_frame::EconetFrame;
use arc_media::mandelbrot::{
    Body, COORDINATOR_PORT, DEFAULT_MAX_ITERATIONS, IMAGE_HEIGHT, IMAGE_WIDTH, Message, Traffic, WORKER_PORT,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A tile and the epoch it was handed out in.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub struct TileEpoch {
    pub tile: i64,
    pub epoch: i64,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct Assignment {
    pub tile: i64,
    pub epoch: i64,
    pub station: u8,
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
    /// When the coordinator sent it.
    pub ticks: u64,
}

/// A RESULT as a worker sent it (the first copy: resends are the same).
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
pub struct Received {
    pub station: u8,
    pub tile: i64,
    pub epoch: i64,
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
    pub counts: Vec<u8>,
    pub ticks: u64,
}

/// A tile the coordinator accepted (an ACK with status 0, or 1 for one
/// whose acceptance wasn't heard).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
pub struct Accepted {
    pub epoch: i64,
    pub station: u8,
    pub ticks: u64,
    /// Whether its RESULT was seen too, so it's in the picture.
    pub drawn: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkerState {
    /// Running, and not working for this coordinator yet.
    Waiting,
    /// Waiting for work, or with none to do.
    Idle,
    /// Given a tile, and nothing back yet.
    Computing,
    /// Sent its RESULT, and not acknowledged yet.
    Sending,
    /// Had its tile longer than the coordinator waits (20s).
    Unresponsive,
}

#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Worker {
    pub station: u8,
    /// It's said HELLO (or been sent something of the render's).
    pub registered: bool,
    /// The tile it's on, if any, and whether it's sent it back.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<TileEpoch>,
    pub sent: bool,
    /// When it was given its current tile.
    pub assigned_at: u64,
    /// When it last sent anything.
    pub last_heard: u64,
    pub stalled: bool,

    /// Tiles the coordinator accepted from it, their pixels, and the
    /// sum of their counts (the iterations it did for them).
    pub tiles: i64,
    pub pixels: i64,
    pub iterations: i64,
    /// The Mandelbrot messages' bytes it sent (headers included,
    /// Econet's own bytes not), and how many times it sent a RESULT.
    pub bytes: i64,
    pub results_sent: i64,
    /// ACKs that said duplicate (1) or stale (2).
    pub duplicates: i64,
    pub stale: i64,
}

impl Worker {
    fn new(station: u8) -> Self {
        Worker { station, ..Worker::default() }
    }

    pub fn state(&self) -> WorkerState {
        match (self.stalled, self.registered, self.current, self.sent) {
            (true, ..) => WorkerState::Unresponsive,
            (_, false, ..) => WorkerState::Waiting,
            (_, _, None, _) => WorkerState::Idle,
            (_, _, _, true) => WorkerState::Sending,
            _ => WorkerState::Computing,
        }
    }

    /// It has no tile now.
    fn give_up_tile(&mut self) {
        self.current = None;
        self.sent = false;
    }
}

/// How long the coordinator waits for a tile.
pub const TIMEOUT: u64 = 20 * TICKS_PER_SECOND;

const PIXELS: usize = IMAGE_WIDTH * IMAGE_HEIGHT;

/// A frame's part in the render: who sent it, when, and how long it was.
struct Sent {
    from: u8,
    to: Option<u8>,
    ticks: u64,
    length: usize,
}

#[derive(Clone)]
pub struct MandelbrotObserver {
    /// The coordinator's station, once something's gone to or from it.
    pub coordinator: Option<u8>,
    /// The render being followed (the coordinator's runId).
    pub run_id: Option<u32>,
    pub max_iterations: i64,
    pub workers: BTreeMap<u8, Worker>,
    /// Each tile's latest assignment.
    pub assignments: BTreeMap<i64, Assignment>,
    /// RESULTs received, whether or not the coordinator took them.
    pub received: BTreeMap<TileEpoch, Received>,
    /// Tiles the coordinator accepted.
    pub accepted: BTreeMap<i64, Accepted>,
    /// The coordinator sent COMPLETE.
    pub complete_seen: bool,
    /// When the run began (its first message from the coordinator), and
    /// when it was complete.
    pub run_start: Option<u64>,
    pub completed_at: Option<u64>,
    /// The latest time seen, from a frame or `advance`.
    pub now: u64,
    /// Frames on the demo's ports that weren't messages, and frames that
    /// went from the trace before they were read (so may be missing).
    pub malformed: i64,
    pub missed_frames: i64,
    /// Mandelbrot messages read.
    pub messages: i64,

    /// Escape counts, 640 × 240, row by row; only those in `accepted` (and
    /// drawn) tiles mean anything: see `count`.
    pub image: Vec<u8>,
    /// Which pixels are in the picture.
    pub covered: Vec<bool>,

    traffic: Traffic,
    last_frame: Option<i64>,
}

impl Default for MandelbrotObserver {
    fn default() -> Self {
        Self::new()
    }
}

impl MandelbrotObserver {
    pub fn new() -> Self {
        MandelbrotObserver {
            coordinator: None,
            run_id: None,
            max_iterations: DEFAULT_MAX_ITERATIONS,
            workers: BTreeMap::new(),
            assignments: BTreeMap::new(),
            received: BTreeMap::new(),
            accepted: BTreeMap::new(),
            complete_seen: false,
            run_start: None,
            completed_at: None,
            now: 0,
            malformed: 0,
            missed_frames: 0,
            messages: 0,
            image: vec![0; PIXELS],
            covered: vec![false; PIXELS],
            traffic: Traffic::new(),
            last_frame: None,
        }
    }

    /// Nothing of the demo's seen yet.
    pub fn is_empty(&self) -> bool {
        self.messages == 0 && self.malformed == 0
    }

    /// Tiles given out and not yet accepted.
    pub fn in_flight(&self) -> Vec<&Assignment> {
        let current = self.workers.values().filter_map(|w| w.current).filter_map(|c| {
            let assignment = self.assignments.get(&c.tile)?;
            (!self.accepted.contains_key(&c.tile) && assignment.epoch == c.epoch).then_some(assignment)
        });
        let mut current: Vec<_> = current.collect();
        current.sort_by_key(|a| a.tile);
        current
    }

    /// The run so far, or until it was complete, in network ticks.
    pub fn elapsed_ticks(&self) -> Option<u64> {
        Some(self.completed_at.unwrap_or(self.now).saturating_sub(self.run_start?))
    }

    /// A pixel's count, if its tile's in the picture.
    pub fn count(&self, x: i64, y: i64) -> Option<u8> {
        let i = pixel(x, y)?;
        self.covered[i].then(|| self.image[i])
    }

    pub fn observe(&mut self, frame: &EconetFrame) {
        let last = self.last_frame.unwrap_or(frame.id);
        self.missed_frames += (frame.id - last - 1).max(0);
        self.last_frame = Some(last.max(frame.id));
        self.advance(frame.end);
        let Some(reading) = self.traffic.read(frame) else { return };
        let Ok(message) = reading.message else {
            self.malformed += 1;
            return;
        };
        self.messages += 1;
        let sent = Sent { from: reading.from, to: reading.to, ticks: frame.start, length: frame.payload().len() };
        match (reading.port, reading.to) {
            (COORDINATOR_PORT, _) => self.from_worker(message, sent),
            (WORKER_PORT, Some(worker)) => self.from_coordinator(message, worker, sent),
            _ => {}
        }
    }

    /// Time passing with nothing on the line (a worker can still time out).
    pub fn advance(&mut self, to: u64) {
        self.now = self.now.max(to);
        for worker in self.workers.values_mut().filter(|w| w.current.is_some()) {
            worker.stalled |= self.now > worker.assigned_at + TIMEOUT;
        }
    }

    // MARK: Messages

    fn worker(&mut self, station: u8) -> &mut Worker {
        self.workers.entry(station).or_insert_with(|| Worker::new(station))
    }

    /// HELLO, READY, RESULT and STATUS, on &C0.
    fn from_worker(&mut self, message: Message, sent: Sent) {
        // Is it in this run? (The coordinator sends one that isn't a
        // WELCOME, and it gives up what it had.)
        let current = self.run_id.is_none_or(|run| run == message.header.run_id);
        let station = sent.from;
        let worker = self.worker(station);
        worker.last_heard = sent.ticks;
        worker.bytes += sent.length as i64;
        if let Body::Status { state, .. } = message.body {
            // Found, adopted or stopped: it's there, but not (yet) in the render.
            if state == 3 {
                worker.registered = false;
                worker.give_up_tile();
            }
            worker.stalled = false;
            return;
        }
        worker.registered = true;
        match message.body {
            // Registering again: its tile goes back in the queue.
            Body::Hello(_) => {
                worker.give_up_tile();
                worker.stalled = false;
            }
            Body::Ready { .. } if current => {
                worker.give_up_tile();
                worker.stalled = false;
            }
            Body::Result(result) => {
                worker.results_sent += 1;
                let key = TileEpoch { tile: result.tile_id as i64, epoch: result.epoch as i64 };
                if current {
                    if worker.current == Some(key) {
                        worker.sent = true;
                        worker.stalled = false;
                    }
                    self.received.entry(key).or_insert_with(|| Received {
                        station,
                        tile: key.tile,
                        epoch: key.epoch,
                        x: result.x as i64,
                        y: result.y as i64,
                        width: result.width as i64,
                        height: result.height as i64,
                        counts: result.counts,
                        ticks: sent.ticks,
                    });
                }
            }
            _ => {}
        }
        self.coordinator = self.coordinator.or(sent.to);
    }

    /// WELCOME, ASSIGN, ACK and COMPLETE (and DISCOVER, START, STOP), on &C1.
    fn from_coordinator(&mut self, message: Message, worker: u8, sent: Sent) {
        if matches!(message.body, Body::Discover { .. } | Body::Start { .. } | Body::Stop { .. }) {
            // Finding and stopping workers: nothing of the render in them.
            return;
        }
        let (run, ticks) = (message.header.run_id, sent.ticks);
        if self.coordinator != Some(sent.from) || self.run_id != Some(run) {
            self.begin(run, sent.from, ticks);
        }
        self.worker(worker).registered = true;
        match message.body {
            Body::Welcome(welcome) => {
                self.max_iterations = welcome.max_iterations as i64;
                // A worker always obeys a WELCOME: it gives up its tile.
                let w = self.worker(worker);
                w.give_up_tile();
                w.stalled = false;
            }
            Body::Assign(assign) => {
                self.max_iterations = assign.max_iterations as i64;
                let key = TileEpoch { tile: assign.tile_id as i64, epoch: assign.epoch as i64 };
                let assignment = Assignment {
                    tile: key.tile,
                    epoch: key.epoch,
                    station: worker,
                    x: assign.x as i64,
                    y: assign.y as i64,
                    width: assign.width as i64,
                    height: assign.height as i64,
                    ticks,
                };
                self.assignments.insert(key.tile, assignment);
                let w = self.worker(worker);
                if w.current != Some(key) {
                    w.current = Some(key);
                    w.sent = false;
                    w.assigned_at = ticks;
                }
                w.stalled = false;
                // The tile was someone else's before: they don't have it now.
                for (_, other) in self.workers.iter_mut().filter(|(s, _)| **s != worker) {
                    if other.current.is_some_and(|c| c.tile == key.tile) {
                        other.give_up_tile();
                    }
                }
            }
            Body::Ack(ack) => {
                let key = TileEpoch { tile: ack.tile_id as i64, epoch: ack.epoch as i64 };
                match ack.status {
                    0 => self.accept(key, worker, ticks),
                    1 => {
                        // Already done: an earlier ACK for it didn't get through (a
                        // worker resends until it hears), so it was accepted then.
                        self.worker(worker).duplicates += 1;
                        if !self.accepted.contains_key(&key.tile) {
                            self.accept(key, worker, ticks);
                        }
                    }
                    2 => self.worker(worker).stale += 1,
                    _ => {}
                }
                // It's still there, whatever it was answered.
                let w = self.worker(worker);
                w.stalled = false;
                if w.current == Some(key) {
                    w.give_up_tile();
                }
            }
            Body::Complete { .. } => {
                if !self.complete_seen {
                    self.complete_seen = true;
                    self.completed_at = Some(ticks);
                }
                let w = self.worker(worker);
                w.give_up_tile();
                w.stalled = false;
            }
            _ => {}
        }
    }

    fn accept(&mut self, key: TileEpoch, station: u8, ticks: u64) {
        if self.accepted.get(&key.tile).is_some_and(|previous| previous.epoch == key.epoch) {
            return;
        }
        let result = self.received.get(&key).filter(|r| r.station == station);
        self.accepted.insert(key.tile, Accepted { epoch: key.epoch, station, ticks, drawn: result.is_some() });
        let (mut pixels, mut iterations) = (0, 0);
        if let Some(result) = result {
            pixels = result.width * result.height;
            iterations = result.counts.iter().map(|c| *c as i64).sum();
            for (row, counts) in (result.y..).zip(result.counts.chunks(result.width.max(1) as usize)) {
                if row >= result.y + result.height {
                    break;
                }
                for (i, count) in (result.x..).zip(counts).filter_map(|(x, c)| Some((pixel(x, row)?, *c))) {
                    self.image[i] = count;
                    self.covered[i] = true;
                }
            }
        } else if let Some(assignment) = self.assignments.get(&key.tile) {
            pixels = assignment.width * assignment.height;
        }
        let worker = self.worker(station);
        worker.tiles += 1;
        worker.pixels += pixels;
        worker.iterations += iterations;
    }

    /// A new coordinator, or a new run of Mandel: start again, keeping
    /// the workers (but not what they'd done).
    fn begin(&mut self, run: u32, coordinator: u8, ticks: u64) {
        self.coordinator = Some(coordinator);
        self.run_id = Some(run);
        self.run_start = Some(ticks);
        self.completed_at = None;
        self.complete_seen = false;
        self.assignments.clear();
        self.received.clear();
        self.accepted.clear();
        self.image.fill(0);
        self.covered.fill(false);
        for w in self.workers.values_mut() {
            let kept = Worker { last_heard: w.last_heard, registered: w.registered, ..Worker::new(w.station) };
            *w = kept;
        }
    }
}

/// Where a pixel is in the picture, if it's in it.
fn pixel(x: i64, y: i64) -> Option<usize> {
    let inside = (0..IMAGE_WIDTH as i64).contains(&x) && (0..IMAGE_HEIGHT as i64).contains(&y);
    inside.then(|| y as usize * IMAGE_WIDTH + x as usize)
}
