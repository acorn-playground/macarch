import CArc
import Foundation

/// Versioned description of an emulated machine.
public struct MachineConfiguration: Codable, Sendable, Equatable {
    public static let currentVersion = 2
    public var version = MachineConfiguration.currentVersion
    public var model = MachineModel.a3000
    public var cpu = CPUType.arm2
    public var ramKB = 2048
    public var romPaths: [String] = []
    /// Optional persistent CMOS file (256 bytes). Not written automatically.
    public var cmosPath: String?
    /// Guest real-time clock start (Unix seconds); fixed for determinism.
    public var rtcEpoch: Int64 = 770_428_800
    /// Key codes held down from power-on (e.g. 0x34 Delete = CMOS reset).
    public var powerOnKeys: [UInt8] = []
    /// How long powerOnKeys are held, in guest milliseconds.
    public var powerOnKeysMs: Int = 4000
    public var floppyController = "WD1772"
    /// The monitor's name (a `MonitorType` raw value).
    public var monitor = "standard"
    public var monitorType: MonitorType {
        get { MonitorType(rawValue: monitor) ?? .standard }
        set { monitor = newValue.rawValue }
    }
    /// Hard disc image files, by drive number (nil: no drive fitted).
    public var hardDiscs: [String?] = []
    /// The Econet station number, with an Econet module fitted (nil: none).
    /// RISC OS reads it from CMOS byte 0, which is set to match.
    public var econetStation: Int?
    /// Configuration RISC OS is to keep, as if set with *Configure: put
    /// back at power-on, at reset and after a CMOS reset.
    public var cmosSettings: [CMOSSetting] = []

    public init() {}

    /// A configuration for `model` with its usual processor and memory.
    public init(model: MachineModel) {
        self.model = model
        cpu = model.defaultCPU
        ramKB = model.defaultRAMKB
    }

    enum CodingKeys: String, CodingKey {
        case version, model, cpu, ramKB, romPaths, cmosPath, rtcEpoch, powerOnKeys, powerOnKeysMs, floppyController, monitor, hardDiscs, econetStation, cmosSettings
    }

    // Fields added after version 1 are optional, so older snapshots load.
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        version = try c.decodeIfPresent(Int.self, forKey: .version) ?? 1
        model = try c.decodeIfPresent(MachineModel.self, forKey: .model) ?? .a3000
        cpu = try c.decodeIfPresent(CPUType.self, forKey: .cpu) ?? .arm2
        ramKB = try c.decodeIfPresent(Int.self, forKey: .ramKB) ?? 2048
        romPaths = try c.decodeIfPresent([String].self, forKey: .romPaths) ?? []
        cmosPath = try c.decodeIfPresent(String.self, forKey: .cmosPath)
        rtcEpoch = try c.decodeIfPresent(Int64.self, forKey: .rtcEpoch) ?? 770_428_800
        powerOnKeys = try c.decodeIfPresent([UInt8].self, forKey: .powerOnKeys) ?? []
        powerOnKeysMs = try c.decodeIfPresent(Int.self, forKey: .powerOnKeysMs) ?? 4000
        floppyController = try c.decodeIfPresent(String.self, forKey: .floppyController) ?? "WD1772"
        monitor = try c.decodeIfPresent(String.self, forKey: .monitor) ?? "standard"
        hardDiscs = try c.decodeIfPresent([String?].self, forKey: .hardDiscs) ?? []
        econetStation = try c.decodeIfPresent(Int.self, forKey: .econetStation)
        cmosSettings = try c.decodeIfPresent([CMOSSetting].self, forKey: .cmosSettings) ?? []
    }
}

/// Bits of one CMOS byte, by RISC OS's numbering (OS_Byte 161's: byte 0
/// is the station number, 239 the checksum).
public struct CMOSSetting: Codable, Sendable, Equatable, Hashable {
    /// The ones with names: *Configure Boot, FileSystem, Drive and RMASize.
    private static let known: [CMOSSetting] = Core.ask("configuration.settings").decoded()

    public var byte: Int
    public var mask: UInt8
    public var value: UInt8

    public init(byte: Int, mask: UInt8 = 0xFF, value: UInt8) {
        self.byte = byte; self.mask = mask; self.value = value & mask
    }

    /// Where the byte is in the clock chip's RAM: RISC OS's bytes 0-191
    /// are at &40 onwards, 192-239 at &10.
    public var physical: Int { Core.ask("configuration.physical", Args.fields(self)).value.int }

    /// *Configure FileSystem (the filing system's number: ADFS is 8).
    public static func fileSystem(_ number: UInt8) -> CMOSSetting {
        CMOSSetting(byte: Self.known[1].byte, mask: Self.known[1].mask, value: number)
    }
    /// *Configure Drive (ADFS's drive at start-up).
    public static func drive(_ n: UInt8) -> CMOSSetting {
        CMOSSetting(byte: Self.known[2].byte, mask: Self.known[2].mask, value: n)
    }
    /// *Configure Boot: run the start-up disc's boot file at power-on.
    public static let boot = known[0]
    /// *Configure RMASize, in pages.
    public static func rmaSize(pages: UInt8) -> CMOSSetting {
        CMOSSetting(byte: Self.known[3].byte, mask: Self.known[3].mask, value: pages)
    }
}

public enum MachineError: Error, CustomStringConvertible {
    case noROM
    case rom(String)
    case badConfiguration(String)
    public var description: String {
        switch self {
        case .noROM: return "No RISC OS ROM configured. Supply a ROM image (file or directory)."
        case .rom(let s): return s
        case .badConfiguration(let s): return "Bad configuration: \(s)"
        }
    }
}

/// The complete A3000: ARM2 + MEMC + IOC + VIDC + WD1772 + keyboard + CMOS.
/// Not thread-safe: all calls must be serialised by the owner.
public final class Machine {
    /// The core's.
    let core: MachineCore
    public let configuration: MachineConfiguration
    public let rom: ROMImage
    public let memc: MEMC
    public let keyboard: Keyboard
    public let rtc: PCF8583
    public let ioc: IOC
    public let vidc: VIDC
    public let fdc: WD1772
    /// The ST506 controller on 400-series machines.
    public let hdc: HD63463?
    /// The 82C711 and IOEB of the A5000 family (its floppy controller
    /// replaces the WD1772, which then only holds the drives).
    public let superIO: SuperIO?
    /// The Econet module, when one's fitted.
    public let econet: EconetModule?

    /// The floppy drives' noises (MAME's 3.5" drive recordings), mixed into
    /// the sound; nil for none.
    public var discDriveSounds: DiscDriveSounds? {
        didSet { core.ask("driveSounds", Args.maybe(discDriveSounds?.wire)) }
    }

    /// Fitted hard disc images by drive, whichever controller has them.
    public var hardDiscImages: [HardDiscImage?] { core.hardDiscImages }
    public let cpu: ARM2<MEMC>

    public var poweredOn: Bool { core.status.powered_on }
    public var resetCount: Int { Int(core.status.reset_count) }

    /// Scheduled input events (guest-time ordered).
    public struct InputEvent: Sendable {
        public enum Action: Sendable { case keyDown(UInt8), keyUp(UInt8), mouseMove(Int, Int) }
        public var tick: UInt64
        public var action: Action
        public init(tick: UInt64, action: Action) { self.tick = tick; self.action = action }
    }

    // Diagnostics
    /// Watch writes to the physical RAM behind this logical range, resolved
    /// whenever runs start (so the watch follows the page once mapped).
    public var watchLogical: (UInt32, UInt32)? {
        didSet { core.ask("watchLogical", Args.maybe(watchLogical.map { [Int($0.0), Int($0.1)] })) }
    }

    /// A write that `watchLogical` was watching for.
    public struct WatchHit: Sendable {
        public var tick: UInt64
        /// The instruction that wrote it.
        public var pc: UInt32
        public var address: UInt32
        public var value: UInt32
    }

    /// The watched writes since the last time.
    public func takeWatchHits() -> [WatchHit] {
        core.ask("takeWatchHits").value.list.map {
            WatchHit(tick: $0[0].uint64, pc: $0[1].uint32, address: $0[2].uint32, value: $0[3].uint32)
        }
    }
    public var swiCounts: [UInt32: UInt64] {
        Dictionary(uniqueKeysWithValues: core.ask("swiCounts").value.list.map { ($0[0].uint32, $0[1].uint64) })
    }
    /// SWI numbers (X bit ignored) whose calls are logged with R0-R4 to `swiLog`.
    public var swiLogFilter: Set<UInt32> {
        get { Set(core.ask("swiFilter").value.list.map(\.uint32)) }
        set { core.ask("setSWIFilter", newValue.map { Int($0) }) }
    }
    public var swiLog: RingBuffer<String> { core.log("swiLog", capacity: 512, \.string) }
    public var textOutput: RingBuffer<UInt8> {
        let text = core.ask("textOutput").value
        return RingBuffer(text[0].bytes, of: text[1].uint64, capacity: 8192)
    }
    public var deviceLog: RingBuffer<String> { core.log("deviceLog", capacity: 256, \.string) }
    public var recordSWIs = true {
        didSet { core.ask("recordSWIs", recordSWIs) }
    }

    public convenience init(configuration: MachineConfiguration) throws {
        guard !configuration.romPaths.isEmpty else { throw MachineError.noROM }
        let rom: ROMImage
        do { rom = try ROMImage.load(paths: configuration.romPaths) } catch { throw MachineError.rom("\(error)") }
        try self.init(configuration: configuration, rom: rom)
    }

    /// `hardDiscs`, when given, are already-open images to fit (by drive)
    /// instead of opening `configuration.hardDiscs`.
    public convenience init(configuration: MachineConfiguration, rom: ROMImage, hardDiscs: [HardDiscImage?]? = nil) throws {
        let handle = try Core.make([Args.json(configuration), rom.wire]) { args, n, fault in
            Self.withOptionalHandles(hardDiscs) { arc_machine_new(args, n, $0, $1, fault) }
        }
        self.init(core: MachineCore(handle), rom: rom, hardDiscs: hardDiscs)
    }

    /// One of the core's machines.
    init(core: MachineCore, rom: ROMImage, hardDiscs: [HardDiscImage?]? = nil) {
        self.core = core
        self.rom = rom
        let c = try! JSONDecoder().decode(MachineConfiguration.self, from: core.ask("configuration").value.raw as! Data)
        configuration = c
        if let hardDiscs { core.adopt(hardDiscs: hardDiscs) }
        cpu = ARM2(core)
        memc = MEMC(core)
        keyboard = Keyboard(core)
        rtc = PCF8583(core)
        ioc = IOC(core)
        vidc = VIDC(core)
        fdc = WD1772(core)
        hdc = c.model.hasST506 ? HD63463(core) : nil
        superIO = c.model.hasNewIO ? SuperIO(core, hasIDE: c.model.hasIDE) : nil
        econet = c.econetStation.map { EconetModule(core, station: UInt8($0)) }
    }

    /// A machine the core made from this one's history, which carries on with
    /// its ROM and discs.
    func successor(_ handle: OpaquePointer) -> Machine {
        let next = Machine(core: MachineCore(handle), rom: rom, hardDiscs: hardDiscImages)
        // (Its drives have this one's discs: the same objects.)
        withExtendedLifetime(fdc.drives.map(\.disc)) { _ = next.fdc.drives }
        return next
    }

    // MARK: Power / reset

    public func powerOn() { arc_machine_power_on(core.handle) }

    /// Reset button: restarts the CPU and MEMC but keeps RAM, CMOS and media.
    public func reset() { arc_machine_reset(core.handle) }

    // MARK: Execution

    public var ticks: UInt64 { core.ticks }
    /// Nominal guest time reached by the last run (excludes instruction
    /// overshoot, which is at most one instruction plus DMA); script times
    /// relative to "now" should count from this. Ticks advanced by other
    /// means (single-stepping) move it forward.
    public var nominalTicks: UInt64 { core.status.nominal_ticks }
    public var seconds: Double { Double(ticks) / Double(MasterClock.ticksPerSecond) }

    public enum StopReason: Equatable, Sendable {
        case completed
        /// The debugger has stopped the machine (see `debugger.stopReason`).
        case stopped
        case instructionBudget
        case frameLimit
    }

    // MARK: Debugger
    /// The debugger, created when first used.
    public private(set) lazy var debugger = Debugger(self)
    /// The debugger if anything has used it (so checks don't create one).
    public var debuggerIfCreated: Debugger? { core.status.has_debugger ? debugger : nil }
    /// Runs return at once while the debugger holds the machine stopped.
    public var isStoppedByDebugger: Bool { core.status.stopped }

    /// Run until the guest clock reaches `target` ticks.
    @discardableResult
    public func run(untilTick target: UInt64, maxInstructions: UInt64 = .max) -> StopReason {
        var run = arc_machine_begin_run(core.handle, target, maxInstructions)
        while true {
            let ended = arc_machine_advance(core.handle, &run)
            vidc.drain(frame: ended < 0)
            switch ended {
            case ..<0: continue
            case 0: return .completed
            case 1: return .stopped
            case 2: return .instructionBudget
            default: return .frameLimit
            }
        }
    }

    @discardableResult
    public func run(ticks n: UInt64) -> StopReason {
        // Count from the nominal end of the last run, not the overshoot.
        run(untilTick: nominalTicks &+ n)
    }

    @discardableResult
    public func run(seconds s: Double) -> StopReason { run(ticks: UInt64(s * Double(MasterClock.ticksPerSecond))) }

    /// Run until `n` more video frames have completed (bounded by `maxSeconds` guest time).
    @discardableResult
    public func runFrames(_ n: Int, maxSeconds: Double = 10) -> StopReason {
        let target = vidc.frameCount &+ UInt64(n)
        let limit = memc.ticks &+ UInt64(maxSeconds * Double(MasterClock.ticksPerSecond))
        while vidc.frameCount < target {
            if memc.ticks >= limit { return .frameLimit }
            let r = run(untilTick: min(limit, memc.ticks &+ 24_000))
            if r != .completed { return r }
        }
        return .completed
    }

    /// Executes `n` instructions (stepping into interrupts), as the
    /// debugger's Step Into does.
    @discardableResult
    public func step(_ n: Int = 1) -> StopReason {
        if !poweredOn { powerOn() }
        for _ in 0..<n {
            _ = debugger.run(.stepInstruction, maxTicks: MasterClock.ticksPerSecond) { self.run(ticks: $0) }
        }
        return isStoppedByDebugger ? .stopped : .completed
    }

    // MARK: Input

    public func keyDown(_ code: UInt8) { arc_machine_key(core.handle, code, true) }
    public func keyUp(_ code: UInt8) { arc_machine_key(core.handle, code, false) }
    public func mouseMove(dx: Int, dy: Int) { arc_machine_mouse(core.handle, Int64(dx), Int64(dy)) }

    /// Queue an input event at an absolute guest tick (reproducible scripts).
    public func schedule(_ e: InputEvent) {
        let event: [Any] = switch e.action {
        case .keyDown(let code): [e.tick, 0, Int(code), 0]
        case .keyUp(let code): [e.tick, 1, Int(code), 0]
        case .mouseMove(let dx, let dy): [e.tick, 2, dx, dy]
        }
        core.ask("schedule", event as Any)
    }

    /// Type a string with key down/up events spaced `intervalMs` apart.
    public func scheduleTyping(_ text: String, startingAt tick: UInt64? = nil, intervalMs: Int = 60) {
        core.ask("scheduleTyping", text, Args.maybe(tick), intervalMs)
    }

    public var pendingInputEvents: Int { core.status.pending_input }
    /// Whether that read is the Wimp's (Wimp_Poll) rather than a prompt's.
    public var blockingReadIsWimp: Bool { core.ask("blockingRead").optional?[1].bool ?? false }
    /// OS_Byte 129 (INKEY) calls: programs polling the keyboard.
    public var keyboardPolls: UInt64 { core.status.keyboard_polls }

    /// Whether the CPU is inside a blocking read now: in the SWI (not back in
    /// the caller's mode). Interrupt handlers don't count either way (nil).
    public func insideBlockingRead() -> Bool? { core.ask("blockingRead").optional?[0].bool }

    /// A floppy motor running or a hard disc command in progress.
    public var discsBusy: Bool { core.status.discs_busy }

    // MARK: Media

    public func insertFloppy(_ image: FloppyImage, drive: Int = 0) { core.setFloppy(image, drive: drive, log: true) }

    public func ejectFloppy(drive: Int = 0) { core.setFloppy(nil, drive: drive, log: true) }

    /// Whether the floppy drives have been still for `seconds`, so a disc's
    /// files can be changed under RISC OS without catching it part way
    /// through a transfer.
    public func floppyIsIdle(seconds: Double = 2) -> Bool { core.ask("floppyIsIdle", seconds).value.bool }

    /// Says the disc in `drive` has changed, as taking it out and putting
    /// it back would: after its files are changed from outside.
    public func noteFloppyChanged(drive: Int = 0) { core.ask("noteFloppyChanged", drive) }

    // MARK: CMOS

    public var cmos: [UInt8] { core.ask("cmos").value.bytes }

    public func loadCMOS(_ data: [UInt8]) { core.ask("loadCMOS", data.data) }

    /// Hard discs RISC OS is configured to look for (of this machine's kind).
    public var configuredHardDiscs: Int { core.ask("configuredHardDiscs").value.int }

    /// The drive ADFS starts on.
    public var configuredDrive: Int { core.ask("configuredDrive").value.int }

    /// A CMOS image RISC OS has never set up: fewer than eight
    /// configuration bytes set, besides the clock (0-15), the checksum (63)
    /// and the drive counts MacArch writes (199). A reset sets dozens.
    public static func cmosNeverConfigured(_ d: [UInt8]) -> Bool { Core.ask("configuration.neverConfigured", d.data).value.bool }

    public func saveCMOS(to path: String) throws { try Data(cmos).write(to: URL(fileURLWithPath: path)) }

    // MARK: Diagnostics

    /// Printable rendering of recent OS text output (VDU stream, control codes removed).
    public var recentText: String { core.ask("recentText").value.string }

    public var currentFrame: VideoFrame { vidc.lastFrame }
}

// MARK: - Snapshot state

extension Machine {
}

// MARK: - Indicator lights

extension Machine {
    /// The A3000's keyboard LEDs and floppy drive light.
    public struct Lights: Equatable, Sendable {
        public var capsLock = false
        public var numLock = false
        public var scrollLock = false
        public var drive = false
        public init() {}
    }

    public var lights: Lights {
        let l = core.ask("lights").value
        var lights = Lights()
        (lights.capsLock, lights.numLock, lights.scrollLock, lights.drive) = (l[0].bool, l[1].bool, l[2].bool, l[3].bool)
        return lights
    }
}
