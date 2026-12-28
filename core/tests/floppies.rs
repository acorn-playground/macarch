//! The WD1772, driven through IOC as ADFS drives it: sectors read and
//! written, protected discs' faults, and the drives' disc change signals.

mod common;

use arc_core::ioc::irq_b;
use arc_core::machine::Machine;
use arc_core::snapshot::header;
use arc_core::state::Writer;
use arc_core::wd1772::Command;
use arc_media::floppy::{FloppyImage, SectorHeader, SharedFloppy};
use arc_media::model::MachineModel;
use common::machines::{Access, a3000, geometry, model, numbered_disc, synthetic_rom};

const COMMAND: u32 = 0x0331_0000;
const TRACK: u32 = 0x0331_0004;
const SECTOR: u32 = 0x0331_0008;
const DATA: u32 = 0x0331_000C;
/// Drive and side (active low).
const LATCH_A: u32 = 0x0335_0040;
/// Reset and density.
const LATCH_B: u32 = 0x0335_0018;

fn idle(m: &Machine) -> bool {
    m.bus.fdc.status & 1 == 0 && m.bus.fdc.command == Command::Idle
}

fn data_wanted(m: &Machine) -> bool {
    m.bus.board.ioc.fiq_status & 1 != 0
}

/// With the disc in drive 0, which is selected, and side 0.
fn machine(disc: &SharedFloppy) -> Machine {
    let mut m = a3000();
    m.insert_floppy(disc.clone(), 0);
    m.write_byte(LATCH_A, 0xFE);
    m.write_byte(LATCH_B, 0xFD); // no reset, double density
    m
}

/// Gives a command, and returns the status after it and the bytes it read.
fn command(m: &mut Machine, command: u8) -> (u8, Vec<u8>) {
    m.write_byte(COMMAND, command);
    let mut bytes = Vec::new();
    // Up to 2 s: record not found takes 5 or 6 revolutions.
    for _ in 0..400_000 {
        m.run(120);
        if data_wanted(m) {
            bytes.push(m.read_byte(DATA));
        }
        if idle(m) {
            break;
        }
    }
    (m.bus.fdc.status, bytes)
}

fn seek(m: &mut Machine, track: u8) {
    m.write_byte(DATA, track);
    command(m, 0x10);
}

fn first_byte(disc: &SharedFloppy, sector: usize) -> Option<u8> {
    disc.lock().unwrap().read_sector(0, 0, sector).map(|data| data[0])
}

#[test]
fn a_sector_reads_through_the_controller() {
    let mut m = a3000();
    m.insert_floppy(numbered_disc(), 0);
    m.write_byte(LATCH_A, 0xFE);
    m.write_byte(LATCH_B, 0xFD);
    m.write_byte(DATA, 3);
    m.write_byte(COMMAND, 0x10);
    while !idle(&m) {
        m.run(24_000);
    }
    assert_eq!(m.bus.drives[0].head_track, 3);
    // Sector 2 on track 3 side 1: ((3*2+1)*5+2)*1024 into the image.
    m.write_byte(LATCH_A, 0xEE); // side 1 (bit 4 low)
    m.write_byte(SECTOR, 2);
    m.write_byte(COMMAND, 0x88);
    let mut bytes = Vec::new();
    for _ in 0..50_000 {
        if bytes.len() == 1024 {
            break;
        }
        m.run(120);
        if data_wanted(&m) {
            bytes.push(m.read_byte(DATA));
        }
    }
    assert_eq!(bytes.len(), 1024);
    assert_eq!(bytes[0], (3 * 2 + 1) * 5 + 2);
    m.run_seconds(0.01);
    assert_eq!(m.bus.board.ioc.fiq_status & 2, 2, "INTRQ at the end of the command");
}

// MARK: Protection

/// 2 tracks of 2 sides: track 0 side 0 has sectors 0-3 only (4 is
/// missing), track 1 side 0 is unformatted, and track 0 side 1 has sector 2
/// with a data CRC error.
fn protected_disc() -> SharedFloppy {
    let store = (0..8 * 1024).map(|i| (i / 1024 + 1) as u8).collect();
    let sector = |side, id, slot, data_crc_error| SectorHeader {
        data_crc_error,
        ..SectorHeader::new(0, side, id, 3, id as f64 / 5.0, slot * 1024)
    };
    let side_0 = (0..4).map(|id| sector(0, id, id as i64, false)).collect();
    let layouts = vec![side_0, vec![sector(1, 2, 4, true)], vec![], vec![]];
    FloppyImage::with_layouts(store, Some(layouts), geometry(2), "test".into(), None, false).into_shared()
}

#[test]
fn a_missing_sector_gives_record_not_found() {
    let mut m = machine(&protected_disc());
    m.write_byte(TRACK, 0);
    m.write_byte(SECTOR, 3);
    let (status, bytes) = command(&mut m, 0x88);
    assert_eq!(bytes.len(), 1024);
    assert_eq!(status & 0x18, 0);
    m.write_byte(SECTOR, 4);
    let (status, bytes) = command(&mut m, 0x88);
    assert_eq!(status & 0x10, 0x10, "RNF");
    assert!(bytes.is_empty());
}

#[test]
fn read_address_fails_on_an_unformatted_track() {
    let mut m = machine(&protected_disc());
    let (status, bytes) = command(&mut m, 0xC8);
    assert_eq!(bytes.len(), 6);
    assert_eq!(status & 0x10, 0);
    seek(&mut m, 1);
    assert_eq!(m.bus.drives[0].head_track, 1);
    assert_eq!(command(&mut m, 0xC8).0 & 0x10, 0x10);
}

#[test]
fn a_data_crc_error_is_reported() {
    let mut m = machine(&protected_disc());
    m.write_byte(LATCH_A, 0xEE); // side 1
    m.write_byte(TRACK, 0);
    m.write_byte(SECTOR, 2);
    let (status, bytes) = command(&mut m, 0x88);
    assert_eq!(bytes.len(), 1024);
    assert_eq!(status & 0x08, 0x08, "CRC error");
}

#[test]
fn writing_makes_a_missing_sector_on_a_formatted_track_only() {
    let disc = protected_disc();
    let mut m = machine(&disc);
    m.write_byte(TRACK, 0);
    m.write_byte(SECTOR, 4);
    m.write_byte(COMMAND, 0xA8);
    for _ in 0..200_000 {
        m.run(120);
        if data_wanted(&m) {
            m.write_byte(DATA, 0x5A);
        }
        if idle(&m) {
            break;
        }
    }
    assert_eq!(m.bus.fdc.status & 0x10, 0);
    assert_eq!(first_byte(&disc, 4), Some(0x5A));
    assert!(disc.lock().unwrap().add_sector(0, 1, 0).is_none(), "unformatted tracks stay unformatted");
}

// MARK: Disc changes, on the machines before the A3000

/// Not switched on: its ROM is only a branch to itself.
fn original(kind: MachineModel) -> Machine {
    Machine::new(model(kind), synthetic_rom(2 << 20), None).unwrap()
}

fn disc_of(value: u8) -> SharedFloppy {
    FloppyImage::new(vec![value; 819_200], geometry(80), None, true).into_shared()
}

fn changed(m: &Machine) -> bool {
    m.bus.board.ioc.irq_b_status & irq_b::DISC_CHANGED != 0
}

fn changes(m: &Machine) -> [bool; 4] {
    std::array::from_fn(|drive| m.bus.drives[drive].disc_changed)
}

fn latch_a(m: &mut Machine, value: u8) {
    m.bus.fdc.latch_a_changed(value, &mut m.bus.drives, &mut m.bus.board);
}

/// Resets drive 0's or 1's change signal (bit 7), leaving it selected.
fn clear(m: &mut Machine, drive_select: u8) {
    latch_a(m, drive_select & 0x7F);
    latch_a(m, drive_select);
}

#[test]
fn inserting_and_ejecting_signal_a_change_and_an_empty_drive_cant_be_cleared() {
    let mut m = original(MachineModel::A440);
    let disc = disc_of(0);
    latch_a(&mut m, 0xFE); // selects 0, reset line inactive
    assert!(changed(&m), "the selected drive is empty");
    m.insert_floppy(disc.clone(), 0);
    assert!(changed(&m));
    latch_a(&mut m, 0x7E);
    assert!(!changed(&m));
    latch_a(&mut m, 0xFE);
    assert!(!changed(&m));
    m.eject_floppy(0);
    assert!(changed(&m));
    latch_a(&mut m, 0x7E);
    assert!(changed(&m));
    latch_a(&mut m, 0xFF);
    assert!(!changed(&m), "no drive is selected");
    let disc = disc.lock().unwrap();
    assert!(disc.write_protected);
    assert!(!disc.is_modified());
}

#[test]
fn each_drive_has_its_own_change_latch() {
    let mut m = original(MachineModel::A440);
    let (a, b) = (disc_of(1), disc_of(2));
    m.set_floppy(Some(a), 0);
    m.set_floppy(Some(b.clone()), 1);
    clear(&mut m, 0xFE);
    assert!(!changed(&m));
    latch_a(&mut m, 0xFD);
    assert!(changed(&m));
    clear(&mut m, 0xFD);
    assert!(!changed(&m));
    m.set_floppy(Some(b.clone()), 0);
    assert!(!changed(&m));
    latch_a(&mut m, 0xFE);
    assert!(changed(&m));
    clear(&mut m, 0xFE);
    m.bus.drives[0].head_track = 3;
    assert!(!changed(&m));
    m.set_floppy(Some(b), 0);
    assert!(!changed(&m), "the same medium");
}

#[test]
fn a_change_interrupts_if_enabled_and_other_models_dont_have_it() {
    let mut m = original(MachineModel::A440);
    m.insert_floppy(disc_of(1), 0);
    latch_a(&mut m, 0xFE);
    m.bus.board.write_ioc(0x28, irq_b::DISC_CHANGED, &mut m.bus.rtc);
    assert!(m.bus.board.ioc.irq_line);
    latch_a(&mut m, 0x7E);
    assert!(!m.bus.board.ioc.irq_line);
    use MachineModel::*;
    for kind in [A3000, A5000, A3010, A3020, A4000] {
        let mut other = original(kind);
        other.insert_floppy(disc_of(2), 0);
        latch_a(&mut other, 0xFE);
        assert!(!changed(&other), "{kind:?}");
        other.eject_floppy(0);
        assert!(!changed(&other), "{kind:?}");
    }
}

#[test]
fn snapshots_keep_the_selected_and_unselected_changes() {
    let mut m = original(MachineModel::A440);
    let (a, b) = (disc_of(1), disc_of(2));
    m.insert_floppy(a.clone(), 0);
    m.insert_floppy(b.clone(), 1);
    clear(&mut m, 0xFE);
    assert_eq!(changes(&m), [false, true, false, false]);
    let data = m.snapshot("test", 6);
    assert_eq!(header(&data).unwrap().floppy_disc_changed, Some(vec![false, true, false, false]));
    let restore = |data: &[u8]| {
        Machine::restore(data, m.rom.clone(), |d| Some(if d.drive == 0 { a.clone() } else { b.clone() }), None).unwrap()
    };
    let mut restored = restore(&data);
    assert!(!changed(&restored));
    assert_eq!(changes(&restored), changes(&m));
    latch_a(&mut restored, 0xFD);
    assert!(changed(&restored));

    // An old v2 header has no latch metadata. Its state body is unchanged.
    let length = u32::from_le_bytes(data[12..16].try_into().unwrap()) as usize;
    let (json, body) = data[16..].split_at(length);
    let mut fields: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(json).unwrap();
    fields.remove("floppyDiscChanged");
    let mut w = Writer::new();
    w.raw(&data[..12]);
    w.data(&serde_json::to_vec(&fields).unwrap());
    w.raw(body);
    let old = restore(&w.bytes);
    assert_eq!(changes(&old), [false; 4]);
    assert!(!changed(&old));
}
