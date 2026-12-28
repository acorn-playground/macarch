import CArc

// A local Econet: one shared, half-duplex line, its clock, and the stations
// plugged into it. Its stations run in lockstep: each runs a quantum of
// emulated time in turn, then the line delivers what they sent. What a
// station transmits reaches the others `delay` ticks after its last bit,
// never less than a quantum, so it never arrives in a station's past and
// the order the stations run in doesn't matter. (After MacBeeb's EconetBus.)
//
// Network time is counted in 24 MHz ticks. That's the Archimedes' own
// clock, and a BBC Micro's 2 MHz cycle is exactly 12 of them, so MacBeeb's
// stations can share the line's time without rounding when the two apps are
// connected. The quantum and delay are MacBeeb's: 16 µs.

/// Times on an Econet line.
public enum EconetTime {
    public static let ticksPerSecond: UInt64 = 24_000_000
    /// How long a symbol takes to cross the line, and the longest quantum:
    /// 16 µs. After a scout the sender counts 15 idle bits (75 µs at
    /// 200 kbit/s) as "not listening", so each hop must stay well inside
    /// half of that.
    public static let delay: UInt64 = 384
    /// A typical school network's clock: 200 kbit/s.
    public static let defaultClockRate = 200_000
    /// The clock rates a clock box offered.
    public static let clockRates = [50_000, 100_000, 125_000, 200_000, 250_000]

    /// One bit at `rate` bits a second, in ticks.
    public static func bitTime(rate: Int) -> Int { max(1, Int(ticksPerSecond) / max(1, rate)) }
}

/// The line, as an observer sees it: every byte-time anyone transmitted.
public struct EconetLineEvent: Sendable, Equatable {
    /// When it started, in network ticks.
    public var time: UInt64
    public var station: UInt8
    public var symbol: EconetSymbol
    /// Someone else was transmitting at the same time.
    public var collided: Bool
}

public final class EconetLine {
    /// The clock's rate in bits a second, or nil if there's no clock.
    public var clockRate: Int? {
        didSet { arc_line_set_clock_rate(handle, UInt64(clockRate ?? 0)) }
    }
    public let delay: UInt64
    /// Sees every symbol, if set. Called on the network's thread.
    public var observer: ((EconetLineEvent) -> Void)? {
        didSet { arc_line_observe(handle, observer != nil) }
    }

    private let handle: OpaquePointer
    // What's on it, kept while it is.
    private var modules: [EconetModule] = []
    private var devices: [EconetLineDevice] = []

    /// Plugs in a device (an Internet gateway).
    public func attach(device: EconetLineDevice) {
        arc_line_attach_gateway(handle, device.handle)
        devices.append(device)
    }

    public func detach(device: EconetLineDevice) {
        arc_line_detach_gateway(handle, device.handle)
        devices.removeAll { $0 === device }
    }
    /// The network's time at the start of the quantum.
    public var time: UInt64 { arc_line_time(handle) }

    public init(clockRate: Int? = EconetTime.defaultClockRate, delay: UInt64 = EconetTime.delay) {
        self.clockRate = clockRate
        self.delay = delay
        handle = arc_line_new(delay)
        arc_line_set_clock_rate(handle, UInt64(clockRate ?? 0))
    }

    deinit {
        for module in modules { arc_line_detach(handle, module.core.handle) }
        arc_line_free(handle)
    }

    /// Plugs a station in.
    public func attach(_ module: EconetModule) {
        guard !modules.contains(where: { $0.core === module.core }) else { return }
        arc_line_attach(handle, module.core.handle)
        modules.append(module)
    }

    public func detach(_ module: EconetModule) {
        guard let i = modules.firstIndex(where: { $0.core === module.core }) else { return }
        arc_line_detach(handle, module.core.handle)
        modules.remove(at: i)
    }

    public var stations: [UInt8] { modules.map(\.station) }

    /// Which stations will run (the others aren't listening), until it's
    /// said again.
    public func setRunning(_ running: (EconetModule) -> Bool) {
        let machines = modules.filter(running).map { Optional($0.core.handle) }
        arc_line_set_running(handle, machines, machines.count)
    }

    /// Before the stations run: the line's state for each that will.
    public func beginQuantum() { arc_line_begin_quantum(handle) }

    /// After the stations have each run `ticks`: what they sent goes onto
    /// the line, collisions spoil it, and it's delivered to the others.
    public func endQuantum(ticks: UInt64) {
        let count = arc_line_end_quantum(handle, ticks)
        if let observer {
            for event in UnsafeBufferPointer(start: arc_line_events(handle), count: count) { observer(EconetLineEvent(event)) }
        }
        for device in devices { device.sendOutbox() }
    }
}

/// Something on the line that isn't an emulated machine's Econet module.
public typealias EconetLineDevice = EconetGateway

/// What's on the line, a byte-time at a time.
public enum EconetSymbol: Sendable, Equatable {
    /// 01111110: between frames, or filling the line while a station holds
    /// it.
    case flag
    /// A byte of a frame.
    case byte(UInt8)
    /// One of a frame's two check bytes.
    case check
    /// Seven or more ones in a frame: the transmitter gave up on it.
    case abort
    /// Two stations transmitting at once: nothing intelligible.
    case garbage
}

extension EconetLineEvent {
    init(_ e: ArcLineEvent) {
        let symbol: EconetSymbol = switch e.symbol {
        case 0: .flag
        case 1: .byte(e.byte)
        case 2: .check
        case 3: .abort
        default: .garbage
        }
        self.init(time: e.time, station: e.station, symbol: symbol, collided: e.collided)
    }

    var core: ArcLineEvent {
        let (symbol, byte): (UInt8, UInt8) = switch symbol {
        case .flag: (0, 0)
        case .byte(let byte): (1, byte)
        case .check: (2, 0)
        case .abort: (3, 0)
        case .garbage: (4, 0)
        }
        return ArcLineEvent(time: time, station: station, symbol: symbol, byte: byte, collided: collided)
    }
}
