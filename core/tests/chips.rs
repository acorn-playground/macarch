//! MEMC, IOC, VIDC and the ARM3's cache, driven as the CPU drives them.

mod common;

use arc_core::arm::ArmBus;
use arc_core::cache::Arm3Cache;
use arc_core::configuration::MachineConfiguration;
use arc_core::memc::Memc;
use arc_media::model::{CpuType, MachineModel};
use common::machines::{Access, a3000, model, running, synthetic};

const CONTROL: u32 = 0x036E_0000;
const VIDC: u32 = 0x0340_0000;

// MARK: MEMC

#[test]
fn the_rom_is_at_0_until_its_own_space_is_read() {
    let mut m = synthetic();
    assert!(m.bus.memc.rom_overlay);
    assert_eq!(m.read(0), 0xEAFF_FFFE);
    m.read(0x0380_0000);
    assert!(!m.bus.memc.rom_overlay);
}

/// Regression: the CAM decodes A0/A1 of the write address, so a word store
/// to an unaligned CAM address must reach MEMC unmasked (RISC OS 3.11's
/// POST maps page &3F with STR to &380807D).
#[test]
fn unaligned_cam_writes_decode_the_low_address_bits() {
    let mut m = a3000();
    m.write(CONTROL | 0xC, 0); // 32 KB pages
    // Mark physical page 0x3F and map it to logical page 1.
    m.write(0x0200_0000 + 0x3F * 32768, 0xCAFE_F00D);
    m.cpu.r[0] = 0x0380_807D;
    m.cpu.r[1] = 0;
    m.write(0x0200_8000, 0xE580_1000); // STR R1, [R0]
    m.cpu.pc = 0x0200_8000;
    m.step(1);
    assert_eq!(m.read(0x8000), 0xCAFE_F00D);
    assert!(!m.bus.take_abort());
}

/// Regression: when two physical pages claim one logical page, the most
/// recently written CAM entry wins (needed by the POST protection test).
#[test]
fn the_latest_cam_entry_wins() {
    let mut m = a3000();
    m.write(CONTROL, 0); // 4 KB pages
    m.write(0x0200_0000 + 5 * 4096, 5);
    m.write(0x0200_0000 + 2 * 4096, 2);
    m.write(0x0380_0005, 0); // physical page 5 at logical page 0
    m.write(0x0380_0002, 0); // and 2
    assert_eq!(m.read(0), 2);
    m.write(0x0380_0005 | 0x100, 0); // 5 again, protection level 1
    assert_eq!(m.read(0), 5);
}

#[test]
fn user_mode_protection() {
    let mut m = a3000();
    m.write(CONTROL, 0);
    m.write(0x0380_0001 | 1 << 8, 0); // physical page 1 at logical 0, level 1
    m.bus.set_privileged(false);
    m.read(0);
    assert!(!m.bus.take_abort(), "level 1 is readable in user mode");
    m.write(0, 1);
    assert!(m.bus.take_abort(), "level 1 isn't writable in user mode");
    m.read(0x0200_0000);
    assert!(m.bus.take_abort(), "physical RAM is supervisor only");
}

/// With the page size that matches the fitted DRAM, physical addresses map
/// straight through; with 32 KB pages on 1 MB, bit 13 (row 9) reaches no
/// chip and bit 21 (column 3) lands on bit 13.
#[test]
fn dram_multiplexing() {
    let mut memc = Memc::new(1 << 20, &[0; 4], 8, false);
    memc.set_page_size(1);
    assert_eq!(memc.physical_offset(0x0201_2345), 0x1_2345);
    memc.set_page_size(3);
    assert_eq!(memc.physical_offset(0x0200_2000), 0);
    assert_eq!(memc.physical_offset(0x0220_0000), 0x2000);
    assert_eq!(memc.physical_offset(0x0200_1000), 0x1000);
}

/// The A540's MEMCs, from the databook and the A540's decoding: A7 and A12
/// choose the MEMC a CAM write programs (at any page size), each MEMC's
/// pages lie in its own 4 MB, and a MEMC that isn't fitted neither takes
/// CAM writes nor answers physical accesses.
#[test]
fn a540_slave_memcs() {
    let mut m = running(MachineConfiguration { ram_kb: 8192, ..model(MachineModel::A540) });
    assert_eq!(m.bus.memc.memc_count, 2);
    m.write(0x0240_0000, 0x5151_5151); // the first slave's DRAM
    m.write(0x0200_0000, 0x4D4D_4D4D); // the master's
    m.bus.memc.set_page_size(3);
    // Physical page 0, logical page 1 (&8000), for the first slave (A7).
    m.write(0x0380_0000 | 1 << 15 | 1 << 7, 0);
    assert_eq!(m.read(0x8000), 0x5151_5151);
    assert!(!m.bus.take_abort());
    // Logical page 2 for the second slave (A12), which isn't fitted.
    m.write(0x0380_0000 | 2 << 15 | 1 << 12, 0);
    m.read(0x1_0000);
    assert!(m.bus.take_abort(), "no MEMC maps it");
    // Nothing answers the second slave's physical space.
    assert_eq!(m.read(0x0280_0000), 0xFFFF_FFFF);
    assert_eq!(m.read_byte(0x0280_0001), 0xFF);
    m.write(0x0280_0000, 0x1234_5678);
    assert_eq!(m.read(0x0200_0000), 0x4D4D_4D4D, "the write went nowhere");
    // With 4 KB pages A7 still chooses the slave.
    m.bus.memc.set_page_size(0);
    // (an even logical page: with 4 KB pages A12 is also its lowest bit)
    m.write(0x0380_0000 | 2 << 12 | 1 << 7, 0);
    assert_eq!(m.read(0x2000), 0x5151_5151);

    // One MEMC ignores A22 and up: its physical space repeats.
    let mut single = running(MachineConfiguration { ram_kb: 4096, ..Default::default() });
    single.write(0x0200_0000, 0x0102_0304);
    assert_eq!(single.read(0x0240_0000), 0x0102_0304);
}

#[test]
fn a540_memcs_have_128_pages_each() {
    let pages =
        |ram_kb| running(MachineConfiguration { ram_kb, ..model(MachineModel::A540) }).bus.memc.mapped_pages().1;
    assert_eq!(pages(4096), 128);
    assert_eq!(pages(16384), 512);
}

/// 4 MB ROMs: MEMC's high ROM space is 8 MB and the sockets are wired for
/// 4 MB, so a ROM that size is all there at &3800000, and mirrored once.
#[test]
fn the_whole_of_a_4_mb_rom_is_mapped() {
    let mut image: Vec<u8> = (0..4 << 20).map(|i| (i >> 12) as u8).collect();
    image[..4].copy_from_slice(&[0x10, 0x00, 0x00, 0xEA]);
    let memc = Memc::new(1 << 20, &image, 8, false);
    assert_eq!(memc.rom().len(), 4 << 20);
    for offset in [0, 0x1F_F000, 0x20_0000, 0x3F_F000] {
        let expected = memc.rom_word(offset);
        assert_eq!((expected >> 8) as u8, (offset >> 12) as u8, "&{offset:x} is its own");
        assert_eq!(memc.rom_word(0x0380_0000 + offset), expected);
        assert_eq!(memc.rom_word(0x03C0_0000 + offset), expected, "mirrored above &3C00000");
    }
}

// MARK: The ARM3's cache

/// A cached word costs one processor cycle; a miss fetches a line.
#[test]
fn a_cache_hit_is_faster_than_a_miss() {
    let mut m = running(MachineConfiguration { cpu: CpuType::Arm3, ..Default::default() });
    let cache = |m: &mut arc_core::machine::Machine, set: &dyn Fn(&mut Arm3Cache)| {
        set(m.bus.memc.cache.as_mut().unwrap());
    };
    cache(&mut m, &|c| {
        c.write(3, 1 << 28); // the ROM's area is cacheable
        c.write(2, 1);
    });
    m.bus.memc.cache_control_changed();
    let cost = |m: &mut arc_core::machine::Machine, address| {
        let start = m.ticks();
        m.read(address);
        m.ticks() - start
    };
    let miss = cost(&mut m, 0x0380_0100);
    assert_eq!(cost(&mut m, 0x0380_0104), 1);
    assert!(miss > 4 * m.bus.memc.s_cycle);
    cache(&mut m, &|c| c.write(1, 0)); // flush
    assert_eq!(cost(&mut m, 0x0380_0104), miss);
}

// MARK: IOC

#[test]
fn timer_0_interrupts_on_time() {
    let mut m = a3000();
    // Latch 19999: 20000 counts at 2 MHz are 10 ms.
    m.write_byte(0x0320_0040, 0x1F);
    m.write_byte(0x0320_0044, 0x4E);
    m.write_byte(0x0320_0048, 0);
    let start = m.ticks();
    m.write_byte(0x0320_0014, 0x20);
    while m.bus.board.ioc.irq_a_status & 0x20 == 0 {
        m.run(240);
    }
    let elapsed = (m.ticks() - start) as f64 / 24_000_000.0;
    assert!((elapsed - 0.010).abs() <= 0.0002, "{elapsed}");
}

#[test]
fn vsync_sets_irq_a() {
    let mut m = synthetic();
    m.run_seconds(0.05);
    assert!(m.bus.board.ioc.counts[3] > 0);
    assert!(m.bus.vidc.frame_count > 0);
}

// MARK: VIDC

/// Regression: video DMA cycle stealing must not stretch the raster line.
/// Lemmings times its panel palette split with IOC timer 1 from vsync;
/// 64 µs + DMA cost per line ran frames at 45.6 Hz and split 17 lines early.
#[test]
fn video_dma_doesnt_change_the_frame_rate() {
    let mut m = a3000();
    // Like mode 13: 512-pixel lines at 8 MHz (64 µs), 312 lines, 4 bpp.
    let horizontal = [(0x80, 255), (0x84, 35), (0x88, 40), (0x8C, 60), (0x90, 220), (0x94, 240)];
    let vertical = [(0xA0, 311), (0xA4, 2), (0xA8, 21), (0xAC, 37), (0xB0, 293), (0xB4, 309)];
    for (register, value) in horizontal.into_iter().chain(vertical) {
        m.write(VIDC, register << 24 | value << 14);
    }
    m.write(VIDC, 0xE0 << 24 | 0x08);
    m.write(CONTROL | 1 << 10, 0); // video DMA on
    let start = m.bus.vidc.frame_count;
    m.run_seconds(1.0);
    let frames = (m.bus.vidc.frame_count - start) as f64;
    assert!((frames - 1_000_000.0 / (64.0 * 312.0)).abs() <= 1.0, "{frames}");
}

/// The IOEB's 25.175 MHz clock makes the same line shorter.
#[test]
fn line_time_follows_the_base_clock() {
    let mut m = synthetic();
    m.write(VIDC, 0x8000_0000 | 511 << 14); // 1024 pixels
    m.write(VIDC, 0xE000_0003); // 24 MHz pixels (divider 1)
    assert_eq!(m.bus.vidc.line_ticks(), 1024);
    m.bus.vidc.base_clock_hz = 25_175_000;
    assert_eq!(m.bus.vidc.line_ticks(), 1024 * 24_000_000 / 25_175_000);
}

/// Sound DMA streams a guest buffer from physical RAM to the sink.
#[test]
fn sound_dma_streams_the_guests_buffer() {
    let mut m = a3000();
    for i in 0..64 {
        m.write_byte(0x0200_1000 + i, 0x80);
    }
    let mut memc = |register: u32, address: u32| m.write(0x0360_0000 | register << 17 | (address >> 4) << 2, 0);
    memc(5, 0x1030); // SendN
    memc(4, 0x1000); // Sstart
    memc(6, 0); // Sptr reset: start the buffer
    m.write(CONTROL | 1 << 11, 0); // sound DMA on
    m.write(VIDC, 0xC000_0100 | 4); // SFR: 6 µs a byte
    m.run_seconds(0.01);
    assert!(m.bus.vidc.sound_bytes_non_silent > 0);
    assert!(m.bus.vidc.sound_bytes_output > 1000);
}
