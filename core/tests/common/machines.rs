//! Machines around a tiny made-up ROM (a branch to itself), so that the
//! chips can be exercised without a RISC OS image.

use arc_core::arm::ArmBus;
use arc_core::configuration::MachineConfiguration;
use arc_core::machine::Machine;
use arc_media::floppy::{DiscGeometry, FloppyImage, SharedFloppy};
use arc_media::model::MachineModel;
use arc_media::rom::RomImage;
use std::sync::Arc;

/// B . at the reset vector.
pub fn synthetic_rom(size: usize) -> Arc<RomImage> {
    let mut rom = vec![0; size];
    rom[..4].copy_from_slice(&0xEAFF_FFFE_u32.to_le_bytes());
    Arc::new(RomImage::build(&[rom], vec!["synthetic".into()]).unwrap())
}

/// An A3000 with 2 MB, just switched on.
pub fn synthetic() -> Machine {
    powered(MachineConfiguration::default())
}

pub fn powered(configuration: MachineConfiguration) -> Machine {
    let mut m = Machine::new(configuration, synthetic_rom(4096), None).unwrap();
    m.power_on();
    m
}

/// Past the reset overlay (the ROM at 0, until the ROM's own space is read).
pub fn running(configuration: MachineConfiguration) -> Machine {
    let mut m = powered(configuration);
    m.read(0x0380_0000);
    m
}

pub fn a3000() -> Machine {
    running(MachineConfiguration::default())
}

pub fn model(model: MachineModel) -> MachineConfiguration {
    MachineConfiguration::for_model(model)
}

/// The bus, as the CPU drives it.
pub trait Access {
    fn read(&mut self, address: u32) -> u32;
    fn read_byte(&mut self, address: u32) -> u8;
    fn write(&mut self, address: u32, value: u32);
    fn write_byte(&mut self, address: u32, value: u8);
}

impl Access for Machine {
    fn read(&mut self, address: u32) -> u32 {
        self.bus.read_word(address, false)
    }
    fn read_byte(&mut self, address: u32) -> u8 {
        self.bus.read_byte(address) as u8
    }
    fn write(&mut self, address: u32, value: u32) {
        self.bus.write_word(address, value, false);
    }
    fn write_byte(&mut self, address: u32, value: u8) {
        self.bus.write_byte(address, value);
    }
}

pub fn geometry(tracks: usize) -> DiscGeometry {
    DiscGeometry {
        sides: 2,
        tracks,
        sectors_per_track: 5,
        sector_size: 1024,
        first_sector_id: 0,
        format_name: "test".into(),
    }
}

/// An 800 KB disc, with each sector filled with its own number.
pub fn numbered_disc() -> SharedFloppy {
    let data = (0..819_200).map(|i| (i / 1024) as u8).collect();
    FloppyImage::new(data, geometry(80), None, false).into_shared()
}
