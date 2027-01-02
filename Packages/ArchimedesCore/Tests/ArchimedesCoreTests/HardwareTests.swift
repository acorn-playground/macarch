import Foundation
import XCTest
@testable import ArchimedesCore

/// Builds a machine around a tiny synthetic "ROM" (a branch-to-self), so
/// MEMC/IOC/VIDC can be exercised without a user-supplied RISC OS image.
func syntheticMachine(ramKB: Int = 2048) throws -> Machine {
    var rom = [UInt8](repeating: 0, count: 4096)
    // B . (0xEAFFFFFE) at the reset vector
    rom[0] = 0xFE; rom[1] = 0xFF; rom[2] = 0xFF; rom[3] = 0xEA
    let image = try ROMImage.build(parts: [rom], sources: ["synthetic"])
    var c = MachineConfiguration()
    c.ramKB = ramKB
    let m = try Machine(configuration: c, rom: image)
    m.powerOn()
    return m
}

final class FloppyTests: XCTestCase {
    #if !canImport(ObjectiveC)
    /// swift-corelibs-xctest (Linux) has no plain initialiser, and other
    /// tests make one of these for its helpers.
    convenience init() { self.init(name: "helper", testClosure: { _ in }) }
    #endif

    func syntheticDisc() -> FloppyImage {
        var data = [UInt8](repeating: 0, count: 819_200)
        for i in 0..<data.count { data[i] = UInt8(truncatingIfNeeded: i / 1024) }
        let g = DiscGeometry(sides: 2, tracks: 80, sectorsPerTrack: 5, sectorSize: 1024, firstSectorID: 0, formatName: "test")
        return FloppyImage(data: data, geometry: g)
    }

    func testCopyOnWriteOverlay() {
        let d = syntheticDisc()
        let before = d.sha256
        d.writeSector(side: 0, track: 0, sectorID: 0, data: [UInt8](repeating: 0xAA, count: 1024))
        XCTAssertTrue(d.isModified)
        XCTAssertEqual(d.readSector(side: 0, track: 0, sectorID: 0)?.first, 0xAA)
        XCTAssertEqual(d.sha256, before, "base image hash unchanged")
        d.discardChanges()
        XCTAssertEqual(d.readSector(side: 0, track: 0, sectorID: 0)?.first, 0)
    }

    func testFormatDetection() {
        XCTAssertEqual(MediaDetector.detect([UInt8](repeating: 0, count: 819_200)).geometry?.sectorSize, 1024)
        XCTAssertNil(MediaDetector.detect([UInt8](repeating: 0, count: 1234)).geometry)
    }
}

final class ROMBootTests: XCTestCase {
    static var romDir: String? {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().appendingPathComponent("../../../../roms/riscos3_11").standardized.path
        return FileManager.default.fileExists(atPath: root) ? root : nil
    }

    /// Boots the user-supplied RISC OS 3.11 ROM; skipped when absent.
    func testRISCOS311BootsDeterministically() throws {
        guard let dir = Self.romDir else { throw XCTSkip("RISC OS 3.11 ROM not present in ./roms/riscos3_11") }
        func boot() throws -> (UInt64, UInt64, Machine) {
            var c = MachineConfiguration()
            c.romPaths = [dir]
            c.powerOnKeys = [0x34]
            let m = try Machine(configuration: c)
            m.powerOn()
            m.run(seconds: 20)
            return (m.cpu.instructionCount, m.currentFrame.checksum, m)
        }
        let (i1, f1, m) = try boot()
        let (i2, f2, _) = try boot()
        XCTAssertEqual(i1, i2)
        XCTAssertEqual(f1, f2)
        XCTAssertTrue(m.recentText.contains("Acorn ADFS"), "banner printed: \(m.recentText)")
        XCTAssertEqual(m.cpu.exceptionCounts[5], 0, "no address exceptions")
    }
}

final class RISCOS2BootTests: XCTestCase {
    /// RISC OS 2.00, the spec's second ROM profile, reaches its desktop
    /// with no address exceptions; skipped without the ROM.
    func testRISCOS200Boots() throws {
        guard let dir = GameSmokeTests.romDir("riscos2_00") else { throw XCTSkip("RISC OS 2.00 ROM not present in ./roms/riscos2_00") }
        var c = MachineConfiguration()
        c.romPaths = [dir]
        c.powerOnKeys = [0x34]
        let m = try Machine(configuration: c)
        XCTAssertTrue(m.rom.versionString.hasPrefix("RISC OS 2.00"))
        m.powerOn()
        m.run(seconds: 15)
        XCTAssertTrue(m.recentText.contains("Acorn ADFS"), "banner printed: \(m.recentText)")
        XCTAssertTrue(m.recentText.contains(":0"), "desktop drive icon")
        XCTAssertEqual(m.cpu.exceptionCounts[5], 0, "no address exceptions")
    }
}

final class MemorySizeTests: XCTestCase {
    /// Every fitted RAM size passes the ROM's memory sizing and POST and is
    /// reported in the banner. Regression: 512 KB and 1 MB machines stopped
    /// on a red POST failure screen under RISC OS 3.11 when physical RAM
    /// simply wrapped instead of following MEMC's DRAM address multiplexing.
    func testEveryRAMSizeBootsOnEachROM() throws {
        var ran = 0
        for rom in ["riscos3_11", "riscos2_00"] {
            guard let dir = GameSmokeTests.romDir(rom) else { continue }
            for kb in [512, 1024, 2048, 4096] {
                var c = MachineConfiguration()
                c.romPaths = [dir]
                c.ramKB = kb
                c.powerOnKeys = [0x34]
                let m = try Machine(configuration: c)
                m.powerOn()
                m.run(seconds: 20)
                XCTAssertTrue(m.recentText.contains("RISC OS \(kb)K"), "\(rom) \(kb) KB banner: \(m.recentText.suffix(200))")
                ran += 1
            }
        }
        if ran == 0 { throw XCTSkip("no RISC OS ROMs in ./roms") }
    }

}

final class AudioTests: XCTestCase {
    /// Regression: 1-channel RISC OS sound (48 µs, 20.8 kHz) must be
    /// upsampled, not emitted one host sample per guest byte.
    func testResamplerUpsamplesSlowGuestRate() {
        var r = Resampler(outputRate: 48_000, gain: 1)
        var out: [Float] = []
        for _ in 0..<20_833 { r.push(left: 0.5, right: -0.5, inputRate: 1_000_000 / 48) { l, _ in out.append(l) } }
        XCTAssertEqual(Double(out.count), 48_000, accuracy: 2)
        // (The filter takes 32 samples to get there.)
        XCTAssertTrue(out.dropFirst(32).allSatisfy { abs($0 - 0.5) < 1e-3 })
    }

    func testResamplerRemovesWhatTheHostCantPlay() {
        var r = Resampler(outputRate: 48_000, gain: 1)
        var out: [Float] = []
        // 8 channels at 6 µs per byte: alternating +1/-1 is 83 kHz.
        for i in 0..<166_666 { r.push(left: i & 1 == 0 ? 1 : -1, right: 0, inputRate: 1_000_000 / 6) { l, _ in out.append(l) } }
        XCTAssertEqual(Double(out.count), 48_000, accuracy: 2)
        XCTAssertLessThan(out.map { abs($0) }.max()!, 0.3)
    }

}

final class JFDTests: XCTestCase {
    func testGzipMultiMember() throws {
        // Two concatenated gzip members ("Hello, " and "world").
        let a: [UInt8] = [31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 243, 72, 205, 201, 201, 215, 81, 0, 0, 5, 111, 87, 222, 7, 0, 0, 0]
        let b: [UInt8] = [31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 43, 207, 47, 202, 73, 1, 0, 67, 17, 119, 58, 5, 0, 0, 0]
        XCTAssertEqual(Gzip.inflate(a + b).map { String(decoding: $0, as: UTF8.self) }, "Hello, world")
    }

    func testHoledOutImageLoads() throws {
        let path = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../../../discimages/Holed Out!! (1989) (The Fourth Dimension) F1019900/Discs/Holed Out!! (1989) (The Fourth Dimension) F1019901.jfd").standardized.path
        guard FileManager.default.fileExists(atPath: path) else { throw XCTSkip("Holed Out JFD not present") }
        let img = try FloppyImage.open(path: path)
        XCTAssertEqual(img.geometry.tracks, 83)
        XCTAssertTrue(img.layout(side: 0, track: 15).isEmpty, "protection track is unformatted")
        XCTAssertEqual(img.layout(side: 1, track: 14).map(\.id), [0, 1, 2, 3])
        XCTAssertEqual(img.layout(side: 1, track: 17).map(\.id), [4])
        XCTAssertEqual(img.layout(side: 1, track: 17).first?.position ?? 0, 0.8, accuracy: 1e-9)
        XCTAssertEqual(Array(img.readSector(side: 0, track: 0, sectorID: 1)![1...4]), Array("Hugo".utf8))
        let report = ADFSInspector.inspect(bytes: [UInt8](FileManager.default.contents(atPath: path)!))
        XCTAssertTrue(report.root.contains { $0.name == "!BOOT" })
    }
}

final class SnapshotTests: XCTestCase {
    #if !canImport(ObjectiveC)
    /// swift-corelibs-xctest (Linux) has no plain initialiser, and other
    /// tests make one of these for its helpers.
    convenience init() { self.init(name: "helper", testClosure: { _ in }) }
    #endif

    func fingerprint(_ m: Machine) -> [String] {
        // The memory controller's state, with all the RAM.
        let memory = SHA256.hex(m.stateSections().first { $0.0 == "MEMC" }!.1)
        return ["ticks \(m.ticks)", "instr \(m.cpu.instructionCount)", "pc \(m.cpu.pc)", "psr \(m.cpu.psr)",
                "frame \(m.vidc.frameCount) \(m.currentFrame.checksum)", "memory \(memory)", "sound \(m.vidc.soundHash)",
                "fdc \(m.fdc.state)", "cmos \(m.cmos)"]
    }

    func testRoundTripIsByteIdentical() throws {
        let m = try syntheticMachine()
        m.run(seconds: 0.05)
        let a = m.snapshot()
        let m2 = try Machine.restore(snapshot: a, rom: m.rom)
        XCTAssertEqual(m2.snapshot(), a)
        XCTAssertEqual(fingerprint(m2), fingerprint(m))
    }

    func testBadSnapshotsAreRejected() throws {
        let m = try syntheticMachine()
        var s = m.snapshot()
        XCTAssertThrowsError(try Machine.restore(snapshot: Array("hello".utf8), rom: m.rom)) {
            XCTAssertEqual("\($0)", "\(SnapshotError.notASnapshot)")
        }
        s[s.count - 10] ^= 0xFF // damage the compressed body
        XCTAssertThrowsError(try Machine.restore(snapshot: s, rom: m.rom))
        var otherBytes = [UInt8](repeating: 1, count: 4096)
        otherBytes[0...3] = [0xFE, 0xFF, 0xFF, 0xEA]
        let other = try ROMImage.build(parts: [otherBytes], sources: ["other"])
        XCTAssertThrowsError(try Machine.restore(snapshot: m.snapshot(), rom: other)) {
            guard case SnapshotError.romMismatch = $0 else { return XCTFail("\($0)") }
        }
    }

    func testMissingDiscIsReported() throws {
        let m = try syntheticMachine()
        m.insertFloppy(FloppyTests().syntheticDisc())
        let s = m.snapshot()
        XCTAssertThrowsError(try Machine.restore(snapshot: s, rom: m.rom)) {
            guard case SnapshotError.mediaMissing(drive: 0, _, _) = $0 else { return XCTFail("\($0)") }
        }
    }

    /// The restored machine must continue exactly as the original would,
    /// including mid-transfer floppy state and pending scripted input.
    func testRestoredRISCOSContinuesDeterministically() throws {
        guard let dir = ROMBootTests.romDir else { throw XCTSkip("RISC OS 3.11 ROM not present in ./roms/riscos3_11") }
        var c = MachineConfiguration()
        c.romPaths = [dir]
        c.powerOnKeys = [0x34]
        let m = try Machine(configuration: c)
        let disc = FloppyTests().syntheticDisc()
        m.insertFloppy(disc)
        m.powerOn()
        m.run(seconds: 21)
        // Script some input that straddles the snapshot point, then catch
        // the floppy controller mid-command (the Filer polls the drive).
        m.keyDown(0x0C); m.run(seconds: 0.1); m.keyUp(0x0C) // F12: command line
        m.run(seconds: 0.5)
        m.scheduleTyping("CAT\n")
        m.scheduleTyping("abc", startingAt: m.ticks + 24_000_000 * 8)
        let deadline = m.ticks + 24_000_000 * 5
        while m.fdc.state.command == "idle" && m.ticks < deadline { m.run(ticks: 2_400) }
        XCTAssertNotEqual(m.fdc.state.command, "idle", "snapshot taken mid floppy command")
        XCTAssertGreaterThan(m.pendingInputEvents, 0, "snapshot taken with input pending")
        let s = m.snapshot()
        let m2 = try Machine.restore(snapshot: s, rom: m.rom) { _ in disc }
        XCTAssertEqual(fingerprint(m2), fingerprint(m))
        for _ in 0..<4 {
            m.run(seconds: 0.5); m2.run(seconds: 0.5)
            XCTAssertEqual(fingerprint(m2), fingerprint(m))
        }
    }
}

/// What crosses to the core as more than a number.
final class FacadeTests: XCTestCase {
    func testScheduledEventsArrive() throws {
        let m = try syntheticMachine()
        m.schedule(.init(tick: m.nominalTicks + 24_000, action: .keyDown(0x10)))
        m.schedule(.init(tick: m.nominalTicks + 48_000, action: .mouseMove(3, -2)))
        XCTAssertEqual(m.pendingInputEvents, 2)
        m.run(ticks: 30_000)
        XCTAssertEqual(m.pendingInputEvents, 1)
        m.run(ticks: 30_000)
        XCTAssertEqual(m.pendingInputEvents, 0)
    }

    /// Which read it is stays known while an interrupt hides whether the
    /// machine is inside it.
    func testBlockingReadsDuringInterrupts() throws {
        let m = try syntheticMachine()
        m.write(program: [0xE581_0000, 0xEF04_00C7], at: 0x0200_0000) // STR R0, [R1]; SWI Wimp_Poll
        m.cpu.psr = 0x0C00_0003
        m.cpu.pc = 0x0200_0000
        m.cpu.r[1] = 0x0380_0000 // MEMC: physical page 0 at logical page 0
        m.step()
        m.cpu.psr = 0x0C00_0000 // user mode, interrupts off
        m.cpu.pc = 4
        XCTAssertEqual(m.insideBlockingRead(), false)
        XCTAssertFalse(m.blockingReadIsWimp)
        m.step()
        XCTAssertEqual(m.insideBlockingRead(), true)
        XCTAssertTrue(m.blockingReadIsWimp)
        m.cpu.psr = 0x0C00_0002 // IRQ
        XCTAssertNil(m.insideBlockingRead())
        XCTAssertTrue(m.blockingReadIsWimp)
        m.cpu.psr = 0x0C00_0000
        XCTAssertEqual(m.insideBlockingRead(), false)
        XCTAssertFalse(m.blockingReadIsWimp)
    }

    /// A restore's discs may be nobody else's: reopened just for it.
    func testRestoreReopensItsDiscs() throws {
        let path = NSTemporaryDirectory() + "restore-\(UUID().uuidString).adf"
        defer { try? FileManager.default.removeItem(atPath: path) }
        try Data(repeating: 0x5A, count: 819_200).write(to: URL(fileURLWithPath: path))
        let m = try syntheticMachine()
        m.insertFloppy(try FloppyImage.open(path: path))
        m.run(ticks: 240_000)
        let back = try Machine.restore(snapshot: m.snapshot(), rom: m.rom)
        XCTAssertEqual(back.fdc.drives[0].disc?.sha256, m.fdc.drives[0].disc?.sha256)
        XCTAssertNotNil(back.fdc.drives[0].disc)
        back.run(ticks: 240_000); m.run(ticks: 240_000)
        XCTAssertEqual(back.snapshot(), m.snapshot())
    }
}

final class RunSplitTests: XCTestCase {
    /// Running in one call or in pieces must give the same machine.
    func testSplitRunMatchesSingleRun() throws {
        guard let dir = ROMBootTests.romDir else { throw XCTSkip("RISC OS 3.11 ROM not present in ./roms/riscos3_11") }
        var c = MachineConfiguration()
        c.romPaths = [dir]
        c.powerOnKeys = [0x34]
        let a = try Machine(configuration: c), b = try Machine(configuration: c)
        a.powerOn(); b.powerOn()
        a.run(seconds: 6)
        b.run(seconds: 2.5); b.run(seconds: 1.3); b.run(seconds: 2.2)
        for ((t, x), (_, y)) in zip(a.stateSections(), b.stateSections()) where x != y {
            let i = (0..<min(x.count, y.count)).first { x[$0] != y[$0] } ?? min(x.count, y.count)
            let lo = max(0, i - 8), hi = min(x.count, y.count, i + 16)
            let hx = x[lo..<hi].map { String(format: "%02X", $0) }.joined(), hy = y[lo..<hi].map { String(format: "%02X", $0) }.joined()
            print("DIFF section \(t) at byte \(i) of \(x.count): \(hx) vs \(hy)")
        }
        XCTAssertEqual(SnapshotTests().fingerprint(a), SnapshotTests().fingerprint(b))
    }
}

final class RewinderTests: XCTestCase {
    func testRewindReproducesThePast() throws {
        let m = try syntheticMachine()
        let r = Rewinder(intervalSeconds: 0.02, capacity: 10)
        var fingerprints: [UInt64: [String]] = [:]
        for _ in 0..<12 {
            m.run(seconds: 0.01)
            fingerprints[m.nominalTicks] = SnapshotTests().fingerprint(m)
            r.captureIfDue(m)
        }
        XCTAssertLessThanOrEqual(r.points.count, 10)
        // Any recorded moment after the earliest point can be revisited.
        let target = r.points[1].ticks + 240_000 // 10 ms after a point
        let back = try XCTUnwrap(try r.machine(at: target, from: m))
        XCTAssertEqual(SnapshotTests().fingerprint(back), fingerprints[target])
        XCTAssertEqual(r.points.last?.ticks, r.points[1].ticks, "later history discarded")
        XCTAssertEqual(r.points[0].thumbnail.count, Rewinder.thumbnailWidth * Rewinder.thumbnailHeight)
    }
}

final class SnapshotCostTests: XCTestCase {
    /// Rewind takes a snapshot a second on the emulation thread: keep it cheap.
    func testRewindSnapshotIsCheap() throws {
        let m = try syntheticMachine()
        m.run(seconds: 0.05)
        let start = Date()
        for _ in 0..<5 { _ = m.snapshot(compressionLevel: 1) }
        let each = Date().timeIntervalSince(start) / 5
        print(String(format: "snapshot (level 1): %.1f ms", each * 1000))
        XCTAssertLessThan(each, 0.1, "a rewind point must not stall the emulation thread")
        let r = Rewinder()
        let t = Date()
        r.capture(m)
        print(String(format: "rewind capture: %.1f ms", Date().timeIntervalSince(t) * 1000))
    }
}

final class DiscSaveTests: XCTestCase {
    func testSaveChangesWritesMergedImageAndResetsOverlay() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("macarch-save-\(UUID())")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let path = dir.appendingPathComponent("disc.adf").path
        try Data(FloppyTests().syntheticDisc().mergedImage()).write(to: URL(fileURLWithPath: path))
        let img = try FloppyImage.open(path: path)
        let originalHash = img.sha256
        img.writeSector(side: 1, track: 3, sectorID: 2, data: [UInt8](repeating: 0xAB, count: 1024))
        XCTAssertTrue(img.isModified)
        // Save As leaves the original untouched.
        let copy = dir.appendingPathComponent("copy.adf").path
        try img.saveChanges(to: copy)
        XCTAssertFalse(img.isModified)
        XCTAssertEqual(img.sourcePath, copy)
        XCTAssertEqual(SHA256.hex([UInt8](FileManager.default.contents(atPath: path)!)), originalHash)
        let reopened = try FloppyImage.open(path: copy)
        XCTAssertEqual(reopened.readSector(side: 1, track: 3, sectorID: 2)?.first, 0xAB)
        XCTAssertEqual(reopened.sha256, img.sha256)
    }
}

final class TypingTests: XCTestCase {
    /// Every printable ASCII character typed at the command line echoes back
    /// as itself under RISC OS 3.11 (checks `ArcKey.forCharacter`).
    func testTypedCharactersEcho() throws {
        guard let dir = ROMBootTests.romDir else { throw XCTSkip("RISC OS 3.11 ROM not present in ./roms/riscos3_11") }
        var c = MachineConfiguration()
        c.romPaths = [dir]
        c.powerOnKeys = [0x34]
        let m = try Machine(configuration: c)
        m.powerOn()
        m.run(seconds: 21)
        m.keyDown(0x0C); m.run(seconds: 0.1); m.keyUp(0x0C)
        m.run(seconds: 0.5)
        let text = "Ab1!2@3#4$5%6^7&8*9(0)-_=+[{]}\\|;:'\",<.>/?`~"
        m.scheduleTyping(text, startingAt: m.nominalTicks, intervalMs: 60)
        m.run(seconds: Double(text.count) * 0.12 + 1)
        XCTAssertTrue(m.recentText.hasSuffix(text), "echo: \(m.recentText.suffix(80))")
    }
}
