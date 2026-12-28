//! The Distributed Mandelbrot worker's own compute routine (shared.s's
//! s_compute, which Mandel includes too), run on an ARM2 for a few tiles:
//! the counts are the reference's, byte for byte.

mod common;
#[path = "../../media/tests/common/mandelbrot.rs"]
mod reference;

use arc_media::asm::assemble_file;
use arc_media::mandelbrot::{Assign, DEFAULT_MAX_ITERATIONS, TILE_HEIGHT, TILE_WIDTH};
use common::harness::Harness;

const BASE: u32 = 0x10000;
const PARAMETERS: u32 = 0x20000;
const OUT: u32 = 0x21000;
const STACK: u32 = 0x30000;
const DONE: u32 = 0x40000;

#[test]
fn it_computes_what_the_reference_does() {
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/../Examples/distributed-mandelbrot/worker.s");
    let worker = assemble_file(source).unwrap();
    let entry = worker.symbols.address("s_compute").unwrap();
    let mut h = Harness::new();
    h.bus.mem[BASE as usize..][..worker.bytes.len()].copy_from_slice(&worker.bytes);
    h.bus.put(DONE, 0xEAFF_FFFE); // B .
    for tile in [0, 19, 107, 130, 151, 175, 229, 299] {
        let a = Assign::standard(tile, 1, DEFAULT_MAX_ITERATIONS as u8);
        let steps = [a.start_real, a.start_imag, a.step_real, a.step_imag].map(|v| v as u32);
        let sizes = [a.width, a.height, a.max_iterations].map(u32::from);
        for (at, v) in (PARAMETERS..).step_by(4).zip([OUT].into_iter().chain(steps).chain(sizes)) {
            h.bus.put(at, v);
        }
        h.cpu.r[0] = PARAMETERS;
        h.cpu.r[13] = STACK;
        h.cpu.r[14] = DONE;
        h.cpu.pc = BASE + entry;
        h.cpu.flush_pipeline();
        for _ in 0..50_000_000 {
            if (DONE..=DONE + 8).contains(&h.cpu.pc) {
                break;
            }
            h.run(1);
        }
        let counts = &h.bus.mem[OUT as usize..][..TILE_WIDTH * TILE_HEIGHT];
        assert!(counts == reference::reference_tile(tile), "tile {tile}");
    }
}
