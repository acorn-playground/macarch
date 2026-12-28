//! The Distributed Mandelbrot demo's own protocol (version 1, frozen in
//! Examples/distributed-mandelbrot/protocol.md): what its guest programs
//! put in their Econet frames on ports &C0 and &C1. Read here only to show
//! the traffic and follow a render; nothing here takes part in one. (After
//! MacBeeb's, whose demo this is.) And the guest programs themselves.

mod message;
mod traffic;

pub use message::{Ack, Assign, Body, Header, Hello, Message, TileResult, Welcome, body_name};
pub use traffic::{Reading, Traffic};

use serde::{Deserialize, Serialize};
use std::fmt;

pub const MAGIC: [u8; 2] = *b"MA";
pub const VERSION: u8 = 1;
pub const HEADER_LENGTH: usize = 14;

/// The ports, by who listens on them.
/// Mandel: HELLO, READY, RESULT, STATUS.
pub const COORDINATOR_PORT: u8 = 0xC0;
/// Worker: WELCOME, ASSIGN, ACK, COMPLETE, DISCOVER, START, STOP.
pub const WORKER_PORT: u8 = 0xC1;

/// What a port's for, if it's one of the demo's.
pub fn port_name(port: u8) -> Option<&'static str> {
    match port {
        COORDINATOR_PORT => Some("Mandelbrot coordinator"),
        WORKER_PORT => Some("Mandelbrot worker"),
        _ => None,
    }
}

// The picture and its tiles: MODE 12's 640 × 256, less the two status
// lines at the top.
pub const IMAGE_WIDTH: usize = 640;
pub const IMAGE_HEIGHT: usize = 240;
/// Screen rows above the picture.
pub const IMAGE_TOP: usize = 16;
pub const TILE_WIDTH: usize = 32;
pub const TILE_HEIGHT: usize = 16;
pub const TILE_COLUMNS: usize = IMAGE_WIDTH / TILE_WIDTH; // 20
pub const TILE_ROWS: usize = IMAGE_HEIGHT / TILE_HEIGHT; // 15
pub const TILE_COUNT: usize = TILE_COLUMNS * TILE_ROWS; // 300
pub const DEFAULT_MAX_ITERATIONS: i64 = 64;
/// Colours 1-14 band the counts outside the set; 0 is inside.
pub const BANDS: i64 = 14;

// The default view, in 4.28 fixed point: pixel (x, y) is at
// (VIEW_LEFT + x × STEP_REAL, VIEW_TOP + y × STEP_IMAG).
pub const FRACTION_BITS: u32 = 28;
pub const VIEW_LEFT: i32 = -671_088_640; // -2.5
pub const VIEW_TOP: i32 = 322_122_547; // 1.2
pub const STEP_REAL: i32 = 1_342_177; // 3.2 / 640
pub const STEP_IMAG: i32 = -2_684_354; // -2.4 / 240

/// A tile's origin: tiles go along each row, top row first.
pub fn origin(tile: usize) -> (usize, usize) {
    (tile % TILE_COLUMNS * TILE_WIDTH, tile / TILE_COLUMNS * TILE_HEIGHT)
}

/// The colour a count is drawn in: 0 inside the set, else a band.
pub fn colour(count: i64, max: i64) -> i64 {
    if count == max { 0 } else { 1 + (count - 1) % BANDS }
}

/// 4.28 as a number.
pub fn real(value: i32) -> f64 {
    value as f64 / (1 << FRACTION_BITS) as f64
}

/// Why a frame isn't a message (a receiver would ignore it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DecodeError {
    TooShort(usize),
    BadMagic,
    BadVersion(u8),
    /// 14 + the header's payload length isn't the frame's length.
    LengthMismatch {
        declared: usize,
        received: usize,
    },
    UnknownType(u8),
    /// The payload isn't the length its type needs.
    WrongPayloadLength {
        name: String,
        expected: String,
        received: usize,
    },
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            DecodeError::TooShort(n) => {
                write!(f, "Too short: {n} byte{}, not the header's 14", if *n == 1 { "" } else { "s" })
            }
            DecodeError::BadMagic => f.write_str("Not \"MA\""),
            DecodeError::BadVersion(v) => write!(f, "Version {v}, not 1"),
            DecodeError::LengthMismatch { declared, received } => {
                write!(f, "The header says {declared} payload bytes, but {received} came")
            }
            DecodeError::UnknownType(t) => write!(f, "Type {t} isn't one of the protocol's"),
            DecodeError::WrongPayloadLength { name, expected, received } => {
                write!(f, "{name} needs {expected} payload bytes, not {received}")
            }
        }
    }
}

impl std::error::Error for DecodeError {}

/// A program that runs on the network's machines, in a file server's library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestFile {
    pub name: String,
    /// The RISC OS filetype: Utility (&FFC) for Worker, which runs in
    /// the RMA; Absolute (&FF8) for Mandel, at &8000.
    pub file_type: u16,
    pub contents: Vec<u8>,
}

/// The Distributed Mandelbrot's guest programs, as the assembler assembled
/// them from Examples/distributed-mandelbrot. The files are made by the
/// tests: MACARCH_WRITE_MANDELBROT=1 cargo test --test mandelbrot.
pub fn guest_files() -> [GuestFile; 2] {
    let file = |name: &str, file_type, contents: &[u8]| GuestFile {
        name: name.to_string(),
        file_type,
        contents: contents.to_vec(),
    };
    [
        file("Worker", 0xFFC, include_bytes!("mandelbrot/Worker")),
        file("Mandel", 0xFF8, include_bytes!("mandelbrot/Mandel")),
    ]
}
