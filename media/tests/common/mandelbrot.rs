//! The Distributed Mandelbrot's picture, worked out as its protocol
//! (Examples/distributed-mandelbrot/protocol.md) says a worker does, for
//! tests to compare the guests' results against byte for byte.

use arc_media::mandelbrot::*;

/// The escape count of (cr, ci) with limit `max`: 1 … max. In 4.28,
/// the products of the magnitudes truncated and the sign put back,
/// wrapping as 32-bit registers do.
fn escape_count(cr: i32, ci: i32, max: u8) -> u8 {
    let product = |a: u32, b: u32| ((a as u64 * b as u64) >> 28) as u32;
    let (mut x, mut y) = (0i32, 0i32);
    for n in 0..max {
        let (ax, ay) = (x.unsigned_abs(), y.unsigned_abs());
        if ax >= 2 << 28 || ay >= 2 << 28 {
            return n;
        }
        let (x2, y2) = (product(ax, ax), product(ay, ay));
        if x2 + y2 > 4 << 28 {
            return n;
        }
        let xy = product(ax, ay) as i32;
        let xy = if (x < 0) != (y < 0) { -xy } else { xy };
        y = xy.wrapping_mul(2).wrapping_add(ci);
        x = (x2.wrapping_sub(y2) as i32).wrapping_add(cr);
    }
    max
}

/// A tile's counts, row by row from the top, as its RESULT has them.
pub fn reference_tile(id: usize) -> Vec<u8> {
    let (x0, y0) = origin(id);
    let pixel = |x: usize, y: usize| {
        escape_count(VIEW_LEFT + x as i32 * STEP_REAL, VIEW_TOP + y as i32 * STEP_IMAG, DEFAULT_MAX_ITERATIONS as u8)
    };
    (0..TILE_HEIGHT).flat_map(|dy| (0..TILE_WIDTH).map(move |dx| pixel(x0 + dx, y0 + dy))).collect()
}
