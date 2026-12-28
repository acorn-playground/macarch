//! A local Econet: one shared, half-duplex line, its clock, and the stations
//! plugged into it. Its stations run in lockstep: each runs a quantum of
//! emulated time in turn, then the line delivers what they sent. What a
//! station transmits reaches the others `delay` ticks after its last bit,
//! never less than a quantum, so it never arrives in a station's past and
//! the order the stations run in doesn't matter. (After MacBeeb's EconetBus.)
//!
//! Network time is counted in 24 MHz ticks. That's the Archimedes' own
//! clock, and a BBC Micro's 2 MHz cycle is exactly 12 of them, so MacBeeb's
//! stations can share the line's time without rounding when the two apps are
//! connected. The quantum and delay are MacBeeb's: 16 µs.

use super::{DEFAULT_CLOCK_RATE, DELAY, LineState, Symbol, bit_time};
use std::sync::Arc;

/// The line, as an observer sees it: every byte-time anyone transmitted.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LineEvent {
    /// When it started, in network ticks.
    pub time: u64,
    pub station: u8,
    pub symbol: Symbol,
    /// Someone else was transmitting at the same time.
    pub collided: bool,
}

/// Something plugged into the line: an emulated machine with an Econet
/// module. Its times are its own.
pub trait LineStation {
    fn station(&self) -> u8;
    /// Its clock now, in ticks.
    fn local_time(&self) -> u64;
    /// The line's delay, which its receiver allows for.
    fn plug_in(&mut self, delay: u64);
    /// Unplugged: no clock, and nothing more arrives.
    fn unplug(&mut self);
    /// The clock (and its bit-time), and whether its transmission collided.
    fn set_line(&mut self, line: LineState);
    /// What it has sent since last asked, at its own times.
    fn take_outbox(&mut self) -> Vec<(u64, Symbol)>;
    /// Symbols from the line, at its own times when their last bit is in.
    fn deliver(&mut self, symbols: &[(u64, Symbol)]);
}

/// Whoever runs the machines knows where they are: the line asks for them
/// by the number each was attached with.
pub trait Stations {
    fn get(&mut self, id: usize) -> Option<&mut dyn LineStation>;
}

/// Something on the line that isn't an emulated machine's Econet module
/// (an Internet gateway). It works in the network's time, and hears and
/// drives the line as a station does. (After MacBeeb's.)
pub trait LineDevice: Send + Sync {
    /// Runs to `end` (network ticks): takes in what it's heard up to then,
    /// and returns what it puts on the line in [`start`, `end`), each symbol
    /// at its start time and as the station it's transmitting for.
    fn run(&self, start: u64, end: u64, clock: bool, bit_time: u64, delay: u64) -> Vec<(u64, u8, Symbol)>;
    /// Symbols from the others, at the network time each is in (all still to
    /// come, in time order).
    fn hear(&self, symbols: &[(u64, Symbol)]);
}

/// Where a transmitter's last symbol ended, and until when it's in a
/// collision (network time).
#[derive(Clone, Copy, Default)]
struct Transmitter {
    last_end: u64,
    collided_until: u64,
}

struct Port {
    id: usize,
    station: u8,
    /// The network's time minus the station's, this quantum.
    offset: u64,
    running: bool,
    transmitter: Transmitter,
    /// What it was last told of the line.
    told: Option<LineState>,
}

struct Sent {
    /// The machines' ports, then the devices.
    port: usize,
    time: u64,
    station: u8,
    symbol: Symbol,
    collided: bool,
}

pub struct EconetLine {
    /// The clock's rate in bits a second, or `None` if there's no clock.
    pub clock_rate: Option<u64>,
    pub delay: u64,
    ports: Vec<Port>,
    /// Devices on the line that aren't machines.
    devices: Vec<(Arc<dyn LineDevice>, Transmitter)>,
    /// The network's time at the start of the quantum.
    pub time: u64,
    /// Whether to keep `events`.
    pub observed: bool,
    /// Every symbol put on the line since they were last taken.
    pub events: Vec<LineEvent>,
}

impl EconetLine {
    pub fn new(clock_rate: Option<u64>) -> Self {
        EconetLine {
            clock_rate,
            delay: DELAY,
            ports: Vec::new(),
            devices: Vec::new(),
            time: 0,
            observed: false,
            events: Vec::new(),
        }
    }

    fn bit_time(&self) -> u64 {
        bit_time(self.clock_rate.unwrap_or(DEFAULT_CLOCK_RATE))
    }

    /// Plugs in a device (an Internet gateway).
    pub fn attach_device(&mut self, device: Arc<dyn LineDevice>) {
        if !self.devices.iter().any(|d| Arc::ptr_eq(&d.0, &device)) {
            self.devices.push((device, Transmitter::default()));
        }
    }

    pub fn detach_device(&mut self, device: &Arc<dyn LineDevice>) {
        self.devices.retain(|d| !Arc::ptr_eq(&d.0, device));
    }

    /// Plugs a station in, to be asked for as `id`.
    pub fn attach(&mut self, id: usize, station: &mut dyn LineStation) {
        self.detach(id, station);
        station.plug_in(self.delay);
        self.ports.push(Port {
            id,
            station: station.station(),
            offset: 0,
            running: true,
            transmitter: Transmitter::default(),
            told: None,
        });
        self.ports.sort_by_key(|p| p.station);
    }

    pub fn detach(&mut self, id: usize, station: &mut dyn LineStation) {
        if let Some(i) = self.ports.iter().position(|p| p.id == id) {
            self.ports.remove(i);
            station.unplug();
        }
    }

    /// The station's gone (there's nobody to tell it's unplugged).
    pub fn forget(&mut self, id: usize) {
        self.ports.retain(|p| p.id != id);
    }

    pub fn stations(&self) -> Vec<u8> {
        self.ports.iter().map(|p| p.station).collect()
    }

    /// Which stations will run (the others aren't listening), until it's
    /// said again.
    pub fn set_running(&mut self, running: impl Fn(usize) -> bool) {
        for port in &mut self.ports {
            port.running = running(port.id);
        }
    }

    /// Before the stations run: the line's state for each that will.
    pub fn begin_quantum(&mut self, stations: &mut dyn Stations) {
        let (time, clock, bit_time) = (self.time, self.clock_rate.is_some(), self.bit_time());
        for port in self.ports.iter_mut().filter(|p| p.running) {
            let Some(station) = stations.get(port.id) else { continue };
            port.offset = time.wrapping_sub(station.local_time());
            let line = LineState { clock, bit_time, collision: time < port.transmitter.collided_until };
            if port.told != Some(line) {
                port.told = Some(line);
                station.set_line(line);
            }
        }
    }

    /// After the stations have each run `ticks`: what they sent goes onto
    /// the line, collisions spoil it, and it's delivered to the others.
    pub fn end_quantum(&mut self, ticks: u64, stations: &mut dyn Stations) {
        let (start, end) = (self.time, self.time + ticks);
        let bit_time = self.bit_time();
        let mut sent: Vec<Sent> = Vec::new();
        for (index, port) in self.ports.iter().enumerate().filter(|p| p.1.running) {
            let Some(station) = stations.get(port.id) else { continue };
            for (time, symbol) in station.take_outbox() {
                let time = time.wrapping_add(port.offset);
                sent.push(Sent { port: index, time, station: port.station, symbol, collided: false });
            }
        }
        // Devices are ports after the machines', transmitting as the
        // stations they speak for.
        for (index, (device, _)) in self.devices.iter().enumerate() {
            let port = self.ports.len() + index;
            for (time, station, symbol) in device.run(start, end, self.clock_rate.is_some(), bit_time, self.delay) {
                sent.push(Sent { port, time, station, symbol, collided: false });
            }
        }
        if !sent.is_empty() {
            self.transmit(sent, bit_time * 8, stations);
        }
        self.time = end;
    }

    fn transmitter(&mut self, port: usize) -> &mut Transmitter {
        let machines = self.ports.len();
        if port < machines { &mut self.ports[port].transmitter } else { &mut self.devices[port - machines].1 }
    }

    fn transmit(&mut self, mut sent: Vec<Sent>, byte_time: u64, stations: &mut dyn Stations) {
        // Two stations driving the line at once.
        let ports = self.ports.len() + self.devices.len();
        let silent: Vec<(usize, u64)> = (0..ports)
            .filter(|p| !sent.iter().any(|s| s.port == *p))
            .map(|p| (p, self.transmitter(p).last_end))
            .collect();
        for i in 0..sent.len() {
            let (from, port) = (sent[i].time, sent[i].port);
            let overlaps = |s: &Sent| s.port != port && s.time < from + byte_time && s.time + byte_time > from;
            sent[i].collided = sent.iter().any(overlaps) || silent.iter().any(|s| s.1 > from);
        }
        for s in sent.iter().filter(|s| s.collided) {
            self.transmitter(s.port).collided_until = s.time + byte_time * 2;
        }
        sent.sort_by_key(|s| (s.time, s.port));
        for s in &sent {
            let t = self.transmitter(s.port);
            t.last_end = t.last_end.max(s.time + byte_time);
        }
        if self.observed {
            let event =
                |s: &Sent| LineEvent { time: s.time, station: s.station, symbol: s.symbol, collided: s.collided };
            self.events.extend(sent.iter().map(event));
        }
        // A byte's received when its last bit is in.
        let delay = byte_time + self.delay;
        let arriving = |port: usize, offset: u64| -> Vec<(u64, Symbol)> {
            sent.iter()
                .filter(|s| s.port != port)
                .map(|s| ((s.time + delay).wrapping_sub(offset), if s.collided { Symbol::Garbage } else { s.symbol }))
                .collect()
        };
        for (index, port) in self.ports.iter().enumerate().filter(|p| p.1.running) {
            let symbols = arriving(index, port.offset);
            if !symbols.is_empty()
                && let Some(station) = stations.get(port.id)
            {
                station.deliver(&symbols);
            }
        }
        for (index, (device, _)) in self.devices.iter().enumerate() {
            let symbols = arriving(self.ports.len() + index, 0);
            if !symbols.is_empty() {
                device.hear(&symbols);
            }
        }
    }
}
