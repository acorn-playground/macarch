//! The debugger's calls: a machine's "debugger.…", with BASIC's as
//! "debugger.basic.…". Asking for anything makes the debugger, as
//! `Machine::debug` does; `ArcStatus` says whether there is one.

use crate::wire::{Blob, Fault, Maybe};
use crate::{Answer, ArcReply, Args, answer, done, give, maybe, unknown};
use arc_core::arm::Arm2;
use arc_core::bus::Bus;
use arc_core::debug::basic::{BasicBreakpoint, BasicStep, ErrorStop};
use arc_core::debug::basic_memory::BasicVariable;
use arc_core::debug::reverse::Backwards;
use arc_core::debug::{Breakpoint, Debugger, RunCommand, StopReason, register, set_register};
use arc_core::machine::Machine;
use arc_core::rewinder::Rewinder;
use arc_media::symbols::SymbolTable;
use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct State<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_reason: Option<&'a StopReason>,
    is_running_command: bool,
    trace_capacity: usize,
    profiling: bool,
    log_total: u64,
}

pub fn call(m: &mut Machine, name: &str, args: Args) -> Answer {
    match name {
        "stack" => {
            let (count,): (u32,) = args.get()?;
            let words = m.stack(count).into_iter();
            // (-1 where there's no memory.)
            return answer(words.map(|(a, w)| (a, w.map_or(-1, i64::from))).collect::<Vec<_>>());
        }
        "register" => {
            let (name,): (String,) = args.get()?;
            return maybe(register(&m.cpu, m.ticks(), &name.to_uppercase()));
        }
        _ => {}
    }
    m.debug(|d, cpu, bus| match name.strip_prefix("basic.") {
        Some(name) => basic_call(d, cpu, bus, name, args),
        None => debugger_call(d, cpu, bus, name, args),
    })
}

fn debugger_call(d: &mut Debugger, cpu: &mut Arm2, bus: &mut Bus, name: &str, args: Args) -> Answer {
    match name {
        "state" => {
            return answer(State {
                stop_reason: d.stop_reason(),
                is_running_command: d.is_running_command(),
                trace_capacity: d.trace.as_ref().map_or(0, |t| t.capacity()),
                profiling: d.profiling,
                log_total: d.log_total,
            });
        }

        // Breakpoints
        "breakpoints" => return answer(&d.breakpoints),
        "add" => {
            let (b,): (Breakpoint,) = args.get()?;
            return answer(d.add_breakpoint(b, &bus.memc)?);
        }
        "update" => {
            let (b,): (Breakpoint,) = args.get()?;
            d.update_breakpoint(b, &bus.memc)?;
        }
        "remove" => {
            let (id,): (i64,) = args.get()?;
            return answer(d.remove_breakpoint(id, &bus.memc));
        }
        "removeAll" => d.remove_all_breakpoints(&bus.memc),
        "toggle" => {
            let (address,): (u32,) = args.get()?;
            d.toggle_breakpoint(address, &bus.memc);
        }

        // Stops and commands
        "begin" => {
            let (command,): (RunCommand,) = args.get()?;
            d.begin(command, cpu, bus);
        }
        "beginBasic" => {
            let (step,): (BasicStep,) = args.get()?;
            d.begin_basic(step, cpu, bus);
        }
        "cancel" => d.cancel_command(&bus.memc),
        "resume" => d.resume(cpu),
        "requestStop" => d.stop(StopReason::Requested, bus),

        // The log, trace and profiler
        "log" => return answer(&d.log),
        "clearLog" => d.log.clear(),
        "setTracing" => {
            let (capacity,): (usize,) = args.get()?;
            d.set_tracing(capacity, &bus.memc);
        }
        "trace" => {
            let (count,): (usize,) = args.get()?;
            // (No interrupt is "".)
            let entries = d.trace.as_ref().map(|t| {
                let last = t.last(count);
                last.map(|e| (e.ticks, e.pc, e.instruction, e.registers, e.interrupt.unwrap_or(""))).collect::<Vec<_>>()
            });
            return maybe(entries);
        }
        "startProfiling" => d.start_profiling(&bus.memc),
        "stopProfiling" => d.stop_profiling(&bus.memc),
        "profiler" => return maybe(d.profiler.as_ref().map(|p| (p.total_ticks, p.interrupt_ticks, p.frames))),

        // Symbols, registers and expressions
        "clearSymbols" => d.clear_symbols(),
        "setRegister" => {
            let (name, value): (String, u32) = args.get()?;
            return answer(set_register(cpu, bus, &name, value));
        }
        "evaluate" => {
            let (text,): (String,) = args.get()?;
            return answer(d.evaluate(&text, cpu, bus)?);
        }
        "interpolate" => {
            let (text,): (String,) = args.get()?;
            return answer(d.interpolate(&text, cpu, bus));
        }
        _ => return unknown(name),
    }
    done()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Interpreter<'a> {
    name: &'a str,
    statement: u32,
    error_handler: u32,
    prompt_return: u32,
    workspace: u32,
    code: (u32, u32),
}

fn basic_call(d: &mut Debugger, cpu: &mut Arm2, bus: &mut Bus, name: &str, args: Args) -> Answer {
    let b = &mut d.basic;
    match name {
        "interpreter" => {
            return maybe(b.interpreter(&bus.memc).map(|i| Interpreter {
                name: &i.name,
                statement: i.statement,
                error_handler: i.error_handler,
                prompt_return: i.prompt_return,
                workspace: i.workspace,
                code: (*i.code.start(), *i.code.end()),
            }));
        }
        "breakpoints" => return answer(&b.breakpoints),
        "stop" => return maybe(b.stop),
        "error" => return maybe(b.error.as_ref()),
        "errorStop" => return answer(b.error_stop),
        "isStepping" => return answer(b.is_stepping()),
        "isAtPrompt" => return answer(b.is_at_prompt(cpu, &bus.memc)),
        "isRunning" => return answer(b.is_running(cpu, &bus.memc)),

        "add" => {
            let (new,): (BasicBreakpoint,) = args.get()?;
            let id = b.add(new)?;
            d.update_hooks(&bus.memc);
            return answer(id);
        }
        "update" => {
            let (new,): (BasicBreakpoint,) = args.get()?;
            b.update(new)?;
        }
        "remove" => {
            let (id,): (i64,) = args.get()?;
            b.remove(id);
        }
        "removeAll" => b.remove_all(),
        "setErrorStop" => {
            let (stop,): (ErrorStop,) = args.get()?;
            b.error_stop = stop;
        }

        "location" => {
            let (address,): (u32,) = args.get()?;
            return maybe(b.location(address, &bus.memc));
        }
        "load" => {
            let (program,): (Blob,) = args.get()?;
            b.load(&program.0, &mut bus.memc);
        }
        "loadAtPrompt" => {
            let (program,): (Blob,) = args.get()?;
            b.load_at_prompt(&program.0, cpu, &mut bus.memc)?;
        }
        "listing" => return answer(b.listing(&bus.memc)),
        "callStack" => return answer(b.call_stack(cpu, &bus.memc)),
        "variables" => return answer(b.variables(cpu, &bus.memc)),
        "elements" => {
            let (array, first, count): (BasicVariable, i64, i64) = args.get()?;
            return answer(b.elements(&array, first, count, &bus.memc));
        }
        "evaluate" => {
            let (source,): (String,) = args.get()?;
            return answer(b.evaluate(&source, &bus.memc)?);
        }
        "set" => {
            let (name, indices, source): (String, Maybe<Vec<i64>>, String) = args.get()?;
            let set = b.set(&name, indices.0.as_deref(), &source, &mut bus.memc);
            set.map_err(|why| Fault::new("basicSet", "", why))?;
        }
        _ => return unknown(name),
    }
    d.update_hooks(&bus.memc);
    done()
}

/// The profile: where the time went, by address (the hottest `top`) and by
/// `symbols`' routines.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_profile(m: *const Machine, top: usize, symbols: *const SymbolTable) -> ArcReply {
    let profiler = unsafe { &*m }.debugger_if_created().and_then(|d| d.profiler.as_ref());
    let report = profiler.map(|p| p.report(top, unsafe { &*symbols }));
    maybe(report.map(|r| {
        // (A property list's maps have strings for keys.)
        let addresses: Vec<(u32, u64)> = r.ticks_by_address.into_iter().collect();
        (r.total_ticks, r.interrupt_ticks, r.frames, r.hottest, r.routines, addresses)
    }))
    .into()
}

/// The debugger's symbols, or only those that have been added.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_symbols(m: *mut Machine, only_loaded: bool) -> *mut SymbolTable {
    let table = unsafe { &mut *m }.debug(|d, _, _| if only_loaded { d.loaded_symbols() } else { d.symbols() }.clone());
    Box::into_raw(Box::new(table))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_add_symbols(m: *mut Machine, added: *const SymbolTable) {
    unsafe { (*m).debug(|d, _, _| d.add_symbols(&*added)) }
}

/// Takes on another machine's debugger's breakpoints, symbols, log and
/// trace setting.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_adopt_debugger(m: *mut Machine, other: *const Machine) {
    unsafe { (*m).adopt_debugger(&*other) }
}

/// Goes back: to the instruction before, or (`to_breakpoint`) to the last
/// breakpoint's. The machine to carry on with.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc_machine_go_back(
    m: *mut Machine,
    rewinder: *mut Rewinder,
    to_breakpoint: bool,
    fault: *mut ArcReply,
) -> *mut Machine {
    let wanted = if to_breakpoint { Backwards::Continue } else { Backwards::Step };
    unsafe { give((*m).go_back(&mut *rewinder, wanted).map_err(Fault::from), fault) }
}
