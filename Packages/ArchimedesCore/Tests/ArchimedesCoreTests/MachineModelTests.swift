import Foundation
import XCTest
@testable import ArchimedesCore

final class MachineModelTests: XCTestCase {
    func testConfigurationRejectsWrongMemoryAndProcessor() throws {
        var bytes = [UInt8](repeating: 0, count: 4096)
        bytes[0] = 0xFE; bytes[1] = 0xFF; bytes[2] = 0xFF; bytes[3] = 0xEA // B .
        let rom = try ROMImage.build(parts: [bytes], sources: ["synthetic"])
        var c = MachineConfiguration(model: .a440)
        c.ramKB = 512
        XCTAssertThrowsError(try Machine(configuration: c, rom: rom))
        c = MachineConfiguration(model: .a540)
        c.cpu = .arm2
        XCTAssertThrowsError(try Machine(configuration: c, rom: rom))
        c = MachineConfiguration(model: .a540)
        XCTAssertEqual(try Machine(configuration: c, rom: rom).memc.mappedPages.total, 128)
        c.ramKB = 16384
        XCTAssertEqual(try Machine(configuration: c, rom: rom).memc.mappedPages.total, 512)
    }

    /// Snapshots written before models existed carry no model, processor or
    /// hard disc fields; they read as an A3000 with an ARM2.
    func testVersion1ConfigurationDecodes() throws {
        let json = #"{"version":1,"model":"A3000","cpu":"ARM2","ramKB":1024,"romPaths":["x"],"rtcEpoch":0,"powerOnKeys":[],"powerOnKeysMs":4000,"floppyController":"WD1772","monitor":"standard"}"#
        let c = try JSONDecoder().decode(MachineConfiguration.self, from: Data(json.utf8))
        XCTAssertEqual(c.model, .a3000)
        XCTAssertEqual(c.cpu, .arm2)
        XCTAssertEqual(c.ramKB, 1024)
        XCTAssertEqual(c.hardDiscs, [])
    }

    func rom(_ name: String) throws -> String {
        guard let dir = GameSmokeTests.romDir(name) else { throw XCTSkip("\(name) ROM not present in ./roms") }
        return dir
    }

    /// The A540's slave MEMCs: RISC OS 3.11 finds all 16 MB.
    func testA540SixteenMegabytes() throws {
        var c = MachineConfiguration(model: .a540)
        c.ramKB = 16384
        c.romPaths = [try rom("riscos3_11")]
        c.powerOnKeys = [0x34]
        let m = try Machine(configuration: c)
        m.powerOn()
        m.run(seconds: 25)
        XCTAssertTrue(m.recentText.contains("RISC OS 16384K"), m.recentText.suffix(200).description)
        XCTAssertEqual(m.cpu.exceptionCounts[5], 0)
    }

    /// Both ROMs on each A540 memory size. RISC OS 3.11 finds and maps it
    /// all. RISC OS 2.00 (the A540 shipped with 2.01) only ever programs
    /// the master and first slave (A7), never A12's two, so it stops at
    /// 8 MB; and over 4 MB its Window Manager 2.00 gives up with "Too many
    /// pages in this machine!", whose error path then unstacks from a
    /// workspace word ("TASK") and takes an address exception. That's the
    /// ROM, not the emulation.
    func testA540MemorySizesBothROMs() throws {
        for romName in ["riscos2_00", "riscos3_11"] {
            for kb in [4096, 8192, 16384] {
                var c = MachineConfiguration(model: .a540)
                c.ramKB = kb
                c.romPaths = [try rom(romName)]
                c.powerOnKeys = [0x34]
                let m = try Machine(configuration: c)
                m.powerOn()
                m.run(seconds: 25)
                let found = romName == "riscos2_00" ? min(kb, 8192) : kb
                XCTAssertTrue(m.recentText.contains("RISC OS \(found)K"), "\(romName) \(kb)K: " + m.recentText.suffix(200).description)
                XCTAssertEqual(m.memc.mappedPages.mapped, found / 32, "\(romName) \(kb)K: pages mapped")
                let wimpGivesUp = romName == "riscos2_00" && kb > 4096
                XCTAssertEqual(m.cpu.exceptionCounts[5], wimpGivesUp ? 1 : 0, "\(romName) \(kb)K: address exceptions")
            }
        }
    }

    /// A first boot holds Delete to reset CMOS, and RISC OS only looks
    /// after clearing memory: an 8 or 16 MB A540 must still get the reset,
    /// and so start the desktop in colour (not the Supervisor prompt and
    /// mode 0, as an empty CMOS gives).
    func testA540FirstBootResetsCMOS() throws {
        for kb in [8192, 16384] {
            var c = MachineConfiguration(model: .a540)
            c.ramKB = kb
            c.romPaths = [try rom("riscos3_11")]
            c.powerOnKeys = [0x34]
            let m = try Machine(configuration: c)
            XCTAssertTrue(Machine.cmosNeverConfigured(m.cmos))
            m.powerOn()
            m.run(seconds: 30)
            XCTAssertFalse(Machine.cmosNeverConfigured(m.cmos), "\(kb)K: CMOS reset")
            XCTAssertFalse(m.recentText.contains("Supervisor"), "\(kb)K: the desktop starts")
            XCTAssertTrue(m.recentText.contains("Apps"), "\(kb)K: the desktop starts")
        }
    }

    /// RISC OS 3.11 finds the ARM3 and turns its cache on, and the same
    /// BASIC loop then runs several times faster than on an ARM2.
    func testARM3CacheOnAndFaster() throws {
        func loopTime(_ cpu: CPUType) throws -> (Int, Machine) {
            var c = MachineConfiguration(model: .a3000)
            c.cpu = cpu
            c.romPaths = [try rom("riscos3_11")]
            c.powerOnKeys = [0x34]
            let m = try Machine(configuration: c)
            m.powerOn()
            m.run(seconds: 20)
            m.keyDown(0x0C); m.run(seconds: 0.1); m.keyUp(0x0C) // F12: command line
            m.run(seconds: 1)
            m.scheduleTyping("*BASIC\nT%=TIME:FOR I%=1 TO 50000:A%=I% AND 7:NEXT:PRINT \"T=\";STR$(TIME-T%)\n", intervalMs: 40)
            m.run(seconds: 30)
            let line = m.recentText.components(separatedBy: "\n").last { $0.hasPrefix("T=") }
            return (Int(line?.dropFirst(2) ?? "") ?? -1, m)
        }
        let (arm2, _) = try loopTime(.arm2)
        let (arm3, m3) = try loopTime(.arm3)
        XCTAssertTrue(m3.memc.registers.cacheEnabled ?? false, "RISC OS enables the cache")
        XCTAssertGreaterThan(arm2, 0); XCTAssertGreaterThan(arm3, 0)
        let ratio = Double(arm2) / Double(arm3)
        XCTAssertTrue((3.0...6.0).contains(ratio), "ARM3 speed-up \(ratio) (ARM2 \(arm2) cs, ARM3 \(arm3) cs)")
    }

    /// The turbo ARM3s run the same loop faster (by less than their clock
    /// ratio, as memory doesn't speed up), while the machine's clock keeps
    /// real time: ten seconds of emulation is still about 1000 centiseconds
    /// to RISC OS.
    func testTurboARM3IsFasterButKeepsRealTime() throws {
        func measure(_ cpu: CPUType) throws -> (loop: Int, tenSeconds: Int) {
            var c = MachineConfiguration(model: .a3000)
            c.cpu = cpu
            c.romPaths = [try rom("riscos3_11")]
            c.powerOnKeys = [0x34]
            let m = try Machine(configuration: c)
            m.powerOn()
            m.run(seconds: 20)
            m.keyDown(0x0C); m.run(seconds: 0.1); m.keyUp(0x0C) // F12: command line
            m.run(seconds: 1)
            m.scheduleTyping("*BASIC\nT%=TIME:FOR I%=1 TO 50000:A%=I% AND 7:NEXT:PRINT \"T=\";STR$(TIME-T%)\n", intervalMs: 40)
            m.run(seconds: 30)
            m.scheduleTyping("S%=TIME\n", intervalMs: 40)
            m.run(seconds: 10)
            m.scheduleTyping("PRINT \"S=\";STR$(TIME-S%)\n", intervalMs: 40)
            m.run(seconds: 3)
            let lines = m.recentText.components(separatedBy: "\n")
            func value(_ p: String) -> Int { Int(lines.last { $0.hasPrefix(p) }?.dropFirst(2) ?? "") ?? -1 }
            return (value("T="), value("S="))
        }
        let base = try measure(.arm3), x2 = try measure(.arm3x2), x4 = try measure(.arm3x4)
        XCTAssertTrue((1000...1250).contains(base.tenSeconds), "10 s and some typing: \(base.tenSeconds) cs")
        for r in [base, x2, x4] {
            XCTAssertGreaterThan(r.loop, 0)
            // About 10 s, plus typing the PRINT: the same whatever the processor.
            XCTAssertEqual(Double(r.tenSeconds), Double(base.tenSeconds), accuracy: 3, "RISC OS's clock keeps real time")
        }
        let r2 = Double(base.loop) / Double(x2.loop), r4 = Double(base.loop) / Double(x4.loop)
        // Less than the clock ratio: writes and cache misses run at memory speed.
        XCTAssertTrue((1.5...2.0).contains(r2), "×2 speed-up \(r2) (\(base.loop) cs, \(x2.loop) cs)")
        XCTAssertTrue((2.2...4.0).contains(r4), "×4 speed-up \(r4) (\(base.loop) cs, \(x4.loop) cs)")
    }
}

final class ADFSFormatterTests: XCTestCase {
    /// Check bytes for a 615 x 4 drive, id &1234, no name (worked out
    /// independently from the PRM's algorithms).
    func testBlankLayoutCheckBytes() {
        let d = ADFSFormatter.layout(geometry: HardDiscGeometry(cylinders: 615, heads: 4), name: "", id: 0x1234)
        XCTAssertEqual(Array(d[0x0FC...0x0FF]), [0x80, 0x33, 0x01, 0xC2])
        XCTAssertEqual(Array(d[0x100...0x102]), [0x72, 0x33, 0x01])
        XCTAssertEqual(d[0x1FF], 0xEF)
        XCTAssertEqual(d[0xBFF], 0x2C, "root directory check byte")
        XCTAssertEqual(Array(d[0xDB0...0xDBF]), [0, 0, 0, 0, 0x0A, 0x20, 0x0C, 0x0D, 0xFF, 0x03, 0x80, 0, 0, 0, 0x33, 0x01])
        XCTAssertEqual(Array(d[0xDC0...0xDC3]), [8, 32, 4, 0])
        XCTAssertEqual(Array(d[0xDD0...0xDD3]), [0x00, 0x80, 0x33, 0x01])
        XCTAssertEqual(d[0xDFF], 0xFF, "boot block checksum")
        for (g, c0, c1, boot) in [(HardDiscGeometry(cylinders: 820, heads: 6), 0x77, 0xA3, 0x2B), (HardDiscGeometry(cylinders: 1024, heads: 8), 0x12, 0x3E, 0x22)] {
            let d = ADFSFormatter.layout(geometry: g, name: "", id: 0x1234)
            XCTAssertEqual([d[0xFF], d[0x1FF], d[0xDFF]], [UInt8(c0), UInt8(c1), UInt8(boot)])
        }
    }
}

/// RISC OS drives an A440's ST506 disc that MacArch formatted: it mounts,
/// takes a 128 KB file (multi-sector transfers across tracks and heads)
/// and reads it back intact. The CMOS reset at power-on configures the
/// fitted drive.
final class HardDiscROMTests: XCTestCase {
    func testSaveAndLoadOnFormattedDisc() throws {
        var ran = 0
        for rom in ["riscos3_11", "riscos2_00"] {
            guard let dir = GameSmokeTests.romDir(rom) else { continue }
            let path = NSTemporaryDirectory() + "macarch-hd-\(UUID().uuidString).hdf"
            defer { try? FileManager.default.removeItem(atPath: path) }
            try ADFSFormatter.createFormattedImage(path: path, geometry: HardDiscGeometry(cylinders: 615, heads: 4), name: "HardDisc4")
            var c = MachineConfiguration(model: .a440)
            c.romPaths = [dir]
            c.hardDiscs = [path]
            c.powerOnKeys = [0x34]
            let m = try Machine(configuration: c)
            m.powerOn()
            m.run(seconds: 25)
            m.keyDown(0x0C); m.run(seconds: 0.1); m.keyUp(0x0C) // F12
            m.run(seconds: 1)
            m.scheduleTyping("*Save :4.$.Big 3800000 +20000\n*Load :4.$.Big 10000\n*Free :4\n", intervalMs: 40)
            m.run(seconds: 30)
            XCTAssertTrue(m.recentText.contains("Bytes free &01317200"), "\(rom): \(m.recentText.suffix(300))")
            var same = true
            for i in stride(from: 0, to: 0x20000, by: 251) where m.memc.debugRead(0x10000 + UInt32(i), space: .logical) != m.rom.data[i] { same = false; break }
            XCTAssertTrue(same, "\(rom): file read back differs from what was saved")
            ran += 1
        }
        if ran == 0 { throw XCTSkip("no RISC OS ROMs in ./roms") }
    }
}

final class ModelSnapshotTests: XCTestCase {
    /// An ARM3 A440 with a hard disc, mid-way through disc activity,
    /// restores from a snapshot and runs on exactly as the original does.
    func testARM3A440SnapshotIsDeterministic() throws {
        // The turbo ARM3 also carries a fraction of a tick between snapshots.
        for cpu in [CPUType.arm3, .arm3x4] { try snapshotIsDeterministic(cpu) }
    }

    func snapshotIsDeterministic(_ cpu: CPUType) throws {
        guard let dir = GameSmokeTests.romDir("riscos3_11") else { throw XCTSkip("RISC OS 3.11 ROM not present") }
        let path = NSTemporaryDirectory() + "macarch-snap-\(UUID().uuidString).hdf"
        defer { try? FileManager.default.removeItem(atPath: path) }
        try ADFSFormatter.createFormattedImage(path: path, geometry: HardDiscGeometry(cylinders: 615, heads: 4), name: "Snap")
        var c = MachineConfiguration(model: .a440)
        c.cpu = cpu
        c.romPaths = [dir]
        c.hardDiscs = [path]
        c.powerOnKeys = [0x34]
        let a = try Machine(configuration: c)
        a.powerOn()
        a.run(seconds: 25)
        a.keyDown(0x0C); a.run(seconds: 0.1); a.keyUp(0x0C)
        a.run(seconds: 1)
        a.scheduleTyping("*Cat :4\n*Cat :4\n", intervalMs: 40)
        a.run(seconds: 0.5)
        let snap = a.snapshot()
        let b = try Machine.restore(snapshot: snap, rom: a.rom, hardDiscs: a.hdc?.drives)
        a.run(seconds: 3)
        b.run(seconds: 3)
        XCTAssertEqual(a.cpu.instructionCount, b.cpu.instructionCount)
        let sa = a.stateSections(), sb = b.stateSections()
        for ((ta, da), (_, db)) in zip(sa, sb) { XCTAssertEqual(da, db, "section \(ta) differs") }
        XCTAssertTrue(a.memc.registers.cacheEnabled ?? false)
        XCTAssertEqual(try Snapshot.header(of: snap).hardDiscs?.first?.path, path)
    }
}

/// The A5000 family's new I/O under RISC OS 3.11: the 82C711's floppy
/// controller and IDE interface, and the IOEB.
final class NewIOTests: XCTestCase {
    func boot(_ model: MachineModel, disc: String? = nil, hardDisc: String? = nil) throws -> Machine {
        guard let dir = GameSmokeTests.romDir("riscos3_11") else { throw XCTSkip("RISC OS 3.11 ROM not present") }
        var c = MachineConfiguration(model: model)
        c.romPaths = [dir]
        c.powerOnKeys = [0x34]
        if let hardDisc { c.hardDiscs = [hardDisc] }
        let m = try Machine(configuration: c)
        if let disc { m.insertFloppy(try FloppyImage.open(path: disc)) }
        m.powerOn()
        m.run(seconds: 25)
        m.keyDown(0x0C); m.run(seconds: 0.1); m.keyUp(0x0C)
        m.run(seconds: 1)
        return m
    }

    func temporaryCopy(of name: String) throws -> String {
        let src = GameSmokeTests.root.appendingPathComponent("discimages/" + name).path
        guard FileManager.default.fileExists(atPath: src) else { throw XCTSkip("\(name) not present") }
        let dst = NSTemporaryDirectory() + "macarch-\(UUID().uuidString)-" + name
        try FileManager.default.copyItem(atPath: src, toPath: dst)
        return dst
    }

    func readBack(_ m: Machine, at address: UInt32, length: Int) -> Bool {
        stride(from: 0, to: length, by: 61).allSatisfy { m.memc.debugRead(address + UInt32($0), space: .logical) == m.rom.data[$0] }
    }

    /// The floppy (765 core: Read ID at the right data rate, DMA through
    /// the FIQ handler with terminal count) reads, writes and reads back.
    func testA5000FloppyRoundTrip() throws {
        let disc = try temporaryCopy(of: "adfs_Lemmings.adf")
        defer { try? FileManager.default.removeItem(atPath: disc) }
        let m = try boot(.a5000, disc: disc)
        m.scheduleTyping("*Cat :0\n*Save :0.$.Test 3800000 +3000\n*Load :0.$.Test 10000\n", intervalMs: 40)
        m.run(seconds: 25)
        XCTAssertTrue(m.recentText.contains("!Lemmings"), m.recentText.suffix(300).description)
        XCTAssertTrue(readBack(m, at: 0x10000, length: 0x3000), "file read back from the floppy")
        XCTAssertEqual(m.cpu.exceptionCounts[5], 0)
    }

    /// IDE on the A5000 and A3020: a formatted drive mounts and a 128 KB
    /// file (multi-sector, across heads) round-trips. IDEDiscs is set for
    /// the fitted drive after the CMOS reset.
    func testIDERoundTrip() throws {
        for model in [MachineModel.a5000, .a3020] {
            let path = NSTemporaryDirectory() + "macarch-ide-\(UUID().uuidString).hdf"
            defer { try? FileManager.default.removeItem(atPath: path) }
            try ADFSFormatter.createFormattedImage(path: path, geometry: HardDiscGeometry.idePresets[0].geometry, name: "IDE4")
            let m = try boot(model, hardDisc: path)
            m.scheduleTyping("*Save :4.$.Big 3800000 +20000\n*Load :4.$.Big 10000\n*Free :4\n", intervalMs: 40)
            m.run(seconds: 25)
            XCTAssertTrue(m.recentText.contains("Bytes used &00020E00"), "\(model): \(m.recentText.suffix(300))")
            XCTAssertTrue(readBack(m, at: 0x10000, length: 0x20000), "\(model): file read back from the IDE disc")
            XCTAssertEqual(m.configuredHardDiscs, 1)
        }
    }

    /// The A3010 (ARM250, no IDE) boots and finds its floppy drive.
    func testA3010Boots() throws {
        let m = try boot(.a3010)
        XCTAssertTrue(m.recentText.contains("RISC OS 1024K"))
        XCTAssertTrue(m.recentText.contains(":0"), "floppy drive icon")
        XCTAssertTrue(m.cpu.hasSWP)
        XCTAssertFalse(m.cpu.hasCache)
    }

    /// Mid-way through a floppy read, a snapshot restores and runs on
    /// exactly as the original (765 and IOEB state included).
    func testA5000SnapshotDuringFloppyRead() throws {
        let disc = try temporaryCopy(of: "adfs_Repton_3.adf")
        defer { try? FileManager.default.removeItem(atPath: disc) }
        let a = try boot(.a5000, disc: disc)
        a.scheduleTyping("*Cat :0\n", intervalMs: 40)
        a.run(seconds: 0.6)
        let snap = a.snapshot()
        let b = try Machine.restore(snapshot: snap, rom: a.rom) { _ in a.fdc.drives[0].disc }
        a.run(seconds: 3); b.run(seconds: 3)
        for ((t, x), (_, y)) in zip(a.stateSections(), b.stateSections()) { XCTAssertEqual(x, y, "section \(t) differs") }
    }
}

final class CMOSDriveCountTests: XCTestCase {
    /// Regression: CMOS left configured for a hard disc that is no longer
    /// fitted made ADFS wait about 40 s at start-up and left a drive icon
    /// that only gave errors. Power-on now matches the count to the drives.
    func testRemovedDriveIsUnconfigured() throws {
        guard let dir = GameSmokeTests.romDir("riscos3_11") else { throw XCTSkip("RISC OS 3.11 ROM not present") }
        let path = NSTemporaryDirectory() + "macarch-cmos-\(UUID().uuidString).hdf"
        defer { try? FileManager.default.removeItem(atPath: path) }
        try ADFSFormatter.createFormattedImage(path: path, geometry: HardDiscGeometry(cylinders: 615, heads: 4), name: "Gone")
        var c = MachineConfiguration(model: .a440)
        c.romPaths = [dir]
        c.hardDiscs = [path]
        c.powerOnKeys = [0x34]
        let first = try Machine(configuration: c)
        first.powerOn()
        first.run(seconds: 20)
        XCTAssertEqual(first.configuredHardDiscs, 1)

        c.hardDiscs = []
        c.powerOnKeys = []
        let second = try Machine(configuration: c)
        second.loadCMOS(Array(first.rtc.ram))
        second.powerOn()
        XCTAssertEqual(second.configuredHardDiscs, 0, "power-on drops the drive that is no longer fitted")
        second.run(seconds: 20)
        XCTAssertTrue(second.recentText.contains("Apps"), "desktop within 20 s")
    }
}
