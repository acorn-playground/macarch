//! The Archimedes models MacArch emulates and what each one fits, and bits
//! of its configuration.

use serde::{Deserialize, Serialize};

/// The names they're stored by are what machine configurations hold (and
/// what save states written before models existed recorded: "A3000").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum MachineModel {
    #[serde(rename = "A305")]
    A305,
    #[serde(rename = "A310")]
    A310,
    #[serde(rename = "A3000")]
    A3000,
    #[serde(rename = "A410/1")]
    A410,
    #[serde(rename = "A420/1")]
    A420,
    #[serde(rename = "A440/1")]
    A440,
    #[serde(rename = "A540")]
    A540,
    #[serde(rename = "A5000")]
    A5000,
    #[serde(rename = "A3010")]
    A3010,
    #[serde(rename = "A3020")]
    A3020,
    #[serde(rename = "A4000")]
    A4000,
}

use MachineModel::*;

impl MachineModel {
    pub const ALL: [MachineModel; 11] = [A305, A310, A3000, A410, A420, A440, A540, A5000, A3010, A3020, A4000];

    /// The name it's stored by.
    pub fn name(self) -> &'static str {
        match self {
            A305 => "A305",
            A310 => "A310",
            A3000 => "A3000",
            A410 => "A410/1",
            A420 => "A420/1",
            A440 => "A440/1",
            A540 => "A540",
            A5000 => "A5000",
            A3010 => "A3010",
            A3020 => "A3020",
            A4000 => "A4000",
        }
    }

    pub fn from_name(name: &str) -> Option<MachineModel> {
        Self::ALL.into_iter().find(|m| m.name() == name)
    }

    pub fn display_name(self) -> &'static str {
        match self {
            A305 => "Acorn Archimedes 305",
            A310 => "Acorn Archimedes 310",
            A3000 => "Acorn A3000",
            A410 => "Acorn Archimedes 410/1",
            A420 => "Acorn Archimedes 420/1",
            A440 => "Acorn Archimedes 440/1",
            A540 => "Acorn Archimedes 540",
            A5000 => "Acorn A5000",
            A3010 => "Acorn A3010",
            A3020 => "Acorn A3020",
            A4000 => "Acorn A4000",
        }
    }

    /// The A5000 family replaced the WD1772 and the backplane latches with
    /// an 82C711 (765-style floppy controller, IDE, serial, parallel) and
    /// the IOEB.
    pub fn has_new_io(self) -> bool {
        matches!(self, A5000 | A3010 | A3020 | A4000)
    }

    /// Monitors the machine can tell apart. The IOEB machines read the
    /// monitor's ID lines; the others assume a standard monitor unless
    /// RISC OS is configured otherwise (*Configure MonitorType).
    pub fn monitor_choices(self) -> &'static [MonitorType] {
        if self.has_new_io() { &MonitorType::ALL } else { &[MonitorType::Standard] }
    }

    /// IDE interface (in the 82C711) with a drive bay.
    pub fn has_ide(self) -> bool {
        matches!(self, A5000 | A3020 | A4000)
    }

    /// Memory sizes a buyer could have (KB). The 300 and 400 series and the
    /// A3000 take up to 4 MB on one MEMC; the A540 adds slave MEMCs.
    pub fn ram_choices(self) -> &'static [usize] {
        match self {
            A305 | A310 | A3000 => &[512, 1024, 2048, 4096],
            A410 | A420 | A440 => &[1024, 2048, 4096],
            A540 => &[4096, 8192, 16384],
            A5000 | A3010 => &[1024, 2048, 4096],
            A3020 | A4000 => &[2048, 4096],
        }
    }

    pub fn default_ram_kb(self) -> usize {
        match self {
            A305 => 512,
            A310 | A410 | A3010 => 1024,
            A3000 | A420 | A5000 | A3020 | A4000 => 2048,
            A440 | A540 => 4096,
        }
    }

    /// Processors that fit: the ARM2 machines took third-party ARM3 cards.
    pub fn cpu_choices(self) -> &'static [CpuType] {
        use CpuType::*;
        match self {
            A540 | A5000 => &[Arm3, Arm3x2, Arm3x4],
            A3010 | A3020 | A4000 => &[Arm250],
            _ => &[Arm2, Arm3, Arm3x2, Arm3x4],
        }
    }

    /// What Acorn fitted: an ARM2 where there's a choice, else the first.
    pub fn default_cpu(self) -> CpuType {
        self.cpu_choices()[0]
    }

    /// The 400 series has an HD63463 ST506 controller on the I/O backplane.
    pub fn has_st506(self) -> bool {
        matches!(self, A410 | A420 | A440)
    }

    /// Hard disc drives the built-in controller can take.
    pub fn hard_disc_slots(self) -> usize {
        if self.has_st506() || self.has_ide() { 2 } else { 0 }
    }

    /// Sector size of the built-in hard disc interface.
    pub fn hard_disc_sector_size(self) -> usize {
        if self.has_ide() { 512 } else { 256 }
    }

    /// Takes Acorn's Econet module: every model with the internal header
    /// (ADF10 on the 300 and 400 series, A3000, A540 and A5000; AEH52 on the
    /// A3020 and A4000). The A3010 has none.
    pub fn takes_econet(self) -> bool {
        self != A3010
    }

    /// DRAM cycle rate: 8 MHz MEMC1a, 12 MHz on the A540 and the A5000 family.
    pub fn memory_clock_mhz(self) -> u32 {
        if self == A540 || self.has_new_io() { 12 } else { 8 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CpuType {
    #[serde(rename = "ARM2")]
    Arm2,
    #[serde(rename = "ARM3")]
    Arm3,
    #[serde(rename = "ARM250")]
    Arm250,
    /// Faster than any real ARM3, for games that wanted a RiscPC: only the
    /// processor speeds up; see the MEMC's `turbo_shift`.
    #[serde(rename = "ARM3x2")]
    Arm3x2,
    #[serde(rename = "ARM3x4")]
    Arm3x4,
}

impl CpuType {
    pub const ALL: [CpuType; 5] = [CpuType::Arm2, CpuType::Arm3, CpuType::Arm250, CpuType::Arm3x2, CpuType::Arm3x4];

    /// The name it's stored by.
    pub fn name(self) -> &'static str {
        match self {
            CpuType::Arm2 => "ARM2",
            CpuType::Arm3 => "ARM3",
            CpuType::Arm250 => "ARM250",
            CpuType::Arm3x2 => "ARM3x2",
            CpuType::Arm3x4 => "ARM3x4",
        }
    }

    pub fn from_name(name: &str) -> Option<CpuType> {
        Self::ALL.into_iter().find(|c| c.name() == name)
    }

    /// An ARM3 (with its cache), at any speed.
    pub fn is_arm3(self) -> bool {
        matches!(self, CpuType::Arm3 | CpuType::Arm3x2 | CpuType::Arm3x4)
    }

    pub fn turbo_shift(self) -> u32 {
        match self {
            CpuType::Arm3x2 => 1,
            CpuType::Arm3x4 => 2,
            _ => 0,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            CpuType::Arm2 => "ARM2 (8 MHz)",
            CpuType::Arm3 => "ARM3 (24 MHz, 4 KB cache)",
            CpuType::Arm250 => "ARM250 (12 MHz)",
            CpuType::Arm3x2 => "ARM3 ×2 (48 MHz, faster than real)",
            CpuType::Arm3x4 => "ARM3 ×4 (96 MHz, faster than real)",
        }
    }
}

/// The monitor plugged into the video socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MonitorType {
    /// 15 kHz TV-rate colour monitor (Acorn AKF11/AKF12 and similar).
    Standard,
    /// Multiscan monitor (Acorn AKF18 and similar): 15 kHz modes and VGA/SVGA.
    Multisync,
    /// Fixed 31 kHz colour VGA monitor.
    Vga,
}

impl MonitorType {
    pub const ALL: [MonitorType; 3] = [MonitorType::Standard, MonitorType::Multisync, MonitorType::Vga];

    pub fn name(self) -> &'static str {
        match self {
            MonitorType::Standard => "standard",
            MonitorType::Multisync => "multisync",
            MonitorType::Vga => "vga",
        }
    }

    pub fn from_name(name: &str) -> Option<MonitorType> {
        Self::ALL.into_iter().find(|m| m.name() == name)
    }

    pub fn display_name(self) -> &'static str {
        match self {
            MonitorType::Standard => "Standard (15 kHz)",
            MonitorType::Multisync => "Multisync",
            MonitorType::Vga => "VGA",
        }
    }
}

/// Bits of one CMOS byte, by RISC OS's numbering (OS_Byte 161's: byte 0
/// is the station number, 239 the checksum).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CmosSetting {
    pub byte: i64,
    pub mask: u8,
    pub value: u8,
}

impl CmosSetting {
    pub const fn new(byte: i64, mask: u8, value: u8) -> Self {
        CmosSetting { byte, mask, value: value & mask }
    }

    /// Where the byte is in the clock chip's RAM: RISC OS's bytes 0-191
    /// are at &40 onwards, 192-239 at &10.
    pub fn physical(&self) -> i64 {
        if self.byte < 192 { self.byte + 0x40 } else { self.byte - 176 }
    }

    /// *Configure FileSystem (the filing system's number: ADFS is 8).
    pub const fn file_system(number: u8) -> Self {
        Self::new(5, 0xFF, number)
    }

    /// *Configure Drive (ADFS's drive at start-up).
    pub const fn drive(n: u8) -> Self {
        Self::new(11, 0x07, n)
    }

    /// *Configure Boot: run the start-up disc's boot file at power-on.
    pub const BOOT: CmosSetting = Self::new(16, 0x10, 0x10);

    /// *Configure RMASize, in pages.
    pub const fn rma_size(pages: u8) -> Self {
        Self::new(146, 0xFF, pages)
    }
}
