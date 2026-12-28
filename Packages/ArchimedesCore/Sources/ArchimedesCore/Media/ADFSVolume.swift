import CArc
import Foundation

public enum ADFSError: Error, Equatable, LocalizedError, CustomStringConvertible {
    case notADFS
    case unsupported(String)
    case damaged(String)
    case unreadable(String)
    case writeProtected
    case badName(String)
    case exists(String)
    case locked(String)
    case notFound(String)
    case notEmpty(String)
    case directoryFull(String)
    case discFull(needed: Int, free: Int)
    case mapFull
    case changedSince

    public var errorDescription: String? { description }

    public var description: String {
        switch self {
        case .notADFS: return "The disc isn't an ADFS disc this can read (D, E or F format, or an ADFS hard disc)."
        case .unsupported(let s): return "\(s) can't be changed here yet."
        case .damaged(let s): return "The disc looks damaged: \(s)."
        case .unreadable(let s): return "Part of the disc can't be read: \(s)."
        case .writeProtected: return "The disc is write protected."
        case .badName(let s): return "\u{201C}\(s)\u{201D} isn't a name the disc can hold: up to 10 characters, without spaces or $ & @ ^ % \\ : . # * \" |."
        case .exists(let s): return "There's already a directory called \u{201C}\(s)\u{201D}."
        case .locked(let s): return "\u{201C}\(s)\u{201D} is locked."
        case .notFound(let s): return "There's no \u{201C}\(s)\u{201D} on the disc."
        case .notEmpty(let s): return "The directory \u{201C}\(s)\u{201D} isn't empty."
        case .directoryFull(let s): return "The directory \u{201C}\(s)\u{201D} is full: a directory holds at most 77 entries."
        case .discFull(let n, let f):
            return "There isn't room on the disc: that needs \(ADFSError.kb(n)), and \(ADFSError.kb(f)) is free."
        case .mapFull: return "The disc's free space is too broken up to record. Compact it in RISC OS (*Compact), then try again."
        case .changedSince: return "The disc has been written to since, so that can't be undone."
        }
    }

    static func kb(_ n: Int) -> String { n >= 10 << 20 ? "\(n >> 20) MB" : "\((n + 1023) / 1024) KB" }
}

/// An ADFS filing system to read and change: files and directories, their
/// names, addresses, types and access, the disc's name and boot option.
///
/// Old-map discs (D format floppies and old-map hard discs: a free space
/// list at &000, and 2048-byte "Hugo" directories at sector addresses),
/// L, M and S format floppies (the same map, with the old 1280-byte
/// directories) and new-map discs (E and F format floppies and new-map hard
/// discs: a zoned allocation map, "Nick" directories at fragment addresses)
/// are all handled. Big directories (E+
/// and F+ formats) aren't.
///
/// Changes are made in memory and written by `flush`; `edit` makes a change
/// all or nothing.
public final class ADFSVolume {
    public struct Entry: Sendable, Hashable, Identifiable, Codable {
        public var name: String
        public var load: UInt32
        public var exec: UInt32
        public var length: Int
        /// Bit 0 owner read, 1 owner write, 2 locked, 3 directory, 4 public read, 5 public write.
        public var attributes: UInt8
        /// Where it is: a sector address (old map) or an indirect one (new map).
        public var address: UInt32

        public var id: String { String(name.map { $0.isASCII ? Character($0.uppercased()) : $0 }) }
        public var isDirectory: Bool { attributes & 0x08 != 0 }
        public var isLocked: Bool { attributes & 0x04 != 0 }
        public var isApplication: Bool { isDirectory && name.hasPrefix("!") }
        /// The 12-bit RISC OS filetype, when the load address holds one.
        public var fileType: UInt16? { load & 0xFFF0_0000 == 0xFFF0_0000 && !isDirectory ? UInt16((load >> 8) & 0xFFF) : nil }
        public var isTyped: Bool { load & 0xFFF0_0000 == 0xFFF0_0000 }
        /// The date stamp of a typed file or directory.
        public var date: Date? {
            guard isTyped else { return nil }
            return ADFSVolume.date(load: load, exec: exec)
        }
        /// "WR/r", as *Info and the Filer show access.
        public var access: String {
            var s = ""
            if isDirectory { s += "D" }
            if isLocked { s += "L" }
            if attributes & 0x02 != 0 { s += "W" }
            if attributes & 0x01 != 0 { s += "R" }
            s += "/"
            if attributes & 0x20 != 0 { s += "w" }
            if attributes & 0x10 != 0 { s += "r" }
            return s
        }
    }

    public let store: ADFSStore
    /// The core's volume, until its edit has been written.
    private var handle: OpaquePointer?

    public init(store: ADFSStore) throws {
        self.store = store
        handle = try Core.make { arc_volume_open(store.handle, $0) }
    }

    /// Takes over the core's volume.
    private init(store: ADFSStore, handle: OpaquePointer) {
        self.store = store
        self.handle = handle
    }

    deinit { if let handle { arc_volume_free(handle) } }

    @discardableResult
    func call(_ name: String, _ args: Any...) throws -> Reply {
        try Core.with(args) { arc_volume_call(handle, name, $0, $1) }
    }

    /// Makes a change, all or nothing, with a new disc ID so RISC OS reads
    /// the disc afresh rather than trusting what it remembers of it.
    @discardableResult
    public static func edit(_ store: ADFSStore, _ change: (ADFSVolume) throws -> Void) throws -> ADFSChange {
        let v = ADFSVolume(store: store, handle: try Core.make { arc_volume_edit(store.handle, $0) })
        try change(v)
        let edited = v.handle
        v.handle = nil
        return ADFSChange(wire: try arc_volume_commit(edited).take().value)
    }

    // MARK: The disc

    /// "ADFS E", "Old-map hard disc" and so on.
    public var formatName: String { try! call("formatName").value.string }
    public var isNewMap: Bool { try! call("isNewMap").value.bool }
    /// L, M and S format: names are plain ASCII, and only R, W, L and D are kept.
    public var hasOldDirectories: Bool { try! call("hasOldDirectories").value.bool }
    public var size: Int { try! call("size").value.int }
    /// Free space that can be used: not counting a protected disc's odd tracks.
    public var freeBytes: Int { try! call("freeBytes").value.int }

    public var discName: String { try! call("discName").value.string }

    /// Letters, digits and a few others, at most ten (as *NameDisc takes).
    public static func isValidDiscName(_ s: String) -> Bool { Core.ask("adfs.isValidDiscName", s).value.bool }

    public func setDiscName(_ s: String) throws { try call("setDiscName", s) }

    /// 0 none, 1 *Load, 2 *Run, 3 *Exec the root's !Boot.
    public var bootOption: Int { try! call("bootOption").value.int }
    public func setBootOption(_ n: Int) { _ = try? call("setBootOption", n) }

    public func changeDiscID() { _ = try? call("changeDiscID") }

    // MARK: Reading

    public func entries(at path: [String]) throws -> [Entry] { try call("entries", path).decoded() }

    public func entry(_ name: String, at path: [String]) throws -> Entry { try call("entry", name, path).decoded() }

    /// The title of the directory at `path` (the root's is the disc's title).
    public func title(at path: [String]) throws -> String { try call("title", path).value.string }

    public func contents(of name: String, at path: [String]) throws -> [UInt8] { try call("contents", name, path).value.bytes }

    // MARK: Changing

    /// Saves a file, replacing an unlocked file of the same name.
    public func save(_ data: [UInt8], name: String, at path: [String], load: UInt32, exec: UInt32, attributes: UInt8 = 0x03) throws {
        try call("save", data.data, name, path, Int(load), Int(exec), Int(attributes))
    }

    /// Makes an empty directory, or does nothing if there is one of that name.
    public func makeDirectory(_ name: String, at path: [String], date: Date = Date()) throws {
        try call("makeDirectory", name, path, date.coreTime)
    }

    /// Deletes a file, or a directory (with everything in it when `recursive`).
    public func delete(_ name: String, at path: [String], recursive: Bool = false) throws {
        try call("delete", name, path, recursive)
    }

    public func rename(_ name: String, at path: [String], to newName: String) throws { try call("rename", name, path, newName) }

    /// Changes a file's load and execution addresses (so its type and date)
    /// and an object's access (a directory keeps its D).
    public func setInfo(_ name: String, at path: [String], load: UInt32? = nil, exec: UInt32? = nil, attributes: UInt8? = nil) throws {
        try call("setInfo", name, path, Args.maybe(load.map { Int($0) }), Args.maybe(exec.map { Int($0) }), Args.maybe(attributes.map { Int($0) }))
    }

    /// Writes the changed directories and the map.
    public func flush() throws { try call("flush") }

    // MARK: Checking

    /// Problems with the disc's structure: objects outside it, overlapping
    /// each other or free space. Empty when all is well.
    public func check() throws -> [String] { try call("check").value.strings }

    // MARK: Names and stamps

    public static func isValidName(_ s: String) -> Bool { Core.ask("adfs.isValidName", s).value.bool }

    /// `s` made storable here: on an L, M or S disc, hard spaces and other
    /// characters beyond ASCII become "_".
    public func storableName(_ s: String) -> String { try! call("storableName", s).value.string }

    /// The load and execution addresses of a file of `type` stamped `date`.
    public static func stamp(type: UInt16, date: Date) -> (load: UInt32, exec: UInt32) {
        let s = Core.ask("adfs.stamp", Int(type), date.coreTime).value
        return (s[0].uint32, s[1].uint32)
    }

    public static func date(load: UInt32, exec: UInt32) -> Date {
        Date(timeIntervalSince1970: Core.ask("adfs.date", Int(load), Int(exec)).value.double)
    }

    // MARK: Directories
}

extension ADFSMapping {
    /// Free space outside the unusable areas.
    var usableFreeBytes: Int {
        freeAreas.reduce(0) { total, f in
            total + (f.end - f.start) - unusable.reduce(0) { $0 + $1.clamped(to: f.start..<f.end).count }
        }
    }
}

/// How a disc's space is mapped: where objects are, and what's free.
protocol ADFSMapping: AnyObject {
    var formatName: String { get }
    var rootAddress: UInt32 { get }
    var discSize: Int { get }
    var freeBytes: Int { get }
    var freeAreas: [(start: Int, end: Int)] { get }
    var directorySignature: String { get }
    /// 2048, or 1280 for the old directories of L, M and S format.
    var directorySize: Int { get }
    /// Byte ranges new objects mustn't use, though the map may say they're
    /// free (a copy protected disc's odd tracks). Not recorded on the disc.
    var unusable: [Range<Int>] { get set }
    var discName: [UInt8] { get set }
    var bootOption: UInt8 { get set }
    /// Problems with the map itself, for `check`.
    var problems: [String] { get }
    func changeDiscID()
    /// The disc's byte ranges holding `length` bytes of the object at `address`.
    func extents(_ address: UInt32, length: Int) throws -> [(start: Int, count: Int)]
    /// Room for `length` bytes; returns the new object's address.
    func allocate(_ length: Int) throws -> UInt32
    /// Frees an object's space, unless `stillUsed` says something else shares it.
    func release(_ address: UInt32, length: Int, stillUsed: () throws -> Bool) throws
    func flush(to store: ADFSStore) throws
}
