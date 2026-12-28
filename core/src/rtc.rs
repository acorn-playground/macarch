//! Philips PCF8583 clock/calendar with 240 bytes of battery-backed RAM
//! (the Archimedes "CMOS RAM"), attached to IOC's I2C lines at address 0xA0.
//!
//! The clock runs from guest time: `epoch_seconds` plus elapsed guest ticks,
//! so a run with the same configuration is reproducible.

use crate::state::{Reader, StateResult, Writer, corrupt};

// I2C slave state
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Phase {
    Idle,
    Rx,
    RxAck,
    Tx,
    TxAck,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum RxKind {
    DeviceAddress,
    WordAddress,
    Data,
}

impl RxKind {
    fn load(v: u8) -> StateResult<RxKind> {
        match v {
            0 => Ok(RxKind::DeviceAddress),
            1 => Ok(RxKind::WordAddress),
            2 => Ok(RxKind::Data),
            _ => corrupt("I2C state"),
        }
    }
}

pub struct Pcf8583 {
    pub ram: [u8; 256],
    /// Unix time corresponding to guest tick `epoch_ticks`.
    pub epoch_seconds: i64,
    pub epoch_ticks: u64,
    phase: Phase,
    rx_kind: RxKind,
    next_after_ack: Option<RxKind>,
    transmit_after_ack: bool,
    shift: u8,
    bit_count: u8,
    tx_byte: u8,
    master_ack: bool,
    address: u8,
    scl: bool,
    sda_master: bool,
    sda_slave: bool,
    /// The byte the guest has just written, for the machine, which watches
    /// CMOS: taken with `take_written`.
    written: Option<u8>,
}

impl Pcf8583 {
    pub fn new(epoch_seconds: i64) -> Self {
        Pcf8583 {
            ram: [0; 256],
            epoch_seconds,
            epoch_ticks: 0,
            phase: Phase::Idle,
            rx_kind: RxKind::DeviceAddress,
            next_after_ack: None,
            transmit_after_ack: false,
            shift: 0,
            bit_count: 0,
            tx_byte: 0,
            master_ack: false,
            address: 0,
            scl: true,
            sda_master: true,
            sda_slave: true,
            written: None,
        }
    }

    /// Current level of SDA as seen by IOC.
    pub fn sda(&self) -> bool {
        self.sda_master && self.sda_slave
    }

    pub fn take_written(&mut self) -> Option<u8> {
        self.written.take()
    }

    /// The I2C lines as IOC drives them now.
    pub fn write(&mut self, sda: bool, scl: bool, now: u64) {
        if self.scl && scl && self.sda_master != sda {
            if !sda {
                // START (or repeated START)
                self.phase = Phase::Rx;
                self.rx_kind = RxKind::DeviceAddress;
                self.shift = 0;
                self.bit_count = 0;
            } else {
                // STOP
                self.phase = Phase::Idle;
            }
            self.sda_slave = true;
        } else if !self.scl && scl {
            self.rising(sda && self.sda_slave);
        } else if self.scl && !scl {
            self.falling(now);
        }
        self.sda_master = sda;
        self.scl = scl;
    }

    fn rising(&mut self, line: bool) {
        match self.phase {
            Phase::Rx if self.bit_count < 8 => {
                self.shift = (self.shift << 1) | line as u8;
                self.bit_count += 1;
            }
            Phase::TxAck => self.master_ack = !line,
            _ => {}
        }
    }

    fn acknowledge(&mut self, next: RxKind) {
        self.sda_slave = false;
        self.phase = Phase::RxAck;
        self.transmit_after_ack = false;
        self.next_after_ack = Some(next);
    }

    fn falling(&mut self, now: u64) {
        match self.phase {
            Phase::Rx => {
                if self.bit_count != 8 {
                    return;
                }
                let b = self.shift;
                self.shift = 0;
                self.bit_count = 0;
                match self.rx_kind {
                    RxKind::DeviceAddress => {
                        if b & 0xFE != 0xA0 {
                            self.phase = Phase::Idle;
                        } else if b & 1 != 0 {
                            self.sda_slave = false;
                            self.phase = Phase::RxAck;
                            self.transmit_after_ack = true;
                        } else {
                            self.acknowledge(RxKind::WordAddress);
                        }
                    }
                    RxKind::WordAddress => {
                        self.address = b;
                        self.acknowledge(RxKind::Data);
                    }
                    RxKind::Data => {
                        self.write_register(self.address, b, now);
                        self.address = self.address.wrapping_add(1);
                        self.acknowledge(RxKind::Data);
                    }
                }
            }
            Phase::RxAck => {
                self.sda_slave = true;
                if self.transmit_after_ack {
                    self.start_transmit(now);
                } else {
                    self.phase = Phase::Rx;
                    self.rx_kind = self.next_after_ack.unwrap_or(RxKind::Data);
                }
            }
            Phase::Tx => {
                if self.bit_count < 8 {
                    self.sda_slave = (self.tx_byte >> (7 - self.bit_count)) & 1 != 0;
                    self.bit_count += 1;
                } else {
                    self.sda_slave = true;
                    self.phase = Phase::TxAck;
                    self.master_ack = false;
                }
            }
            Phase::TxAck => {
                if self.master_ack {
                    self.address = self.address.wrapping_add(1);
                    self.start_transmit(now);
                } else {
                    self.phase = Phase::Idle;
                    self.sda_slave = true;
                }
            }
            Phase::Idle => {}
        }
    }

    fn start_transmit(&mut self, now: u64) {
        if (1..=6).contains(&self.address) {
            self.refresh_clock_registers(now);
        }
        self.tx_byte = self.ram[self.address as usize];
        self.sda_slave = self.tx_byte & 0x80 != 0;
        self.bit_count = 1;
        self.phase = Phase::Tx;
    }

    // MARK: Registers

    fn write_register(&mut self, a: u8, v: u8, now: u64) {
        let clock = (1..=6).contains(&a);
        if clock {
            self.refresh_clock_registers(now);
        }
        self.ram[a as usize] = v;
        if clock {
            self.adopt_clock_registers(now);
        }
        self.written = Some(a);
    }

    pub(crate) fn now_seconds(&self, now: u64) -> (i64, i64) {
        let hundredths = (now.wrapping_sub(self.epoch_ticks) / 240_000) as i64;
        let total = self.epoch_seconds.wrapping_mul(100).wrapping_add(hundredths);
        (total / 100, total % 100)
    }

    fn refresh_clock_registers(&mut self, now: u64) {
        let (seconds, hundredths) = self.now_seconds(now);
        let c = Civil::from_unix(seconds);
        self.ram[1] = bcd(hundredths);
        self.ram[2] = bcd(c.second);
        self.ram[3] = bcd(c.minute);
        self.ram[4] = bcd(c.hour);
        self.ram[5] = ((c.year % 4) << 6) as u8 | bcd(c.day);
        self.ram[6] = (c.weekday << 5) as u8 | bcd(c.month);
    }

    fn adopt_clock_registers(&mut self, now: u64) {
        let y = Civil::from_unix(self.now_seconds(now).0).year;
        let r = &self.ram;
        let (hundredths, s) = (unbcd(r[1]), unbcd(r[2]));
        let (mi, h) = (unbcd(r[3] & 0x7F), unbcd(r[4] & 0x3F));
        let (d, mo) = (unbcd(r[5] & 0x3F), unbcd(r[6] & 0x1F));
        // Choose the year closest to the current one with matching (year % 4).
        let mut year = y - y % 4 + (r[5] >> 6) as i64;
        if year > y + 1 {
            year -= 4;
        }
        self.epoch_seconds = days_from_civil(year, mo.max(1), d.max(1)) * 86400 + h * 3600 + mi * 60 + s;
        self.epoch_ticks = now.wrapping_sub(hundredths as u64 * 240_000);
    }

    // MARK: Snapshot state

    pub fn save(&self, w: &mut Writer) {
        w.raw(&self.ram);
        w.i64(self.epoch_seconds);
        w.u64(self.epoch_ticks);
        w.u8(self.phase as u8);
        w.u8(self.rx_kind as u8);
        w.u8(self.next_after_ack.map_or(0xFF, |k| k as u8));
        w.bool(self.transmit_after_ack);
        w.u8(self.shift);
        w.i64(self.bit_count as i64);
        w.u8(self.tx_byte);
        w.bool(self.master_ack);
        w.u8(self.address);
        w.bool(self.scl);
        w.bool(self.sda_master);
        w.bool(self.sda_slave);
    }

    pub fn load(&mut self, r: &mut Reader) -> StateResult<()> {
        self.ram.copy_from_slice(&r.raw(256)?);
        self.epoch_seconds = r.i64()?;
        self.epoch_ticks = r.u64()?;
        self.phase = match r.u8()? {
            0 => Phase::Idle,
            1 => Phase::Rx,
            2 => Phase::RxAck,
            3 => Phase::Tx,
            4 => Phase::TxAck,
            _ => return corrupt("I2C state"),
        };
        self.rx_kind = RxKind::load(r.u8()?)?;
        self.next_after_ack = match r.u8()? {
            0xFF => None,
            k => Some(RxKind::load(k)?),
        };
        self.transmit_after_ack = r.bool()?;
        self.shift = r.u8()?;
        self.bit_count = match r.i64()? {
            n @ 0..=8 => n as u8,
            _ => return corrupt("I2C state"),
        };
        self.tx_byte = r.u8()?;
        self.master_ack = r.bool()?;
        self.address = r.u8()?;
        self.scl = r.bool()?;
        self.sda_master = r.bool()?;
        self.sda_slave = r.bool()?;
        Ok(())
    }
}

fn bcd(v: i64) -> u8 {
    ((v / 10) << 4 | v % 10) as u8
}

fn unbcd(v: u8) -> i64 {
    (v >> 4) as i64 * 10 + (v & 0xF) as i64
}

pub(crate) struct Civil {
    pub year: i64,
    pub month: i64,
    pub day: i64,
    pub hour: i64,
    pub minute: i64,
    pub second: i64,
    /// 0 = Sunday
    weekday: i64,
}

impl Civil {
    pub fn from_unix(t: i64) -> Civil {
        let days = t.div_euclid(86400);
        let rem = t.rem_euclid(86400);
        // Howard Hinnant's civil_from_days
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        Civil {
            year: yoe + era * 400 + (month <= 2) as i64,
            month,
            day: doy - (153 * mp + 2) / 5 + 1,
            hour: rem / 3600,
            minute: rem / 60 % 60,
            second: rem % 60,
            weekday: (days + 4).rem_euclid(7),
        }
    }
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}
