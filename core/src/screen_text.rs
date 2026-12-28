//! Reads the text on the screen by matching 8×8 cells of the display
//! against RISC OS's system font, which is found in the ROM (it is the
//! BBC Micro's). Works in any screen mode where text is on the character
//! grid (the command line, BASIC, the F12 prompt); text the desktop draws
//! at other positions shows as `?`.

use crate::machine::Machine;
use crate::memc::Space;
use crate::vidc::VideoFrame;
use std::collections::HashMap;

/// Glyph bitmap (8 rows, 1 bit per pixel, top row in the low byte) to
/// character, for characters 32-126.
pub type Font = HashMap<u64, char>;

const A: [u8; 8] = [0x3C, 0x66, 0x66, 0x7E, 0x66, 0x66, 0x66, 0x00];
const ZERO: [u8; 8] = [0x3C, 0x66, 0x6E, 0x7E, 0x76, 0x66, 0x3C, 0x00];

pub fn font(rom: &[u8]) -> Option<Font> {
    const CHARACTERS: usize = 95;
    let table = rom.windows(8).enumerate().filter(|(_, w)| *w == A).find_map(|(i, _)| {
        let base = i.checked_sub((b'A' - b' ') as usize * 8)?;
        let table = rom.get(base..base + CHARACTERS * 8)?;
        // The digit 0 confirms it is the font table, not a stray match.
        table[16 * 8..].starts_with(&ZERO).then_some(table)
    })?;
    let mut font = Font::new();
    for (c, glyph) in (b' '..).zip(table.as_chunks().0) {
        font.entry(u64::from_le_bytes(*glyph)).or_insert(c as char);
    }
    Some(font)
}

/// The display area within the frame.
#[derive(Clone, Copy)]
struct Display {
    x: i64,
    y: i64,
    width: i64,
    height: i64,
}

/// The display's text, row by row (trailing spaces and blank rows at the
/// end removed).
fn read(frame: &VideoFrame, display: Display, font: &Font) -> Vec<String> {
    let (x0, y0) = (display.x.max(0), display.y.max(0));
    let (w, h) = (display.width.min(frame.width as i64 - x0), display.height.min(frame.height as i64 - y0));
    if w < 8 || h < 8 {
        return Vec::new();
    }
    let (x0, y0) = (x0 as usize, y0 as usize);
    let cell = |cx: usize, cy: usize| {
        let mut pixels = [0; 64];
        for (row, line) in pixels.as_chunks_mut::<8>().0.iter_mut().enumerate() {
            let start = (y0 + cy * 8 + row) * frame.width + x0 + cx * 8;
            line.copy_from_slice(&frame.pixels[start..start + 8]);
        }
        character(&pixels, font)
    };
    let mut lines: Vec<String> = (0..h as usize / 8)
        .map(|cy| {
            let line: String = (0..w as usize / 8).map(|cx| cell(cx, cy)).collect();
            line.trim_end_matches(' ').to_string()
        })
        .collect();
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

fn character(pixels: &[u32; 64], font: &Font) -> char {
    // The commonest colour in the cell is the background. (Of two as common,
    // either will do: inverted cells are looked for too.)
    let count = |colour: u32| pixels.iter().filter(|p| **p == colour).count();
    let mut background = pixels[0];
    let mut most = count(background);
    if most == 64 {
        return ' ';
    }
    for &p in pixels {
        if p != background && count(p) > most {
            (background, most) = (p, count(p));
        }
    }
    let mut glyph = 0u64;
    for (i, _) in pixels.iter().enumerate().filter(|(_, p)| **p != background) {
        glyph |= 1 << (i / 8 * 8 + 7 - i % 8);
    }
    // Inverted cells (the cursor, highlights) match the complement.
    font.get(&glyph).or_else(|| font.get(&!glyph)).copied().unwrap_or('?')
}

impl Machine {
    fn display(&self) -> Display {
        let v = &self.bus.vidc;
        let (left, top) = v.frame_origin();
        Display {
            x: v.h_display_start() - left,
            y: v.v_display_start() - top,
            width: v.h_display_end() - v.h_display_start(),
            height: v.v_display_end() - v.v_display_start(),
        }
    }

    /// The text on the screen now.
    pub fn screen_text(&mut self) -> Vec<String> {
        let display = self.display();
        let rom = &self.rom;
        let font = self.system_font.get_or_insert_with(|| font(&rom.data).unwrap_or_default());
        read(&self.bus.vidc.last_frame, display, font)
    }

    /// What's at a pixel of the current frame: the video memory address
    /// (physical, as video DMA reads it) and the colour number there, or
    /// "border". For the debugger's screen inspection.
    pub fn screen_address(&self, x: i64, y: i64) -> String {
        let (d, memc, frame) = (self.display(), &self.bus.memc, self.current_frame());
        if !(0..frame.width as i64).contains(&x) || !(0..frame.height as i64).contains(&y) {
            return String::new();
        }
        let (dx, dy) = (x - d.x, y - d.y);
        if !(0..d.width).contains(&dx) || !(0..d.height).contains(&dy) {
            return format!("x {x}, line {y}: border");
        }
        let bpp = self.bus.vidc.bits_per_pixel();
        let start = memc.vstart as i64;
        let span = memc.vend as i64 + 16 - start;
        let mut offset = memc.vinit as i64 - start + dy * (d.width * bpp / 8) + dx * bpp / 8;
        if span > 0 {
            offset %= span;
        }
        let address = (start + offset) as u32;
        let byte = memc.debug_read(address, Space::Physical).unwrap_or(0) as i64;
        let colour = (byte >> (dx * bpp % 8)) & ((1 << bpp) - 1);
        format!("x {dx}, line {dy}: &{:07X} (colour {colour})", 0x0200_0000u32.wrapping_add(address))
    }
}
