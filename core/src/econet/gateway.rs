//! An Internet gateway: a device on the local line that stands in for the
//! stations on other Macs, so the machines here can talk to them with their
//! own network software, unchanged. (MacBeeb's, in the network's 24 MHz
//! ticks; the two apps' gateways speak the same protocol, so Archimedes and
//! BBC Micros share rooms.)
//!
//! Econet's four-way handshake (scout, acknowledgement, data,
//! acknowledgement) wants each frame answered within about 15 bit-times,
//! far less than a trip across the Internet. So no frame is answered for
//! the far station from here. Instead, when a local BBC sends a frame to a
//! remote station, the gateway holds the line with flags (as a bridge does:
//! a busy line isn't an idle one, so the sender keeps waiting) and sends
//! the frame to the far gateway. That one puts it on its own line, as if
//! from the sender, and sends back whatever the real station answers: its
//! next frame, or nothing (it went quiet: it isn't listening, or the
//! transaction's over). Only then does this gateway stop the flags and put
//! the answer on the line here. Every frame crosses once, each line is held
//! while it's in flight, and a sender only ever sees an acknowledgement its
//! real destination sent.
//!
//! The frames alternate between the two stations, as Acorn's NFS sends them:
//! scout, acknowledgement, data, acknowledgement; or for the immediate
//! operations PEEK and machine type, scout and the answer carrying the data,
//! and for HALT and CONTINUE, scout and acknowledgement. The scout says
//! which, so the last frame isn't held for an answer that won't come.
//!
//! Broadcasts go to every other gateway and onto their lines; nobody
//! answers them.
//!
//! One transaction at a time per gateway: a line held for one can't carry
//! another. A frame that starts a transaction while the gateway's busy is
//! refused (its sender sees "not listening", and NFS tries again), which
//! also keeps two gateways each holding their line for the other from
//! waiting on each other.

use super::{LineDevice, Symbol, TICKS_PER_SECOND};
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// What gateways send each other, through the room.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum GatewayMessage {
    /// A frame of a transaction, as it was on the line (addresses first;
    /// no flags or check bytes). `stage` counts the transaction's frames
    /// from the scout (0); the last (the data's acknowledgement) expects no
    /// answer.
    Frame { transaction: u32, stage: i64, last: bool, bytes: Vec<u8> },
    /// The station the last frame went to didn't answer it (from: that
    /// station, to: the one whose frame it was).
    NoReply { transaction: u32, from: u8, to: u8 },
    /// A frame to station 255.
    Broadcast { bytes: Vec<u8> },
}

impl GatewayMessage {
    /// The stations it's from and for, as the room routes it (255:
    /// everyone).
    pub fn route(&self) -> (u8, u8) {
        match self {
            GatewayMessage::Frame { bytes, .. } | GatewayMessage::Broadcast { bytes } => {
                (bytes.get(2).copied().unwrap_or(0), bytes.first().copied().unwrap_or(0))
            }
            GatewayMessage::NoReply { from, to, .. } => (*from, *to),
        }
    }
}

/// What it's doing, for the inspector and tests.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum Activity {
    Idle,
    /// Holding the line for a remote station's answer.
    Holding {
        station: u8,
    },
    /// Waiting for a local station to answer a frame from the room.
    AwaitingLocal {
        station: u8,
    },
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Counters {
    pub frames_out: i64,
    pub frames_in: i64,
    pub broadcasts_out: i64,
    pub broadcasts_in: i64,
    pub no_replies: i64,
    pub refused_busy: i64,
    pub timeouts: i64,
}

/// Shared between the network's thread, which runs it, and whoever carries
/// its messages to and from the room.
#[derive(Default)]
pub struct Gateway {
    inner: Mutex<Inner>,
}

#[derive(Clone, Copy)]
struct Transaction {
    /// The local station and the remote one.
    local: u8,
    remote: u8,
    id: u32,
    /// The stage of the last frame either way.
    stage: i64,
    /// The stage of its last frame (from its scout).
    final_stage: i64,
}

/// Two frames for PEEK, HALT, CONTINUE and machine type (immediate
/// operations on port 0); four for everything else.
fn final_stage(scout: &[u8]) -> i64 {
    let immediate = scout.len() >= 6 && scout[5] == 0 && matches!(scout[4] | 0x80, 0x81 | 0x86 | 0x87 | 0x88);
    if immediate { 1 } else { 3 }
}

#[derive(Clone, Copy)]
enum State {
    Idle,
    /// Flags on the line until the room answers (or `deadline`).
    Holding {
        transaction: Transaction,
        deadline: u64,
    },
    /// Sent a frame here for `transaction.remote`; waiting for the local
    /// station's answer, or the line to go quiet after `since` (once the
    /// frame's gone).
    AwaitingLocal {
        transaction: Transaction,
        since: Option<u64>,
    },
}

struct Inner {
    remote_stations: HashSet<u8>,
    shared_stations: Option<HashSet<u8>>,
    hold_limit: u64,
    line_wait_limit: u64,
    /// Messages from the room, for the next quantum.
    inbox: Vec<GatewayMessage>,
    /// Messages for the room.
    outbox: Vec<GatewayMessage>,
    counters: Counters,

    state: State,
    next_transaction: u32,
    /// Heard symbols still to come, in time order.
    heard: VecDeque<(u64, Symbol)>,
    /// The frame being received, and whether it's spoiled.
    receiving: Vec<u8>,
    receiving_checks: u32,
    receiving_spoiled: bool,
    /// When the line was last busy: the end of the last symbol heard, or of
    /// the gateway's own.
    line_quiet_since: u64,
    /// What to transmit next (as which station), one symbol a byte-time.
    outgoing: VecDeque<(u8, Symbol)>,
    /// When the gateway's next symbol may start.
    transmit_at: u64,
    /// Frames from the room waiting for the line (and since when).
    waiting: VecDeque<(GatewayMessage, u64)>,
}

impl Default for Inner {
    fn default() -> Self {
        Inner {
            remote_stations: HashSet::new(),
            shared_stations: None,
            hold_limit: 2 * TICKS_PER_SECOND,
            line_wait_limit: TICKS_PER_SECOND / 10,
            inbox: Vec::new(),
            outbox: Vec::new(),
            counters: Counters::default(),
            state: State::Idle,
            next_transaction: 1,
            heard: VecDeque::new(),
            receiving: Vec::new(),
            receiving_checks: 0,
            receiving_spoiled: false,
            line_quiet_since: 0,
            outgoing: VecDeque::new(),
            transmit_at: 0,
            waiting: VecDeque::new(),
        }
    }
}

impl Gateway {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stations on other Macs, which this gateway answers for.
    pub fn set_remote_stations(&self, stations: impl IntoIterator<Item = u8>) {
        self.lock().remote_stations = stations.into_iter().collect();
    }

    pub fn remote_stations(&self) -> HashSet<u8> {
        self.lock().remote_stations.clone()
    }

    /// The local stations shared into the room, or `None` for all. Frames from
    /// the room for others are refused, and theirs aren't sent.
    pub fn set_shared_stations(&self, stations: Option<HashSet<u8>>) {
        self.lock().shared_stations = stations;
    }

    pub fn shared_stations(&self) -> Option<HashSet<u8>> {
        self.lock().shared_stations.clone()
    }

    /// How long the line's held for an answer before giving up, in ticks
    /// (2 seconds), and how long a frame from the room waits for the line to
    /// be free (0.1 s).
    pub fn set_limits(&self, hold: u64, line_wait: u64) {
        let mut inner = self.lock();
        inner.hold_limit = hold;
        inner.line_wait_limit = line_wait;
    }

    pub fn limits(&self) -> (u64, u64) {
        let inner = self.lock();
        (inner.hold_limit, inner.line_wait_limit)
    }

    pub fn activity(&self) -> Activity {
        match self.lock().state {
            State::Idle => Activity::Idle,
            State::Holding { transaction, .. } => Activity::Holding { station: transaction.remote },
            State::AwaitingLocal { transaction, .. } => Activity::AwaitingLocal { station: transaction.local },
        }
    }

    pub fn counters(&self) -> Counters {
        self.lock().counters
    }

    /// A message from the room, for the network's thread to act on.
    pub fn receive(&self, message: GatewayMessage) {
        self.lock().inbox.push(message);
    }

    /// What the gateway has for the room since last asked.
    pub fn take_outbox(&self) -> Vec<GatewayMessage> {
        std::mem::take(&mut self.lock().outbox)
    }
}

impl LineDevice for Gateway {
    fn run(&self, start: u64, end: u64, clock: bool, bit_time: u64, delay: u64) -> Vec<(u64, u8, Symbol)> {
        self.lock().run(start, end, clock, bit_time, delay)
    }

    fn hear(&self, symbols: &[(u64, Symbol)]) {
        let heard = &mut self.lock().heard;
        heard.extend(symbols);
        heard.make_contiguous().sort_by_key(|s| s.0);
    }
}

impl Inner {
    fn run(&mut self, start: u64, end: u64, clock: bool, bit_time: u64, delay: u64) -> Vec<(u64, u8, Symbol)> {
        let byte_time = bit_time * 8;
        let quiet = bit_time * 15;

        // What's been heard up to the end of this quantum, in order.
        while let Some((time, symbol)) = self.heard.pop_front_if(|s| s.0 <= end) {
            self.line_quiet_since = self.line_quiet_since.max(time);
            self.hear_symbol(symbol, time);
        }
        for message in std::mem::take(&mut self.inbox) {
            self.from_room(message, start);
        }
        // Frames from the room waiting for the line: go if it's quiet.
        if matches!(self.state, State::Idle)
            && self.outgoing.is_empty()
            && let Some(since) = self.waiting.front().map(|w| w.1)
        {
            let go = clock && start >= self.line_quiet_since + quiet;
            if (go || start > since + self.line_wait_limit)
                && let Some((message, _)) = self.waiting.pop_front()
            {
                if go { self.transmit_from_room(message, start) } else { self.refuse(&message) }
            }
        }

        match self.state {
            State::Holding { deadline, .. } if start >= deadline => {
                // No answer: let the line go, so the sender sees it quiet.
                self.counters.timeouts += 1;
                self.state = State::Idle;
                self.outgoing.clear();
            }
            // The local station had its chance: quiet for 15 bits after the
            // gateway's frame, allowing the line's delay both ways and a
            // byte-time more (a symbol's only heard when its last bit's in,
            // but the line was busy from its first: a slow station, like a
            // Level 2 server, holds it with flags before it answers).
            State::AwaitingLocal { transaction: t, since: Some(since) }
                if self.outgoing.is_empty()
                    && self.receiving.is_empty()
                    && start >= since.max(self.line_quiet_since) + quiet + 2 * delay + byte_time =>
            {
                self.counters.no_replies += 1;
                self.outbox.push(GatewayMessage::NoReply { transaction: t.id, from: t.local, to: t.remote });
                self.state = State::Idle;
            }
            _ => {}
        }

        // Transmit: the queued frame, else flags while holding.
        let mut out = Vec::new();
        let mut time = self.transmit_at.max(start);
        while time < end && clock {
            if let Some((station, symbol)) = self.outgoing.pop_front() {
                out.push((time, station, symbol));
            } else if let State::Holding { transaction, .. } = self.state {
                out.push((time, transaction.remote, Symbol::Flag));
            } else {
                break;
            }
            let gone = time + byte_time;
            self.line_quiet_since = self.line_quiet_since.max(gone);
            if let State::AwaitingLocal { since, .. } = &mut self.state
                && self.outgoing.is_empty()
            {
                // The frame's gone: the answer's due from now.
                *since = Some(gone);
            }
            time = gone;
        }
        self.transmit_at = time;
        out
    }

    // MARK: The line

    fn hear_symbol(&mut self, symbol: Symbol, time: u64) {
        match symbol {
            Symbol::Flag => {
                let frame = std::mem::take(&mut self.receiving);
                if !self.receiving_spoiled && self.receiving_checks >= 2 && frame.len() >= 4 {
                    self.heard_frame(frame, time);
                }
                self.receiving_checks = 0;
                self.receiving_spoiled = false;
            }
            Symbol::Byte(byte) => self.receiving.push(byte),
            Symbol::Check => self.receiving_checks += 1,
            Symbol::Abort | Symbol::Garbage => {
                self.receiving.clear();
                self.receiving_checks = 0;
                self.receiving_spoiled = true;
            }
        }
    }

    fn is_shared(&self, station: u8) -> bool {
        self.shared_stations.as_ref().is_none_or(|s| s.contains(&station))
    }

    /// A whole frame from a local station.
    fn heard_frame(&mut self, bytes: Vec<u8>, time: u64) {
        let (to, from) = (bytes[0], bytes[2]);
        if self.remote_stations.contains(&from) || !self.is_shared(from) {
            return;
        }
        if to == 0xFF {
            self.counters.broadcasts_out += 1;
            self.outbox.push(GatewayMessage::Broadcast { bytes });
            return;
        }
        let (transaction, last) = match self.state {
            State::AwaitingLocal { transaction: mut t, .. } if to == t.remote && from == t.local => {
                // The local station's answer.
                t.stage += 1;
                (t, t.stage >= t.final_stage)
            }
            State::Idle if self.remote_stations.contains(&to) && bytes.len() >= 6 => {
                // A scout for a remote station: a new transaction.
                let id = self.next_transaction;
                self.next_transaction = id.wrapping_add(1);
                (Transaction { local: from, remote: to, id, stage: 0, final_stage: final_stage(&bytes) }, false)
            }
            _ => return,
        };
        self.counters.frames_out += 1;
        self.outbox.push(GatewayMessage::Frame { transaction: transaction.id, stage: transaction.stage, last, bytes });
        if last {
            self.state = State::Idle;
        } else {
            self.state = State::Holding { transaction, deadline: time + self.hold_limit };
            self.transmit_at = self.transmit_at.max(time);
        }
    }

    // MARK: The room

    fn from_room(&mut self, message: GatewayMessage, time: u64) {
        match &message {
            GatewayMessage::Broadcast { bytes } => {
                self.counters.broadcasts_in += 1;
                if bytes.len() >= 4 {
                    self.waiting.push_back((message, time));
                }
            }
            GatewayMessage::NoReply { transaction: id, to, .. } => {
                if let State::Holding { transaction: t, .. } = self.state
                    && t.id == *id
                    && t.local == *to
                {
                    // Its station didn't answer: let the line go.
                    self.counters.no_replies += 1;
                    self.state = State::Idle;
                }
            }
            GatewayMessage::Frame { transaction: id, stage, last, bytes } => {
                self.counters.frames_in += 1;
                if bytes.len() < 4 {
                    return;
                }
                let (to, from) = (bytes[0], bytes[2]);
                if let State::Holding { transaction: t, .. } = self.state
                    && t.remote == from
                    && t.local == to
                    && *stage == t.stage + 1
                {
                    // The answer: stop the flags and put it on the line.
                    self.queue_frame(bytes, from);
                    let transaction = Transaction { stage: *stage, id: *id, ..t };
                    self.state = if *last { State::Idle } else { State::AwaitingLocal { transaction, since: None } };
                } else if *stage == 0 {
                    // A scout from a remote station. (One for a station that
                    // isn't shared is refused, as if it weren't there.)
                    let free = matches!(self.state, State::Idle)
                        && !self.waiting.iter().any(|w| matches!(w.0, GatewayMessage::Frame { .. }));
                    if self.is_shared(to) && free {
                        self.waiting.push_back((message, time));
                    } else {
                        self.refuse(&message);
                    }
                }
                // Anything else is stale (a transaction given up on).
            }
        }
    }

    /// Puts a frame from the room on the line (it's quiet).
    fn transmit_from_room(&mut self, message: GatewayMessage, time: u64) {
        match message {
            GatewayMessage::Broadcast { bytes } => self.queue_frame(&bytes, bytes[2]),
            GatewayMessage::Frame { transaction: id, stage, bytes, .. } => {
                let (local, remote) = (bytes[0], bytes[2]);
                self.queue_frame(&bytes, remote);
                let transaction = Transaction { local, remote, id, stage, final_stage: final_stage(&bytes) };
                self.state = State::AwaitingLocal { transaction, since: None };
            }
            GatewayMessage::NoReply { .. } => {}
        }
        self.transmit_at = self.transmit_at.max(time);
    }

    fn refuse(&mut self, message: &GatewayMessage) {
        if let GatewayMessage::Frame { transaction, bytes, .. } = message {
            self.counters.refused_busy += 1;
            self.outbox.push(GatewayMessage::NoReply { transaction: *transaction, from: bytes[0], to: bytes[2] });
        }
    }

    fn queue_frame(&mut self, bytes: &[u8], station: u8) {
        let frame = bytes.iter().map(|b| Symbol::Byte(*b));
        let symbols = [Symbol::Flag].into_iter().chain(frame).chain([Symbol::Check, Symbol::Check, Symbol::Flag]);
        self.outgoing.extend(symbols.map(|s| (station, s)));
    }
}
