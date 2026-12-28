//! The embeddable machine, for ArchimedesEmbedding: the same one the
//! WebAssembly module is. Its machine is lent to Swift, and stays at the
//! same address however its state is replaced.

use crate::wire::{Blob, Fault, Maybe, Samples};
use crate::{Answer, ArcReply, Args, answer, done, give, maybe, slice, string, unknown};
use arc_core::embedding::EmbeddedMachine;
use arc_core::machine::Machine;
use std::ffi::c_char;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_embedded_new(args: *const u8, count: usize, fault: *mut ArcReply) -> *mut EmbeddedMachine {
    let make = || {
        let (model, ram_kb, cmos_reset, rom): (String, usize, bool, Blob) =
            Args(unsafe { slice(args, count) }).get()?;
        EmbeddedMachine::new(&model, ram_kb, cmos_reset, &rom.0).map_err(Fault::from)
    };
    unsafe { give(make(), fault) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_embedded_free(e: *mut EmbeddedMachine) {
    drop(unsafe { Box::from_raw(e) });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_embedded_machine(e: *mut EmbeddedMachine) -> *mut Machine {
    unsafe { &raw mut (*e).machine }
}

fn call(e: &mut EmbeddedMachine, name: &str, args: Args) -> Answer {
    match name {
        "run" => {
            let (ticks,): (u64,) = args.get()?;
            return answer(e.run(ticks)? as i32);
        }
        "powerOn" => e.power_on(),
        "reset" => e.reset(),
        "configureIDE" => {
            let (bytes, monitor, boot, screen_pages): (Blob, String, bool, i64) = args.get()?;
            e.configure_ide(&bytes.0, &monitor, boot, screen_pages)?;
        }
        "key" => {
            let (code, down): (i64, bool) = args.get()?;
            e.key(code, down)?;
        }
        "mouseMove" => {
            let (dx, dy): (i64, i64) = args.get()?;
            e.mouse_move(dx, dy);
        }
        "followPointer" => {
            let (spot, dx, dy): (Maybe<(i64, i64)>, i64, i64) = args.get()?;
            return answer(e.follow_pointer(spot.0, dx, dy));
        }
        "releaseAllKeys" => e.release_all_keys(),
        "insertFloppy" => {
            let (bytes, drive, write_protected): (Blob, i64, bool) = args.get()?;
            e.insert_floppy(&bytes.0, drive, write_protected)?;
        }
        "ejectFloppy" => {
            let (drive,): (i64,) = args.get()?;
            e.eject_floppy(drive)?;
        }
        "floppyContents" => {
            let (drive,): (i64,) = args.get()?;
            return maybe(e.floppy_contents(drive).map(Blob));
        }
        "startClassic" => {
            let (game, discs): (Blob, Vec<Blob>) = args.get()?;
            let discs: Vec<&[u8]> = discs.iter().map(|d| d.0.as_slice()).collect();
            e.start_classic(&game.0, &discs)?;
        }
        "classicStarted" => return answer(e.classic_started()),
        "updateFrame" => return answer(e.update_frame()),
        "picture" => {
            let p = &e.picture;
            return answer((Blob(p.rgba.clone()), p.number, p.width, p.height, p.scale_x, p.scale_y));
        }
        "frameChecksum" => return answer(e.frame_checksum() as i64),
        "setAudioRate" => {
            let (rate,): (f64,) = args.get()?;
            e.set_audio_rate(rate);
        }
        "takeAudio" => return answer(Samples(e.take_audio())),
        "readMemory" => {
            let (address, count, logical): (u32, i64, bool) = args.get()?;
            return answer(Blob(e.read_memory(address, count, logical)?));
        }
        "saveState" => return answer(Blob(e.save_state())),
        "restoreState" => {
            let (bytes,): (Blob,) = args.get()?;
            e.restore_state(&bytes.0)?;
        }
        "romVersion" => return answer(&e.rom.version_string),
        _ => return unknown(name),
    }
    done()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_embedded_call(
    e: *mut EmbeddedMachine,
    name: *const c_char,
    args: *const u8,
    count: usize,
) -> ArcReply {
    unsafe { call(&mut *e, &string(name), Args(slice(args, count))) }.into()
}
