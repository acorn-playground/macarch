//! The Acorn Archimedes: the whole emulator, with no window, clock, thread
//! or sound card in it. A host makes a [`machine::Machine`], runs it for so
//! many ticks of its 24 MHz master clock, and takes its frames and sound.
//!
//! Everything a machine is made of belongs to it: the CPU ([`arm::Arm2`])
//! and, beside it, the [`bus::Bus`] with everything the CPU can reach. A
//! device's methods are lent whatever else they touch, so nothing is shared
//! and a machine can be run on any thread, one at a time. Discs are the
//! exception (see `arc_media`): the host may hold one that's in a drive.
//!
//! Discs, ROMs, the assembler and disassembler, and whatever else needs no
//! machine are in the crate `arc-media`.

pub mod arm;
pub mod audio;
pub mod board;
pub mod bus;
pub mod cache;
pub mod cmos;
pub mod configuration;
pub mod debug;
#[cfg(feature = "econet")]
pub mod econet;
#[cfg(not(feature = "econet"))]
#[path = "no_econet.rs"]
pub mod econet;
pub mod embedding;
pub mod fdc765;
pub mod floppy_drive;
pub mod hd63463;
pub mod ide;
pub mod ioc;
pub mod keyboard;
pub mod launcher;
pub mod machine;
pub mod memc;
#[cfg(feature = "drive-noises")]
pub mod noise;
#[cfg(all(not(feature = "drive-noises"), feature = "synth-drive-noises"))]
#[path = "synth_noise.rs"]
pub mod noise;
#[cfg(not(any(feature = "drive-noises", feature = "synth-drive-noises")))]
#[path = "no_noise.rs"]
pub mod noise;
pub mod pointer_follower;
pub mod reports;
pub mod rewinder;
pub mod ring;
pub mod rtc;
pub mod scheduler;
pub mod screen_text;
pub mod snapshot;
pub mod state;
pub mod super_io;
pub mod vidc;
pub mod wd1772;
