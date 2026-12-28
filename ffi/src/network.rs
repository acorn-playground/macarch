//! Econet: the line, its trace, the Internet gateway and the Mandelbrot
//! demo's reader and observer. A station on the line is its machine's
//! pointer, which the host keeps alive while it's attached.

use crate::discs::share;
use crate::wire::{Blob, Fault, Maybe, WireFrame};
use crate::{Answer, ArcReply, Args, answer, done, maybe, slice, string, unknown};
use arc_core::econet::mandelbrot::{Accepted, Assignment, MandelbrotObserver, TileEpoch, Worker, WorkerState};
use arc_core::econet::traffic::{self, DecodeError};
use arc_core::econet::{
    EconetLine, EconetTrace, Gateway, GatewayMessage, LineDevice, LineEvent, LineStation, Stations, Symbol,
};
use arc_core::machine::Machine;
use arc_media::mandelbrot::{Reading, Traffic};
use serde::{Deserialize, Serialize};
use std::ffi::c_char;
use std::sync::Arc;

// MARK: The line

/// A byte-time on the line. The symbol: 0 a flag, 1 `byte`, 2 a check byte,
/// 3 an abort, 4 garbage.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ArcLineEvent {
    time: u64,
    station: u8,
    symbol: u8,
    byte: u8,
    collided: bool,
}

impl From<&LineEvent> for ArcLineEvent {
    fn from(e: &LineEvent) -> Self {
        let (symbol, byte) = match e.symbol {
            Symbol::Flag => (0, 0),
            Symbol::Byte(b) => (1, b),
            Symbol::Check => (2, 0),
            Symbol::Abort => (3, 0),
            Symbol::Garbage => (4, 0),
        };
        ArcLineEvent { time: e.time, station: e.station, symbol, byte, collided: e.collided }
    }
}

impl From<ArcLineEvent> for LineEvent {
    fn from(e: ArcLineEvent) -> Self {
        let symbol = match e.symbol {
            0 => Symbol::Flag,
            1 => Symbol::Byte(e.byte),
            2 => Symbol::Check,
            3 => Symbol::Abort,
            _ => Symbol::Garbage,
        };
        LineEvent { time: e.time, station: e.station, symbol, collided: e.collided }
    }
}

/// The line, and its events on their way to Swift.
pub struct ArcLine {
    line: EconetLine,
    events: Vec<ArcLineEvent>,
}

/// Machines by their addresses.
struct ByAddress;

impl Stations for ByAddress {
    fn get(&mut self, id: usize) -> Option<&mut dyn LineStation> {
        // Safety: the line's stations are machines the host keeps alive, and
        // none's running while the line is asked to do something.
        Some(unsafe { &mut *(id as *mut Machine) })
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_line_new(delay: u64) -> *mut ArcLine {
    let mut line = EconetLine::new(None);
    line.delay = delay;
    Box::into_raw(Box::new(ArcLine { line, events: Vec::new() }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_line_free(l: *mut ArcLine) {
    drop(unsafe { Box::from_raw(l) });
}

/// The clock's rate in bits a second (0: no clock).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_line_set_clock_rate(l: *mut ArcLine, rate: u64) {
    unsafe { &mut *l }.line.clock_rate = (rate > 0).then_some(rate);
}

/// Whether to keep events for `arc_line_events`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_line_observe(l: *mut ArcLine, on: bool) {
    unsafe { &mut *l }.line.observed = on;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_line_time(l: *const ArcLine) -> u64 {
    unsafe { &*l }.line.time
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_line_attach(l: *mut ArcLine, m: *mut Machine) {
    unsafe { (*l).line.attach(m as usize, &mut *m) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_line_detach(l: *mut ArcLine, m: *mut Machine) {
    unsafe { (*l).line.detach(m as usize, &mut *m) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_line_attach_gateway(l: *mut ArcLine, g: *const Gateway) {
    let device: Arc<Gateway> = unsafe { share(g) };
    unsafe { &mut *l }.line.attach_device(device);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_line_detach_gateway(l: *mut ArcLine, g: *const Gateway) {
    let device: Arc<Gateway> = unsafe { share(g) };
    unsafe { &mut *l }.line.detach_device(&(device as Arc<dyn LineDevice>));
}

/// The machines that will run (the others aren't listening), until it's
/// said again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_line_set_running(l: *mut ArcLine, machines: *const *const Machine, count: usize) {
    let running = unsafe { slice(machines, count) };
    unsafe { &mut *l }.line.set_running(|id| running.iter().any(|m| *m as usize == id));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_line_begin_quantum(l: *mut ArcLine) {
    unsafe { &mut *l }.line.begin_quantum(&mut ByAddress);
}

/// Answers how many events there are to read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_line_end_quantum(l: *mut ArcLine, ticks: u64) -> usize {
    let l = unsafe { &mut *l };
    l.line.end_quantum(ticks, &mut ByAddress);
    l.events.clear();
    l.events.extend(l.line.events.drain(..).map(|e| ArcLineEvent::from(&e)));
    l.events.len()
}

/// The last quantum's events, the line's until its next.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_line_events(l: *const ArcLine) -> *const ArcLineEvent {
    unsafe { &*l }.events.as_ptr()
}

// MARK: The trace

#[unsafe(no_mangle)]
pub extern "C" fn arc_trace_new(capacity: usize) -> *mut EconetTrace {
    Box::into_raw(Box::new(EconetTrace::new(capacity)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_trace_free(t: *mut EconetTrace) {
    drop(unsafe { Box::from_raw(t) });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_trace_observe(t: *mut EconetTrace, event: ArcLineEvent) {
    unsafe { &mut *t }.observe(&event.into());
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_trace_clear(t: *mut EconetTrace) {
    unsafe { &mut *t }.clear();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_trace_set_recording(t: *mut EconetTrace, on: bool) {
    unsafe { &mut *t }.recording = on;
}

/// Every frame ever assembled.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_trace_count(t: *const EconetTrace) -> i64 {
    unsafe { &*t }.count
}

/// Frames after `id` (negative: all), newest last, at most `limit`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_trace_frames(t: *const EconetTrace, id: i64, limit: usize) -> ArcReply {
    let frames = unsafe { &*t }.frames_after((id >= 0).then_some(id), limit);
    answer(frames.map(WireFrame::from).collect::<Vec<_>>()).into()
}

// MARK: The gateway

/// Kind (as the room protocol numbers them), transaction, stage, last,
/// from, to and the frame.
#[derive(Serialize, Deserialize)]
struct WireMessage(u8, u32, i64, bool, u8, u8, Blob);

impl From<GatewayMessage> for WireMessage {
    fn from(m: GatewayMessage) -> Self {
        let (from, to) = m.route();
        match m {
            GatewayMessage::Frame { transaction, stage, last, bytes } => {
                WireMessage(1, transaction, stage, last, from, to, Blob(bytes))
            }
            GatewayMessage::NoReply { transaction, .. } => {
                WireMessage(2, transaction, 0, false, from, to, Blob::default())
            }
            GatewayMessage::Broadcast { bytes } => WireMessage(3, 0, 0, false, from, to, Blob(bytes)),
        }
    }
}

impl From<WireMessage> for GatewayMessage {
    fn from(WireMessage(kind, transaction, stage, last, from, to, Blob(bytes)): WireMessage) -> Self {
        match kind {
            1 => GatewayMessage::Frame { transaction, stage, last, bytes },
            2 => GatewayMessage::NoReply { transaction, from, to },
            _ => GatewayMessage::Broadcast { bytes },
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_gateway_new() -> *const Gateway {
    Arc::into_raw(Arc::default())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_gateway_free(g: *const Gateway) {
    drop(unsafe { Arc::from_raw(g) });
}

fn gateway_call(g: &Gateway, name: &str, args: Args) -> Answer {
    match name {
        "remoteStations" => answer(g.remote_stations()),
        "setRemoteStations" => {
            let (stations,): (Vec<u8>,) = args.get()?;
            g.set_remote_stations(stations);
            done()
        }
        "sharedStations" => maybe(g.shared_stations()),
        "setSharedStations" => {
            let (stations,): (Maybe<Vec<u8>>,) = args.get()?;
            g.set_shared_stations(stations.0.map(|s| s.into_iter().collect()));
            done()
        }
        "limits" => answer(g.limits()),
        "setLimits" => {
            let (hold, line_wait): (u64, u64) = args.get()?;
            g.set_limits(hold, line_wait);
            done()
        }
        "activity" => answer(g.activity()),
        "counters" => answer(g.counters()),
        "receive" => {
            let (message,): (WireMessage,) = args.get()?;
            g.receive(message.into());
            done()
        }
        _ => unknown(name),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_gateway_call(
    g: *const Gateway,
    name: *const c_char,
    args: *const u8,
    count: usize,
) -> ArcReply {
    unsafe { gateway_call(&*g, &string(name), Args(slice(args, count))) }.into()
}

/// What it has for the room since last asked (an empty reply: nothing).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_gateway_take_outbox(g: *const Gateway) -> ArcReply {
    let messages = unsafe { &*g }.take_outbox();
    if messages.is_empty() {
        return done().into();
    }
    answer(messages.into_iter().map(WireMessage::from).collect::<Vec<_>>()).into()
}

/// The "traffic.…" functions: gateways' messages as the room carries them.
pub fn traffic_call(name: &str, args: Args) -> Answer {
    match name {
        "encode" => {
            let (message,): (WireMessage,) = args.get()?;
            answer(Blob(traffic::encode(&message.into())))
        }
        "decode" => {
            let (bytes,): (Blob,) = args.get()?;
            match traffic::decode(&bytes.0) {
                Ok(message) => answer(WireMessage::from(message)),
                Err(e) => {
                    let name = match e {
                        DecodeError::Malformed => "malformed",
                        DecodeError::UnsupportedVersion => "unsupportedVersion",
                        DecodeError::TooLarge => "tooLarge",
                        DecodeError::BadAddress => "badAddress",
                    };
                    Err(Fault::new("traffic", name, name))
                }
            }
        }
        _ => unknown(name),
    }
}

// MARK: The Mandelbrot demo

/// A reading: its message, or why it isn't one.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WireReading {
    frame: i64,
    port: u8,
    from: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<arc_media::mandelbrot::Message>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<Fault>,
    summary: String,
}

impl From<Reading> for WireReading {
    fn from(r: Reading) -> Self {
        let summary = r.summary();
        let (message, error) = match r.message {
            Ok(message) => (Some(message), None),
            Err(e) => (None, Some(Fault::from_serde("mandelbrot", &e))),
        };
        WireReading { frame: r.frame, port: r.port, from: r.from, to: r.to, message, error, summary }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_reader_new() -> *mut Traffic {
    Box::into_raw(Box::new(Traffic::new()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_reader_copy(r: *const Traffic) -> *mut Traffic {
    Box::into_raw(Box::new(unsafe { &*r }.clone()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_reader_free(r: *mut Traffic) {
    drop(unsafe { Box::from_raw(r) });
}

/// The message a frame carries, if it's one of the demo's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_reader_read(r: *mut Traffic, args: *const u8, count: usize) -> ArcReply {
    let read = || {
        let (frame,): (WireFrame,) = Args(unsafe { slice(args, count) }).get()?;
        maybe(unsafe { &mut *r }.read(&frame.into()).map(WireReading::from))
    };
    read().into()
}

#[derive(Serialize)]
struct WireReceived {
    station: u8,
    tile: i64,
    epoch: i64,
    x: i64,
    y: i64,
    width: i64,
    height: i64,
    counts: Blob,
    ticks: u64,
}

/// (Its fields are written out, not flattened: property lists mark an optional
/// one that isn't directly in a struct.)
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WireWorker {
    station: u8,
    registered: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    current: Option<TileEpoch>,
    sent: bool,
    assigned_at: u64,
    last_heard: u64,
    stalled: bool,
    tiles: i64,
    pixels: i64,
    iterations: i64,
    bytes: i64,
    results_sent: i64,
    duplicates: i64,
    stale: i64,
    state: WorkerState,
}

impl From<&Worker> for WireWorker {
    fn from(w: &Worker) -> Self {
        WireWorker {
            station: w.station,
            registered: w.registered,
            current: w.current,
            sent: w.sent,
            assigned_at: w.assigned_at,
            last_heard: w.last_heard,
            stalled: w.stalled,
            tiles: w.tiles,
            pixels: w.pixels,
            iterations: w.iterations,
            bytes: w.bytes,
            results_sent: w.results_sent,
            duplicates: w.duplicates,
            stale: w.stale,
            state: w.state(),
        }
    }
}

/// All it knows but the picture.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ObserverState<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    coordinator: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    run_id: Option<u32>,
    max_iterations: i64,
    workers: Vec<WireWorker>,
    assignments: Vec<&'a Assignment>,
    received: Vec<(TileEpoch, WireReceived)>,
    accepted: Vec<(i64, Accepted)>,
    complete_seen: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    run_start: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    completed_at: Option<u64>,
    now: u64,
    malformed: i64,
    missed_frames: i64,
    messages: i64,
    in_flight: Vec<&'a Assignment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    elapsed_ticks: Option<u64>,
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_observer_new() -> *mut MandelbrotObserver {
    Box::into_raw(Box::new(MandelbrotObserver::new()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_observer_copy(o: *const MandelbrotObserver) -> *mut MandelbrotObserver {
    Box::into_raw(Box::new(unsafe { &*o }.clone()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_observer_free(o: *mut MandelbrotObserver) {
    drop(unsafe { Box::from_raw(o) });
}

/// `args`: a list of frames.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_observer_observe(o: *mut MandelbrotObserver, args: *const u8, count: usize) -> ArcReply {
    let observe = || {
        let (frames,): (Vec<WireFrame>,) = Args(unsafe { slice(args, count) }).get()?;
        for frame in frames {
            unsafe { &mut *o }.observe(&frame.into());
        }
        done()
    };
    observe().into()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_observer_advance(o: *mut MandelbrotObserver, ticks: u64) {
    unsafe { &mut *o }.advance(ticks);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_observer_state(o: *const MandelbrotObserver) -> ArcReply {
    let o = unsafe { &*o };
    let received = o.received.iter().map(|(key, r)| {
        let counts = Blob(r.counts.clone());
        let (station, tile, epoch, ticks) = (r.station, r.tile, r.epoch, r.ticks);
        (*key, WireReceived { station, tile, epoch, x: r.x, y: r.y, width: r.width, height: r.height, counts, ticks })
    });
    answer(ObserverState {
        coordinator: o.coordinator,
        run_id: o.run_id,
        max_iterations: o.max_iterations,
        workers: o.workers.values().map(WireWorker::from).collect(),
        assignments: o.assignments.values().collect(),
        received: received.collect(),
        accepted: o.accepted.iter().map(|(tile, a)| (*tile, *a)).collect(),
        complete_seen: o.complete_seen,
        run_start: o.run_start,
        completed_at: o.completed_at,
        now: o.now,
        malformed: o.malformed,
        missed_frames: o.missed_frames,
        messages: o.messages,
        in_flight: o.in_flight(),
        elapsed_ticks: o.elapsed_ticks(),
    })
    .into()
}

/// The picture: escape counts, row by row, and which pixels are in it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_observer_picture(o: *const MandelbrotObserver) -> ArcReply {
    let o = unsafe { &*o };
    answer((Blob(o.image.clone()), Blob(o.covered.iter().map(|c| *c as u8).collect()))).into()
}
