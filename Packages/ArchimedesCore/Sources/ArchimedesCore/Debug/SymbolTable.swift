import CArc
import Foundation

/// A line of a source file.
public struct SourceLocation: Sendable, Hashable, Codable, CustomStringConvertible {
    public let file: String
    public let line: Int
    public init(file: String, line: Int) { self.file = file; self.line = line }
    public var description: String { "\((file as NSString).lastPathComponent):\(line)" }
}

/// Names for addresses: the built-in ones (exception vectors, the I/O
/// chips' registers) and any loaded from label files or the assembler,
/// which also says which source line made the code at each address.
public struct SymbolTable: Sendable {
    private var table = Boxed(arc_symbols_new()!, copy: arc_symbols_copy, free: arc_symbols_free)
    /// The core's table, to read.
    var handle: OpaquePointer { table.handle }
    private func call(_ name: String, _ args: Any...) -> Reply {
        try! Core.with(args) { arc_symbols_call(handle, name, $0, $1) }
    }

    private mutating func change(_ name: String, _ args: Any...) {
        let handle = table.unique()
        _ = try! Core.with(args) { arc_symbols_call(handle, name, $0, $1) }
    }
    public var byName: [String: UInt32] { call("byName").decoded() }

    public init() {}

    /// Takes over one of the core's.
    init(owning handle: OpaquePointer) {
        table = Boxed(handle, copy: arc_symbols_copy, free: arc_symbols_free)
    }

    public var count: Int { arc_symbols_count(handle) }
    public var lineCount: Int { arc_symbols_line_count(handle) }

    public mutating func add(_ name: String, _ address: UInt32) { change("add", name, Int(address)) }

    public mutating func merge(_ other: SymbolTable) { arc_symbols_merge(table.unique(), other.handle) }

    // MARK: Source lines

    public mutating func addLine(_ address: UInt32, _ location: SourceLocation) {
        change("addLine", Int(address), Args.fields(location))
    }

    public var sourceFiles: Set<String> { Set(call("sourceFiles").value.strings) }

    public mutating func removeLines(inFiles files: Set<String>) { change("removeLines", Array(files)) }

    /// The source line that made the code at `address`.
    public func location(at address: UInt32) -> SourceLocation? { call("location", Int(address)).decodedOptional() }

    /// The code a source line made: the line itself, or if it made none
    /// (a comment, a label) the next one that did, within 20 lines. `file`
    /// is a full path, or just a file name when only one loaded file has it.
    public func addresses(file: String, line: Int) -> (line: Int, addresses: [UInt32])? {
        call("addresses", file, line).optional.map { ($0[0].int, $0[1].list.map(\.uint32)) }
    }

    /// "file.s:12" (a source line with code) to its first address.
    public func address(ofLine text: String) -> UInt32? { call("addressOfLine", text).optional?.uint32 }

    public func address(of name: String) -> UInt32? { call("address", name).optional?.uint32 }

    public func names(at address: UInt32) -> [String] { call("names", Int(address)).value.strings }

    /// The nearest name at or below `address` (within 4 KB), with the offset.
    public func nearest(below address: UInt32, within range: UInt32 = 4096) -> (name: String, offset: UInt32)? {
        call("nearest", Int(address), Int(range)).optional.map { ($0[0].string, $0[1].uint32) }
    }

    /// "name" or "name+&10" for an address, if one is near.
    public func describe(_ address: UInt32) -> String? { call("describe", Int(address)).optional?.string }

    // MARK: Built in

    /// The exception vectors and the I/O chips' registers.
    public static let builtIn = SymbolTable(owning: arc_symbols_built_in()!)

    // MARK: Loading

    public enum LoadError: Error, CustomStringConvertible {
        case unreadable(String), empty(String)
        public var description: String {
            switch self {
            case .unreadable(let p): return "can't read \(p)"
            case .empty(let p): return "no symbols found in \(p)"
            }
        }
    }

    /// A label file: lines such as `name = &8000`, `name: &8000`,
    /// `name EQU &8000`, `.name &8000`, or nm output (`00008000 T name`).
    public static func load(path: String) throws -> SymbolTable {
        SymbolTable(owning: try Core.make { arc_symbols_load(path, $0) })
    }

    public static func parse(_ text: String) -> SymbolTable { SymbolTable(owning: arc_symbols_parse(text)!) }
}

/// RISC OS SWI names for the disassembler (the OS's own and the Wimp's;
/// others show as numbers).
public enum SWINames {
    /// Every name to its number (OS_ and Wimp_, with and without X, and
    /// OS_WriteI), for the assembler.
    

    /// A SWI's number from its name (any case).
    public static func number(_ name: String) -> UInt32? { Core.ask("names.swi", name).optional?.uint32 }

    /// "OS_WriteC", "XWimp_Poll", "OS_WriteI+'A'", or nil when unknown.
    public static func name(_ swi: UInt32) -> String? { Core.ask("names.swiName", Int(swi)).optional?.string }
}
