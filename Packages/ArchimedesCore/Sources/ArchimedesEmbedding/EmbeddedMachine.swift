import ArchimedesCore
import Foundation

/// An Archimedes for hosts that aren't the Mac app: a browser (through the
/// WebAssembly exports), a headless worker, or a native test comparing the
/// two. Everything goes in and comes out as bytes and integers: no file
/// paths, wall clocks or threads. The host decides when time passes, by
/// calling `run(ticks:)`.
///
/// It's a thin layer over `Machine`: the same emulation, snapshots,
/// launcher and video the app uses.
public final class EmbeddedMachine {
    public enum Failure: Error, CustomStringConvertible, Equatable {
        case badArgument(String)
        case rom(String)
        case configuration(String)
        case media(String)
        case snapshot(String)

        /// Stable codes for the C ABI (negated there).
        public var code: Int32 {
            switch self {
            case .badArgument: 2
            case .rom: 3
            case .configuration: 4
            case .media: 5
            case .snapshot: 6
            }
        }

        public var description: String {
            switch self {
            case .badArgument(let s): "bad argument: \(s)"
            case .rom(let s): "ROM: \(s)"
            case .configuration(let s): "configuration: \(s)"
            case .media(let s): "disc: \(s)"
            case .snapshot(let s): "snapshot: \(s)"
            }
        }
    }

    /// Largest file a host may hand over (ROMs are 2 MB, floppies 1.6 MB;
    /// snapshots of a 16 MB machine compress well below this).
    public static let maxInputBytes = 32 << 20
    /// Most ticks one `run` call may cover (10 guest seconds), so a host
    /// can't ask for unbounded work in one call.
    public static let maxRunTicks: UInt64 = 10 * UInt64(MasterClock.ticksPerSecond)

    private let core: EmbeddedCore
    public private(set) var machine: Machine
    public let rom: ROMImage
    /// How often the launcher looks at the machine (the app's timer's 0.25 s).
    static let launcherInterval = UInt64(MasterClock.ticksPerSecond) / 4

    /// The latest frame as RGBA8 (row-major, top row first), and which
    /// frame it is.
    public private(set) var rgba: [UInt8] = []
    public private(set) var rgbaFrameNumber: UInt64 = .max
    public private(set) var frameWidth = 0
    public private(set) var frameHeight = 0
    public private(set) var frameScaleX = 1
    public private(set) var frameScaleY = 1

    /// - Parameters:
    ///   - model: a `MachineModel` raw value ("A3000", "A5000"...).
    ///   - ramKB: 0 for the model's usual memory.
    ///   - cmosReset: hold Delete at power-on, so RISC OS starts from its
    ///     default configuration (as the app does on a first boot and for a
    ///     Classic).
    ///   - rom: a RISC OS ROM image (one file, as the app takes).
    public init(model: String, ramKB: Int = 0, cmosReset: Bool = true, rom romBytes: [UInt8]) throws {
        guard ramKB >= 0 else { throw Failure.configuration("\(ramKB) KB of memory") }
        core = try Self.failing { try EmbeddedCore(model: model, ramKB: ramKB, cmosReset: cmosReset, rom: romBytes) }
        rom = try Self.failing { try ROMImage.build(parts: [romBytes], sources: ["host"]) }
        machine = core.machine(rom: rom)
    }

    // MARK: Time

    public var ticks: UInt64 { machine.ticks }
    public var frameCount: UInt64 { machine.vidc.frameCount }
    public static var ticksPerSecond: Int { Int(MasterClock.ticksPerSecond) }

    /// Runs `n` ticks (24 MHz) of guest time, stepping a Classic's launcher
    /// at fixed guest times on the way (so the result doesn't depend on how
    /// the host divides time up).
    /// Does something, with its failure (if it fails) as this class's own.
    private static func failing<T>(_ body: () throws -> T) throws -> T {
        do { return try body() } catch let fault as EmbeddingFault {
            throw switch fault.code {
            case 2: Failure.badArgument(fault.reason)
            case 3: Failure.rom(fault.reason)
            case 4: Failure.configuration(fault.reason)
            case 5: Failure.media(fault.reason)
            default: Failure.snapshot(fault.reason)
            }
        }
    }

    @discardableResult
    private func call(_ name: String, _ args: Any...) throws -> Reply {
        try Self.failing { try core.with(name, args) }
    }

    public func run(ticks n: UInt64) throws -> Machine.StopReason {
        guard n <= Self.maxRunTicks else { throw Failure.badArgument("run of \(n) ticks (at most \(Self.maxRunTicks))") }
        return [.completed, .stopped, .instructionBudget, .frameLimit][try call("run", n).value.int]
    }

    public func powerOn() { _ = try? call("powerOn") }

    public func reset() { _ = try? call("reset") }

    /// Fits a writable IDE drive (a raw image of 512-byte sectors) and
    /// chooses the monitor, before the first power-on. `boot` starts RISC OS
    /// from the drive; `screenPages` is *Configure ScreenSize, 0 for RISC
    /// OS's own.
    public func configureIDE(bytes: [UInt8], monitor: String, boot: Bool, screenPages: Int = 0) throws {
        try call("configureIDE", Data(bytes), monitor, boot, screenPages)
        machine = core.machine(rom: rom)
        rgbaFrameNumber = .max
    }

    // MARK: Input

    /// A key (ArcKey code: 0x00-0x67, mouse buttons 0x70-0x72).
    public func key(_ code: Int, down: Bool) throws { try call("key", code, down) }

    /// Mouse movement in mouse counts (up is positive y).
    public func mouseMove(dx: Int, dy: Int) { _ = try? call("mouseMove", dx, dy) }

    /// Following the host's pointer instead of capturing it (the app's
    /// "Follow the Mac pointer"): RISC OS's pointer is steered to the spot,
    /// in frame pixels, kept inside the display area, since it can't go
    /// into the border. While RISC OS's pointer is off, as in games that
    /// draw their own, the movement (in counts, +y up) is passed on instead.
    /// nil stops steering.
    /// Returns whether RISC OS's pointer is on and the spot was in the display
    /// area, where the host can hide its own pointer.
    @discardableResult
    public func followPointer(to spot: (x: Int, y: Int)?, dx: Int = 0, dy: Int = 0) -> Bool {
        (try? call("followPointer", Args.maybe(spot.map { [$0.x, $0.y] }), dx, dy).value.bool) ?? false
    }

    /// Lets go of every key and button (the host lost focus).
    public func releaseAllKeys() { _ = try? call("releaseAllKeys") }

    // MARK: Media

    /// Puts a floppy in (ADF, ADL, JFD, HFE...: the format's found from the contents).
    public func insertFloppy(_ bytes: [UInt8], drive: Int = 0, writeProtected: Bool = false) throws {
        try call("insertFloppy", Data(bytes), drive, writeProtected)
    }

    public func ejectFloppy(drive: Int = 0) throws { try call("ejectFloppy", drive) }

    /// A floppy's contents now, writes included.
    public func floppyContents(drive: Int = 0) -> [UInt8]? { try? call("floppyContents", drive).optional?.bytes }

    // MARK: Classics

    /// Starts a Classic the way the app does: `gameJSON` is its entry from
    /// classics.json, `discs` its floppies in order (the first goes in
    /// drive 0). Call before the first `run`, on a machine made with
    /// `cmosReset`; the launcher then waits for the desktop, types the
    /// game's start and changes discs when the game asks.
    public func startClassic(gameJSON: [UInt8], discs: [[UInt8]]) throws {
        try call("startClassic", Data(gameJSON), discs.map { Data($0) })
    }

    /// Whether the launcher has typed the game's start yet.
    public var classicStarted: Bool { (try? call("classicStarted").value.bool) ?? false }

    // MARK: Video

    /// Converts the latest completed frame to RGBA, if it's new. Returns
    /// whether `rgba` changed.
    @discardableResult
    public func updateFrame() -> Bool {
        guard (try? call("updateFrame").value.bool) == true, let picture = try? call("picture").value else { return false }
        rgba = picture[0].bytes
        rgbaFrameNumber = picture[1].uint64
        (frameWidth, frameHeight) = (picture[2].int, picture[3].int)
        (frameScaleX, frameScaleY) = (picture[4].int, picture[5].int)
        return true
    }

    /// The latest frame's FNV-1a checksum (the CLI's `frameChecksum`).
    public var frameChecksum: UInt64 { (try? call("frameChecksum").value.uint64) ?? 0 }

    // MARK: Audio

    /// Sets the rate audio is resampled to (0 turns audio off).
    public func setAudioRate(_ rate: Double) { _ = try? call("setAudioRate", rate) }

    /// Interleaved stereo samples produced since the last call.
    public func takeAudio() -> [Float] { (try? call("takeAudio").value.samples) ?? [] }

    // MARK: Memory

    /// Guest memory, as the debugger sees it (no side effects); unmapped
    /// bytes read as 0.
    public func readMemory(_ address: UInt32, count: Int, logical: Bool) throws -> [UInt8] {
        try call("readMemory", Int(address), count, logical).value.bytes
    }

    // MARK: Snapshots

    /// The machine's complete state (the app's .macarch-snapshot format).
    public func saveState() -> [UInt8] { (try? call("saveState").value.bytes) ?? [] }

    /// Replaces the machine with one restored from `bytes`. Its floppies
    /// must be ones this machine has been given.
    public func restoreState(_ bytes: [UInt8]) throws {
        try call("restoreState", Data(bytes))
        machine = core.machine(rom: rom)
        rgbaFrameNumber = .max
    }

    // MARK: Status

    public var cpuPC: UInt32 { machine.cpu.currentInstructionAddress }
    public var romVersion: String { rom.versionString }
    /// Text RISC OS has printed lately (VDU output).
    public var recentText: String { machine.recentText }
}
