//! The protocol's messages, read and written.

use super::*;

/// One of the protocol's messages: its header and what it says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub header: Header,
    pub body: Body,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Header {
    /// The render it's part of: the coordinator's start time (0 before
    /// a worker's first WELCOME).
    pub run_id: u32,
    /// The sender's own counter.
    pub message_id: u16,
    /// The sender's station, as it says (diagnostic only).
    pub sender: u8,
    pub flags: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    /// 1 = worker.
    pub role: u8,
    pub reserved: u8,
    /// Bit 0: 4.28.
    pub numeric_formats: u8,
    pub worker_version: u8,
}

impl Default for Hello {
    fn default() -> Self {
        Hello { role: 1, reserved: 0, numeric_formats: 1, worker_version: 1 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Welcome {
    pub width: u16,
    pub height: u16,
    pub max_iterations: u16,
    pub tile_width: u8,
    pub tile_height: u8,
}

impl Welcome {
    pub fn standard(max_iterations: u16) -> Self {
        Welcome { width: 640, height: 240, max_iterations, tile_width: 32, tile_height: 16 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Assign {
    pub tile_id: u16,
    pub epoch: u16,
    pub x: u16,
    pub y: u16,
    pub width: u8,
    pub height: u8,
    /// 4.28: the tile's top left, and the step from one pixel to the next.
    pub start_real: i32,
    pub start_imag: i32,
    pub step_real: i32,
    pub step_imag: i32,
    pub max_iterations: u8,
    /// The 28th byte, after max_iterations: 0.
    pub reserved: u8,
}

impl Assign {
    /// The tile as the coordinator assigns it, in the default view.
    pub fn standard(tile: usize, epoch: u16, max_iterations: u8) -> Self {
        let (x, y) = origin(tile);
        Assign {
            tile_id: tile as u16,
            epoch,
            x: x as u16,
            y: y as u16,
            width: TILE_WIDTH as u8,
            height: TILE_HEIGHT as u8,
            start_real: VIEW_LEFT.wrapping_add((x as i32).wrapping_mul(STEP_REAL)),
            start_imag: VIEW_TOP.wrapping_add((y as i32).wrapping_mul(STEP_IMAG)),
            step_real: STEP_REAL,
            step_imag: STEP_IMAG,
            max_iterations,
            reserved: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TileResult {
    pub tile_id: u16,
    pub epoch: u16,
    pub x: u16,
    pub y: u16,
    pub width: u8,
    pub height: u8,
    /// 1 = raw counts.
    pub format: u8,
    /// Escape counts, row by row from the top.
    pub counts: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ack {
    pub tile_id: u16,
    pub epoch: u16,
    /// 0 = accepted (also for a resend of the accepted epoch), 1 =
    /// duplicate (done by another assignment), 2 = stale epoch or not
    /// assigned to the worker.
    pub status: u8,
}

impl Ack {
    pub fn status_text(&self) -> String {
        match self.status {
            0 => "accepted".to_string(),
            1 => "duplicate".to_string(),
            2 => "stale".to_string(),
            n => format!("status {n}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Body {
    Hello(Hello),
    Welcome(Welcome),
    /// The worker's station.
    Ready {
        station: u8,
    },
    Assign(Assign),
    Result(TileResult),
    Ack(Ack),
    Complete {
        tiles: u16,
    },
    Discover {
        nonce: u32,
    },
    Start {
        nonce: u32,
        coordinator: u8,
    },
    Stop {
        nonce: u32,
    },
    /// state 2 = running, 3 = stopping; coordinator 0 = none yet.
    Status {
        nonce: u32,
        state: u8,
        worker_version: u8,
        coordinator: u8,
    },
}

/// A message type's name.
pub fn body_name(kind: u8) -> Option<&'static str> {
    Some(match kind {
        1 => "HELLO",
        2 => "WELCOME",
        3 => "READY",
        4 => "ASSIGN",
        5 => "RESULT",
        6 => "ACK",
        8 => "COMPLETE",
        11 => "DISCOVER",
        13 => "START",
        16 => "STOP",
        17 => "STATUS",
        _ => return None,
    })
}

/// The payload's length for each type (RESULT's depends on its tile).
fn fixed_length(kind: u8) -> Option<usize> {
    Some(match kind {
        1 => 4,
        2 => 8,
        3 => 1,
        4 => 28,
        6 => 5,
        8 => 2,
        11 => 4,
        13 => 5,
        16 => 4,
        17 => 7,
        _ => return None,
    })
}

const RESULT_HEAD: usize = 11;

impl Body {
    pub fn kind(&self) -> u8 {
        match self {
            Body::Hello(_) => 1,
            Body::Welcome(_) => 2,
            Body::Ready { .. } => 3,
            Body::Assign(_) => 4,
            Body::Result(_) => 5,
            Body::Ack(_) => 6,
            Body::Complete { .. } => 8,
            Body::Discover { .. } => 11,
            Body::Start { .. } => 13,
            Body::Stop { .. } => 16,
            Body::Status { .. } => 17,
        }
    }

    pub fn name(&self) -> &'static str {
        body_name(self.kind()).unwrap_or("")
    }

    fn decode(kind: u8, p: &[u8]) -> Result<Body, DecodeError> {
        let name = body_name(kind).ok_or(DecodeError::UnknownType(kind))?;
        let wrong =
            |expected: String| DecodeError::WrongPayloadLength { name: name.to_string(), expected, received: p.len() };
        if let Some(length) = fixed_length(kind).filter(|&l| l != p.len()) {
            return Err(wrong(length.to_string()));
        }
        let mut r = Reader(p);
        Ok(match kind {
            1 => Body::Hello(Hello { role: r.u8(), reserved: r.u8(), numeric_formats: r.u8(), worker_version: r.u8() }),
            2 => Body::Welcome(Welcome {
                width: r.u16(),
                height: r.u16(),
                max_iterations: r.u16(),
                tile_width: r.u8(),
                tile_height: r.u8(),
            }),
            3 => Body::Ready { station: r.u8() },
            4 => Body::Assign(Assign {
                tile_id: r.u16(),
                epoch: r.u16(),
                x: r.u16(),
                y: r.u16(),
                width: r.u8(),
                height: r.u8(),
                start_real: r.i32(),
                start_imag: r.i32(),
                step_real: r.i32(),
                step_imag: r.i32(),
                max_iterations: r.u8(),
                reserved: r.u8(),
            }),
            5 => {
                // 11 bytes, then width × height counts.
                if p.len() < RESULT_HEAD {
                    return Err(wrong("11 + width × height".to_string()));
                }
                let result = TileResult {
                    tile_id: r.u16(),
                    epoch: r.u16(),
                    x: r.u16(),
                    y: r.u16(),
                    width: r.u8(),
                    height: r.u8(),
                    format: r.u8(),
                    counts: p[RESULT_HEAD..].to_vec(),
                };
                let (width, height) = (result.width, result.height);
                let length = RESULT_HEAD + width as usize * height as usize;
                if p.len() != length {
                    return Err(wrong(format!("11 + {width} × {height} = {length}")));
                }
                Body::Result(result)
            }
            6 => Body::Ack(Ack { tile_id: r.u16(), epoch: r.u16(), status: r.u8() }),
            8 => Body::Complete { tiles: r.u16() },
            11 => Body::Discover { nonce: r.u32() },
            13 => Body::Start { nonce: r.u32(), coordinator: r.u8() },
            16 => Body::Stop { nonce: r.u32() },
            _ => Body::Status { nonce: r.u32(), state: r.u8(), worker_version: r.u8(), coordinator: r.u8() },
        })
    }

    fn payload(&self) -> Vec<u8> {
        let mut w = Writer(vec![]);
        match self {
            Body::Hello(m) => w.0.extend([m.role, m.reserved, m.numeric_formats, m.worker_version]),
            Body::Welcome(m) => {
                for v in [m.width, m.height, m.max_iterations] {
                    w.u16(v);
                }
                w.0.extend([m.tile_width, m.tile_height]);
            }
            Body::Ready { station } => w.0.push(*station),
            Body::Assign(m) => {
                for v in [m.tile_id, m.epoch, m.x, m.y] {
                    w.u16(v);
                }
                w.0.extend([m.width, m.height]);
                for v in [m.start_real, m.start_imag, m.step_real, m.step_imag] {
                    w.u32(v as u32);
                }
                w.0.extend([m.max_iterations, m.reserved]);
            }
            Body::Result(m) => {
                for v in [m.tile_id, m.epoch, m.x, m.y] {
                    w.u16(v);
                }
                w.0.extend([m.width, m.height, m.format]);
                w.0.extend(&m.counts);
            }
            Body::Ack(m) => {
                for v in [m.tile_id, m.epoch] {
                    w.u16(v);
                }
                w.0.push(m.status);
            }
            Body::Complete { tiles } => w.u16(*tiles),
            Body::Discover { nonce } | Body::Stop { nonce } => w.u32(*nonce),
            Body::Start { nonce, coordinator } => {
                w.u32(*nonce);
                w.0.push(*coordinator);
            }
            Body::Status { nonce, state, worker_version, coordinator } => {
                w.u32(*nonce);
                w.0.extend([*state, *worker_version, *coordinator]);
            }
        }
        w.0
    }
}

impl Message {
    /// Reads a frame's data (after Econet's four address bytes) as a message,
    /// checking it as a receiver does.
    pub fn decode(bytes: &[u8]) -> Result<Message, DecodeError> {
        let Some((head, payload)) = bytes.split_at_checked(HEADER_LENGTH) else {
            return Err(DecodeError::TooShort(bytes.len()));
        };
        if head[..2] != MAGIC {
            return Err(DecodeError::BadMagic);
        }
        if head[2] != VERSION {
            return Err(DecodeError::BadVersion(head[2]));
        }
        let mut r = Reader(&head[4..]);
        let header = Header { run_id: r.u32(), message_id: r.u16(), sender: r.u8(), flags: r.u8() };
        let (declared, received) = (r.u16() as usize, payload.len());
        if declared != received {
            return Err(DecodeError::LengthMismatch { declared, received });
        }
        Ok(Message { header, body: Body::decode(head[3], payload)? })
    }

    /// The message as a frame's data: the header, then the payload. (For
    /// tests: the guests write their own.)
    pub fn encoded(&self) -> Vec<u8> {
        let payload = self.body.payload();
        let mut w = Writer(MAGIC.to_vec());
        w.0.extend([VERSION, self.body.kind()]);
        w.u32(self.header.run_id);
        w.u16(self.header.message_id);
        w.0.extend([self.header.sender, self.header.flags]);
        w.u16(payload.len().min(0xFFFF) as u16);
        [w.0, payload].concat()
    }

    /// One line, as the traffic lists it: "ASSIGN tile 17 (x 32, y 16)
    /// epoch 1 → station 2". `to` is the frame's destination.
    pub fn summary(&self, to: Option<u8>) -> String {
        let to = to.map(|s| format!(" → station {s}")).unwrap_or_default();
        match &self.body {
            Body::Hello(Hello { role, worker_version, .. }) => {
                let role = if *role == 1 { "worker".to_string() } else { format!("role {role}") };
                format!("HELLO from a {role}, version {worker_version}{to}")
            }
            Body::Welcome(m) => {
                format!("WELCOME run {}, max {} iterations{to}", hex(self.header.run_id), m.max_iterations)
            }
            Body::Ready { station } => format!("READY station {station}{to}"),
            Body::Assign(m) => format!("ASSIGN tile {} (x {}, y {}) epoch {}{to}", m.tile_id, m.x, m.y, m.epoch),
            Body::Result(m) => {
                let n = m.counts.len();
                format!("RESULT tile {} (x {}, y {}) epoch {}, {n} counts{to}", m.tile_id, m.x, m.y, m.epoch)
            }
            Body::Ack(m) => format!("ACK tile {} epoch {}: {}{to}", m.tile_id, m.epoch, m.status_text()),
            Body::Complete { tiles } => format!("COMPLETE {tiles} tiles{to}"),
            Body::Discover { .. } => format!("DISCOVER{to}"),
            Body::Start { coordinator, .. } => format!("START for coordinator {coordinator}{to}"),
            Body::Stop { .. } => format!("STOP{to}"),
            Body::Status { state, coordinator, .. } => {
                let coordinator =
                    if *coordinator == 0 { "no coordinator".to_string() } else { format!("coordinator {coordinator}") };
                format!("STATUS {}, {coordinator}{to}", state_text(*state))
            }
        }
    }

    /// Every field, labelled, as the traffic's detail shows them.
    pub fn fields(&self) -> Vec<(&'static str, String)> {
        let h = &self.header;
        let mut list = vec![
            ("Type", format!("{} ({})", self.body.name(), self.body.kind())),
            ("Run", hex(h.run_id)),
            ("Message", h.message_id.to_string()),
            ("Sender", format!("station {}", h.sender)),
        ];
        if h.flags != 0 {
            list.push(("Flags", format!("&{:02X}", h.flags)));
        }
        match &self.body {
            Body::Hello(m) => list.extend([
                ("Role", if m.role == 1 { "worker".to_string() } else { m.role.to_string() }),
                (
                    "Formats",
                    if m.numeric_formats & 1 != 0 { "4.28".to_string() } else { format!("&{:02X}", m.numeric_formats) },
                ),
                ("Worker version", m.worker_version.to_string()),
            ]),
            Body::Welcome(m) => list.extend([
                ("Picture", format!("{} × {}", m.width, m.height)),
                ("Max iterations", m.max_iterations.to_string()),
                ("Tiles", format!("{} × {}", m.tile_width, m.tile_height)),
            ]),
            Body::Ready { station } => list.push(("Station", station.to_string())),
            Body::Assign(m) => {
                let sign = if m.start_imag < 0 { "−" } else { "+" };
                let start = format!("{:.6} {sign} {:.6}i", real(m.start_real), real(m.start_imag).abs());
                list.extend([
                    ("Tile", m.tile_id.to_string()),
                    ("Epoch", m.epoch.to_string()),
                    ("Origin", format!("x {}, y {}", m.x, m.y)),
                    ("Size", format!("{} × {}", m.width, m.height)),
                    ("Start", start),
                    ("Step", format!("{:.6}, {:.6}", real(m.step_real), real(m.step_imag))),
                    ("Max iterations", m.max_iterations.to_string()),
                ]);
            }
            Body::Result(m) => {
                let total: u64 = m.counts.iter().map(|&c| c as u64).sum();
                let least = m.counts.iter().min().unwrap_or(&0);
                let most = m.counts.iter().max().unwrap_or(&0);
                list.extend([
                    ("Tile", m.tile_id.to_string()),
                    ("Epoch", m.epoch.to_string()),
                    ("Origin", format!("x {}, y {}", m.x, m.y)),
                    ("Size", format!("{} × {}", m.width, m.height)),
                    ("Format", if m.format == 1 { "raw counts".to_string() } else { m.format.to_string() }),
                    ("Iterations", format!("{total} in all, {least} to {most}")),
                ]);
            }
            Body::Ack(m) => list.extend([
                ("Tile", m.tile_id.to_string()),
                ("Epoch", m.epoch.to_string()),
                ("Status", format!("{}: {}", m.status, m.status_text())),
            ]),
            Body::Complete { tiles } => list.push(("Tiles", tiles.to_string())),
            Body::Discover { nonce } | Body::Stop { nonce } => list.push(("Nonce", hex(*nonce))),
            Body::Start { nonce, coordinator } => {
                list.extend([("Nonce", hex(*nonce)), ("Coordinator", format!("station {coordinator}"))]);
            }
            Body::Status { nonce, state, worker_version, coordinator } => list.extend([
                ("Nonce", hex(*nonce)),
                ("State", state_text(*state)),
                ("Worker version", worker_version.to_string()),
                (
                    "Coordinator",
                    if *coordinator == 0 { "none yet".to_string() } else { format!("station {coordinator}") },
                ),
            ]),
        }
        list
    }
}

fn state_text(state: u8) -> String {
    match state {
        2 => "running".to_string(),
        3 => "stopping".to_string(),
        n => format!("state {n}"),
    }
}

fn hex(v: u32) -> String {
    format!("&{v:08X}")
}

/// Little-endian fields, read in order. The callers check the length first.
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn u8(&mut self) -> u8 {
        let v = self.0[0];
        self.0 = &self.0[1..];
        v
    }
    fn u16(&mut self) -> u16 {
        u16::from_le_bytes([self.u8(), self.u8()])
    }
    fn u32(&mut self) -> u32 {
        self.u16() as u32 | (self.u16() as u32) << 16
    }
    fn i32(&mut self) -> i32 {
        self.u32() as i32
    }
}

struct Writer(Vec<u8>);

impl Writer {
    fn u16(&mut self, v: u16) {
        self.0.extend(v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend(v.to_le_bytes());
    }
}
