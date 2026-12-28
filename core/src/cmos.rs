//! The configuration kept in the clock chip's RAM, where the machine's own
//! settings (its hard discs, its Econet station and what its owner always
//! wants) are put for RISC OS to find.

use crate::arm::clock;
use crate::bus::Bus;
use arc_media::model::CmosSetting;

/// RTC RAM byte holding the configured drive counts: floppies in bits
/// 0-2, ST506 hard discs in bits 3-5 (`*Configure HardDiscs`), IDE
/// discs in bits 6-7 (`*Configure IDEDiscs`).
pub const DRIVES: usize = 199;
/// RTC RAM byte holding the drive ADFS starts on (`*Configure Drive`,
/// bits 0-2 of RISC OS's byte 11).
const DRIVE: usize = 0x40 + 11;
/// RTC RAM byte holding the Econet station number (CMOS byte 0: RISC
/// OS's bytes 0-191 are at &40 onwards).
const STATION: usize = 0x40;
const CHECKSUM: usize = 63;

/// What this machine's CMOS is to say.
#[derive(Default)]
pub struct CmosRules {
    /// The machine has a hard disc interface (IDE, or ST506).
    pub hard_disc_interface: bool,
    pub ide: bool,
    pub settings: Vec<CmosSetting>,
    /// Set as a CMOS reset at power-on writes RISC OS's defaults.
    pub during_reset: bool,
    /// Something was changed during this boot's CMOS reset.
    pub(crate) adjusted: bool,
}

impl CmosRules {
    fn hard_disc_bits(&self) -> (u8, u32) {
        if self.ide { (0xC0, 6) } else { (0x38, 3) }
    }
}

/// Where a setting is, unless it's nowhere.
fn place(setting: &CmosSetting) -> Option<usize> {
    usize::try_from(setting.physical()).ok().filter(|a| *a < 256)
}

impl Bus {
    /// Hard discs RISC OS is configured to look for (of this machine's kind).
    pub fn configured_hard_discs(&self) -> usize {
        let (mask, shift) = self.cmos.hard_disc_bits();
        ((self.rtc.ram[DRIVES] & mask) >> shift) as usize
    }

    /// The drive ADFS starts on.
    pub fn configured_drive(&self) -> u8 {
        self.rtc.ram[DRIVE] & 7
    }

    /// Puts all of it right, at power-on and reset.
    pub fn configure_cmos(&mut self) {
        self.configure_hard_discs();
        self.configure_station();
        self.apply_settings();
    }

    /// The drives are fitted from the Mac side, so at power-on and reset
    /// the configured count is made to match them (as the owner would with
    /// *Configure): RISC OS must look for a fitted drive, and one configured
    /// but absent makes ADFS wait on it at start-up (about 40 s) and leaves a
    /// drive icon that only gives errors. Machines with no hard disc
    /// interface are left alone. Returns whether the byte changed.
    fn configure_hard_discs(&mut self) -> bool {
        if !self.cmos.hard_disc_interface {
            return false;
        }
        let wanted = self.hard_discs().iter().rposition(Option::is_some).map_or(0, |i| i + 1);
        let had = self.configured_hard_discs();
        if had == wanted {
            return false;
        }
        let (mask, shift) = self.cmos.hard_disc_bits();
        self.rtc.ram[DRIVES] = self.rtc.ram[DRIVES] & !mask | (wanted as u8) << shift;
        // Fitting the first hard disc starts on it; taking the last away
        // starts on the floppy drive again.
        if had == 0 {
            self.start_on_hard_disc();
        }
        if wanted == 0 && self.configured_drive() >= 4 {
            self.rtc.ram[DRIVE] &= !7;
        }
        self.update_cmos_checksum();
        true
    }

    /// With a hard disc fitted, ADFS starts on drive 4, as the owner of one
    /// would configure it: its $.Library is the library, where installers
    /// such as Acorn C/C++'s put their tools, rather than none (the floppy
    /// drive is usually empty at start-up). Done when a CMOS reset sets the
    /// default drive (0) and when the first hard disc is fitted; a drive
    /// configured after that is left alone. Returns whether it changed.
    fn start_on_hard_disc(&mut self) -> bool {
        let fitted = self.hard_discs().iter().any(Option::is_some);
        if !self.cmos.hard_disc_interface || !fitted || self.configured_drive() >= 4 {
            return false;
        }
        self.rtc.ram[DRIVE] = self.rtc.ram[DRIVE] & !7 | 4;
        self.update_cmos_checksum();
        true
    }

    /// With Econet fitted, the station number in CMOS is the network's, as
    /// the owner would set it with SetStation. Returns whether it changed.
    fn configure_station(&mut self) -> bool {
        match &self.econet {
            Some(e) if self.rtc.ram[STATION] != e.station => {
                self.rtc.ram[STATION] = e.station;
                self.update_cmos_checksum();
                true
            }
            _ => false,
        }
    }

    /// Puts back the configuration's CMOS settings. Returns whether any
    /// byte changed.
    fn apply_settings(&mut self) -> bool {
        let mut changed = false;
        for setting in &self.cmos.settings {
            let Some(a) = place(setting) else { continue };
            let old = self.rtc.ram[a];
            let new = old & !setting.mask | setting.value;
            changed |= new != old;
            self.rtc.ram[a] = new;
        }
        if changed {
            self.update_cmos_checksum();
        }
        changed
    }

    /// RISC OS 3 checks byte 63 against the other configuration bytes
    /// (16-62, 64-255) summed, plus one; RISC OS 2 ignores it.
    pub fn update_cmos_checksum(&mut self) {
        let ram = &mut self.rtc.ram;
        let sum = ram[16..].iter().fold(1u8, |sum, b| sum.wrapping_add(*b));
        ram[CHECKSUM] = sum.wrapping_sub(ram[CHECKSUM]);
    }

    /// The guest has written a byte. A CMOS reset (Delete held at power-on)
    /// writes the default drive count; the fitted hard discs are added as
    /// soon as it does, before ADFS reads it. Its default drive, 0, becomes
    /// 4 with a hard disc. The Econet station number is set the same way.
    pub(crate) fn cmos_written(&mut self, address: u8) {
        if !self.cmos.during_reset || self.board.now() >= clock::milliseconds(30_000) {
            return;
        }
        let a = address as usize;
        let mut adjusted = a == DRIVES && self.configure_hard_discs();
        adjusted |= a == DRIVE && self.start_on_hard_disc();
        adjusted |= a == STATION && self.configure_station();
        adjusted |= self.cmos.settings.iter().any(|s| place(s) == Some(a)) && self.apply_settings();
        self.cmos.adjusted |= adjusted;
        // RISC OS then writes the checksum of what it set.
        if a == CHECKSUM && self.cmos.adjusted {
            self.update_cmos_checksum();
        }
    }
}

/// A CMOS image RISC OS has never set up: fewer than eight
/// configuration bytes set, besides the clock (0-15), the checksum (63)
/// and the drive counts MacArch writes (199). A reset sets dozens.
pub fn never_configured(cmos: &[u8]) -> bool {
    let set = |(a, b): &(usize, &u8)| *a >= 16 && *a != CHECKSUM && *a != DRIVES && **b != 0;
    cmos.iter().take(256).enumerate().filter(set).count() < 8
}
