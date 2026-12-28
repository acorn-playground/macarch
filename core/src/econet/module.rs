//! The Econet module an Archimedes takes on its internal header (ADF10 on
//! the A300/400 series, A3000 and A5000; AEH52 on the A3020 and A4000): an
//! MC68B54 at &33A0000 (IOC bank 2, sync), registers a word apart (only LA2
//! and LA3 reach it), its /IRQ on IOC's FIQ bit 2. Unlike the BBC's there's
//! no station number on the module: RISC OS keeps it in CMOS byte 0.
//! Sources: A3000 TRM pp.8, 10-11 and 21-22; RISC OS's hdr/IO/IOC-A1.

use super::mc6854::Mc6854;
use super::{DEFAULT_CLOCK_RATE, LineState, Symbol, bit_time};
use std::collections::VecDeque;

pub struct EconetModule {
    pub adlc: Mc6854,
    /// The station number, as the network knows it (RISC OS reads CMOS).
    pub station: u8,
    /// What's arrived from the line, by the time (in the machine's ticks) it
    /// reaches the ADLC. No symbol is the start of one: the line's busy
    /// from its first bit, though the byte isn't in until its last.
    inbox: VecDeque<(u64, Option<Symbol>)>,
    /// Whether it's on a line (without one there's no clock).
    pub plugged_in: bool,
}

impl EconetModule {
    pub fn new(station: u8) -> Self {
        let mut adlc = Mc6854::new();
        adlc.set_line(false, bit_time(DEFAULT_CLOCK_RATE), false, 0);
        EconetModule { adlc, station, inbox: VecDeque::new(), plugged_in: false }
    }

    /// Power on and reset (the module's NRST).
    pub fn reset(&mut self, now: u64) {
        self.adlc.reset(now);
    }

    /// When something next happens (`u64::MAX`: never): the machine runs
    /// `advance` then.
    pub fn next_event(&self) -> u64 {
        self.next_symbol_time().min(self.adlc.next_event_time())
    }

    fn next_symbol_time(&self) -> u64 {
        self.inbox.front().map_or(u64::MAX, |s| s.0)
    }

    // MARK: The CPU's side

    pub fn read(&mut self, register: u32, now: u64) -> u8 {
        self.advance(now);
        self.adlc.read(register, now)
    }

    pub fn write(&mut self, register: u32, value: u8, now: u64) {
        self.advance(now);
        self.adlc.write(register, value, now);
    }

    // MARK: The line's side

    /// Runs the ADLC and the line up to `now`, in time order.
    pub fn advance(&mut self, now: u64) {
        loop {
            let (symbol_time, adlc_time) = (self.next_symbol_time(), self.adlc.next_event_time());
            if symbol_time.min(adlc_time) > now {
                break;
            }
            if symbol_time > adlc_time {
                self.adlc.advance(adlc_time);
            } else if let Some((time, symbol)) = self.inbox.pop_front() {
                self.adlc.advance(time);
                match symbol {
                    Some(symbol) => self.adlc.receive(symbol, time),
                    None => self.adlc.line_busy(time),
                }
            }
        }
        self.adlc.advance(now);
    }

    /// On a line, whose delay its receiver allows for.
    pub fn plug_in(&mut self, delay: u64) {
        self.adlc.line_delay = delay;
        self.plugged_in = true;
    }

    /// Off it: no clock, and nothing more arrives.
    pub fn unplug(&mut self, now: u64) {
        self.inbox.clear();
        self.adlc.transmitted.clear();
        self.plugged_in = false;
        self.set_line(LineState { clock: false, bit_time: self.adlc.bit_time, collision: false }, now);
    }

    pub fn set_line(&mut self, line: LineState, now: u64) {
        self.advance(now);
        self.adlc.set_line(line.clock, line.bit_time, line.collision, now);
    }

    /// What it has sent since last asked, at its machine's times.
    pub fn take_outbox(&mut self) -> Vec<(u64, Symbol)> {
        std::mem::take(&mut self.adlc.transmitted)
    }

    /// Symbols from the line, at its machine's times when their last bit is in.
    pub fn deliver(&mut self, symbols: &[(u64, Symbol)]) {
        let byte_time = self.adlc.bit_time * 8;
        for &(time, symbol) in symbols {
            self.inbox.push_back((time - byte_time, None));
            self.inbox.push_back((time, Some(symbol)));
        }
        // Merge with what's still to come (deliveries overlap by a byte).
        self.inbox.make_contiguous().sort_by_key(|s| s.0);
    }

    // MARK: Reporting

    /// The module's state, for agents and the inspector.
    pub fn status_report(&self) -> String {
        let a = &self.adlc;
        let bits = |name: &str, value: u8, names: [&str; 8]| {
            let set: Vec<&str> = (0..8).filter(|b| value & 1 << b != 0).map(|b| names[b]).collect();
            let list = if set.is_empty() { String::new() } else { format!(" ({})", set.join(" ")) };
            format!("{name} &{value:02X}{list}")
        };
        let list = |entries: Vec<String>| format!("{entries:?}");
        let state = |state: &dyn std::fmt::Debug| {
            let name = format!("{state:?}");
            name[..1].to_lowercase() + &name[1..]
        };
        let tx = a.tx_fifo.iter().map(|e| format!("{:02X}{}", e.byte, if e.last { "(last)" } else { "" })).collect();
        let rx = a
            .rx_fifo
            .iter()
            .map(|e| {
                let (address, end) =
                    (if e.address { "(address)" } else { "" }, if e.end.is_some() { "(end)" } else { "" });
                format!("{:02X}{address}{end}", e.byte)
            })
            .collect();
        let clock =
            if a.no_clock { "no clock (/DCD high)".into() } else { format!("clock, bit time {} ticks", a.bit_time) };
        [
            format!("station: {}", self.station),
            format!("line: {}, {clock}", if self.plugged_in { "plugged in" } else { "not plugged in" }),
            bits("CR1", a.cr1, ["AC", "RIE", "TIE", "RDSR", "TDSR", "discontinue", "RX reset", "TX reset"]),
            bits("CR2", a.cr2, ["PSE", "2-byte", "flag idle", "FC", "TX last", "clear RX", "clear TX", "RTS"]),
            bits("CR3", a.cr3, ["LCF", "CEX", "AEX", "01/11 idle", "FDSE", "loop", "test", "DTR"]),
            bits("CR4", a.cr4, ["double flag", "TX len", "TX len", "RX len", "RX len", "abort", "abort ext", "NRZ"]),
            bits("SR1", a.sr1, ["RDA", "S2RQ", "loop", "FD", "CTS", "TU", "TDRA/FC", "IRQ"]),
            bits("SR2", a.sr2, ["AP", "FV", "idle", "abort", "error", "DCD", "overrun", "RDA"]),
            format!(
                "/CTS: {}, RTS out: {}",
                if a.not_clear_to_send { "high (mustn't send)" } else { "low (clear to send)" },
                if a.rts_out() { "on" } else { "off" }
            ),
            format!("transmitter: {}, FIFO {}", state(&a.tx_state), list(tx)),
            format!("receiver: {}, FIFO {}", state(&a.rx_state), list(rx)),
            format!("FIQ: {}, {} raised", if a.irq { "asserted" } else { "off" }, a.irq_count),
        ]
        .join("\n")
    }
}
