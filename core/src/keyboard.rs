//! The Archimedes keyboard (and attached mouse) as seen over the IOC KART
//! serial link. Implements the handshake protocol: HRST/RAK1/RAK2 reset,
//! two-byte key and mouse reports each acknowledged with BACK followed by a
//! scan-mode acknowledge (NACK/SACK/MACK/SMAK), and the request commands.

use crate::state::{Reader, StateResult, Writer, corrupt};
use std::collections::{BTreeSet, VecDeque};

// Host -> keyboard
const HRST: u8 = 0xFF;
const RAK1: u8 = 0xFE;
const RAK2: u8 = 0xFD;
const BACK: u8 = 0x3F;
const SMAK: u8 = 0x33;
const NACK: u8 = 0x30;
const RQMP: u8 = 0x22;
const PRST: u8 = 0x21;
const RQID: u8 = 0x20;
// Keyboard -> host
const KDDA: u8 = 0xC0;
const KUDA: u8 = 0xD0;
const PDAT: u8 = 0xE0;
/// UK keyboard
const KEYBOARD_ID: u8 = 0x81;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
enum State {
    AwaitingReset,
    AwaitingRak1,
    AwaitingRak2,
    AwaitingByteAck,
    AwaitingAck,
    Idle,
}

impl State {
    fn load(v: u8) -> StateResult<State> {
        use State::*;
        const ALL: [State; 6] = [AwaitingReset, AwaitingRak1, AwaitingRak2, AwaitingByteAck, AwaitingAck, Idle];
        ALL.get(v as usize).copied().map_or_else(|| corrupt(format!("keyboard state {v}")), Ok)
    }

    fn name(self) -> &'static str {
        match self {
            State::AwaitingReset => "awaitingReset",
            State::AwaitingRak1 => "awaitingRAK1",
            State::AwaitingRak2 => "awaitingRAK2",
            State::AwaitingByteAck => "awaitingByteAck",
            State::AwaitingAck => "awaitingAck",
            State::Idle => "idle",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Kind {
    Protocol,
    Key,
    Mouse,
}

struct Pending {
    byte: u8,
    next: State,
    kind: Kind,
}

pub struct Keyboard {
    state: State,
    key_scan: bool,
    mouse_scan: bool,
    queue: VecDeque<Pending>,
    /// Keys currently held (by code), including mouse buttons 0x70-0x72.
    pub held: BTreeSet<u8>,
    mouse_dx: i64,
    mouse_dy: i64,
    pub leds: u8,
}

impl Default for Keyboard {
    fn default() -> Self {
        Self::new()
    }
}

impl Keyboard {
    pub fn new() -> Self {
        Keyboard {
            state: State::AwaitingReset,
            key_scan: false,
            mouse_scan: false,
            queue: VecDeque::new(),
            held: BTreeSet::new(),
            mouse_dx: 0,
            mouse_dy: 0,
            leds: 0,
        }
    }

    /// Byte available for transmission to IOC, if the protocol allows one now.
    pub fn next_byte_to_send(&mut self) -> Option<u8> {
        if self.state != State::Idle {
            return None;
        }
        if self.queue.is_empty() && self.mouse_scan && (self.mouse_dx != 0 || self.mouse_dy != 0) {
            self.queue_mouse_report(false);
        }
        self.queue.front().map(|p| p.byte)
    }

    /// Commit the byte returned by `next_byte_to_send` as transmitted.
    pub fn byte_sent(&mut self) {
        if let Some(p) = self.queue.pop_front() {
            self.state = p.next;
        }
    }

    fn send(&mut self, byte: u8, next: State, kind: Kind) {
        self.queue.push_back(Pending { byte, next, kind });
    }

    /// Moves on from awaiting `state` with a reply; any other state is an
    /// error.
    fn handshake(&mut self, state: State, reply: u8, next: State) -> Option<String> {
        if self.state != state {
            return self.protocol_error();
        }
        self.state = State::Idle;
        self.send(reply, next, Kind::Protocol);
        None
    }

    fn acknowledged(&mut self) {
        if self.state == State::AwaitingAck {
            self.state = State::Idle;
        }
    }

    /// A byte from IOC. Returns a protocol error, for the device log.
    pub fn receive(&mut self, b: u8) -> Option<String> {
        match b {
            HRST => {
                // A hard reset request always restarts the protocol.
                self.restart(State::AwaitingRak1);
            }
            RAK1 => return self.handshake(State::AwaitingRak1, RAK1, State::AwaitingRak2),
            RAK2 => return self.handshake(State::AwaitingRak2, RAK2, State::AwaitingAck),
            BACK => {
                if self.state != State::AwaitingByteAck {
                    return self.protocol_error();
                }
                self.state = State::Idle;
            }
            NACK..=SMAK => {
                if self.state != State::AwaitingAck && self.state != State::Idle {
                    return self.protocol_error();
                }
                let was_key_scan = self.key_scan;
                self.key_scan = b & 1 != 0;
                self.mouse_scan = b & 2 != 0;
                self.state = State::Idle;
                if !self.key_scan {
                    self.queue.retain(|p| p.kind != Kind::Key);
                } else if !was_key_scan {
                    for k in self.held.clone() {
                        self.queue_key(k, true);
                    }
                }
                if !self.mouse_scan {
                    self.queue.retain(|p| p.kind != Kind::Mouse);
                }
            }
            RQMP => {
                self.acknowledged();
                self.queue_mouse_report(true);
            }
            PRST => {}
            RQID => {
                self.acknowledged();
                self.send(KEYBOARD_ID, State::AwaitingAck, Kind::Protocol);
            }
            0x40..=0x4F => {
                self.acknowledged();
                self.send(PDAT | (b & 0xF), State::AwaitingAck, Kind::Protocol);
            }
            0x00..=0x07 => self.leds = b,
            _ => return self.protocol_error(),
        }
        None
    }

    fn restart(&mut self, next: State) {
        self.queue.clear();
        self.key_scan = false;
        self.mouse_scan = false;
        self.state = State::Idle;
        self.send(HRST, next, Kind::Protocol);
    }

    fn protocol_error(&mut self) -> Option<String> {
        let message = format!("keyboard protocol error in state {}", self.state.name());
        self.restart(State::AwaitingReset);
        Some(message)
    }

    fn queue_key(&mut self, code: u8, down: bool) {
        let base = if down { KDDA } else { KUDA };
        self.send(base | (code >> 4), State::AwaitingByteAck, Kind::Key);
        self.send(base | (code & 0xF), State::AwaitingAck, Kind::Key);
    }

    fn queue_mouse_report(&mut self, force: bool) {
        let dx = self.mouse_dx.clamp(-64, 63);
        let dy = self.mouse_dy.clamp(-64, 63);
        if !force && dx == 0 && dy == 0 {
            return;
        }
        self.mouse_dx -= dx;
        self.mouse_dy -= dy;
        self.send(dx as u8 & 0x7F, State::AwaitingByteAck, Kind::Mouse);
        self.send(dy as u8 & 0x7F, State::AwaitingAck, Kind::Mouse);
    }

    // MARK: Host input

    pub fn key_down(&mut self, code: u8) {
        if self.held.insert(code) && self.key_scan {
            self.queue_key(code, true);
        }
    }

    pub fn key_up(&mut self, code: u8) {
        if self.held.remove(&code) && self.key_scan {
            self.queue_key(code, false);
        }
    }

    /// Relative mouse movement in guest units; +y is up.
    pub fn mouse_move(&mut self, dx: i64, dy: i64) {
        // Avoid unbounded accumulation if the guest is not scanning.
        self.mouse_dx = self.mouse_dx.saturating_add(dx).clamp(-4096, 4096);
        self.mouse_dy = self.mouse_dy.saturating_add(dy).clamp(-4096, 4096);
    }

    /// Whether there's movement the machine hasn't been told of yet.
    pub fn mouse_waiting(&self) -> bool {
        (self.mouse_dx, self.mouse_dy) != (0, 0)
    }

    pub fn release_all(&mut self) {
        for k in self.held.clone() {
            self.key_up(k);
        }
    }

    /// The protocol's state, for the diagnostics.
    pub fn describe(&self) -> String {
        let held: Vec<String> = self.held.iter().map(|k| format!("{k:02X}")).collect();
        format!(
            "state={} keyScan={} mouseScan={} queued={} held={held:?}",
            self.state.name(),
            self.key_scan,
            self.mouse_scan,
            self.queue.len(),
        )
    }

    // MARK: Snapshot state

    pub fn save(&self, w: &mut Writer) {
        w.u8(self.state as u8);
        w.bool(self.key_scan);
        w.bool(self.mouse_scan);
        w.u32(self.queue.len() as u32);
        for p in &self.queue {
            w.u8(p.byte);
            w.u8(p.next as u8);
            w.u8(p.kind as u8);
        }
        w.data(&self.held.iter().copied().collect::<Vec<_>>());
        w.i64(self.mouse_dx);
        w.i64(self.mouse_dy);
        w.u8(self.leds);
    }

    pub fn load(&mut self, r: &mut Reader) -> StateResult<()> {
        self.state = State::load(r.u8()?)?;
        self.key_scan = r.bool()?;
        self.mouse_scan = r.bool()?;
        let n = r.u32()?;
        if n >= 1 << 16 {
            return corrupt(format!("keyboard queue length {n}"));
        }
        self.queue.clear();
        for _ in 0..n {
            let (byte, next) = (r.u8()?, State::load(r.u8()?)?);
            let kind = match r.u8()? {
                0 => Kind::Protocol,
                1 => Kind::Key,
                2 => Kind::Mouse,
                _ => return corrupt("keyboard byte kind"),
            };
            self.queue.push_back(Pending { byte, next, kind });
        }
        self.held = r.data(256)?.into_iter().collect();
        self.mouse_dx = r.i64()?.clamp(-4096, 4096);
        self.mouse_dy = r.i64()?.clamp(-4096, 4096);
        self.leds = r.u8()?;
        Ok(())
    }
}

/// Archimedes key matrix codes.
pub static KEYS: [(&str, u8); 106] = [
    ("escape", 0x00),
    ("f1", 0x01),
    ("f2", 0x02),
    ("f3", 0x03),
    ("f4", 0x04),
    ("f5", 0x05),
    ("f6", 0x06),
    ("f7", 0x07),
    ("f8", 0x08),
    ("f9", 0x09),
    ("f10", 0x0A),
    ("f11", 0x0B),
    ("f12", 0x0C),
    ("print", 0x0D),
    ("scrolllock", 0x0E),
    ("break", 0x0F),
    ("`", 0x10),
    ("1", 0x11),
    ("2", 0x12),
    ("3", 0x13),
    ("4", 0x14),
    ("5", 0x15),
    ("6", 0x16),
    ("7", 0x17),
    ("8", 0x18),
    ("9", 0x19),
    ("0", 0x1A),
    ("-", 0x1B),
    ("=", 0x1C),
    ("pound", 0x1D),
    ("backspace", 0x1E),
    ("insert", 0x1F),
    ("home", 0x20),
    ("pageup", 0x21),
    ("numlock", 0x22),
    ("kp/", 0x23),
    ("kp*", 0x24),
    ("kp#", 0x25),
    ("tab", 0x26),
    ("q", 0x27),
    ("w", 0x28),
    ("e", 0x29),
    ("r", 0x2A),
    ("t", 0x2B),
    ("y", 0x2C),
    ("u", 0x2D),
    ("i", 0x2E),
    ("o", 0x2F),
    ("p", 0x30),
    ("[", 0x31),
    ("]", 0x32),
    ("\\", 0x33),
    ("delete", 0x34),
    ("copy", 0x35),
    ("pagedown", 0x36),
    ("kp7", 0x37),
    ("kp8", 0x38),
    ("kp9", 0x39),
    ("kp-", 0x3A),
    ("ctrl", 0x3B),
    ("a", 0x3C),
    ("s", 0x3D),
    ("d", 0x3E),
    ("f", 0x3F),
    ("g", 0x40),
    ("h", 0x41),
    ("j", 0x42),
    ("k", 0x43),
    ("l", 0x44),
    (";", 0x45),
    ("'", 0x46),
    ("return", 0x47),
    ("kp4", 0x48),
    ("kp5", 0x49),
    ("kp6", 0x4A),
    ("kp+", 0x4B),
    ("shift", 0x4C),
    ("z", 0x4E),
    ("x", 0x4F),
    ("c", 0x50),
    ("v", 0x51),
    ("b", 0x52),
    ("n", 0x53),
    ("m", 0x54),
    (",", 0x55),
    (".", 0x56),
    ("/", 0x57),
    ("rshift", 0x58),
    ("up", 0x59),
    ("kp1", 0x5A),
    ("kp2", 0x5B),
    ("kp3", 0x5C),
    ("capslock", 0x5D),
    ("alt", 0x5E),
    ("space", 0x5F),
    ("ralt", 0x60),
    ("rctrl", 0x61),
    ("left", 0x62),
    ("down", 0x63),
    ("right", 0x64),
    ("kp0", 0x65),
    ("kp.", 0x66),
    ("enter", 0x67),
    ("select", 0x70),
    ("menu", 0x71),
    ("adjust", 0x72),
];

/// The code of the key with this name.
pub fn key_named(name: &str) -> Option<u8> {
    KEYS.iter().find(|k| k.0 == name).map(|k| k.1)
}

/// Key and Shift state that type `c` under RISC OS 3.11's UK keyboard
/// handler (measured by typing every key with and without Shift at the
/// command line). Used for scripted typing and the app's Mac-layout mode.
pub fn key_for_character(c: char) -> Option<(u8, bool)> {
    const PLAIN: &str = "`1234567890-=[]\\;',./";
    const SHIFTED: &str = "~!@#$%^&*()_+{}|:\"<>?";
    let key = |c: char| key_named(c.encode_utf8(&mut [0; 4]));
    match c {
        ' ' => Some((0x5F, false)),
        '\n' | '\r' => Some((0x47, false)),
        '\t' => Some((0x26, false)),
        '£' => Some((0x1D, false)),
        c if c.is_ascii_alphabetic() => Some((key(c.to_ascii_lowercase())?, c.is_ascii_uppercase())),
        c if PLAIN.contains(c) => Some((key(c)?, false)),
        c => {
            let i = SHIFTED.find(c)?;
            Some((key(PLAIN.as_bytes()[i] as char)?, true))
        }
    }
}
