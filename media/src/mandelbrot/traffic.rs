//! The demo's messages picked out of an Econet's traffic.

use super::{DecodeError, Message, port_name};
use crate::econet_frame::{EconetFrame, Kind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A data frame on one of the demo's ports, read as a message (or why it
/// can't be).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    pub frame: i64,
    pub port: u8,
    /// Who sent it and who it was for.
    pub from: u8,
    pub to: Option<u8>,
    pub message: Result<Message, DecodeError>,
}

impl Reading {
    pub fn summary(&self) -> String {
        match &self.message {
            Ok(message) => message.summary(self.to),
            Err(error) => format!("Not a Mandelbrot message: {error}"),
        }
    }
}

/// Reads frames in the order they crossed the line, pairing each data
/// frame with its transaction's scout (which has the port: the data
/// doesn't), and reads those on &C0 and &C1 as the demo's messages.
#[derive(Debug, Clone, Default)]
pub struct Traffic {
    /// Scouts on the demo's ports whose data hasn't come yet, by transaction.
    scouts: BTreeMap<i64, u8>,
}

impl Traffic {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn read(&mut self, frame: &EconetFrame) -> Option<Reading> {
        let transaction = frame.transaction?;
        match frame.kind {
            Kind::Scout => {
                let port = frame.port().filter(|&p| port_name(p).is_some())?;
                self.scouts.insert(transaction, port);
                // Scouts that were never answered shouldn't pile up.
                if self.scouts.len() > 256 {
                    self.scouts.pop_first();
                }
                None
            }
            Kind::Data => Some(Reading {
                port: self.scouts.remove(&transaction)?,
                frame: frame.id,
                from: frame.transmitter,
                to: frame.destination_station(),
                message: Message::decode(frame.payload()),
            }),
            Kind::Acknowledgement | Kind::Broadcast | Kind::Unknown => None,
        }
    }
}
