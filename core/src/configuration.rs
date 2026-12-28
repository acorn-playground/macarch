//! What machine to make, and the files such descriptions are kept in.

use crate::machine::MachineError;
use arc_media::host;
use arc_media::model::{CmosSetting, CpuType, MachineModel, MonitorType};
use serde::{Deserialize, Serialize};

pub const CURRENT_VERSION: i64 = 2;

/// Versioned description of an emulated machine.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
// Fields added after version 1 are optional, so older snapshots load.
#[serde(default, rename_all = "camelCase")]
pub struct MachineConfiguration {
    #[serde(default = "first_version")]
    pub version: i64,
    pub model: MachineModel,
    pub cpu: CpuType,
    #[serde(rename = "ramKB")]
    pub ram_kb: usize,
    pub rom_paths: Vec<String>,
    /// Optional persistent CMOS file (256 bytes). Not written automatically.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cmos_path: Option<String>,
    /// Guest real-time clock start (Unix seconds); fixed for determinism.
    pub rtc_epoch: i64,
    /// Key codes held down from power-on (e.g. 0x34 Delete = CMOS reset).
    pub power_on_keys: Vec<u8>,
    /// How long the power-on keys are held, in guest milliseconds.
    pub power_on_keys_ms: i64,
    pub floppy_controller: String,
    /// The monitor's name (a `MonitorType`'s).
    pub monitor: String,
    /// Hard disc image files, by drive number (`None`: no drive fitted).
    pub hard_discs: Vec<Option<String>>,
    /// The Econet station number, with an Econet module fitted (`None`: none).
    /// RISC OS reads it from CMOS byte 0, which is set to match.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub econet_station: Option<i64>,
    /// Configuration RISC OS is to keep, as if set with *Configure: put
    /// back at power-on, at reset and after a CMOS reset.
    pub cmos_settings: Vec<CmosSetting>,
}

fn first_version() -> i64 {
    1
}

impl Default for MachineConfiguration {
    fn default() -> Self {
        MachineConfiguration {
            version: CURRENT_VERSION,
            model: MachineModel::A3000,
            cpu: CpuType::Arm2,
            ram_kb: 2048,
            rom_paths: Vec::new(),
            cmos_path: None,
            rtc_epoch: 770_428_800,
            power_on_keys: Vec::new(),
            power_on_keys_ms: 4000,
            floppy_controller: "WD1772".into(),
            monitor: "standard".into(),
            hard_discs: Vec::new(),
            econet_station: None,
            cmos_settings: Vec::new(),
        }
    }
}

impl MachineConfiguration {
    /// A configuration for `model` with its usual processor and memory.
    pub fn for_model(model: MachineModel) -> Self {
        MachineConfiguration { model, cpu: model.default_cpu(), ram_kb: model.default_ram_kb(), ..Self::default() }
    }

    pub fn monitor_type(&self) -> MonitorType {
        MonitorType::from_name(&self.monitor).unwrap_or(MonitorType::Standard)
    }

    pub fn validate(&self) -> Result<(), MachineError> {
        let c = self;
        let model = c.model.name();
        let require = |condition: bool, message: String| {
            if condition { Ok(()) } else { Err(MachineError::BadConfiguration(message)) }
        };
        require(
            (1..=CURRENT_VERSION).contains(&c.version),
            format!("Unsupported machine configuration version {}", c.version),
        )?;
        require(!c.rom_paths.is_empty(), "No ROM images configured".into())?;
        require(c.model.ram_choices().contains(&c.ram_kb), format!("Unsupported memory size for {model}"))?;
        require(c.model.cpu_choices().contains(&c.cpu), format!("Unsupported processor for {model}"))?;
        require(
            MonitorType::from_name(&c.monitor).is_some_and(|m| c.model.monitor_choices().contains(&m)),
            format!("Unsupported monitor for {model}"),
        )?;
        require(c.hard_discs.len() <= c.model.hard_disc_slots(), format!("Too many hard discs for {model}"))?;
        require(
            c.floppy_controller == "WD1772",
            "Unsupported floppyController value; the fitted controller is selected by the machine model".into(),
        )?;
        require(
            (0..=60_000).contains(&c.power_on_keys_ms),
            "Power-on key duration must be between 0 and 60000 ms".into(),
        )?;
        require(
            c.cmos_settings.iter().all(|s| (0..=239).contains(&s.byte) && s.value & !s.mask == 0),
            "Invalid CMOS byte or mask".into(),
        )?;
        if let Some(station) = c.econet_station {
            require(
                c.model.takes_econet() && (1..=254).contains(&station),
                "Invalid Econet station for this model".into(),
            )?;
        }
        Ok(())
    }
}

// MARK: Configuration files: the same JSON object, with paths relative to
// its file. CMOS travels in a neighbouring file; ROMs and discs remain
// external references.

type FileResult<T> = Result<T, MachineError>;

fn bad<T>(why: impl Into<String>) -> FileResult<T> {
    Err(MachineError::BadConfiguration(why.into()))
}

fn read(path: &str) -> FileResult<Vec<u8>> {
    std::fs::read(path).or_else(|e| bad(format!("{path}: {e}")))
}

fn encoded(c: &MachineConfiguration) -> Vec<u8> {
    // (Through a `Value`, whose keys are in order.)
    let value = serde_json::to_value(c).unwrap_or_default();
    serde_json::to_vec_pretty(&value).unwrap_or_default()
}

/// A path in a configuration, which may be relative to its file.
fn full_path(path: &str, file: &str) -> String {
    let path = host::expanding_tilde(path);
    if path.starts_with('/') { path } else { host::join(host::parent(file), &path) }
}

pub fn load_file(file: &str) -> FileResult<MachineConfiguration> {
    let mut c: MachineConfiguration = serde_json::from_slice(&read(file)?).or_else(|e| bad(e.to_string()))?;
    c.validate()?;
    let resolve = |path: &str| -> FileResult<String> {
        if path.is_empty() {
            return bad("An image path is empty");
        }
        let p = full_path(path, file);
        if !host::exists(&p) {
            return bad(format!("File not found: {p}"));
        }
        Ok(host::standardized(&p))
    };
    c.rom_paths = c.rom_paths.iter().map(|p| resolve(p)).collect::<FileResult<_>>()?;
    c.hard_discs = c.hard_discs.iter().map(|d| d.as_deref().map(resolve).transpose()).collect::<FileResult<_>>()?;
    c.cmos_path = c.cmos_path.as_deref().map(resolve).transpose()?;
    if let Some(path) = &c.cmos_path
        && read(path)?.len() != 256
    {
        return bad("CMOS must contain exactly 256 bytes");
    }
    Ok(c)
}

/// Points a configuration file's missing ArcLibre ROMs at the releases
/// that replaced them (`replacement`, given a full path, says which),
/// rewriting the file. Returns whether it changed it.
pub fn replace_missing_roms(file: &str, replacement: impl Fn(&str) -> Option<String>) -> bool {
    let Some(mut c) = host::contents(file).and_then(|d| serde_json::from_slice::<MachineConfiguration>(&d).ok()) else {
        return false;
    };
    let mut changed = false;
    for path in &mut c.rom_paths {
        if let Some(new) = replacement(&full_path(path, file)) {
            *path = new;
            changed = true;
        }
    }
    changed && host::write(&encoded(&c), file).is_ok()
}

/// Save the current CMOS, not an old boot-time file. A unique sidecar avoids
/// overwriting a file referenced by another configuration (`unique` names
/// it). JSON is replaced last.
pub fn save_file(configuration: &MachineConfiguration, cmos: &[u8], file: &str, unique: &str) -> FileResult<()> {
    let mut c = configuration.clone();
    c.version = CURRENT_VERSION;
    c.validate()?;
    if cmos.len() != 256 {
        return bad("CMOS must contain exactly 256 bytes");
    }
    let folder = host::standardized(host::parent(file));
    let portable = |path: &str| {
        let p = host::standardized(path);
        if host::parent(&p) == folder { host::last_component(&p).to_string() } else { p }
    };
    c.rom_paths = c.rom_paths.iter().map(|p| portable(p)).collect();
    c.hard_discs = c.hard_discs.iter().map(|d| d.as_deref().map(portable)).collect();
    let sidecar_name = format!("{}-{unique}.cmos", host::without_extension(file));
    let sidecar = host::join(&folder, &sidecar_name);
    c.cmos_path = Some(sidecar_name);
    let write = |data: &[u8], path: &str| host::write(data, path).or_else(|e| bad(format!("{path}: {e}")));
    write(cmos, &sidecar)?;
    write(&encoded(&c), file).inspect_err(|_| {
        let _ = std::fs::remove_file(&sidecar);
    })
}
