//! Econet: the module in the machine, the line between machines, and what
//! goes over it.

pub mod gateway;
pub mod line;
pub mod mandelbrot;
pub mod mandelbrot_network;
pub mod mc6854;
pub mod module;
pub mod network;
pub mod trace;
pub mod traffic;

pub use gateway::{Gateway, GatewayMessage};
pub use line::{EconetLine, LineDevice, LineEvent, LineStation, Stations};
pub use module::EconetModule;
pub use network::EconetNetwork;
pub use trace::EconetTrace;

/// What's on the line, a byte-time at a time.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Symbol {
    /// 01111110: between frames, or filling the line while a station holds
    /// it.
    Flag,
    /// A byte of a frame.
    Byte(u8),
    /// One of a frame's two check bytes.
    Check,
    /// Seven or more ones in a frame: the transmitter gave up on it.
    Abort,
    /// Two stations transmitting at once: nothing intelligible.
    Garbage,
}

/// What a station's interface can tell of the line itself.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LineState {
    pub clock: bool,
    pub bit_time: u64,
    pub collision: bool,
}

pub const TICKS_PER_SECOND: u64 = crate::arm::clock::TICKS_PER_SECOND;
/// How long a symbol takes to cross the line, and the longest quantum:
/// 16 µs. After a scout the sender counts 15 idle bits (75 µs at
/// 200 kbit/s) as "not listening", so each hop must stay well inside
/// half of that.
pub const DELAY: u64 = 384;
/// A typical school network's clock: 200 kbit/s.
pub const DEFAULT_CLOCK_RATE: u64 = 200_000;

/// One bit at `rate` bits a second, in ticks.
pub fn bit_time(rate: u64) -> u64 {
    (TICKS_PER_SECOND / rate.max(1)).max(1)
}
