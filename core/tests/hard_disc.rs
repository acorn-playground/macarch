//! The ST506 controller driven through IOC bank 5 the way ADFS does:
//! Specify, Seek, then Read and Write Data with each sector moved through
//! the DACK addresses on the data request interrupt.

mod common;

use arc_core::ioc::irq_b;
use arc_core::machine::Machine;
use arc_media::hard_disc::{HardDiscGeometry, HardDiscImage};
use arc_media::model::MachineModel;
use common::machines::{Access, model, synthetic_rom};
use std::sync::Arc;

/// An A440 with a 615 x 4 drive.
struct Controller {
    m: Machine,
    disc: Arc<HardDiscImage>,
    path: std::path::PathBuf,
}

impl Drop for Controller {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

const COMMAND: u32 = 0x00;
const PARAMETERS: u32 = 0x04;
const STATUS: u32 = 0x20;
const RESULTS: u32 = 0x24;
const DACK_READ: u32 = 0x08;
const DACK_WRITE: u32 = 0x28;

impl Controller {
    fn new(name: &str) -> Controller {
        let path = std::env::temp_dir().join(format!("macarch-hdc-{}-{name}.hdf", std::process::id()));
        let geometry = HardDiscGeometry::st506(615, 4);
        let disc = Arc::new(HardDiscImage::create(path.to_str().unwrap(), geometry).unwrap());
        let discs = [Some(disc.clone())];
        let mut m = Machine::new(model(MachineModel::A440), synthetic_rom(4096), Some(&discs)).unwrap();
        m.power_on();
        m.read(0x0380_0000); // leave the reset overlay
        Controller { m, disc, path }
    }

    fn write(&mut self, register: u32, value: u16) {
        self.m.write(0x0335_0000 | register, (value as u32) << 16);
    }

    fn read(&mut self, register: u32) -> u16 {
        self.m.read(0x0335_0000 | register) as u16
    }

    fn status(&mut self) -> u8 {
        (self.read(STATUS) >> 8) as u8
    }

    fn parameters(&mut self, bytes: &[u8]) {
        for pair in bytes.chunks(2) {
            self.write(PARAMETERS, u16::from_be_bytes([pair[0], *pair.get(1).unwrap_or(&0)]));
        }
    }

    fn results(&mut self, n: usize) -> Vec<u8> {
        (0..n.div_ceil(2)).flat_map(|_| self.read(RESULTS).to_be_bytes()).collect()
    }

    fn command(&mut self, command: u8) {
        self.write(COMMAND, command as u16);
    }

    fn irq(&self) -> bool {
        self.m.bus.board.ioc.irq_b_status & irq_b::HARD_DISC != 0
    }

    /// Runs until the interrupt line rises (or a time limit passes).
    fn wait_for_irq(&mut self) {
        for _ in 0..1000 {
            if self.irq() {
                break;
            }
            self.m.run_seconds(0.0005);
        }
    }

    fn specify_and_seek(&mut self, cylinder: u16) {
        // OM0 OM1(DMA, PSK) OM2 CUL(units 1,2) NCH NCL NH NS SH/RL gaps...
        self.parameters(&[0x00, 0x80, 0x1F, 0x06, 0x02, 0x66, 3, 31, 0x01, 0, 0, 0, 0, 0, 0, 0]);
        self.command(0xE8);
        self.command(0x08);
        let [high, low] = cylinder.to_be_bytes();
        self.parameters(&[1, 0, high, low]);
        self.command(0xC0);
        assert_eq!(self.status() & 0x30, 0x30, "seek: command end and seek end");
        assert!(self.irq());
        self.command(0x08);
        assert!(!self.irq(), "recall clears the interrupt");
    }
}

#[test]
fn sectors_go_through_the_dack_addresses() {
    let up: Vec<u8> = (0..=255).collect();
    let down: Vec<u8> = (0..=255).rev().collect();
    let mut c = Controller::new("dack");
    // Cylinder 10, head 2, sectors 31 and (next head) 0.
    c.disc.write(10, 2, 31, &up);
    c.disc.write(10, 3, 0, &down);
    c.specify_and_seek(10);

    c.parameters(&[1, 2, 0, 10, 2, 31, 0, 2]); // US PHA LCA LHA LSA SCNT=2
    c.command(0x40);
    let mut got = Vec::new();
    for _ in 0..2 {
        c.wait_for_irq();
        assert_eq!(c.status() & 0x80, 0x80, "busy during transfer");
        got.push((0..128).flat_map(|_| c.read(DACK_READ).to_le_bytes()).collect::<Vec<u8>>());
    }
    c.wait_for_irq();
    assert_eq!(c.status() & 0xA4, 0x20, "command end, not busy, no error");
    assert_eq!(got, [up.clone(), down]);
    assert_eq!(c.results(10), [0, 0, 1, 3, 0, 10, 3, 1, 0, 0], "results: next sector, count 0");
    c.command(0x08);

    c.parameters(&[1, 0, 0, 10, 0, 5, 0, 1]);
    c.command(0x87);
    c.wait_for_irq();
    for pair in up.chunks(2) {
        c.write(DACK_WRITE, u16::from_le_bytes([pair[0], pair[1]]));
    }
    c.wait_for_irq();
    assert_eq!(c.status() & 0xA4, 0x20);
    assert_eq!(c.disc.read(10, 0, 5), Some(up));
}

#[test]
fn errors() {
    let mut c = Controller::new("errors");
    c.parameters(&[1, 0, 0, 0]);
    c.command(0xC0);
    assert_eq!(c.results(2), [0, 0x10], "commands before Specify: not specified");
    c.command(0x08);
    c.specify_and_seek(0);
    c.parameters(&[2, 0]);
    c.command(0x28);
    assert_eq!(c.results(2), [0, 0x20], "unit 2 has no drive: not ready");
    c.command(0x08);
    c.parameters(&[1, 0, 0x03, 0x00, 0, 0, 0, 1]); // cylinder 768: beyond the drive
    c.command(0x40);
    c.wait_for_irq();
    assert_eq!(c.status() & 0x24, 0x24, "abnormal end");
    assert_eq!(c.results(2), [0, 0x58], "ID not found");
}
