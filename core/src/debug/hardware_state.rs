//! Every device's state, for the debugger's Hardware view.

use crate::bus::Bus;
use crate::cmos;
use crate::fdc765::{Job, Phase};
use crate::floppy_drive::Drives;
use crate::ide::Ide;
use crate::machine::Machine;
use crate::memc::Memc;
use crate::rtc::{Civil, Pcf8583};
use crate::scheduler::Slot;
use crate::super_io::SuperIo;
use crate::vidc::Vidc;
use crate::wd1772;
use arc_media::host::last_component;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct Row {
    pub label: String,
    pub value: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Section {
    pub name: &'static str,
    pub rows: Vec<Row>,
}

/// A section being filled in.
struct Rows(Vec<Row>);

impl Rows {
    fn add(&mut self, label: impl Into<String>, value: impl Into<String>) {
        self.0.push(Row { label: label.into(), value: value.into() });
    }
}

fn section(name: &'static str, fill: impl FnOnce(&mut Rows)) -> Section {
    let mut rows = Rows(Vec::new());
    fill(&mut rows);
    Section { name, rows: rows.0 }
}

fn hex(v: impl Into<u32>, digits: usize) -> String {
    format!("&{:0digits$X}", v.into())
}

fn bits(v: u8, names: &[&str; 8]) -> String {
    let set: Vec<&str> = (0..8).filter(|i| v & (1 << i) != 0).map(|i| names[i]).collect();
    format!("&{v:02X}{}{}", if set.is_empty() { "" } else { "  " }, set.join(" "))
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

const IRQ_A: [&str; 8] = ["printer", "serial ring", "index/ack", "vsync", "power on", "timer 0", "timer 1", "force"];
const IRQ_B: [&str; 8] =
    ["podule FIQ", "sound", "serial", "hard disc", "floppy/disc changed", "podule", "keyboard tx", "keyboard rx"];
const FIQ: [&str; 8] = ["floppy data", "floppy IRQ", "Econet", "-", "serial", "-", "podule", "force"];

fn ioc(bus: &Bus) -> Section {
    let ioc = &bus.board.ioc;
    section("IOC", |rows| {
        rows.add("IRQ A status", bits(ioc.irq_a_status, &IRQ_A));
        rows.add("IRQ A mask", bits(ioc.irq_a_mask, &IRQ_A));
        rows.add("IRQ B status", bits(ioc.irq_b_status, &IRQ_B));
        rows.add("IRQ B mask", bits(ioc.irq_b_mask, &IRQ_B));
        rows.add("FIQ status", bits(ioc.fiq_status, &FIQ));
        rows.add("FIQ mask", bits(ioc.fiq_mask, &FIQ));
        rows.add("Control", hex(ioc.control, 2));
        let names = ["timer 0", "timer 1", "timer 2 (baud)", "timer 3 (keyboard)"];
        for (name, t) in names.into_iter().zip(&ioc.timers) {
            rows.add(name, format!("count {}, latch {}", t.count(bus.board.now()), t.latch));
        }
        if bus.super_io.is_none() {
            rows.add("Latch A", hex(ioc.latch_a, 2));
            rows.add("Latch B", hex(ioc.latch_b, 2));
        }
    })
}

fn memc(m: &Memc) -> Section {
    let list = |addresses: &[u32], digits| {
        let list: Vec<String> = addresses.iter().map(|a| hex(*a, digits)).collect();
        list.join(" / ")
    };
    section("MEMC", |rows| {
        rows.add("Page size", format!("{} KB", 4 << m.page_size_code));
        rows.add("RAM", format!("{} KB, {} MHz", m.ram_size() / 1024, 24 / m.s_cycle));
        rows.add("Mode", if m.os_mode { "OS mode" } else { "-" });
        rows.add("Video DMA", on_off(m.video_dma_enabled));
        rows.add("Sound DMA", on_off(m.sound_dma_enabled));
        rows.add("ROM speed", format!("high {}, low {}", m.high_rom_speed, m.low_rom_speed));
        rows.add("Vinit / Vstart / Vend", list(&[m.vinit, m.vstart, m.vend], 6));
        rows.add("Vptr", hex(m.vptr, 6));
        rows.add("Cinit", hex(m.cinit, 6));
        rows.add("Sstart / SendN / Sptr", list(&[m.sstart, m.send_next, m.sptr], 6));
        rows.add("ROM overlay", if m.rom_overlay { "on (reset)" } else { "off" });
        let (mapped, pages) = m.mapped_pages();
        rows.add("Mapped pages", format!("{mapped} of {pages}"));
        if let Some(c) = &m.cache {
            rows.add("ARM3 cache", on_off(c.enabled()));
            rows.add("Cacheable / updateable / disruptive", list(&[c.cacheable, c.updateable, c.disruptive], 8));
        }
    })
}

fn vidc(v: &Vidc) -> Section {
    let sync = |r: u32| (r >> 14) & 0x3FF;
    section("VIDC", |rows| {
        rows.add("Beam", format!("line {}, frame {}", v.raster, v.frame_count));
        let (bpp, clock) = (v.bits_per_pixel(), v.pixel_clock_mhz());
        rows.add("Control", format!("{}: {bpp} bpp, {clock} MHz pixels", hex(v.control, 3)));
        rows.add(
            "Horizontal",
            format!(
                "cycle {}, sync {}, border {}-{}, display {}-{}",
                v.h_cycle_pixels(),
                2 * sync(v.h.sync_width) + 1,
                v.h_border_start(),
                v.h_border_end(),
                v.h_display_start(),
                v.h_display_end()
            ),
        );
        rows.add(
            "Vertical",
            format!(
                "cycle {}, sync {}, border {}-{}, display {}-{}",
                v.v_cycle(),
                sync(v.v.sync_width),
                v.v_border_start(),
                v.v_border_end(),
                v.v_display_start(),
                v.v_display_end()
            ),
        );
        rows.add("Cursor", format!("x {}, lines {}-{}", v.h_cursor_start(), v.v_cursor_start(), v.v_cursor_end()));
        rows.add("Base clock", format!("{:.3} MHz", v.base_clock_hz as f64 / 1e6));
        rows.add("Border", hex(v.border & 0x1FFF, 4));
        for (i, colour) in v.palette.iter().enumerate() {
            rows.add(format!("Palette {i}"), hex(colour & 0x1FFF, 4));
        }
        for (i, colour) in v.cursor_palette.iter().enumerate().skip(1) {
            rows.add(format!("Cursor colour {i}"), hex(colour & 0x1FFF, 4));
        }
    })
}

fn sound(v: &Vidc, m: &Memc) -> Section {
    section("Sound", |rows| {
        rows.add("Sample period", format!("{} µs per byte", (v.sfr & 0xFF) + 2));
        let positions: Vec<String> = v.stereo.iter().map(u8::to_string).collect();
        rows.add("Stereo positions", positions.join(" "));
        rows.add("DMA", on_off(m.sound_dma_enabled));
    })
}

fn floppy_drives(rows: &mut Rows, drives: &Drives) {
    for (i, d) in drives.iter().enumerate().take(2) {
        let name = match d.image() {
            Some(disc) => last_component(disc.source_path().unwrap_or("disc")).to_string(),
            None => "empty".into(),
        };
        rows.add(format!("Drive {i}"), format!("track {}, {name}", d.head_track));
    }
}

fn super_io(sio: &SuperIo, drives: &Drives) -> Section {
    let f = &sio.fdc;
    section("Floppy (82C711, 765 core)", |rows| {
        rows.add("DOR", hex(f.dor, 2));
        let rate = ["500 kbit/s", "300 kbit/s", "250 kbit/s", "1 Mbit/s"][f.data_rate as usize & 3];
        rows.add("Data rate", rate);
        let phase = match f.phase {
            Phase::Command => "command",
            Phase::Execution => "execution",
            Phase::Result => "result",
        };
        let job = match f.job {
            Job::None => "",
            Job::Seek => " (seek)",
            Job::ReadId => " (readID)",
            Job::Read => " (read)",
            Job::Write => " (write)",
            Job::Format => " (format)",
        };
        rows.add("Phase", format!("{phase}{job}"));
        let a = &f.address;
        rows.add("C H R N EOT", format!("{} {} {} {} {}", a.c, a.h, a.r, a.n, f.eot));
        let lines = [if f.interrupt { "INT" } else { "-" }, if f.data_request { "DRQ" } else { "-" }];
        rows.add("Interrupt / DRQ", lines.join(" "));
        floppy_drives(rows, drives);
    })
}

fn ide(ide: &Ide) -> Section {
    section("IDE", |rows| {
        rows.add("Status / error", format!("{} / {}", hex(ide.status, 2), hex(ide.error, 2)));
        let place = format!("{} / {} {} {}", ide.unit(), ide.cylinder(), ide.head(), ide.sector_number);
        rows.add("Drive / C H S", place);
        rows.add("Command", hex(ide.command, 2));
        for (u, d) in ide.drives.iter().enumerate() {
            let what = d.as_ref().map_or("none".into(), |d| {
                let g = d.geometry();
                format!("{}, {}×{}×{}", last_component(d.path()), g.cylinders, g.heads, g.sectors_per_track)
            });
            rows.add(format!("Drive {}", u + 4), what);
        }
    })
}

fn wd1772(bus: &Bus) -> Section {
    let (f, sched) = (&bus.fdc, &bus.board.sched);
    section("Floppy (WD1772)", |rows| {
        rows.add("Status", hex(f.status, 2));
        let registers = format!("{} / {} / {}", f.track_register, f.sector_register, hex(f.data_register, 2));
        rows.add("Track / sector / data", registers);
        rows.add(
            "Command",
            match f.command {
                wd1772::Command::Idle => "idle".into(),
                c => format!("{}, phase {}", c.name(), f.phase),
            },
        );
        rows.add(
            "Next event",
            if sched.is_scheduled(Slot::Floppy) {
                format!("in {} ticks", sched.due_time(Slot::Floppy).wrapping_sub(sched.ticks))
            } else {
                "none".into()
            },
        );
        rows.add(
            "Selected",
            f.selected_drive.map_or("none".into(), |d| {
                format!("drive {d}, side {}, {} density", f.side, if f.double_density { "double" } else { "single" })
            }),
        );
        floppy_drives(rows, &bus.drives);
    })
}

fn clock(rtc: &Pcf8583, now: u64) -> Section {
    section("Clock and CMOS (PCF8583)", |rows| {
        let t = Civil::from_unix(rtc.now_seconds(now).0);
        let time = format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", t.year, t.month, t.day, t.hour, t.minute, t.second);
        rows.add("Time", time);
        let drives = rtc.ram[cmos::DRIVES];
        rows.add("Floppies / hard discs / IDE", format!("{} / {} / {}", drives & 7, (drives >> 3) & 7, drives >> 6));
    })
}

impl Machine {
    pub fn hardware_state(&self) -> Vec<Section> {
        let bus = &self.bus;
        let mut out = vec![ioc(bus), memc(&bus.memc), vidc(&bus.vidc), sound(&bus.vidc, &bus.memc)];
        match &bus.super_io {
            Some(sio) => {
                out.push(super_io(sio, &bus.drives));
                let video_clock = ["24 MHz", "25.175 MHz", "36 MHz", "24 MHz"][sio.clock_select as usize & 3];
                out.push(section("IOEB", |rows| rows.add("Video clock", video_clock)));
                out.extend(sio.ide.as_ref().map(ide));
            }
            None => out.push(wd1772(bus)),
        }
        if let Some(h) = &bus.hdc {
            out.push(section("Hard disc (HD63463)", |rows| {
                rows.add("Status / SSB", format!("{} / {}", hex(h.status, 2), hex(h.ssb, 2)));
                rows.add("Command", hex(h.command, 2));
                rows.add(
                    "Specified",
                    if h.specified {
                        format!("{} cylinders, {} heads, {} sectors", h.nc + 1, h.nh + 1, h.ns + 1)
                    } else {
                        "no".into()
                    },
                );
                rows.add("Data request", if h.data_request { "yes" } else { "no" });
                for (u, d) in h.drives.iter().enumerate() {
                    let what = d.as_ref().map_or("none".into(), |d| {
                        format!("{}, cylinder {}", last_component(d.path()), h.cylinder[u + 1])
                    });
                    rows.add(format!("Drive {}", u + 4), what);
                }
            }));
        }
        let leds = ["Caps Lock", "Num Lock", "Scroll Lock", "-", "-", "-", "-", "-"];
        out.push(section("Keyboard", |rows| rows.add("LEDs", bits(bus.keyboard.leds, &leds))));
        out.push(clock(&bus.rtc, bus.board.now()));
        out
    }
}
