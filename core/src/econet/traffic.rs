//! Econet traffic as the room protocol carries it (binary WebSocket
//! messages, version 1): see cloudflare-econet's econet/docs/protocol.md. The
//! test vectors there (protocol/fixtures/traffic.json) are checked against
//! this in the tests.

use super::GatewayMessage;

pub const VERSION: u8 = 1;
pub const HEADER_BYTES: usize = 12;
pub const MAX_FRAME_BYTES: usize = 2048;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DecodeError {
    Malformed,
    UnsupportedVersion,
    TooLarge,
    BadAddress,
}

pub fn encode(message: &GatewayMessage) -> Vec<u8> {
    let (from, to) = message.route();
    let (kind, last, stage, transaction, frame): (u8, bool, i64, u32, &[u8]) = match message {
        GatewayMessage::Frame { transaction, stage, last, bytes } => (1, *last, *stage, *transaction, bytes),
        GatewayMessage::NoReply { transaction, .. } => (2, false, 0, *transaction, &[]),
        GatewayMessage::Broadcast { bytes } => (3, false, 0, 0, bytes),
    };
    let to = if kind == 3 { 255 } else { to };
    let mut out = Vec::with_capacity(HEADER_BYTES + frame.len());
    out.extend([VERSION, kind, last as u8, stage.clamp(0, 255) as u8]);
    out.extend(transaction.to_be_bytes());
    out.extend([from, to]);
    out.extend((frame.len() as u16).to_be_bytes());
    out.extend(frame);
    out
}

pub fn decode(bytes: &[u8]) -> Result<GatewayMessage, DecodeError> {
    use DecodeError::*;
    let Some((header, frame)) = bytes.split_first_chunk::<HEADER_BYTES>() else { return Err(Malformed) };
    let &[version, kind, flags, stage, t0, t1, t2, t3, from, to, l0, l1] = header;
    if version != VERSION {
        return Err(UnsupportedVersion);
    }
    if u16::from_be_bytes([l0, l1]) as usize != frame.len() {
        return Err(Malformed);
    }
    if frame.len() > MAX_FRAME_BYTES {
        return Err(TooLarge);
    }
    let transaction = u32::from_be_bytes([t0, t1, t2, t3]);
    let is_station = |n: u8| (1..=254).contains(&n);
    if !is_station(from) || frame.len() >= 4 && (frame[0] != to || frame[2] != from) {
        return Err(BadAddress);
    }
    let whole = if kind == 2 { frame.is_empty() } else { frame.len() >= 4 };
    if !(1..=3).contains(&kind) || !whole {
        return Err(Malformed);
    }
    let addressed = if kind == 3 { to == 255 } else { is_station(to) };
    if !addressed {
        return Err(BadAddress);
    }
    let bytes = frame.to_vec();
    Ok(match kind {
        1 => GatewayMessage::Frame { transaction, stage: stage as i64, last: flags & 1 != 0, bytes },
        2 => GatewayMessage::NoReply { transaction, from, to },
        _ => GatewayMessage::Broadcast { bytes },
    })
}
