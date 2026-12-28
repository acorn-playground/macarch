//! The Distributed Mandelbrot's protocol as the app reads it
//! (Examples/distributed-mandelbrot/protocol.md), and its guest programs:
//! sources in Examples/distributed-mandelbrot, assembled into
//! src/mandelbrot (which the demo network puts on its file server). They're
//! assembled again here and must match; MACARCH_WRITE_MANDELBROT=1 writes
//! them afresh.

mod common;

use arc_media::asm::assemble_file;
use arc_media::econet_frame::{EconetFrame, Kind, Status};
use arc_media::mandelbrot::*;

/// The escape count of (cr, ci) with limit `max`: 1 … max. In 4.28,
/// the products of the magnitudes truncated and the sign put back,
/// wrapping as 32-bit registers do.
fn escape_count(cr: i32, ci: i32, max: u8) -> u8 {
    let product = |a: u32, b: u32| ((a as u64 * b as u64) >> 28) as u32;
    let (mut x, mut y) = (0i32, 0i32);
    for n in 0..max {
        let (ax, ay) = (x.unsigned_abs(), y.unsigned_abs());
        if ax >= 2 << 28 || ay >= 2 << 28 {
            return n;
        }
        let (x2, y2) = (product(ax, ax), product(ay, ay));
        if x2 + y2 > 4 << 28 {
            return n;
        }
        let xy = product(ax, ay) as i32;
        let xy = if (x < 0) != (y < 0) { -xy } else { xy };
        y = xy.wrapping_mul(2).wrapping_add(ci);
        x = (x2.wrapping_sub(y2) as i32).wrapping_add(cr);
    }
    max
}

/// A tile's counts, row by row from the top, as its RESULT has them.
fn reference_tile(id: usize) -> Vec<u8> {
    let (x0, y0) = origin(id);
    let pixel = |x: usize, y: usize| {
        escape_count(VIEW_LEFT + x as i32 * STEP_REAL, VIEW_TOP + y as i32 * STEP_IMAG, DEFAULT_MAX_ITERATIONS as u8)
    };
    (0..TILE_HEIGHT).flat_map(|dy| (0..TILE_WIDTH).map(move |dx| pixel(x0 + dx, y0 + dy))).collect()
}

fn result(tile_id: u16, epoch: u16, x: u16, y: u16, counts: Vec<u8>) -> Body {
    Body::Result(TileResult { tile_id, epoch, x, y, width: 32, height: 16, format: 1, counts })
}

fn bodies() -> Vec<Body> {
    vec![
        Body::Hello(Hello::default()),
        Body::Welcome(Welcome::standard(64)),
        Body::Ready { station: 2 },
        Body::Assign(Assign::standard(157, 3, 64)),
        result(157, 3, 544, 112, reference_tile(157)),
        Body::Ack(Ack { tile_id: 157, epoch: 3, status: 0 }),
        Body::Complete { tiles: 300 },
        Body::Discover { nonce: 0x1234_5678 },
        Body::Start { nonce: 0x1234_5678, coordinator: 1 },
        Body::Stop { nonce: 9 },
        Body::Status { nonce: 9, state: 2, worker_version: 1, coordinator: 0 },
    ]
}

fn encoded(body: Body) -> Vec<u8> {
    Message { header: Header::default(), body }.encoded()
}

#[test]
fn round_trips() {
    for body in bodies() {
        let header = Header { run_id: 0xCAFE_F00D, message_id: 7, sender: 2, flags: 0 };
        let message = Message { header, body };
        let bytes = message.encoded();
        assert_eq!(bytes[..4], [0x4D, 0x41, 1, message.body.kind()]);
        assert_eq!(Message::decode(&bytes).as_ref(), Ok(&message), "{}", message.body.name());
    }
}

/// The lengths protocol.md gives, which the guests check.
#[test]
fn payload_lengths() {
    let lengths = [4, 8, 1, 28, 11 + 512, 5, 2, 4, 5, 4, 7];
    for (body, length) in bodies().into_iter().zip(lengths) {
        let name = body.name();
        assert_eq!(encoded(body).len() - 14, length, "{name}");
    }
}

/// ASSIGN's 4.28 corners: the default view, -2.5 + 1.2i at the top left.
#[test]
fn assign() {
    let first = Assign::standard(0, 1, 64);
    assert_eq!(first.start_real, -671_088_640);
    assert_eq!(first.start_imag, 322_122_547);
    assert!((real(first.step_real) - 0.005).abs() < 1e-8);
    assert!((real(first.step_imag) + 0.01).abs() < 1e-8);
    let last = Assign::standard(299, 1, 64);
    assert_eq!((last.x, last.y), (608, 224));
    assert_eq!(last.start_real, -671_088_640 + 608 * 1_342_177);
    assert_eq!(origin(21), (32, 16));
}

#[test]
fn colours() {
    assert_eq!(colour(64, 64), 0);
    assert_eq!(colour(1, 64), 1);
    assert_eq!(colour(14, 64), 14);
    assert_eq!(colour(15, 64), 1);
}

/// What a receiver ignores.
#[test]
fn rejects() {
    let good = encoded(Body::Ready { station: 2 });
    assert_eq!(Message::decode(&good[..13]), Err(DecodeError::TooShort(13)));
    let with = |at: usize, b: u8| {
        let mut bad = good.clone();
        bad[at] = b;
        Message::decode(&bad)
    };
    assert_eq!(with(1, 0x42), Err(DecodeError::BadMagic));
    assert_eq!(with(2, 2), Err(DecodeError::BadVersion(2)));
    let long = [&good[..], &[0]].concat();
    assert_eq!(Message::decode(&long), Err(DecodeError::LengthMismatch { declared: 1, received: 2 }));
    assert_eq!(with(3, 7), Err(DecodeError::UnknownType(7)));
    assert!(matches!(with(3, 1), Err(DecodeError::WrongPayloadLength { .. })), "HELLO of 1 byte");
    // A RESULT whose counts aren't width × height.
    let mut short = encoded(result(0, 1, 0, 0, vec![1, 2, 3]));
    assert!(matches!(Message::decode(&short), Err(DecodeError::WrongPayloadLength { .. })), "short RESULT");
    short[12] = 14;
    assert!(matches!(Message::decode(&short), Err(DecodeError::WrongPayloadLength { .. })), "RESULT, length fixed");
}

/// A scout and its data, as the trace has them.
#[derive(Default)]
struct Frames {
    frames: Vec<EconetFrame>,
    transaction: i64,
    time: u64,
}

impl Frames {
    fn send(&mut self, body: Body, from: u8, to: u8, port: u8) {
        self.transaction += 1;
        self.time += 24_000;
        let header = Header { run_id: 0xAB, sender: from, ..Default::default() };
        let data = [vec![to, 0, from, 0], Message { header, body }.encoded()].concat();
        let time = self.time;
        for (kind, transmitter, bytes, start, end) in [
            (Kind::Scout, from, vec![to, 0, from, 0, 0x80, port], time, time + 100),
            (Kind::Acknowledgement, to, vec![from, 0, to, 0], time + 200, time + 300),
            (Kind::Data, from, data, time + 400, time + 900),
        ] {
            let id = self.frames.len() as i64;
            let transaction = Some(self.transaction);
            self.frames.push(EconetFrame {
                id,
                start,
                end,
                transmitter,
                bytes,
                status: Status::Valid,
                kind,
                transaction,
            });
        }
    }
}

#[test]
fn traffic_pairs_data_with_its_scout() {
    let mut f = Frames::default();
    f.send(Body::Discover { nonce: 5 }, 1, 2, 0xC1);
    f.send(Body::Ready { station: 2 }, 2, 1, 0x99); // not the demo's port
    let mut traffic = Traffic::new();
    let readings: Vec<_> = f.frames.iter().filter_map(|frame| traffic.read(frame)).collect();
    assert_eq!(readings.len(), 1);
    assert_eq!(readings[0].port, 0xC1);
    assert_eq!(readings[0].summary(), "DISCOVER → station 2");
}

fn assemble(source: &str) -> Vec<u8> {
    assemble_file(&common::in_repository(&format!("Examples/distributed-mandelbrot/{source}.s"))).unwrap().bytes
}

#[test]
fn built_from_the_sources() {
    for (source, embedded) in ["worker", "mandel"].into_iter().zip(guest_files()) {
        let built = assemble(source);
        if std::env::var("MACARCH_WRITE_MANDELBROT").is_ok() {
            std::fs::write(common::in_repository(&format!("media/src/mandelbrot/{}", embedded.name)), built).unwrap();
            continue;
        }
        assert!(
            built == embedded.contents,
            "{} differs from the sources: MACARCH_WRITE_MANDELBROT=1 cargo test -p arc-media --test mandelbrot",
            embedded.name
        );
    }
}

/// The worker fits the 4K the protocol gives it.
#[test]
fn worker_fits_in_4k() {
    assert!(assemble("worker").len() <= 4096);
}
