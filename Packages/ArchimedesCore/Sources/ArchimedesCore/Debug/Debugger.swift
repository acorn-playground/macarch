import CArc
import Foundation

/// The debugger: breakpoints on execute, read or write (ranges, conditions,
/// hit counts, processor-mode qualifiers and log points), stepping by
/// instruction, over, out, scanline, frame or interrupt, an instruction
/// trace, a log, and the profiler.
///
/// It is created when first used (`Machine.debugger`). The CPU calls it only
/// while `ARM2.debugHooks` is on, which it is only while something needs it:
/// with nothing set, a run costs one Bool test per CPU slice. Execute
/// breakpoints and steps stop before the instruction runs; read and write
/// watchpoints stop after the instruction that made the access.
public final class Debugger {
    public struct Breakpoint: Codable, Identifiable, Sendable, Equatable {
        public struct Kind: OptionSet, Codable, Sendable, Hashable {
            public let rawValue: UInt8
            public init(rawValue: UInt8) { self.rawValue = rawValue }
            public static let execute = Kind(rawValue: 1)
            public static let read = Kind(rawValue: 2)
            public static let write = Kind(rawValue: 4)
            public static let access: Kind = [.read, .write]

            public var name: String {
                switch self {
                case .execute: return "execute"
                case .read: return "read"
                case .write: return "write"
                default: return "access"
                }
            }
        }

        public var id: Int
        public var kind: Kind
        public var start: UInt32
        public var end: UInt32
        /// Only in this processor mode (USR, FIQ, IRQ or SVC).
        public var mode: ARM2<MEMC>.Mode?
        public var condition: String?
        public var hitTarget: Int?
        public var logMessage: String?
        public var enabled = true
        public var hitCount = 0

        public init(id: Int, kind: Kind, start: UInt32, end: UInt32? = nil, mode: ARM2<MEMC>.Mode? = nil,
                    condition: String? = nil, hitTarget: Int? = nil, logMessage: String? = nil) {
            self.id = id; self.kind = kind; self.start = start; self.end = end ?? start; self.mode = mode
            self.condition = condition; self.hitTarget = hitTarget; self.logMessage = logMessage
        }

        func covers(_ a: UInt32) -> Bool { start <= end ? (a >= start && a <= end) : (a >= start || a <= end) }

        public var describe: String {
            var s = kind.name + String(format: " &%X", start) + (end != start ? String(format: "-&%X", end) : "")
            if let mode { s += " in \(mode)" }
            if let condition { s += " if \(condition)" }
            if let hitTarget { s += " from hit \(hitTarget)" }
            if let logMessage { s += " log \"\(logMessage)\"" }
            if !enabled { s += " (disabled)" }
            return s + ", hit \(hitCount) time" + (hitCount == 1 ? "" : "s")
        }
    }

    public enum StopReason: Equatable, Sendable, CustomStringConvertible {
        case breakpoint(id: Int, address: UInt32, kind: Breakpoint.Kind)
        case stepped
        case frame
        case scanline
        case interrupt(String)
        case requested
        case historyStart
        /// A BASIC breakpoint, on `line`.
        case basicBreakpoint(id: Int, line: Int)
        /// A BASIC step reached its statement.
        case basicStepped
        /// A BASIC error (see `basic.error`).
        case basicError(number: Int)

        public var description: String {
            switch self {
            case .breakpoint(let id, let a, let k): return String(format: "breakpoint %d (%@ &%X)", id, k.name, a)
            case .stepped: return "step finished"
            case .frame: return "start of frame"
            case .scanline: return "start of scanline"
            case .interrupt(let v): return "\(v) taken"
            case .requested: return "stopped"
            case .historyStart: return "reached the start of the rewind history"
            case .basicBreakpoint(let id, let line): return "BASIC breakpoint \(id) at line \(line)"
            case .basicStepped: return "BASIC step finished"
            case .basicError(let number): return "BASIC error \(number)"
            }
        }

        /// A stop in a BASIC program.
        public var isBasic: Bool {
            switch self {
            case .basicBreakpoint, .basicStepped, .basicError: true
            default: false
            }
        }
    }

    public enum RunCommand: Equatable, Sendable {
        case `continue`, stepInstruction, stepOver, stepOut, runToAddress(UInt32), nextScanline, nextFrame, nextInterrupt
    }

    public struct TraceEntry: Sendable {
        public var ticks: UInt64
        public var pc: UInt32
        public var instruction: UInt32
        public var registers: [UInt32] // R0-R14 as visible, then R15 (PC and PSR)
        public var interrupt: String?

        public var registerText: String {
            var s = (0..<15).map { String(format: "R%d=%X", $0, registers[$0]) }.joined(separator: " ")
            let psr = registers[15]
            s += " " + Debugger.flagText(psr) + " " + ARM2<MEMC>.Mode(rawValue: psr & 3)!.description
            return s
        }
    }

    public struct LogEntry: Sendable {
        public var ticks: UInt64
        public var text: String
    }

    private unowned let machine: Machine
    private let core: MachineCore
    init(_ machine: Machine) {
        self.machine = machine
        core = machine.core
    }

    private func call(_ name: String, _ args: Any...) throws -> Reply {
        try Core.with(args) { arc_machine_call(core.handle, "debugger." + name, $0, $1) }
    }

    private func ask(_ name: String, _ args: Any...) -> Reply {
        try! Core.with(args) { arc_machine_call(core.handle, "debugger." + name, $0, $1) }
    }

    private var state: Value { ask("state").value }

    public var breakpoints: [Breakpoint] { ask("breakpoints").decoded() }

    public var stopReason: StopReason? { core.status.has_debugger ? state["stopReason"].map(StopReason.init(wire:)) : nil }
    /// Counts stops, so watchers can tell a new stop from the same one.
    public var stopCount: Int { Int(core.status.stop_count) }
    public var isStopped: Bool { core.status.stopped }
    /// A step or run-to command is under way (the UI's begin).
    public var isRunningCommand: Bool { state["isRunningCommand"]!.bool }

    public var log: [LogEntry] { ask("log").value.list.map { LogEntry(ticks: $0["ticks"]!.uint64, text: $0["text"]!.string) } }
    /// Entries ever logged (the log keeps the latest), so watchers can tell what's new.
    public var logTotal: Int { state["logTotal"]!.int }
    public static let logLimit = 1000

    /// The instruction trace's latest entries.
    public struct Trace {
        fileprivate let debugger: Debugger
        public let capacity: Int

        public func last(_ n: Int) -> [TraceEntry] {
            debugger.ask("trace", n).optional?.list.map(TraceEntry.init(wire:)) ?? []
        }
        public var elements: [TraceEntry] { last(capacity) }
        public var count: Int { elements.count }
    }

    public var trace: Trace? { traceCapacity > 0 ? Trace(debugger: self, capacity: traceCapacity) : nil }
    public var traceCapacity: Int { state["traceCapacity"]!.int }

    public var symbols: SymbolTable { SymbolTable(owning: arc_machine_symbols(core.handle, false)!) }
    public var loadedSymbols: SymbolTable { SymbolTable(owning: arc_machine_symbols(core.handle, true)!) }

    public var profiler: Profiler? { ask("profiler").optional.map { Profiler(core, totals: $0) } }
    public var profiling: Bool { state["profiling"]!.bool }
    /// BASIC programs' breakpoints, steps and errors (created when first used).
    public private(set) lazy var basic = BasicDebugger(core, debugger: self)

    // MARK: Breakpoints

    @discardableResult
    public func addBreakpoint(_ b: Breakpoint) throws -> Breakpoint {
        var added = b
        added.id = try call("add", Args.fields(b)).value.int
        return added
    }

    public func updateBreakpoint(_ b: Breakpoint) throws { _ = try call("update", Args.fields(b)) }

    @discardableResult
    public func removeBreakpoint(_ id: Int) -> Bool { ask("remove", id).value.bool }

    public func removeAllBreakpoints() { _ = ask("removeAll") }

    /// Adds or removes a plain execute breakpoint at `address`.
    public func toggleBreakpoint(at address: UInt32) { _ = ask("toggle", Int(address)) }

    /// Replaces {expr} with its value (&hex), or {expr?} if it fails.
    public func interpolate(_ m: String) -> String { ask("interpolate", m).value.string }

    public func clearLog() { _ = ask("clearLog") }

    // MARK: Stops and commands

    public func resume() { _ = ask("resume") }

    public func requestStop() { _ = ask("requestStop") }

    /// Starts a command and returns; the machine stops when it completes
    /// (the app's emulation thread keeps running it).
    public func begin(_ c: RunCommand) { _ = ask("begin", c.wire) }

    /// Starts a BASIC step (from anywhere but a BASIC stop, to the next
    /// statement: Pause in BASIC) and returns.
    public func begin(basic step: BasicStep) { _ = ask("beginBasic", step.rawValue) }

    /// Runs a BASIC step until it stops the machine or `maxTicks` pass.
    @discardableResult
    public func run(basic step: BasicStep, maxTicks: UInt64, advance: (UInt64) -> Void) -> StopReason? {
        begin(basic: step)
        return finish(maxTicks: maxTicks, advance: advance)
    }

    /// Runs `c` until it stops the machine or `maxTicks` pass (tools).
    /// `advance` runs the machine (keeping rewind and the display current).
    @discardableResult
    public func run(_ c: RunCommand, maxTicks: UInt64, advance: (UInt64) -> Void) -> StopReason? {
        begin(c)
        return finish(maxTicks: maxTicks, advance: advance)
    }

    // MARK: Trace

    /// Runs what was begun: until it stops, or for `maxTicks`.
    private func finish(maxTicks: UInt64, advance: (UInt64) -> Void) -> StopReason? {
        var left = maxTicks
        while left > 0 && !isStopped {
            let start = core.ticks
            advance(min(left, 240_000)) // 10 ms at a time, to notice the stop
            let elapsed = core.ticks &- start
            left -= min(left, max(1, elapsed))
        }
        if !isStopped { _ = ask("cancel") }
        return stopReason
    }

    public func setTracing(_ capacity: Int) { _ = ask("setTracing", capacity) }

    // MARK: Profiler

    public func startProfiling() { _ = ask("startProfiling") }

    public func stopProfiling() { _ = ask("stopProfiling") }

    // MARK: Symbols

    /// Adds names and source lines. A source file's lines replace any it
    /// had before (it has been assembled again).
    public func addSymbols(_ t: SymbolTable) { arc_machine_add_symbols(core.handle, t.handle) }

    public func clearSymbols() { _ = ask("clearSymbols") }

    // MARK: Carrying over

    /// Takes another machine's breakpoints, symbols, log and trace setting
    /// (after a snapshot restore, a state load or a power cycle).
    public func adopt(_ other: Debugger) { arc_machine_adopt_debugger(core.handle, other.core.handle) }

    // MARK: Registers

    public static func flagText(_ psr: UInt32) -> String { Core.ask("names.flags", Int(psr)).value.string }

    public static let registerNames = (0...12).map { "R\($0)" } + ["R13", "R14", "PC"]

    /// Value of a register, flag or counter by name, for expressions.
    public func register(_ name: String) -> Int? { ask("register", name).optional?.int }

    public enum RegisterError: Error, CustomStringConvertible {
        case unknown(String)
        public var description: String {
            switch self { case .unknown(let n): return "unknown register \(n)" }
        }
    }

    /// Sets R0-R14 (as visible), PC, PSR, MODE or a flag (N Z C V I F).
    public func setRegister(_ name: String, _ value: UInt32) throws {
        guard ask("setRegister", name, Int(value)).value.bool else { throw RegisterError.unknown(name) }
    }

    /// Full-descending stack from R13: (address, word) pairs.
    public func stack(count: Int = 32) -> [(UInt32, UInt32?)] {
        ask("stack", count).value.list.map { ($0[0].uint32, UInt32(exactly: $0[1].int)) }
    }

    // MARK: Expressions

    /// A number (&hex, $hex, 0x, %binary, decimal) or an expression.
    /// An expression, or a source line ("hello.s:12") from assembled code.
    public func evaluate(_ text: String) throws -> UInt32 { try call("evaluate", text).value.uint32 }
}

extension ARM2.Mode: Codable {}

// How the core has them: by name, with what they carry.
extension Debugger.StopReason {
    fileprivate init(wire r: Value) {
        guard let (name, carried) = (r.raw as? [String: Any])?.first else {
            switch r.string {
            case "stepped": self = .stepped
            case "frame": self = .frame
            case "scanline": self = .scanline
            case "historyStart": self = .historyStart
            case "basicStepped": self = .basicStepped
            default: self = .requested
            }
            return
        }
        let c = Value(raw: carried)
        switch name {
        case "breakpoint": self = .breakpoint(id: c["id"]!.int, address: c["address"]!.uint32, kind: .init(rawValue: c["kind"]!.uint8))
        case "interrupt": self = .interrupt(c.string)
        case "basicBreakpoint": self = .basicBreakpoint(id: c["id"]!.int, line: c["line"]!.int)
        default: self = .basicError(number: c["number"]!.int)
        }
    }
}

extension Debugger.RunCommand {
    fileprivate var wire: Any {
        switch self {
        case .continue: "continue"
        case .stepInstruction: "stepInstruction"
        case .stepOver: "stepOver"
        case .stepOut: "stepOut"
        case .runToAddress(let address): ["runToAddress": Int(address)]
        case .nextScanline: "nextScanline"
        case .nextFrame: "nextFrame"
        case .nextInterrupt: "nextInterrupt"
        }
    }
}

extension Debugger.TraceEntry {
    fileprivate init(wire e: Value) {
        // (An interrupt being taken comes without the registers.)
        let interrupt = e[4].string.isEmpty ? nil : e[4].string
        self.init(ticks: e[0].uint64, pc: e[1].uint32, instruction: e[2].uint32,
                  registers: interrupt == nil ? e[3].list.map(\.uint32) : [], interrupt: interrupt)
    }
}

extension Debugger {
    /// The machine to carry on with, further back: at the instruction
    /// before, or the last breakpoint.
    func goBack(_ rewinder: Rewinder, toBreakpoint: Bool) throws -> Machine {
        defer { rewinder.sync() }
        return machine.successor(try Core.make { arc_machine_go_back(core.handle, rewinder.handle, toBreakpoint, $0) })
    }
}
