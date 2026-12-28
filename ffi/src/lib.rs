//! The C interface to MacArch's core (include/arc.h), for the Swift module
//! ArchimedesCore, which gives it Swift's types back.
//!
//! There are two ways across. What runs often (running a machine, its
//! frames, sound, memory and registers, the network's quanta) is a C
//! function each. Everything else is a call by name with its arguments as a
//! binary property list, an array of them, and its answer the same way:
//! [`Args`] and [`Reply`]. Swift's side of each call is beside it in
//! ArchimedesCore, one Swift file for each part of the core.
//!
//! Objects are pointers the other side owns and frees. A machine (or
//! anything else that isn't said to be shared) is used by one thread at a
//! time, which is the host's to see to. Nothing here panics on what a user
//! could give it; arguments that don't decode are a mistake in the Swift, and
//! come back as a fault that says so.

mod debugger;
mod discs;
mod embedding;
mod functions;
mod machine;
mod network;
mod volume;
mod wire;

use serde::Serialize;
use serde::de::DeserializeOwned;
use std::ffi::{CStr, c_char};
use wire::Fault;

type Answer = Result<Reply, Fault>;

/// What a call answers: a property list, or nothing.
pub struct Reply(Vec<u8>);

/// `value` as an answer. (In an array: a property list can't be only a
/// number.)
fn answer(value: impl Serialize) -> Answer {
    let mut bytes = Vec::new();
    plist::to_writer_binary(&mut bytes, &(value,)).map_err(|e| Fault::internal(e.to_string()))?;
    Ok(Reply(bytes))
}

/// An answer there may not be.
fn maybe(value: Option<impl Serialize>) -> Answer {
    let mut bytes = Vec::new();
    let list: Vec<_> = value.into_iter().collect();
    plist::to_writer_binary(&mut bytes, &list).map_err(|e| Fault::internal(e.to_string()))?;
    Ok(Reply(bytes))
}

fn done() -> Answer {
    Ok(Reply(Vec::new()))
}

/// A call's arguments.
#[derive(Clone, Copy)]
struct Args<'a>(&'a [u8]);

impl Args<'_> {
    /// All of them, as a tuple.
    fn get<T: DeserializeOwned>(self) -> Result<T, Fault> {
        plist::from_bytes(self.0).map_err(|e| Fault::internal(format!("bad arguments: {e}")))
    }
}

fn unknown(name: &str) -> Answer {
    Err(Fault::internal(format!("no call named {name}")))
}

/// An answer on its way across: the property list, or a fault's if it failed.
#[repr(C)]
pub struct ArcReply {
    pub bytes: *mut u8,
    pub count: usize,
    pub failed: bool,
}

impl ArcReply {
    fn new(bytes: Vec<u8>, failed: bool) -> Self {
        if bytes.is_empty() {
            return ArcReply { bytes: std::ptr::null_mut(), count: 0, failed };
        }
        let bytes = Box::leak(bytes.into_boxed_slice());
        ArcReply { bytes: bytes.as_mut_ptr(), count: bytes.len(), failed }
    }

    /// Bytes that aren't a property list.
    fn raw(bytes: Vec<u8>) -> Self {
        Self::new(bytes, false)
    }

    fn failure(fault: Fault) -> Self {
        let bytes = answer(fault).map(|r| r.0).unwrap_or_default();
        Self::new(bytes, true)
    }
}

impl From<Answer> for ArcReply {
    fn from(a: Answer) -> Self {
        match a {
            Ok(reply) => Self::new(reply.0, false),
            Err(fault) => Self::failure(fault),
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_reply_free(reply: ArcReply) {
    if !reply.bytes.is_null() {
        // Safety: `ArcReply::new` leaked it.
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(reply.bytes, reply.count)) });
    }
}

/// # Safety
/// `p` must point to `count` readable values, or `count` be 0.
unsafe fn slice<'a, T>(p: *const T, count: usize) -> &'a [T] {
    if count == 0 || p.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(p, count) } }
}

/// # Safety
/// `p` must be a C string.
unsafe fn string(p: *const c_char) -> String {
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

/// Hands an object to the caller, or says why there isn't one.
///
/// # Safety
/// `fault` must be writable.
unsafe fn give<T>(made: Result<T, Fault>, fault: *mut ArcReply) -> *mut T {
    match made {
        Ok(object) => Box::into_raw(Box::new(object)),
        Err(e) => {
            unsafe { fault.write(ArcReply::failure(e)) };
            std::ptr::null_mut()
        }
    }
}

/// A call that needs no object: see `functions`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_call(name: *const c_char, args: *const u8, count: usize) -> ArcReply {
    let (name, args) = unsafe { (string(name), Args(slice(args, count))) };
    functions::call(&name, args).into()
}
