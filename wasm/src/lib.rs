//! The WebAssembly ABI: flat functions over integers and linear-memory
//! buffers, so any host (a browser, a Worker, Node, workerd) can drive a
//! machine without bindings. Documented in docs/wasm.md; web/src/arc-wasm.ts
//! wraps it.
//!
//! Conventions:
//! - Machines are opaque handles (positive `i32`s). An unknown handle is
//!   error -1, never a trap.
//! - Calls that can fail return 0 (or a positive value) on success and a
//!   negative error code on failure; `arc_error_ptr/len` then holds a UTF-8
//!   message, valid until the next failing call.
//! - Input bytes: the host gets a buffer from `arc_alloc`, fills it, passes
//!   pointer and length, and frees it with `arc_free` afterwards (the callee
//!   copies what it keeps).
//! - Output bytes (snapshots, memory, audio, floppy contents) go in one
//!   module-owned result buffer, `arc_result_ptr/len`, valid until the next
//!   call that produces output. The frame buffer is per machine and valid
//!   until the next `arc_frame_update` or `arc_release` of that machine.

use arc_core::arm::clock;
use arc_core::embedding::{EmbeddedMachine, Failure, MAX_INPUT_BYTES};
use arc_core::machine::StopReason;
use std::alloc::{Layout, alloc, dealloc};
use std::cell::RefCell;
use std::collections::HashMap;

/// Bumped when a signature or meaning changes.
const ABI_VERSION: i32 = 1;
const BAD_HANDLE: i32 = -1;

#[derive(Default)]
struct Module {
    machines: HashMap<i32, EmbeddedMachine>,
    last_handle: i32,
    error: String,
    result: Vec<u8>,
    audio: Vec<f32>,
}

impl Module {
    fn fail(&mut self, code: i32, message: String) -> i32 {
        self.error = message;
        code
    }

    fn failure(&mut self, f: Failure) -> i32 {
        self.fail(-f.code(), f.to_string())
    }
}

thread_local! {
    static MODULE: RefCell<Module> = RefCell::default();
}

fn module<T>(f: impl FnOnce(&mut Module) -> T) -> T {
    MODULE.with_borrow_mut(f)
}

/// A machine, if there is one, for calls that don't fail.
fn look<T>(h: i32, absent: T, f: impl FnOnce(&EmbeddedMachine) -> T) -> T {
    module(|m| m.machines.get(&h).map_or(absent, f))
}

fn with(h: i32, f: impl FnOnce(&mut EmbeddedMachine) -> Result<i32, Failure>) -> i32 {
    module(|m| match m.machines.get_mut(&h).map(f) {
        Some(Ok(value)) => value,
        Some(Err(failure)) => m.failure(failure),
        None => m.fail(BAD_HANDLE, format!("no machine {h}")),
    })
}

/// Puts what `f` makes in the result buffer; returns its length.
fn give(h: i32, f: impl FnOnce(&mut EmbeddedMachine) -> Result<Vec<u8>, Failure>) -> i32 {
    let mut bytes = Vec::new();
    let status = with(h, |m| {
        bytes = f(m)?;
        Ok(bytes.len() as i32)
    });
    if status >= 0 {
        module(|m| m.result = bytes);
    }
    status
}

/// # Safety
/// `p` must point to `n` readable bytes.
unsafe fn bytes<'a>(p: *const u8, n: i32) -> Result<&'a [u8], Failure> {
    match n {
        0 => Ok(&[]),
        1.. if n as usize <= MAX_INPUT_BYTES && !p.is_null() => {
            // Safety: the caller's.
            Ok(unsafe { std::slice::from_raw_parts(p, n as usize) })
        }
        _ => Err(Failure::BadArgument("bad buffer".into())),
    }
}

// MARK: Module

#[unsafe(no_mangle)]
pub extern "C" fn arc_abi_version() -> i32 {
    ABI_VERSION
}

/// The size of what's allocated goes before it, for `arc_free`.
const HEADER: usize = 16;

#[unsafe(no_mangle)]
pub extern "C" fn arc_alloc(n: i32) -> *mut u8 {
    let size = usize::try_from(n).unwrap_or(0);
    if size == 0 {
        return std::ptr::null_mut();
    }
    let Ok(layout) = Layout::from_size_align(size + HEADER, HEADER) else { return std::ptr::null_mut() };
    // Safety: the layout isn't empty, and the size fits in the header.
    unsafe {
        let block = alloc(layout);
        if block.is_null() {
            return block;
        }
        block.cast::<usize>().write(size + HEADER);
        block.add(HEADER)
    }
}

/// # Safety
/// `p` must have come from `arc_alloc` and not have been freed (or be null).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_free(p: *mut u8) {
    if !p.is_null() {
        // Safety: `arc_alloc` made it so.
        unsafe {
            let block = p.sub(HEADER);
            let size = block.cast::<usize>().read();
            dealloc(block, Layout::from_size_align_unchecked(size, HEADER));
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_error_ptr() -> *const u8 {
    module(|m| m.error.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_error_len() -> i32 {
    module(|m| m.error.len() as i32)
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_result_ptr() -> *const u8 {
    module(|m| m.result.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_result_len() -> i32 {
    module(|m| m.result.len() as i32)
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_ticks_per_second() -> i32 {
    clock::TICKS_PER_SECOND as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_machine_count() -> i32 {
    module(|m| m.machines.len() as i32)
}

// MARK: Machines

/// `model`: a MachineModel name ("A3000"); `ram_kb` 0 for its usual; ROM bytes.
/// Returns a handle, or a negative error.
///
/// # Safety
/// Both buffers must be as long as they're said to be.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_create(
    model: *const u8,
    model_len: i32,
    ram_kb: i32,
    cmos_reset: i32,
    rom: *const u8,
    rom_len: i32,
) -> i32 {
    let make = || {
        // Safety: the caller's.
        let (name, rom) = unsafe { (bytes(model, model_len)?, bytes(rom, rom_len)?) };
        // (No model takes a negative amount of memory either.)
        EmbeddedMachine::new(&String::from_utf8_lossy(name), ram_kb as usize, cmos_reset != 0, rom)
    };
    let made = make();
    module(|m| match made {
        Ok(machine) => {
            m.last_handle = if m.last_handle == i32::MAX { 1 } else { m.last_handle + 1 };
            m.machines.insert(m.last_handle, machine);
            m.last_handle
        }
        Err(failure) => m.failure(failure),
    })
}

/// Fits a writable raw IDE image (512-byte sectors) and the monitor, before
/// power-on (`EmbeddedMachine::configure_ide`).
///
/// # Safety
/// Both buffers must be as long as they're said to be.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_configure_ide(
    h: i32,
    p: *const u8,
    n: i32,
    monitor: *const u8,
    monitor_len: i32,
    boot: i32,
    screen_pages: i32,
) -> i32 {
    with(h, |m| {
        // Safety: the caller's.
        let (disc, name) = unsafe { (bytes(p, n)?, bytes(monitor, monitor_len)?) };
        m.configure_ide(disc, &String::from_utf8_lossy(name), boot != 0, screen_pages as i64).map(|()| 0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_release(h: i32) -> i32 {
    module(|m| match m.machines.remove(&h) {
        Some(_) => 0,
        None => m.fail(BAD_HANDLE, format!("no machine {h}")),
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_power_on(h: i32) -> i32 {
    with(h, |m| {
        m.power_on();
        Ok(0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_reset(h: i32) -> i32 {
    with(h, |m| {
        m.reset();
        Ok(0)
    })
}

/// Runs `ticks` (24 MHz) of guest time. Returns the stop reason: 0
/// completed, 1 debugger stop, 2 instruction budget.
#[unsafe(no_mangle)]
pub extern "C" fn arc_run(h: i32, ticks: i32) -> i32 {
    with(h, |m| {
        let ticks = u64::try_from(ticks).map_err(|_| Failure::BadArgument(format!("ticks {ticks}")))?;
        Ok(match m.run(ticks)? {
            StopReason::Completed => 0,
            StopReason::Stopped => 1,
            StopReason::InstructionBudget | StopReason::FrameLimit => 2,
        })
    })
}

/// Guest time in ticks (as a double: exact to 2^53).
#[unsafe(no_mangle)]
pub extern "C" fn arc_ticks(h: i32) -> f64 {
    look(h, -1.0, |m| m.ticks() as f64)
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_frame_count(h: i32) -> f64 {
    look(h, -1.0, |m| m.frame_count() as f64)
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_pc(h: i32) -> i32 {
    look(h, 0, |m| m.pc() as i32)
}

// MARK: Input

#[unsafe(no_mangle)]
pub extern "C" fn arc_key(h: i32, code: i32, down: i32) -> i32 {
    with(h, |m| m.key(code as i64, down != 0).map(|()| 0))
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_mouse_move(h: i32, dx: i32, dy: i32) -> i32 {
    with(h, |m| {
        m.mouse_move(dx as i64, dy as i64);
        Ok(0)
    })
}

/// Follows the host's pointer instead of capturing it: steers RISC OS's
/// pointer to (x, y) in frame pixels, passing (dx, dy) on as counts while
/// RISC OS's pointer is off. `active` 0 stops steering. Returns 1 when the
/// host can hide its own pointer (RISC OS's is on and the spot is in the
/// display area), else 0.
#[unsafe(no_mangle)]
pub extern "C" fn arc_follow_pointer(h: i32, active: i32, x: i32, y: i32, dx: i32, dy: i32) -> i32 {
    let spot = (active != 0).then_some((x as i64, y as i64));
    with(h, |m| Ok(m.follow_pointer(spot, dx as i64, dy as i64) as i32))
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_release_keys(h: i32) -> i32 {
    with(h, |m| {
        m.release_all_keys();
        Ok(0)
    })
}

// MARK: Media

/// # Safety
/// The buffer must be as long as it's said to be.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_insert_floppy(h: i32, drive: i32, p: *const u8, n: i32, write_protected: i32) -> i32 {
    // Safety: the caller's.
    with(h, |m| m.insert_floppy(unsafe { bytes(p, n)? }, drive as i64, write_protected != 0).map(|()| 0))
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_eject_floppy(h: i32, drive: i32) -> i32 {
    with(h, |m| m.eject_floppy(drive as i64).map(|()| 0))
}

/// The floppy's current contents (writes included) into the result buffer;
/// returns the length (0: no disc).
#[unsafe(no_mangle)]
pub extern "C" fn arc_floppy_contents(h: i32, drive: i32) -> i32 {
    give(h, |m| Ok(m.floppy_contents(drive as i64).unwrap_or_default()))
}

/// Starts a Classic: its classics.json entry, then its floppies, packed as
/// [u32 little-endian length, bytes] for each. Returns 0 or an error.
///
/// # Safety
/// Both buffers must be as long as they're said to be.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_start_classic(
    h: i32,
    json: *const u8,
    json_len: i32,
    discs: *const u8,
    discs_len: i32,
) -> i32 {
    with(h, |m| {
        // Safety: the caller's.
        let (json, mut packed) = unsafe { (bytes(json, json_len)?, bytes(discs, discs_len)?) };
        let mut list = Vec::new();
        while !packed.is_empty() {
            let disc =
                packed.split_first_chunk().and_then(|(n, rest)| rest.split_at_checked(u32::from_le_bytes(*n) as usize));
            let Some((disc, rest)) = disc else { return Err(Failure::BadArgument("truncated disc list".into())) };
            list.push(disc);
            packed = rest;
        }
        m.start_classic(json, &list).map(|()| 0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_classic_started(h: i32) -> i32 {
    with(h, |m| Ok(m.classic_started() as i32))
}

// MARK: Video

/// Converts the latest frame to RGBA if it's new: 1 if it changed, 0 if not.
#[unsafe(no_mangle)]
pub extern "C" fn arc_frame_update(h: i32) -> i32 {
    with(h, |m| Ok(m.update_frame() as i32))
}

/// RGBA8, `arc_frame_width` x `arc_frame_height`, rows top first, no padding.
#[unsafe(no_mangle)]
pub extern "C" fn arc_frame_ptr(h: i32) -> *const u8 {
    look(h, std::ptr::null(), |m| m.picture.rgba.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_frame_width(h: i32) -> i32 {
    look(h, 0, |m| m.picture.width as i32)
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_frame_height(h: i32) -> i32 {
    look(h, 0, |m| m.picture.height as i32)
}

/// Suggested pixel scaling for the monitor's aspect ratio.
#[unsafe(no_mangle)]
pub extern "C" fn arc_frame_scale_x(h: i32) -> i32 {
    look(h, 1, |m| m.picture.scale_x as i32)
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_frame_scale_y(h: i32) -> i32 {
    look(h, 1, |m| m.picture.scale_y as i32)
}

/// The frame number the RGBA buffer holds.
#[unsafe(no_mangle)]
pub extern "C" fn arc_frame_number(h: i32) -> f64 {
    look(h, -1.0, |m| m.picture.number as f64)
}

/// The latest frame's FNV-1a checksum (as the native CLI prints it), as
/// 16 hex digits in the result buffer.
#[unsafe(no_mangle)]
pub extern "C" fn arc_frame_checksum(h: i32) -> i32 {
    give(h, |m| Ok(format!("{:016X}", m.frame_checksum()).into_bytes()))
}

// MARK: Audio

/// Resample sound to `rate` Hz (0: off).
#[unsafe(no_mangle)]
pub extern "C" fn arc_audio_rate(h: i32, rate: i32) -> i32 {
    with(h, |m| {
        m.set_audio_rate(rate.max(0) as f64);
        Ok(0)
    })
}

/// Takes the samples made since the last call: interleaved stereo float32
/// at `arc_audio_ptr`; returns the number of floats.
#[unsafe(no_mangle)]
pub extern "C" fn arc_audio_take(h: i32) -> i32 {
    let mut samples = Vec::new();
    let status = with(h, |m| {
        samples = m.take_audio();
        Ok(samples.len() as i32)
    });
    if status >= 0 {
        module(|m| m.audio = samples);
    }
    status
}

#[unsafe(no_mangle)]
pub extern "C" fn arc_audio_ptr() -> *const f32 {
    module(|m| m.audio.as_ptr())
}

// MARK: Memory and state

/// Reads guest memory (`logical` 1: through the MEMC's page table) into the result buffer.
#[unsafe(no_mangle)]
pub extern "C" fn arc_read_memory(h: i32, address: i32, length: i32, logical: i32) -> i32 {
    give(h, |m| m.read_memory(address as u32, length as i64, logical != 0))
}

/// The machine's complete state into the result buffer; returns its length.
#[unsafe(no_mangle)]
pub extern "C" fn arc_save_state(h: i32) -> i32 {
    give(h, |m| Ok(m.save_state()))
}

/// # Safety
/// The buffer must be as long as it's said to be.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_restore_state(h: i32, p: *const u8, n: i32) -> i32 {
    // Safety: the caller's.
    with(h, |m| m.restore_state(unsafe { bytes(p, n)? }).map(|()| 0))
}

/// Text RISC OS has printed lately, into the result buffer.
#[unsafe(no_mangle)]
pub extern "C" fn arc_recent_text(h: i32) -> i32 {
    give(h, |m| Ok(m.recent_text().into_bytes()))
}

/// The ROM's version string, into the result buffer.
#[unsafe(no_mangle)]
pub extern "C" fn arc_rom_version(h: i32) -> i32 {
    give(h, |m| Ok(m.rom.version_string.clone().into_bytes()))
}
