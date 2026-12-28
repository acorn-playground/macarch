//! The ARM3's 4 KB mixed instruction and data cache, modelled for timing.
//!
//! 256 lines of 16 bytes, in four sets chosen by address bits 4-5, each set
//! of 64 lines fully associative with pseudo-random replacement. The cache
//! sits before MEMC and holds logical addresses. Data always comes from
//! memory here: only whether a line is resident is tracked, which decides
//! whether an access runs at the processor clock or waits for a line fill.
//! (Real ARM3s can return stale data when software forgets to flush; RISC
//! OS flushes correctly, so that is not modelled.)

use crate::state::{Reader, StateResult, Writer};

pub struct Arm3Cache {
    /// One bit per 16-byte line of the 64 MB address space.
    present: Box<[u64; 1 << 16]>,
    /// Resident line numbers per set (or -1).
    slots: [[i32; 64]; 4],
    /// Replacement generator (a linear congruential sequence: deterministic).
    victim: u32,

    // CP15 registers.
    pub control: u32,
    pub cacheable: u32,
    pub updateable: u32,
    pub disruptive: u32,
}

impl Default for Arm3Cache {
    fn default() -> Self {
        Self::new()
    }
}

impl Arm3Cache {
    pub fn new() -> Self {
        Arm3Cache {
            present: vec![0; 1 << 16].into_boxed_slice().try_into().unwrap(),
            slots: [[-1; 64]; 4],
            victim: 1,
            control: 0,
            cacheable: 0,
            updateable: 0,
            disruptive: 0,
        }
    }

    pub fn enabled(&self) -> bool {
        self.control & 1 != 0
    }

    /// (`a` is a 26-bit address, here and in `contains` and `fill`.)
    #[inline(always)]
    pub fn is_cacheable(&self, a: u32) -> bool {
        (self.cacheable >> ((a >> 21) & 31)) & 1 != 0
    }

    #[inline(always)]
    pub fn is_disruptive(&self, a: u32) -> bool {
        (self.disruptive >> ((a >> 21) & 31)) & 1 != 0
    }

    #[inline(always)]
    pub fn contains(&self, a: u32) -> bool {
        let line = (a >> 4) as usize;
        (self.present[(line >> 6) & 0xFFFF] >> (line & 63)) & 1 != 0
    }

    fn mark(&mut self, line: i32, on: bool) {
        let (word, bit) = (&mut self.present[(line as usize >> 6) & 0xFFFF], 1u64 << (line & 63));
        if on { *word |= bit } else { *word &= !bit }
    }

    /// Fill the line holding `a`, evicting a pseudo-randomly chosen line.
    pub fn fill(&mut self, a: u32) {
        let line = (a >> 4) as i32;
        let set = (line & 3) as usize;
        self.victim = self.victim.wrapping_mul(1_103_515_245).wrapping_add(12345);
        let slot = ((self.victim >> 16) & 63) as usize;
        let old = std::mem::replace(&mut self.slots[set][slot], line);
        if old >= 0 {
            self.mark(old, false);
        }
        self.mark(line, true);
    }

    pub fn flush(&mut self) {
        for set in 0..4 {
            for slot in 0..64 {
                let old = std::mem::replace(&mut self.slots[set][slot], -1);
                if old >= 0 {
                    self.mark(old, false);
                }
            }
        }
    }

    pub fn reset(&mut self) {
        self.flush();
        self.control = 0;
    }

    /// MRC: read CP15 register `n`.
    pub fn read(&self, n: u32) -> u32 {
        match n {
            0 => 0x4156_0300, // ARM3 identity
            2 => self.control,
            3 => self.cacheable,
            4 => self.updateable,
            5 => self.disruptive,
            _ => 0,
        }
    }

    /// MCR: write CP15 register `n`.
    pub fn write(&mut self, n: u32, v: u32) {
        match n {
            1 => self.flush(),
            2 => self.control = v & 7,
            3 => self.cacheable = v,
            4 => self.updateable = v,
            5 => self.disruptive = v,
            _ => {}
        }
    }

    pub fn save(&self, w: &mut Writer) {
        for v in [self.control, self.cacheable, self.updateable, self.disruptive, self.victim] {
            w.u32(v);
        }
        for line in self.slots.iter().flatten() {
            w.u32(*line as u32);
        }
    }

    pub fn load(&mut self, r: &mut Reader) -> StateResult<()> {
        self.flush();
        self.control = r.u32()?;
        self.cacheable = r.u32()?;
        self.updateable = r.u32()?;
        self.disruptive = r.u32()?;
        self.victim = r.u32()?;
        for set in 0..4 {
            for slot in 0..64 {
                let line = r.u32()? as i32;
                self.slots[set][slot] = line;
                if line >= 0 {
                    self.mark(line, true);
                }
            }
        }
        Ok(())
    }
}
