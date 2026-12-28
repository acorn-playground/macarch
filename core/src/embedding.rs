//! An Archimedes for hosts that aren't the Mac app: a browser (through the
//! WebAssembly exports), a headless worker, or a native test comparing the
//! two. Everything goes in and comes out as bytes and integers: no file
//! paths, wall clocks or threads. The host decides when time passes, by
//! calling `run`.
//!
//! It's a thin layer over `Machine`: the same emulation, snapshots,
//! launcher and video the app uses.

use crate::arm::clock;
use crate::audio::BoxResampler;
use crate::configuration::MachineConfiguration;
use crate::launcher::ClassicLauncher;
use crate::machine::{Machine, StopReason};
use crate::memc::Space;
use crate::pointer_follower::{self, PointerFollower};
use arc_media::classics::Game;
use arc_media::floppy::{FloppyImage, SharedFloppy, detect};
use arc_media::hard_disc::HardDiscImage;
use arc_media::model::{CmosSetting, MachineModel, MonitorType};
use arc_media::rom::RomImage;
use std::collections::HashMap;
use std::sync::{Arc, PoisonError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    BadArgument(String),
    Rom(String),
    Configuration(String),
    Media(String),
    Snapshot(String),
}

impl Failure {
    /// Stable codes for the C ABI (negated there).
    pub fn code(&self) -> i32 {
        match self {
            Failure::BadArgument(_) => 2,
            Failure::Rom(_) => 3,
            Failure::Configuration(_) => 4,
            Failure::Media(_) => 5,
            Failure::Snapshot(_) => 6,
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Failure::BadArgument(s) => write!(f, "bad argument: {s}"),
            Failure::Rom(s) => write!(f, "ROM: {s}"),
            Failure::Configuration(s) => write!(f, "configuration: {s}"),
            Failure::Media(s) => write!(f, "disc: {s}"),
            Failure::Snapshot(s) => write!(f, "snapshot: {s}"),
        }
    }
}

impl std::error::Error for Failure {}

type Result<T> = std::result::Result<T, Failure>;

fn bad<T>(why: String) -> Result<T> {
    Err(Failure::BadArgument(why))
}

/// Largest file a host may hand over (ROMs are 2 MB, floppies 1.6 MB;
/// snapshots of a 16 MB machine compress well below this).
pub const MAX_INPUT_BYTES: usize = 32 << 20;
/// Most ticks one `run` call may cover (10 guest seconds), so a host
/// can't ask for unbounded work in one call.
pub const MAX_RUN_TICKS: u64 = 10 * clock::TICKS_PER_SECOND;
/// How often the launcher looks at the machine (the app's timer's 0.25 s).
const LAUNCHER_INTERVAL: u64 = clock::TICKS_PER_SECOND / 4;
/// Delete, held at power-on.
const DELETE: u8 = 0x34;
/// The most of the host's sound kept: about a second at 48 kHz. What's
/// beyond it the host wasn't taking.
const AUDIO_LIMIT: usize = 2 * 48_000;

/// The latest frame as RGBA8 (row-major, top row first), and which it is.
#[derive(Default)]
pub struct Picture {
    pub rgba: Vec<u8>,
    /// `u64::MAX` before the first.
    pub number: u64,
    pub width: usize,
    pub height: usize,
    pub scale_x: i64,
    pub scale_y: i64,
}

pub struct EmbeddedMachine {
    pub machine: Machine,
    pub rom: Arc<RomImage>,
    /// Every floppy the host has given, by SHA-256, so a snapshot can find
    /// its discs again.
    floppies: HashMap<String, SharedFloppy>,
    launcher: Option<ClassicLauncher>,
    launcher_due: u64,
    pub picture: Picture,
    resampler: Option<BoxResampler>,
    samples: Vec<f32>,
    /// Steers RISC OS's pointer to the host's (`follow_pointer`).
    follower: PointerFollower,
}

impl EmbeddedMachine {
    /// - `model`: a `MachineModel`'s name ("A3000", "A5000"...).
    /// - `ram_kb`: 0 for the model's usual memory.
    /// - `cmos_reset`: hold Delete at power-on, so RISC OS starts from its
    ///   default configuration (as the app does on a first boot and for a
    ///   Classic).
    /// - `rom`: a RISC OS ROM image (one file, as the app takes).
    pub fn new(model: &str, ram_kb: usize, cmos_reset: bool, rom: &[u8]) -> Result<Self> {
        if rom.len() > MAX_INPUT_BYTES {
            return bad(format!("ROM is {} bytes", rom.len()));
        }
        let Some(known) = MachineModel::from_name(model) else {
            let names: Vec<&str> = MachineModel::ALL.iter().map(|m| m.name()).collect();
            return Err(Failure::Configuration(format!("unknown model {model} (one of {})", names.join(", "))));
        };
        let rom = RomImage::build(&[rom.to_vec()], vec!["host".into()]).map_err(|e| Failure::Rom(e.to_string()))?;
        let rom = Arc::new(rom);
        let mut c = MachineConfiguration::for_model(known);
        if ram_kb != 0 {
            c.ram_kb = ram_kb;
        }
        if cmos_reset {
            c.power_on_keys = vec![DELETE];
        }
        let machine = Machine::new(c, rom.clone(), None).map_err(|e| Failure::Configuration(e.to_string()))?;
        Ok(EmbeddedMachine {
            machine,
            rom,
            floppies: HashMap::new(),
            launcher: None,
            launcher_due: 0,
            picture: Picture { number: u64::MAX, scale_x: 1, scale_y: 1, ..Picture::default() },
            resampler: None,
            samples: Vec::new(),
            follower: PointerFollower::default(),
        })
    }

    // MARK: Time

    pub fn ticks(&self) -> u64 {
        self.machine.ticks()
    }

    pub fn frame_count(&self) -> u64 {
        self.machine.bus.vidc.frame_count
    }

    /// Runs `n` ticks (24 MHz) of guest time, stepping a Classic's launcher
    /// at fixed guest times on the way (so the result doesn't depend on how
    /// the host divides time up).
    pub fn run(&mut self, n: u64) -> Result<StopReason> {
        if n > MAX_RUN_TICKS {
            return bad(format!("run of {n} ticks (at most {MAX_RUN_TICKS})"));
        }
        if !self.machine.powered_on {
            self.machine.power_on();
        }
        let target = self.machine.nominal_ticks().wrapping_add(n);
        while self.launcher.is_some() && self.launcher_due <= target {
            let reason = self.run_until(self.launcher_due);
            if reason != StopReason::Completed {
                return Ok(reason);
            }
            if let Some(launcher) = &mut self.launcher {
                launcher.step(&mut self.machine);
            }
            self.launcher_due = self.launcher_due.wrapping_add(LAUNCHER_INTERVAL);
        }
        Ok(self.run_until(target))
    }

    /// Once a frame it sees to the keyboard and the pointer follower, as
    /// the app's host does, and takes the sound.
    fn run_until(&mut self, target: u64) -> StopReason {
        let m = &mut self.machine;
        let mut run = m.begin_run(target, u64::MAX);
        loop {
            let ended = m.advance(&mut run);
            if ended.is_none() {
                m.bus.pump_keyboard();
                self.follower.frame(m);
            }
            if let Some(resampler) = &mut self.resampler {
                m.bus.vidc.audio.drain(resampler, |left, right| self.samples.extend([left, right]));
                self.samples.drain(..self.samples.len().saturating_sub(AUDIO_LIMIT));
            }
            if let Some(reason) = ended {
                return reason;
            }
        }
    }

    pub fn power_on(&mut self) {
        self.machine.power_on();
        if self.launcher.is_some() {
            self.launcher_due = self.machine.ticks().wrapping_add(LAUNCHER_INTERVAL);
        }
    }

    pub fn reset(&mut self) {
        self.machine.reset();
    }

    /// Fits a writable IDE drive (`bytes`, a raw image of 512-byte sectors)
    /// and chooses the monitor, before the first power-on. `boot` starts
    /// RISC OS from the drive; `screen_pages` is *Configure ScreenSize, 0
    /// for RISC OS's own.
    pub fn configure_ide(&mut self, bytes: &[u8], monitor: &str, boot: bool, screen_pages: i64) -> Result<()> {
        let mut c = self.machine.configuration.clone();
        let monitor = MonitorType::from_name(monitor).filter(|m| c.model.monitor_choices().contains(m));
        let Some(monitor) =
            monitor.filter(|_| !self.machine.powered_on && c.model.has_ide() && (0..=127).contains(&screen_pages))
        else {
            let why = "IDE and monitor must be configured on a compatible machine before power-on";
            return Err(Failure::Configuration(why.into()));
        };
        let disc = HardDiscImage::from_bytes(bytes.to_vec(), 512).map_err(|e| Failure::Media(e.to_string()))?;
        c.monitor = monitor.name().into();
        c.hard_discs = vec![Some(disc.path().to_string())];
        if boot {
            c.cmos_settings.extend([CmosSetting::drive(4), CmosSetting::file_system(8), CmosSetting::BOOT]);
        }
        if screen_pages > 0 {
            c.cmos_settings.push(CmosSetting::new(0x8F, 0xFF, screen_pages as u8)); // *Configure ScreenSize
        }
        let mut m = Machine::new(c, self.rom.clone(), Some(&[Some(Arc::new(disc))]))
            .map_err(|e| Failure::Configuration(e.to_string()))?;
        m.bus.vidc.audio.enabled = self.resampler.is_some();
        self.machine = m;
        self.picture.number = u64::MAX;
        Ok(())
    }

    // MARK: Input

    /// A key (`keyboard::key_named`'s codes: 0x00-0x67, mouse buttons 0x70-0x72).
    pub fn key(&mut self, code: i64, down: bool) -> Result<()> {
        if !(0..=0x72).contains(&code) {
            return bad(format!("key code {code}"));
        }
        if down {
            self.machine.key_down(code as u8)
        } else {
            self.machine.key_up(code as u8)
        }
        Ok(())
    }

    /// Mouse movement in mouse counts (up is positive y).
    pub fn mouse_move(&mut self, dx: i64, dy: i64) {
        self.machine.mouse_move(dx.clamp(-1024, 1024), dy.clamp(-1024, 1024));
    }

    /// Following the host's pointer instead of capturing it (the app's
    /// "Follow the Mac pointer"): RISC OS's pointer is steered to the spot,
    /// in frame pixels, kept inside the display area, since it can't go
    /// into the border. While RISC OS's pointer is off, as in games that
    /// draw their own, the movement (in counts, +y up) is passed on instead.
    /// `None` stops steering.
    /// Returns whether RISC OS's pointer is on and the spot was in the display
    /// area, where the host can hide its own pointer.
    pub fn follow_pointer(&mut self, spot: Option<(i64, i64)>, dx: i64, dy: i64) -> bool {
        let Some(wanted) = spot else {
            self.follower.set_target(None);
            return false;
        };
        let m = &mut self.machine;
        let within = m.current_frame().display_area.map_or(wanted, |d| {
            // (Never empty: a frame without a display area says so.)
            (wanted.0.min(d.x + d.width - 1).max(d.x), wanted.1.min(d.y + d.height - 1).max(d.y))
        });
        self.follower.set_target(Some(within));
        pointer_follower::move_by(m, dx.clamp(-1024, 1024), dy.clamp(-1024, 1024));
        within == wanted && m.bus.vidc.pointer_shown(&m.bus.memc)
    }

    /// Lets go of every key and button (the host lost focus).
    pub fn release_all_keys(&mut self) {
        for k in self.machine.bus.keyboard.held.clone() {
            self.machine.key_up(k);
        }
    }

    // MARK: Media

    /// Puts a floppy in (ADF, ADL, JFD, HFE...: the format's found from the contents).
    pub fn insert_floppy(&mut self, bytes: &[u8], drive: i64, write_protected: bool) -> Result<()> {
        let drive = drive_number(drive)?;
        let image = floppy(bytes, write_protected)?;
        self.keep(&image);
        self.machine.insert_floppy(image, drive);
        Ok(())
    }

    fn keep(&mut self, image: &SharedFloppy) {
        let digest = image.lock().unwrap_or_else(PoisonError::into_inner).sha256().to_string();
        self.floppies.insert(digest, image.clone());
    }

    pub fn eject_floppy(&mut self, drive: i64) -> Result<()> {
        self.machine.eject_floppy(drive_number(drive)?);
        Ok(())
    }

    /// A floppy's contents now, writes included.
    pub fn floppy_contents(&self, drive: i64) -> Option<Vec<u8>> {
        let drive = drive_number(drive).ok()?;
        self.machine.bus.drives[drive].image().map(|d| d.merged_image())
    }

    // MARK: Classics

    /// Starts a Classic the way the app does: `game_json` is its entry from
    /// classics.json, `discs` its floppies in order (the first goes in
    /// drive 0). Call before the first `run`, on a machine made with
    /// `cmos_reset`; the launcher then waits for the desktop, types the
    /// game's start and changes discs when the game asks.
    pub fn start_classic(&mut self, game_json: &[u8], discs: &[&[u8]]) -> Result<()> {
        let game: Game =
            serde_json::from_slice(game_json).map_err(|e| Failure::BadArgument(format!("game description: {e}")))?;
        if discs.is_empty() {
            return bad(format!("{} needs its discs", game.title));
        }
        let images = discs.iter().map(|d| floppy(d, false)).collect::<Result<Vec<_>>>()?;
        for image in &images {
            self.keep(image);
        }
        self.machine.eject_floppy(0);
        self.machine.insert_floppy(images[0].clone(), 0);
        self.launcher = Some(ClassicLauncher::new(game, images, &self.machine));
        self.launcher_due = self.machine.ticks().wrapping_add(LAUNCHER_INTERVAL);
        Ok(())
    }

    /// Whether the launcher has typed the game's start yet.
    pub fn classic_started(&self) -> bool {
        self.launcher.as_ref().is_some_and(|l| l.started)
    }

    // MARK: Video

    /// Converts the latest completed frame to RGBA, if it's new. Returns
    /// whether `picture` changed.
    pub fn update_frame(&mut self) -> bool {
        let f = &self.machine.bus.vidc.last_frame;
        let p = &mut self.picture;
        if (f.frame_number, f.width, f.height) == (p.number, p.width, p.height) {
            return false;
        }
        p.rgba.resize(f.width * f.height * 4, 0);
        for (rgba, argb) in p.rgba.chunks_exact_mut(4).zip(&f.pixels) {
            let [_, r, g, b] = argb.to_be_bytes();
            rgba.copy_from_slice(&[r, g, b, 0xFF]);
        }
        (p.number, p.width, p.height) = (f.frame_number, f.width, f.height);
        (p.scale_x, p.scale_y) = (f.scale_x, f.scale_y);
        true
    }

    /// The latest frame's FNV-1a checksum (the CLI's `frameChecksum`).
    pub fn frame_checksum(&self) -> u64 {
        self.machine.current_frame().checksum()
    }

    // MARK: Audio

    /// Sets the rate audio is resampled to (0 turns audio off).
    pub fn set_audio_rate(&mut self, rate: f64) {
        self.resampler = (rate > 0.0).then(|| BoxResampler::new(rate, 2.0));
        self.samples.clear();
        let audio = &mut self.machine.bus.vidc.audio;
        audio.clear();
        audio.enabled = rate > 0.0;
    }

    /// Interleaved stereo samples produced since the last call.
    pub fn take_audio(&mut self) -> Vec<f32> {
        std::mem::take(&mut self.samples)
    }

    // MARK: Memory

    /// Guest memory, as the debugger sees it (no side effects); unmapped
    /// bytes read as 0.
    pub fn read_memory(&self, address: u32, count: i64, logical: bool) -> Result<Vec<u8>> {
        if !(0..=1 << 20).contains(&count) {
            return bad(format!("length {count}"));
        }
        let space = if logical { Space::Logical } else { Space::Physical };
        let memc = &self.machine.bus.memc;
        Ok((0..count as u32).map(|i| memc.debug_read(address.wrapping_add(i), space).unwrap_or(0)).collect())
    }

    // MARK: Snapshots

    /// The machine's complete state (the app's .macarch-snapshot format).
    pub fn save_state(&self) -> Vec<u8> {
        self.machine.snapshot("MacArch embedding", 6)
    }

    /// Replaces the machine with one restored from `bytes`. Its floppies
    /// must be ones this machine has been given. Its hard discs stay, with
    /// what's been written to them.
    pub fn restore_state(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > MAX_INPUT_BYTES {
            return bad(format!("snapshot is {} bytes", bytes.len()));
        }
        let floppies = &self.floppies;
        let drives = self.machine.bus.hard_discs();
        let drives = drives.iter().any(Option::is_some).then_some(drives);
        let mut m = Machine::restore(bytes, self.rom.clone(), |d| floppies.get(&d.sha256).cloned(), drives)
            .map_err(|e| Failure::Snapshot(e.to_string()))?;
        m.bus.vidc.audio.enabled = self.resampler.is_some();
        self.machine = m;
        self.launcher = None;
        self.picture.number = u64::MAX;
        Ok(())
    }

    // MARK: Status

    pub fn pc(&self) -> u32 {
        self.machine.cpu.current_instruction_address
    }

    /// Text RISC OS has printed lately (VDU output).
    pub fn recent_text(&self) -> String {
        self.machine.recent_text()
    }
}

fn drive_number(drive: i64) -> Result<usize> {
    if (0..4).contains(&drive) { Ok(drive as usize) } else { bad(format!("drive {drive}")) }
}

fn floppy(bytes: &[u8], write_protected: bool) -> Result<SharedFloppy> {
    if bytes.len() > MAX_INPUT_BYTES {
        return bad(format!("disc is {} bytes", bytes.len()));
    }
    let found = detect(bytes);
    if found.geometry.is_none() && !matches!(found.format.as_str(), "JFD" | "HFE") {
        return Err(Failure::Media(format!("{}: {}", found.format, found.notes)));
    }
    let image = FloppyImage::from_bytes(bytes.to_vec(), None, write_protected);
    Ok(image.map_err(|e| Failure::Media(e.to_string()))?.into_shared())
}
