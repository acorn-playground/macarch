import CArc
import Foundation

// Debugging BBC BASIC programs: breakpoints on lines, stepping by
// statement, stopping on errors, and the program's calls and variables.
// (After MacBeeb's.)
//
// It works by the interpreter's own code (see BasicMemory): a hook on the
// instruction each statement is dispatched from, and one where BASIC's
// error handling starts. The hooks are on only while a BASIC breakpoint,
// step or error stop is set.

/// A breakpoint on a program line.
public struct BasicBreakpoint: Codable, Sendable, Equatable, Identifiable {
    public var id: Int
    public var line: Int
    /// Only this statement in the line (1 for the first). Without one, it
    /// stops as the line is entered: not at each statement in it, but
    /// again each time a loop goes back to it.
    public var statement: Int?
    /// A BASIC expression: only stop (or log) when it's true (not 0).
    public var condition: String?
    /// Only stop once hit this many times.
    public var hitTarget: Int?
    /// Log this (with {expression} replaced by its value) instead of
    /// stopping.
    public var logMessage: String?
    public var enabled = true
    public var hitCount = 0

    public init(id: Int = 0, line: Int, statement: Int? = nil, condition: String? = nil, hitTarget: Int? = nil,
                logMessage: String? = nil) {
        self.id = id
        self.line = line
        self.statement = statement
        self.condition = condition
        self.hitTarget = hitTarget
        self.logMessage = logMessage
    }
}

/// How far a BASIC step goes.
public enum BasicStep: String, Sendable, CaseIterable {
    /// To the next statement, into PROCs and FNs.
    case into
    /// To the next statement in this PROC or FN (or its caller's, once it
    /// returns).
    case over
    /// Until this PROC or FN returns.
    case out
}

/// The error a BASIC program stopped on.
public struct BasicError: Sendable, Equatable, Codable {
    public var number: Int
    public var message: String
    public var location: BasicLocation
    /// Whether the program has an ON ERROR handler for it.
    public var trapped: Bool
}

public final class BasicDebugger {
    public enum ErrorStop: String, Sendable, CaseIterable {
        case off
        /// Errors without an ON ERROR to handle them (Escape too, and STOP).
        case untrapped
        /// Every error, before ON ERROR sees it.
        case all
    }

    /// The BASIC in the ROM (looked for once).
    private let core: MachineCore
    private unowned let debugger: Debugger
    init(_ core: MachineCore, debugger: Debugger) {
        self.core = core
        self.debugger = debugger
    }

    private func call(_ name: String, _ args: Any...) throws -> Reply {
        try Core.with(args) { arc_machine_call(core.handle, "debugger.basic." + name, $0, $1) }
    }

    private func ask(_ name: String, _ args: Any...) -> Reply {
        try! Core.with(args) { arc_machine_call(core.handle, "debugger.basic." + name, $0, $1) }
    }

    /// The BASIC that's running, if there is one.
    public var interpreter: BasicInterpreter? { ask("interpreter").optional.map { BasicInterpreter(name: $0["name"]!.string) } }

    public var breakpoints: [BasicBreakpoint] { ask("breakpoints").decoded() }
    public var errorStop: ErrorStop {
        get { ErrorStop(rawValue: ask("errorStop").value.string)! }
        set { _ = ask("setErrorStop", newValue.rawValue) }
    }

    /// Where the machine stopped in BASIC (until it resumes).
    public var stop: BasicLocation? { ask("stop").decodedOptional() }
    /// The error, if it stopped on one.
    public var error: BasicError? { ask("error").decodedOptional() }

    // MARK: Breakpoints

    @discardableResult
    public func add(_ breakpoint: BasicBreakpoint) throws(BasicExpression.ParseError) -> BasicBreakpoint {
        var added = breakpoint
        do { added.id = try call("add", Args.fields(breakpoint)).value.int } catch { throw error as! BasicExpression.ParseError }
        return added
    }

    /// Replaces a breakpoint (same ID), keeping its hit count.
    public func update(_ breakpoint: BasicBreakpoint) throws(BasicExpression.ParseError) {
        do { _ = try call("update", Args.fields(breakpoint)) } catch { throw error as! BasicExpression.ParseError }
    }

    public func remove(id: Int) { _ = ask("remove", id) }

    public func removeAllBreakpoints() { _ = ask("removeAll") }

    // MARK: Running

    public var isStepping: Bool { ask("isStepping").value.bool }

    // MARK: The program

    /// The program line and statement `address` is in, if it's in one.
    public func location(of address: UInt32) -> BasicLocation? { ask("location", Int(address)).decodedOptional() }

    /// Whether BASIC is waiting at its prompt for a command (rather than
    /// running a program).
    public var isAtPrompt: Bool { ask("isAtPrompt").value.bool }

    /// Whether BASIC is the program running (at its prompt or not).
    public var isRunning: Bool { ask("isRunning").value.bool }

    /// Puts a tokenised program at PAGE, as LOAD would.
    public func load(_ program: [UInt8]) { _ = ask("load", program.data) }

    public enum LoadError: Error, CustomStringConvertible, Equatable {
        /// BASIC isn't running (or isn't in the ROM).
        case noBASIC
        /// BASIC is running a program.
        case running

        public var description: String {
            switch self {
            case .noBASIC: "BASIC isn't running: press F12 and type BASIC"
            case .running: "a BASIC program is running: stop it first (Escape)"
            }
        }
    }

    /// Loads a program (as `load`) if BASIC is at its prompt.
    public func loadAtPrompt(_ program: [UInt8]) throws(LoadError) {
        do { _ = try call("loadAtPrompt", program.data) } catch { throw error as! LoadError }
    }

    /// A program file's contents, tokenised: tokenised already (as SAVE
    /// writes it), or text, with or without line numbers.
    public static func program(fromFile bytes: [UInt8]) throws(BBCBasic.Error) -> [UInt8] {
        if BBCBasic.isProgram(bytes) { return bytes }
        return try BBCBasic.tokenise(String(decoding: bytes, as: UTF8.self))
    }

    /// The program as LIST shows it, a line at a time.
    public func listing() -> [(number: Int, text: String)] { ask("listing").value.list.map { ($0[0].int, $0[1].string) } }

    /// The calls being run, innermost first, ending with the main
    /// program; empty unless stopped in BASIC.
    public func callStack() -> [BasicFrame] { ask("callStack").decoded() }

    // MARK: Variables

    /// The program's variables (with those LOCAL to the PROC or FN it's
    /// stopped in marked).
    public func variables() -> [BasicVariable] { ask("variables").decoded() }

    public func variable(_ name: String) -> BasicVariable? {
        variables().first { $0.name == name }
    }

    /// An array's elements, from `first` (in the order BASIC stores them:
    /// the last index changing fastest).
    public func elements(of array: BasicVariable, from first: Int = 0, count: Int) -> [([Int], BasicValue)] {
        ask("elements", Args.fields(array), first, count).value.list.map { ($0[0].decoded(), $0[1].decoded()) }
    }

    /// Evaluates a BASIC expression with the program's variables.
    public func evaluate(_ source: String) throws -> BasicValue { try call("evaluate", source).decoded() }

    public enum SetError: Error, CustomStringConvertible {
        case noVariable(String)
        case badValue(String)

        public var description: String {
            switch self {
            case .noVariable(let name): "no variable \(name)"
            case .badValue(let why): why
            }
        }
    }

    /// Sets a variable (or with `indices`, an array element) to an
    /// expression's value.
    public func set(_ name: String, indices: [Int]? = nil, to source: String) throws {
        _ = try call("set", name, Args.maybe(indices), source)
    }
}
