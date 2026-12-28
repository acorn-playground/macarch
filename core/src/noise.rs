//! The floppy drives' mechanical noises: the motor spinning up, running and
//! down, the head stepping and seeking.
//!
//! As MacBeeb does it, after b2 (BBCMicro.cpp's StepSound and
//! UpdateDiscDriveSound, Copyright (C) Tom Seddon, GPLv3), with MAME's
//! recordings of a 3.5" drive (CC0). The controllers announce a seek with its
//! steps and step rate, so a seek of more than one step plays MAME's seek
//! sample for that rate (b2's choice of it) for as long as the seek lasts.

use std::path::Path;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub enum Sound {
    SpinStartLoaded,
    SpinStartEmpty,
    SpinLoaded,
    SpinEmpty,
    SpinEnd,
    Step,
    Seek2ms,
    Seek6ms,
    Seek12ms,
    Seek20ms,
}

/// MAME's names for the recordings, after the drive type ("35_"), in
/// `Sound`'s order.
pub const FILE_NAMES: [&str; 10] = [
    "spin_start_loaded",
    "spin_start_empty",
    "spin_loaded",
    "spin_empty",
    "spin_end",
    "step_1_1",
    "seek_2ms",
    "seek_6ms",
    "seek_12ms",
    "seek_20ms",
];

/// A drive's samples, mono, at their own rate.
#[derive(Clone, Debug)]
pub struct DriveSounds {
    pub rate: f64,
    samples: Vec<Vec<f32>>,
}

impl DriveSounds {
    /// `samples` has one array for each `Sound`, in order; `None` if it
    /// hasn't, or one is empty.
    pub fn new(rate: f64, samples: Vec<Vec<f32>>) -> Option<DriveSounds> {
        let complete = samples.len() == FILE_NAMES.len() && samples.iter().all(|s| !s.is_empty());
        complete.then_some(DriveSounds { rate, samples })
    }

    /// One for each `Sound`, in order.
    pub fn samples(&self) -> &[Vec<f32>] {
        &self.samples
    }

    fn sample(&self, sound: Sound) -> &[f32] {
        &self.samples[sound as usize]
    }

    /// MAME's 3.5" drive recordings ("35_spin_loaded.wav" and so on) from a
    /// folder; `None` if any is missing or unreadable.
    pub fn load(folder: &Path) -> Option<DriveSounds> {
        let mut rate = 0.0;
        let mut samples = Vec::new();
        for name in FILE_NAMES {
            let wav = decode_wav(&std::fs::read(folder.join(format!("35_{name}.wav"))).ok()?)?;
            if rate != 0.0 && wav.0 != rate {
                return None;
            }
            rate = wav.0;
            samples.push(wav.1);
        }
        DriveSounds::new(rate, samples)
    }
}

/// A 16-bit PCM WAV file's rate and first channel.
pub fn decode_wav(bytes: &[u8]) -> Option<(f64, Vec<f32>)> {
    let u32_at = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap()) as usize;
    let u16_at = |i: usize| u16::from_le_bytes(bytes[i..i + 2].try_into().unwrap()) as usize;
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let (mut rate, mut channels, mut bits) = (0, 0, 0);
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let size = u32_at(at + 4);
        let body = at + 8;
        if body + size > bytes.len() {
            return None;
        }
        if &bytes[at..at + 4] == b"fmt " && size >= 16 {
            if u16_at(body) != 1 {
                return None; // not PCM
            }
            channels = u16_at(body + 2);
            rate = u32_at(body + 4);
            bits = u16_at(body + 14);
        } else if &bytes[at..at + 4] == b"data" {
            if bits != 16 || channels == 0 || rate == 0 {
                return None;
            }
            let samples = bytes[body..body + size]
                .chunks_exact(2 * channels)
                .map(|f| i16::from_le_bytes([f[0], f[1]]) as f32 / 32768.0)
                .collect();
            return Some((rate as f64, samples));
        }
        at = body + size + (size & 1);
    }
    None
}

/// What a floppy controller tells the drives' noises.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DriveEvent {
    StartSpinning,
    StopSpinning,
    /// The head starts moving `steps` tracks, a step every `step_ms`.
    SeekStart {
        steps: i64,
        step_ms: i64,
    },
    /// The head's stopped.
    SeekEnd,
}

/// A sample playing from `position` (in the sample's frames), until `end`.
#[derive(Clone, Copy)]
struct Voice {
    sound: Sound,
    position: f64,
    end: f64,
}

impl Voice {
    fn new(sound: Sound) -> Voice {
        Voice { sound, position: 0.0, end: f64::INFINITY }
    }

    /// The level now; moves on by `step` frames.
    fn play(&mut self, samples: &[f32], step: f64) -> f32 {
        let level = samples[(self.position as usize).min(samples.len() - 1)];
        self.position += step;
        level
    }
}

/// One drive's noises.
#[derive(Clone, Copy, Default)]
struct DriveNoise {
    spin: Option<Voice>,
    /// A step or a seek.
    head: Option<Voice>,
}

impl DriveNoise {
    fn is_quiet(&self) -> bool {
        self.spin.is_none() && self.head.is_none()
    }

    fn event(&mut self, event: DriveEvent, has_disc: bool, sounds: &DriveSounds) {
        match event {
            DriveEvent::StartSpinning => {
                self.spin = Some(Voice::new(if has_disc { Sound::SpinStartLoaded } else { Sound::SpinStartEmpty }));
            }
            DriveEvent::StopSpinning => {
                if self.spin.is_some() {
                    self.spin = Some(Voice::new(Sound::SpinEnd));
                }
            }
            DriveEvent::SeekStart { steps, step_ms } => match steps.abs() {
                0 => {}
                1 => self.head = Some(Voice::new(Sound::Step)),
                steps => {
                    // b2's choice of sample for the step rate.
                    let sound = match step_ms {
                        17.. => Sound::Seek20ms,
                        10.. => Sound::Seek12ms,
                        4.. => Sound::Seek6ms,
                        _ => Sound::Seek2ms,
                    };
                    let length = sounds.sample(sound).len() as f64;
                    let end = length.min((steps * step_ms) as f64 / 1000.0 * sounds.rate);
                    self.head = Some(Voice { end, ..Voice::new(sound) });
                }
            },
            DriveEvent::SeekEnd => {
                // The head's stopped, perhaps short of where it was going.
                if let Some(seek) = self.head.as_mut().filter(|v| v.sound != Sound::Step) {
                    seek.end = seek.end.min(seek.position);
                }
            }
        }
    }

    /// The next output sample: `step` frames of the samples' own rate.
    fn next(&mut self, sounds: &DriveSounds, step: f64) -> f32 {
        let mut level = 0.0;
        if let Some(voice) = &mut self.spin {
            let samples = sounds.sample(voice.sound);
            level += voice.play(samples, step);
            let length = samples.len() as f64;
            if voice.position >= length {
                let sound = match voice.sound {
                    Sound::SpinStartLoaded | Sound::SpinLoaded => Some(Sound::SpinLoaded),
                    Sound::SpinStartEmpty | Sound::SpinEmpty => Some(Sound::SpinEmpty),
                    _ => None,
                };
                self.spin = sound.map(|s| Voice { position: voice.position - length, ..Voice::new(s) });
            }
        }
        if let Some(voice) = &mut self.head {
            let samples = sounds.sample(voice.sound);
            level += voice.play(samples, step);
            if voice.position >= voice.end.min(samples.len() as f64) {
                self.head = None;
            }
        }
        level
    }
}

/// The four floppy drives' noises together, mixed into VIDC's sound.
#[derive(Default)]
pub struct DriveNoises {
    sounds: Option<Arc<DriveSounds>>,
    drives: [DriveNoise; 4],
}

impl DriveNoises {
    // As MacBeeb has them: the recordings are quiet (the motor at about
    // 0.003 of full scale), a seek's peaks then about half of it.
    const GAIN: f32 = 4.0;

    pub fn sounds(&self) -> Option<&Arc<DriveSounds>> {
        self.sounds.as_ref()
    }

    /// The recordings to play; `None` for silent drives.
    pub fn set_sounds(&mut self, sounds: Option<Arc<DriveSounds>>) {
        self.sounds = sounds;
        self.drives = Default::default();
    }

    pub fn is_quiet(&self) -> bool {
        self.sounds.is_none() || self.drives.iter().all(DriveNoise::is_quiet)
    }

    pub fn event(&mut self, drive: usize, event: DriveEvent, has_disc: bool) {
        if let (Some(sounds), Some(drive)) = (&self.sounds, self.drives.get_mut(drive)) {
            drive.event(event, has_disc, sounds);
        }
    }

    /// The next sample, at `rate` samples a second.
    pub fn next(&mut self, rate: f64) -> f32 {
        let Some(sounds) = &self.sounds else { return 0.0 };
        let step = sounds.rate / rate;
        let mut level = 0.0;
        for drive in self.drives.iter_mut().filter(|d| !d.is_quiet()) {
            level += drive.next(sounds, step);
        }
        level * Self::GAIN
    }
}
