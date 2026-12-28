//! What's been on a network's line, as frames: each station's symbols
//! between flags, put back together, then read as Econet reads them (the
//! four-way handshake's scout, acknowledgement and data). A bounded ring:
//! old frames go as new ones arrive. (From MacBeeb.)

use super::{LineEvent, Symbol};
use arc_media::econet_frame::{EconetFrame, Kind, Status};
use std::collections::{HashMap, VecDeque};

struct Building {
    start: u64,
    bytes: Vec<u8>,
    checks: u32,
    collided: bool,
}

/// Builds frames from the line's symbols.
pub struct EconetTrace {
    /// The most frames kept.
    pub capacity: usize,
    pub frames: VecDeque<EconetFrame>,
    /// Every frame ever assembled (the next one's id).
    pub count: i64,
    /// Collecting, or not (frames in progress still finish).
    pub recording: bool,
    building: HashMap<u8, Building>,
    /// Scouts whose data frame hasn't been seen yet, by (from, to).
    awaiting_data: HashMap<(u8, u8), i64>,
    /// The latest transaction between two stations (either way round).
    latest: HashMap<(u8, u8), i64>,
    transactions: i64,
}

/// The longest a data frame follows its scout's acknowledgement by:
/// 2 ms (it's well under 1 ms; a retry is centiseconds later).
const TURNAROUND: u64 = 48_000;

impl EconetTrace {
    pub fn new(capacity: usize) -> Self {
        EconetTrace {
            capacity,
            frames: VecDeque::new(),
            count: 0,
            recording: true,
            building: HashMap::new(),
            awaiting_data: HashMap::new(),
            latest: HashMap::new(),
            transactions: 0,
        }
    }

    pub fn clear(&mut self) {
        self.frames.clear();
        self.building.clear();
        self.awaiting_data.clear();
        self.latest.clear();
    }

    pub fn observe(&mut self, event: &LineEvent) {
        let station = event.station;
        if let Some(b) = self.building.get_mut(&station) {
            b.collided |= event.collided;
        }
        match event.symbol {
            Symbol::Flag => self.finish(station, event.time, |b| {
                if b.collided {
                    Status::Collided
                } else if b.checks >= 2 {
                    Status::Valid
                } else {
                    Status::Aborted
                }
            }),
            Symbol::Byte(byte) => {
                let start = event.time;
                let new = || Building { start, bytes: Vec::new(), checks: 0, collided: false };
                self.building.entry(station).or_insert_with(new).bytes.push(byte);
            }
            Symbol::Check => {
                if let Some(b) = self.building.get_mut(&station) {
                    b.checks += 1;
                }
            }
            Symbol::Abort => self.finish(station, event.time, |_| Status::Aborted),
            Symbol::Garbage => self.finish(station, event.time, |_| Status::Collided),
        }
    }

    fn finish(&mut self, station: u8, end: u64, status: impl Fn(&Building) -> Status) {
        let Some(built) = self.building.remove(&station).filter(|b| !b.bytes.is_empty() && self.recording) else {
            return;
        };
        let mut frame = EconetFrame {
            id: self.count,
            start: built.start,
            end,
            transmitter: station,
            status: status(&built),
            bytes: built.bytes,
            kind: Kind::Unknown,
            transaction: None,
        };
        self.count += 1;
        self.classify(&mut frame);
        self.frames.push_back(frame);
        while self.frames.len() > self.capacity {
            self.frames.pop_front();
        }
    }

    fn new_transaction(&mut self) -> i64 {
        self.transactions += 1;
        self.transactions
    }

    /// Reads it as the four-way handshake: an acknowledgement is four
    /// bytes; a frame from a station whose scout to the same place was
    /// acknowledged is its data; otherwise it's a scout.
    fn classify(&mut self, frame: &mut EconetFrame) {
        if frame.status != Status::Valid || frame.bytes.len() < 4 {
            return;
        }
        let (to, from) = (frame.bytes[0], frame.bytes[2]);
        let pair = (from, to);
        let either = (from.min(to), from.max(to));
        // (The data comes straight after its scout's acknowledgement:
        // a frame later than that is the sender trying again, with a
        // new scout, because its data was lost.)
        let acknowledged = self.awaiting_data.get(&pair).copied().filter(|&transaction| {
            self.frames.back().is_some_and(|last| {
                last.transaction == Some(transaction)
                    && last.kind == Kind::Acknowledgement
                    && frame.start < last.end + TURNAROUND
            })
        });
        if to == 0xFF {
            frame.kind = Kind::Broadcast;
            frame.transaction = Some(self.new_transaction());
        } else if frame.bytes.len() == 4 {
            frame.kind = Kind::Acknowledgement;
            frame.transaction = self.latest.get(&either).copied();
        } else if acknowledged.is_some() {
            frame.kind = Kind::Data;
            frame.transaction = acknowledged;
            self.awaiting_data.remove(&pair);
        } else {
            let transaction = self.new_transaction();
            frame.kind = Kind::Scout;
            frame.transaction = Some(transaction);
            self.latest.insert(either, transaction);
            // Immediate operations' scouts carry their data.
            if frame.bytes.get(5) == Some(&0) {
                self.awaiting_data.remove(&pair);
            } else {
                self.awaiting_data.insert(pair, transaction);
            }
        }
    }

    /// Frames after `id` (all, if `None`), newest last, at most `limit`.
    pub fn frames_after(&self, id: Option<i64>, limit: usize) -> impl Iterator<Item = &EconetFrame> {
        let first = id.map_or(0, |last| self.frames.partition_point(|f| f.id <= last));
        self.frames.iter().skip(first.max(self.frames.len().saturating_sub(limit)))
    }
}
