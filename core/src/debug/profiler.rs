//! Counts where the time goes: master-clock ticks and executions for every
//! instruction address, time in interrupt handlers (IRQ and FIQ mode) and
//! frames. The address space is 64 MB, so the counters live in 32 KB pages
//! allocated as code is found in them. It is reached only through the
//! debugger, so it costs nothing when off.

use arc_media::symbols::SymbolTable;
use serde::Serialize;
use std::collections::BTreeMap;

const PAGE_WORDS: usize = 8192;
/// The address space's pages.
const PAGES: usize = 1 << 11;

struct Page {
    ticks: [u64; PAGE_WORDS],
    executions: [u32; PAGE_WORDS],
}

pub struct Profiler {
    pages: Vec<Option<Box<Page>>>,
    pub total_ticks: u64,
    pub interrupt_ticks: u64,
    pub frames: u64,
}

impl Default for Profiler {
    fn default() -> Self {
        Profiler { pages: (0..PAGES).map(|_| None).collect(), total_ticks: 0, interrupt_ticks: 0, frames: 0 }
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Entry {
    pub address: u32,
    pub ticks: u64,
    pub executions: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct Routine {
    pub name: String,
    pub ticks: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub total_ticks: u64,
    pub interrupt_ticks: u64,
    pub frames: u64,
    pub hottest: Vec<Entry>,
    pub routines: Vec<Routine>,
    /// Every counted instruction (for colouring the disassembly).
    pub ticks_by_address: BTreeMap<u32, u64>,
}

impl Profiler {
    pub(crate) fn count(&mut self, pc: u32, ticks: u64, interrupt: bool) {
        let page = self.pages[(pc >> 15) as usize & (PAGES - 1)]
            .get_or_insert_with(|| Box::new(Page { ticks: [0; PAGE_WORDS], executions: [0; PAGE_WORDS] }));
        let i = (pc >> 2) as usize & (PAGE_WORDS - 1);
        page.ticks[i] = page.ticks[i].wrapping_add(ticks);
        page.executions[i] = page.executions[i].wrapping_add(1);
        self.total_ticks = self.total_ticks.wrapping_add(ticks);
        if interrupt {
            self.interrupt_ticks = self.interrupt_ticks.wrapping_add(ticks);
        }
    }

    /// The busiest `top` instructions, and routines grouped by the nearest
    /// symbol below (or by 4 KB page when there is none).
    pub fn report(&self, top: usize, symbols: &SymbolTable) -> Report {
        let mut all: Vec<Entry> = Vec::new();
        for (key, page) in self.pages.iter().enumerate() {
            let Some(page) = page else { continue };
            all.extend((0..PAGE_WORDS).filter(|i| page.executions[*i] != 0).map(|i| Entry {
                address: (key << 15 | i << 2) as u32,
                ticks: page.ticks[i],
                executions: page.executions[i],
            }));
        }
        let ticks_by_address = all.iter().map(|e| (e.address, e.ticks)).collect();
        let mut routines: BTreeMap<String, u64> = BTreeMap::new();
        for e in &all {
            let name = match symbols.nearest(e.address, 4096) {
                Some((name, _)) => name.to_string(),
                None => format!("&{:X} page", e.address & !0xFFF),
            };
            *routines.entry(name).or_default() += e.ticks;
        }
        let mut routines: Vec<Routine> = routines.into_iter().map(|(name, ticks)| Routine { name, ticks }).collect();
        routines.sort_by_key(|r| std::cmp::Reverse(r.ticks));
        all.sort_by_key(|e| std::cmp::Reverse(e.ticks));
        all.truncate(top);
        Report {
            total_ticks: self.total_ticks,
            interrupt_ticks: self.interrupt_ticks,
            frames: self.frames,
            hottest: all,
            routines,
            ticks_by_address,
        }
    }
}
