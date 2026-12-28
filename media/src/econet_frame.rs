//! One frame seen on an Econet, as the machine's trace keeps them. (From
//! MacBeeb.)

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Closed with its check bytes: as good as a receiver would take.
    Valid,
    /// Spoiled by another station transmitting at the same time.
    Collided,
    /// The transmitter gave up part way (an abort, or it ran dry).
    Aborted,
}

/// What a frame is in Econet's four-way handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// The first frame of a transaction: who it's for, the control byte
    /// and the port.
    Scout,
    /// Four bytes: received, carry on.
    Acknowledgement,
    /// The transaction's data, after the scout's acknowledgement.
    Data,
    /// To station 255: everyone.
    Broadcast,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EconetFrame {
    /// Counts frames since the trace began.
    pub id: i64,
    /// When its first byte went out, and when its closing flag did, in the
    /// network's ticks (24 MHz).
    pub start: u64,
    pub end: u64,
    /// The station that transmitted it.
    pub transmitter: u8,
    pub bytes: Vec<u8>,
    pub status: Status,
    pub kind: Kind,
    /// Which transaction it's part of (scout, acknowledgement, data,
    /// acknowledgement), when that's known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transaction: Option<i64>,
}

impl EconetFrame {
    pub fn destination_station(&self) -> Option<u8> {
        self.bytes.first().copied()
    }
    pub fn destination_network(&self) -> Option<u8> {
        self.bytes.get(1).copied()
    }
    pub fn source_station(&self) -> Option<u8> {
        self.bytes.get(2).copied()
    }
    pub fn source_network(&self) -> Option<u8> {
        self.bytes.get(3).copied()
    }

    fn opens(&self) -> bool {
        matches!(self.kind, Kind::Scout | Kind::Broadcast)
    }

    /// A scout's control byte.
    pub fn control(&self) -> Option<u8> {
        self.bytes.get(4).copied().filter(|_| self.opens())
    }

    /// A scout's port.
    pub fn port(&self) -> Option<u8> {
        self.bytes.get(5).copied().filter(|_| self.opens())
    }

    /// A data frame's payload (after its four address bytes).
    pub fn payload(&self) -> &[u8] {
        self.bytes.get(4..).unwrap_or(&[])
    }

    /// What a port's for, where it's a well-known one.
    pub fn port_name(port: u8) -> Option<&'static str> {
        Some(match port {
            0x00 => "immediate operation",
            0x90 => "file server reply",
            0x91..=0x98 => "file server data",
            0x99 => "file server command",
            0x9C => "bridge",
            0x9E => "printer server reply",
            0x9F => "printer server enquiry",
            0xB0 => "find server",
            0xD1 => "printer data",
            0xD2 => "TCP/IP",
            _ => return None,
        })
    }

    /// A one-line description, as the inspector lists it.
    pub fn summary(&self) -> String {
        match self.kind {
            Kind::Scout | Kind::Broadcast => {
                let name = if self.kind == Kind::Broadcast { "Broadcast" } else { "Scout" };
                let control = self.control().map_or("?".to_string(), |c| format!("{c:02X}"));
                let port = match self.port() {
                    None => String::new(),
                    Some(p) => match Self::port_name(p) {
                        Some(n) => format!("port &{p:02X} ({n})"),
                        None => format!("port &{p:02X}"),
                    },
                };
                format!("{name} · control &{control} · {port}")
            }
            Kind::Acknowledgement => "Acknowledgement".to_string(),
            Kind::Data => {
                let n = self.payload().len();
                format!("Data · {n} byte{}", if n == 1 { "" } else { "s" })
            }
            Kind::Unknown => format!("{} bytes", self.bytes.len()),
        }
    }
}
