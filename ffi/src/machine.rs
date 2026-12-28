//! A machine, and what works on one: the rewinder, the launcher and the
//! pointer follower.

use crate::discs::{ArcFloppy, share, share_list};
use crate::wire::{self, Blob, Configuration, Fault, Json, Maybe, WireRom};
use crate::{Answer, ArcReply, Args, answer, debugger, done, give, maybe, slice, string, unknown};
use arc_core::arm::{Mode, PC_MASK};
use arc_core::audio::{BoxResampler, Samples};
use arc_core::launcher::{ClassicLauncher, LaunchEvent};
use arc_core::machine::{InputAction, InputEvent, Machine, Run, StopReason};
use arc_core::memc::Space;
use arc_core::noise::DriveSounds;
use arc_core::pointer_follower::{self, PointerFollower};
use arc_core::rewinder::{self, Rewinder};
use arc_core::ring::RingBuffer;
use arc_media::classics::Game;
use arc_media::hard_disc::HardDiscImage;
use arc_media::rom::RomImage;
use serde::{Deserialize, Serialize};
use std::ffi::c_char;
use std::sync::Arc;

// MARK: Making one

/// From a configuration and a ROM, with these hard discs already open (or,
/// if `hard_discs` is null, the configuration's).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_new(
    args: *const u8,
    count: usize,
    hard_discs: *const *const HardDiscImage,
    hard_disc_count: usize,
    fault: *mut ArcReply,
) -> *mut Machine {
    let make = || {
        let (configuration, rom): (Configuration, WireRom) = Args(unsafe { slice(args, count) }).get()?;
        let open = (!hard_discs.is_null()).then(|| unsafe { share_list(hard_discs, hard_disc_count) });
        Ok(Machine::new(configuration.0, Arc::new(rom.into()), open.as_deref())?)
    };
    unsafe { give(make(), fault) }
}

/// From a configuration, whose ROM and discs are read from their files.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_open(args: *const u8, count: usize, fault: *mut ArcReply) -> *mut Machine {
    let make = || {
        let (configuration,): (Configuration,) = Args(unsafe { slice(args, count) }).get()?;
        Ok(Machine::from_files(configuration.0)?)
    };
    unsafe { give(make(), fault) }
}

/// From a snapshot. `args` are the snapshot, the ROM and the drives that
/// `floppies` are for.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_restore(
    args: *const u8,
    count: usize,
    floppies: *const *const ArcFloppy,
    hard_discs: *const *const HardDiscImage,
    hard_disc_count: usize,
    fault: *mut ArcReply,
) -> *mut Machine {
    let make = || {
        let (data, rom, drives): (Blob, WireRom, Vec<usize>) = Args(unsafe { slice(args, count) }).get()?;
        let floppies = unsafe { share_list(floppies, drives.len()) };
        let disc = |drive| drives.iter().position(|d| *d == drive).and_then(|i| floppies[i].clone());
        let open = (!hard_discs.is_null()).then(|| unsafe { share_list(hard_discs, hard_disc_count) });
        let rom: RomImage = rom.into();
        Ok(Machine::restore(&data.0, Arc::new(rom), |media| disc(media.drive), open.as_deref())?)
    };
    unsafe { give(make(), fault) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_free(m: *mut Machine) {
    drop(unsafe { Box::from_raw(m) });
}

// MARK: Running

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_begin_run(m: *mut Machine, target: u64, max_instructions: u64) -> Run {
    unsafe { &mut *m }.begin_run(target, max_instructions)
}

/// Runs on: -1 when a frame's been completed (call it again), or why the run
/// has ended.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_advance(m: *mut Machine, run: *mut Run) -> i32 {
    unsafe { &mut *m }.advance(unsafe { &mut *run }).map_or(-1, |reason| reason as i32)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_power_on(m: *mut Machine) {
    unsafe { &mut *m }.power_on();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_reset(m: *mut Machine) {
    unsafe { &mut *m }.reset();
}

/// Where a machine is, for what's asked often.
/// MEMC's settings, and the sizes of what it drives.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MemcRegisters {
    ram_size: usize,
    rom_size: usize,
    page_size_code: u32,
    rom_overlay: bool,
    video_dma: bool,
    sound_dma: bool,
    vinit: u32,
    vstart: u32,
    vend: u32,
    cinit: u32,
    sstart: u32,
    send_next: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_enabled: Option<bool>,
}

#[repr(C)]
pub struct ArcStatus {
    ticks: u64,
    nominal_ticks: u64,
    frame_count: u64,
    /// The debugger's, and whether it's holding the machine.
    stop_count: u64,
    keyboard_polls: u64,
    reset_count: i64,
    raster: i64,
    pending_input: usize,
    powered_on: bool,
    stopped: bool,
    has_debugger: bool,
    discs_busy: bool,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_status(m: *const Machine) -> ArcStatus {
    let m = unsafe { &*m };
    ArcStatus {
        ticks: m.ticks(),
        nominal_ticks: m.nominal_ticks(),
        frame_count: m.bus.vidc.frame_count,
        stop_count: m.debugger_if_created().map_or(0, |d| d.stop_count),
        keyboard_polls: m.bus.swis.keyboard_polls,
        reset_count: m.reset_count,
        raster: m.bus.vidc.raster,
        pending_input: m.pending_input_events(),
        powered_on: m.powered_on,
        stopped: m.is_stopped_by_debugger(),
        has_debugger: m.debugger_if_created().is_some(),
        discs_busy: m.discs_busy(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_ticks(m: *const Machine) -> u64 {
    unsafe { &*m }.ticks()
}

// MARK: The CPU

#[repr(C)]
pub struct ArcCpu {
    r: [u32; 16],
    pc: u32,
    psr: u32,
    current_instruction_address: u32,
    instruction_count: u64,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_cpu(m: *const Machine) -> ArcCpu {
    let cpu = &unsafe { &*m }.cpu;
    ArcCpu {
        r: cpu.r,
        pc: cpu.pc,
        psr: cpu.psr,
        current_instruction_address: cpu.current_instruction_address,
        instruction_count: cpu.instruction_count,
    }
}

/// Sets R0 to R14, or R15 (16: only its PC, 17: its flags and mode).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_set_register(m: *mut Machine, n: usize, value: u32) {
    let m = unsafe { &mut *m };
    let value = match n {
        0..=15 => value,
        16 => value & PC_MASK | m.cpu.psr,
        _ => value & !PC_MASK | m.cpu.pc & PC_MASK,
    };
    m.cpu.set_register(&mut m.bus, n.min(15), value);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_banked_registers(m: *const Machine, mode: u32, out: *mut u32) {
    let registers = unsafe { &*m }.cpu.banked_registers(Mode::from_bits(mode));
    unsafe { out.copy_from(registers.as_ptr(), registers.len()) }
}

// MARK: Memory

fn space(logical: bool) -> Space {
    if logical { Space::Logical } else { Space::Physical }
}

/// A byte as the debugger sees it, or -1 where there isn't one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_peek(m: *const Machine, address: u32, logical: bool) -> i32 {
    unsafe { &*m }.bus.memc.debug_read(address, space(logical)).map_or(-1, i32::from)
}

/// A word, or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_peek_word(m: *const Machine, address: u32, logical: bool) -> i64 {
    unsafe { &*m }.bus.memc.debug_read_word(address, space(logical)).map_or(-1, i64::from)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_poke(m: *mut Machine, address: u32, value: u8, logical: bool) -> bool {
    unsafe { &mut *m }.bus.memc.debug_write(address, value, space(logical))
}

/// The physical address behind a logical one, or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_translate(m: *const Machine, address: u32) -> i64 {
    unsafe { &*m }.bus.memc.debug_translate(address).map_or(-1, i64::from)
}

// MARK: Picture and sound

/// The latest complete frame. Its pixels are the machine's until it runs again.
#[repr(C)]
pub struct ArcFrame {
    pixels: *const u32,
    width: usize,
    height: usize,
    number: u64,
    scale_x: i64,
    scale_y: i64,
    pixel_clock_mhz: i64,
    bits_per_pixel: i64,
    has_display: bool,
    display_x: i64,
    display_y: i64,
    display_width: i64,
    display_height: i64,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_frame(m: *const Machine) -> ArcFrame {
    let f = unsafe { &*m }.current_frame();
    let area = f.display_area.as_ref();
    ArcFrame {
        pixels: f.pixels.as_ptr(),
        width: f.width,
        height: f.height,
        number: f.frame_number,
        scale_x: f.scale_x,
        scale_y: f.scale_y,
        pixel_clock_mhz: f.pixel_clock_mhz,
        bits_per_pixel: f.bits_per_pixel,
        has_display: area.is_some(),
        display_x: area.map_or(0, |a| a.x),
        display_y: area.map_or(0, |a| a.y),
        display_width: area.map_or(0, |a| a.width),
        display_height: area.map_or(0, |a| a.height),
    }
}

/// The latest complete frame's checksum, without copying it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_frame_checksum(m: *const Machine) -> u64 {
    unsafe { &*m }.current_frame().checksum()
}

/// The checksum of a frame of these pixels.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_frame_checksum(pixels: *const u32, count: usize, width: usize, height: usize) -> u64 {
    let pixels = if count == 0 { &[] } else { unsafe { std::slice::from_raw_parts(pixels, count) } };
    arc_core::vidc::picture_checksum(width, height, pixels)
}

/// Keeps what VIDC plays for `arc_machine_sound` (or stops keeping it).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_listen(m: *mut Machine, on: bool) {
    let audio = &mut unsafe { &mut *m }.bus.vidc.audio;
    audio.enabled = on;
    audio.clear();
}

/// What's been played since `arc_machine_sound_taken`: pairs of left and
/// right samples, in runs at one rate. The machine's until it runs again.
#[repr(C)]
pub struct ArcSound {
    samples: *const [f32; 2],
    count: usize,
    runs: *const Samples,
    run_count: usize,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_sound(m: *const Machine) -> ArcSound {
    let audio = &unsafe { &*m }.bus.vidc.audio;
    ArcSound {
        samples: audio.samples.as_ptr(),
        count: audio.samples.len(),
        runs: audio.runs.as_ptr(),
        run_count: audio.runs.len(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_sound_taken(m: *mut Machine) {
    unsafe { &mut *m }.bus.vidc.audio.clear();
}

/// Resamples a guest sample to the host's rate: see `BoxResampler`. Answers
/// how many pairs of samples went into `out`, which has room for `room` of
/// them (output_rate / input_rate + 1 is always enough).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_resample(
    r: *mut BoxResampler,
    left: f32,
    right: f32,
    input_rate: f64,
    out: *mut [f32; 2],
    room: usize,
) -> usize {
    let mut n = 0;
    unsafe { &mut *r }.push(left, right, input_rate, |l, r| {
        if n < room {
            unsafe { out.add(n).write([l, r]) };
            n += 1;
        }
    });
    n
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_resampler_new(output_rate: f64, gain: f32) -> *mut BoxResampler {
    Box::into_raw(Box::new(BoxResampler::new(output_rate, gain)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_resampler_copy(r: *const BoxResampler) -> *mut BoxResampler {
    Box::into_raw(Box::new(unsafe { &*r }.clone()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_resampler_set_gain(r: *mut BoxResampler, gain: f32) {
    unsafe { (*r).gain = gain }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_resampler_free(r: *mut BoxResampler) {
    drop(unsafe { Box::from_raw(r) });
}

// MARK: Input

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_key(m: *mut Machine, code: u8, down: bool) {
    let m = unsafe { &mut *m };
    if down { m.key_down(code) } else { m.key_up(code) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_mouse(m: *mut Machine, dx: i64, dy: i64) {
    unsafe { &mut *m }.mouse_move(dx, dy);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_release_keys(m: *mut Machine) {
    unsafe { &mut *m }.bus.keyboard.release_all();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_pump_keyboard(m: *mut Machine) {
    unsafe { &mut *m }.bus.pump_keyboard();
}

/// Where RISC OS's pointer is in the frame, and its hotspot, and whether it's on.
#[repr(C)]
pub struct ArcPointer {
    x: i64,
    y: i64,
    hotspot_x: i64,
    hotspot_y: i64,
    shown: bool,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_pointer(m: *const Machine) -> ArcPointer {
    let b = &unsafe { &*m }.bus;
    let ((x, y), (hotspot_x, hotspot_y)) = (b.vidc.pointer_position(), b.vidc.pointer_hotspot(&b.memc));
    ArcPointer { x, y, hotspot_x, hotspot_y, shown: b.vidc.pointer_shown(&b.memc) }
}

// MARK: Discs

/// The disc in a drive (the machine's reference: retain it to keep it).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_floppy(m: *const Machine, drive: usize) -> *const ArcFloppy {
    let disc = unsafe { &*m }.bus.drives.get(drive).and_then(|d| d.disc());
    disc.map_or(std::ptr::null(), Arc::as_ptr)
}

/// Puts a disc in a drive, or takes it out (null); `log` says whether the
/// machine's log mentions it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_set_floppy(m: *mut Machine, disc: *const ArcFloppy, drive: usize, log: bool) {
    let m = unsafe { &mut *m };
    if drive >= m.bus.drives.len() {
        return;
    }
    let disc = (!disc.is_null()).then(|| unsafe { share(disc) });
    match (disc, log) {
        (Some(disc), true) => m.insert_floppy(disc, drive),
        (None, true) => m.eject_floppy(drive),
        (disc, false) => m.set_floppy(disc, drive),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_hard_disc_count(m: *const Machine) -> usize {
    unsafe { &*m }.bus.hard_discs().len()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_hard_disc(m: *const Machine, drive: usize) -> *const HardDiscImage {
    let disc = unsafe { &*m }.bus.hard_discs().get(drive).and_then(Option::as_ref);
    disc.map_or(std::ptr::null(), Arc::as_ptr)
}

// MARK: Everything else

/// A scheduled input: 0 a key down, 1 a key up, 2 a mouse movement.
#[derive(Serialize, Deserialize)]
struct WireInput(u64, u8, i64, i64);

impl From<WireInput> for InputEvent {
    fn from(WireInput(tick, kind, a, b): WireInput) -> Self {
        let action = match kind {
            0 => InputAction::KeyDown(a as u8),
            1 => InputAction::KeyUp(a as u8),
            _ => InputAction::MouseMove(a, b),
        };
        InputEvent { tick, action }
    }
}

/// A log's items, oldest first, and how many there have ever been.
fn log<T, U: Serialize>(r: &RingBuffer<T>, item: impl Fn(&T) -> U) -> Answer {
    answer((r.iter().map(item).collect::<Vec<_>>(), r.total_appended))
}

fn machine_call(m: &mut Machine, name: &str, args: Args) -> Answer {
    if let Some(name) = name.strip_prefix("debugger.") {
        return debugger::call(m, name, args);
    }
    let drive = |args: Args| args.get::<(usize,)>().map(|a| a.0.min(3));
    match name {
        "configuration" => answer(Json(&m.configuration)),
        "schedule" => {
            let (event,): (WireInput,) = args.get()?;
            m.schedule(event.into());
            done()
        }
        "scheduleTyping" => {
            let (text, at, interval): (String, Maybe<u64>, u64) = args.get()?;
            m.schedule_typing(&text, at.0, interval);
            done()
        }
        "insideBlockingRead" => maybe(m.inside_blocking_read()),
        "blockingReadIsWimp" => answer(m.bus.swis.blocking_read_is_wimp()),
        "floppyIsIdle" => {
            let (seconds,): (f64,) = args.get()?;
            answer(m.floppy_is_idle(seconds))
        }
        "noteFloppyChanged" => {
            m.note_floppy_changed(drive(args)?);
            done()
        }
        "headTracks" => answer(m.bus.drives.iter().map(|d| (d.head_track, d.disc_changed)).collect::<Vec<_>>()),
        "lights" => {
            let l = m.lights();
            answer((l.caps_lock, l.num_lock, l.scroll_lock, l.drive))
        }
        "driveSounds" => {
            let (sounds,): (Maybe<(f64, Vec<wire::Samples>)>,) = args.get()?;
            let sounds = sounds
                .0
                .and_then(|(rate, samples)| DriveSounds::new(rate, samples.into_iter().map(|s| s.0).collect()))
                .map(Arc::new);
            m.bus.board.noises.set_sounds(sounds);
            done()
        }

        // CMOS
        "cmos" => answer(Blob(m.cmos().to_vec())),
        "loadCMOS" => {
            let (data,): (Blob,) = args.get()?;
            m.load_cmos(&data.0);
            done()
        }
        "configuredHardDiscs" => answer(m.bus.configured_hard_discs()),
        "configuredDrive" => answer(m.bus.configured_drive()),

        // Snapshots
        "snapshot" => {
            let (created_by, level): (String, u32) = args.get()?;
            answer(Blob(m.snapshot(&created_by, level)))
        }
        "sections" => answer(m.state_sections().into_iter().map(|(tag, bytes)| (tag, Blob(bytes))).collect::<Vec<_>>()),

        // Reports
        "status" => answer(m.status()),
        "timerLatches" => answer(m.bus.board.ioc.timers.each_ref().map(|t| t.latch)),
        "floppyController" => {
            let fdc = &m.bus.fdc;
            answer((fdc.status, fdc.command.name(), fdc.command_count))
        }
        "floppyStatus" => answer(m.floppy_status()),
        "registerDump" => {
            let (banked,): (bool,) = args.get()?;
            answer(m.register_dump(banked))
        }
        "disassemble" => {
            let (address, count): (u32, u32) = args.get()?;
            answer(m.disassemble(address, count))
        }
        "diagnostics" => answer(m.diagnostics()),
        "hardware" => answer(m.hardware_state()),
        "screenText" => answer(m.screen_text()),
        "screenAddress" => {
            let (x, y): (i64, i64) = args.get()?;
            answer(m.screen_address(x, y))
        }
        "recentText" => answer(m.recent_text()),
        "exceptions" => {
            let last = m.cpu.last_exception.map(|e| (e.vector as u32, e.address, e.instruction_count));
            answer((m.cpu.exception_counts.to_vec(), last.into_iter().collect::<Vec<_>>()))
        }

        // The SWIs it's called
        "recordSWIs" => {
            let (on,): (bool,) = args.get()?;
            m.bus.swis.recording = on;
            done()
        }
        "swiCounts" => answer(m.bus.swis.counts.iter().collect::<Vec<_>>()),
        "clearSWICounts" => {
            m.bus.swis.counts.clear();
            done()
        }
        "swiFilter" => answer(m.bus.swis.filter.iter().collect::<Vec<_>>()),
        "setSWIFilter" => {
            let (numbers,): (Vec<u32>,) = args.get()?;
            m.bus.swis.filter = numbers.into_iter().collect();
            done()
        }
        "swiLog" => log(&m.bus.swis.log, String::clone),
        "textOutput" => {
            let text = &m.bus.swis.text;
            answer((Blob(text.iter().copied().collect()), text.total_appended))
        }

        // Logs
        "deviceLog" => log(&m.bus.board.log, String::clone),
        "floppyTrace" => log(&m.bus.fdc.trace, |e| (e.tick, e.pc, e.text.clone())),
        "camLog" => log(&m.bus.memc.cam_log, ToString::to_string),
        "memcRegisters" => {
            let memc = &m.bus.memc;
            answer(MemcRegisters {
                ram_size: memc.ram_size(),
                rom_size: memc.rom().len(),
                page_size_code: memc.page_size_code,
                rom_overlay: memc.rom_overlay,
                video_dma: memc.video_dma_enabled,
                sound_dma: memc.sound_dma_enabled,
                vinit: memc.vinit,
                vstart: memc.vstart,
                vend: memc.vend,
                cinit: memc.cinit,
                sstart: memc.sstart,
                send_next: memc.send_next,
                cache_enabled: memc.cache.as_ref().map(|c| c.enabled()),
            })
        }
        "processor" => answer((m.cpu.exception_counts, m.cpu.has_swp, m.bus.memc.cache.is_some())),
        "mappedPages" => answer(m.bus.memc.mapped_pages()),
        "watchPage" => {
            let (page,): (Maybe<u32>,) = args.get()?;
            m.bus.memc.watched_page = page.0;
            done()
        }
        "pageWatchLog" => answer(&m.bus.memc.page_watch_log),
        "watchLogical" => {
            let (range,): (Maybe<(u32, u32)>,) = args.get()?;
            m.watch_logical = range.0;
            done()
        }
        "writeWatch" => {
            let (range,): (Maybe<(u32, u32)>,) = args.get()?;
            m.bus.memc.write_watch = range.0;
            done()
        }
        "takeWatchHits" => {
            let hits = std::mem::take(&mut m.bus.memc.watch_hits);
            answer(hits.iter().map(|h| (h.tick, h.pc, h.address, h.value)).collect::<Vec<_>>())
        }
        "keepRegisterLog" => {
            // How many entries, and whether to put the IOC's events in too.
            let (capacity, ioc): (Maybe<usize>, bool) = args.get()?;
            m.bus.vidc.register_log = capacity.0.map(RingBuffer::new);
            m.bus.board.ioc_trace = ioc.then(Vec::new);
            done()
        }
        "registerLog" => {
            m.bus.vidc.log_ioc_events(&mut m.bus.board);
            match &m.bus.vidc.register_log {
                Some(r) => answer(r.iter().collect::<Vec<_>>()),
                None => maybe(None::<()>),
            }
        }
        "timing" => {
            // (Not a map: its names are for people, in order.)
            answer(m.bus.vidc.timing_summary())
        }
        "sound" => {
            let v = &m.bus.vidc;
            answer((v.sound_bytes_output, v.sound_bytes_non_silent, v.sound_hash as i64))
        }
        "video" => answer((m.bus.vidc.bits_per_pixel(), m.bus.vidc.pixel_clock_mhz())),
        "heldKeys" => answer(m.bus.keyboard.held.iter().collect::<Vec<_>>()),

        // Econet
        "econetReport" => maybe(m.bus.econet.as_ref().map(|e| e.status_report())),
        _ => unknown(name),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_call(
    m: *mut Machine,
    name: *const c_char,
    args: *const u8,
    count: usize,
) -> ArcReply {
    unsafe { machine_call(&mut *m, &string(name), Args(slice(args, count))) }.into()
}

// MARK: The rewinder

#[unsafe(no_mangle)]
pub extern "C" fn arc_rewinder_new(interval_seconds: f64, capacity: usize) -> *mut Rewinder {
    Box::into_raw(Box::new(Rewinder::new(interval_seconds, capacity)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_rewinder_free(r: *mut Rewinder) {
    drop(unsafe { Box::from_raw(r) });
}

/// Records the machine's live inputs from now on (and takes in those it has).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_rewinder_attach(r: *mut Rewinder, m: *mut Machine) {
    unsafe { (*r).collect(&mut *m) }
}

/// Takes a point, if one's due or `now`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_rewinder_capture(r: *mut Rewinder, m: *mut Machine, now: bool) {
    let (r, m) = unsafe { (&mut *r, &mut *m) };
    if now { r.capture(m) } else { r.capture_if_due(m) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_rewinder_reset(r: *mut Rewinder) {
    unsafe { &mut *r }.reset();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_rewinder_count(r: *const Rewinder) -> usize {
    unsafe { &*r }.points.len()
}

#[repr(C)]
pub struct ArcPoint {
    ticks: u64,
    instructions: u64,
    /// arc_rewinder_thumbnail_width by _height pixels, the rewinder's.
    thumbnail: *const u32,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_rewinder_point(r: *const Rewinder, i: usize) -> ArcPoint {
    match unsafe { &*r }.points.get(i) {
        Some(p) => ArcPoint { ticks: p.ticks, instructions: p.instructions, thumbnail: p.thumbnail.as_ptr() },
        None => ArcPoint { ticks: 0, instructions: 0, thumbnail: std::ptr::null() },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_rewinder_thumbnail_width() -> usize {
    rewinder::THUMBNAIL_WIDTH
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_rewinder_thumbnail_height() -> usize {
    rewinder::THUMBNAIL_HEIGHT
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_rewinder_hard_disc_changed(r: *const Rewinder, ticks: u64, m: *const Machine) -> bool {
    unsafe { (*r).hard_disc_changed(ticks, &*m) }
}

/// Hands over a machine there may not be (null, and no fault).
unsafe fn give_machine(made: Result<Option<Machine>, Fault>, fault: *mut ArcReply) -> *mut Machine {
    match made.transpose() {
        Some(made) => unsafe { give(made, fault) },
        None => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_rewinder_machine_at(
    r: *mut Rewinder,
    ticks: u64,
    m: *mut Machine,
    fault: *mut ArcReply,
) -> *mut Machine {
    unsafe { give_machine((*r).machine_at(ticks, &mut *m).map_err(Fault::from), fault) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_rewinder_machine_at_instruction(
    r: *mut Rewinder,
    n: u64,
    ticks: u64,
    m: *mut Machine,
    fault: *mut ArcReply,
) -> *mut Machine {
    unsafe { give_machine((*r).machine_at_instruction(n, ticks, &mut *m).map_err(Fault::from), fault) }
}

// MARK: The pointer follower

#[unsafe(no_mangle)]
pub extern "C" fn arc_follower_new() -> *mut PointerFollower {
    Box::into_raw(Box::default())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_follower_free(f: *mut PointerFollower) {
    drop(unsafe { Box::from_raw(f) });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_follower_set_target(f: *mut PointerFollower, active: bool, x: i64, y: i64) {
    unsafe { &mut *f }.set_target(active.then_some((x, y)));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_follower_frame(f: *mut PointerFollower, m: *mut Machine) {
    unsafe { (*f).frame(&mut *m) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_follower_move_by(m: *mut Machine, dx: i64, dy: i64) {
    pointer_follower::move_by(unsafe { &mut *m }, dx, dy);
}

// MARK: The launcher

/// `args`: the game's entry, as JSON.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_launcher_new(
    args: *const u8,
    count: usize,
    floppies: *const *const ArcFloppy,
    floppy_count: usize,
    m: *const Machine,
    fault: *mut ArcReply,
) -> *mut ClassicLauncher {
    let make = || {
        let (game,): (Json<Game>,) = Args(unsafe { slice(args, count) }).get()?;
        let floppies = unsafe { share_list(floppies, floppy_count) }.into_iter().flatten().collect();
        Ok(ClassicLauncher::new(game.0, floppies, unsafe { &*m }))
    };
    unsafe { give(make(), fault) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_launcher_free(l: *mut ClassicLauncher) {
    drop(unsafe { Box::from_raw(l) });
}

/// -1 nothing, -2 the start's been typed, -3 its icon's been clicked, or the
/// disc that's gone in.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_launcher_step(l: *mut ClassicLauncher, m: *mut Machine) -> i64 {
    match unsafe { (*l).step(&mut *m) } {
        None => -1,
        Some(LaunchEvent::Started) => -2,
        Some(LaunchEvent::ClickedIconBar) => -3,
        Some(LaunchEvent::Inserted(i)) => i as i64,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_launcher_insert(l: *mut ClassicLauncher, index: usize, m: *mut Machine) {
    unsafe { (*l).insert(index, &mut *m) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_launcher_started(l: *const ClassicLauncher) -> bool {
    unsafe { &*l }.started
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_launcher_current_disc(l: *const ClassicLauncher) -> usize {
    unsafe { &*l }.current_disc
}

// The Swift side has these as structs with the same fields (include/arc.h).
const _: () = assert!(std::mem::size_of::<StopReason>() == 4 && std::mem::size_of::<Samples>() == 16);
