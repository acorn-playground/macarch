import Foundation

/// Builds a formatted hard disc image (old map, as `ADFSFormatter` lays it
/// out) holding a tree of files: software that only ever came as files,
/// such as an archive of a hard-disc-only game, can then be used without
/// a RISC OS machine to copy it across.
///
/// Directories are 2048-byte "Hugo" directories, as on ADFS D floppies and
/// old-map hard discs: up to 77 entries of 26 bytes, sorted by name without
/// regard to case. An entry holds the name (up to 10 characters, ended by
/// CR when shorter), load and execution addresses, length, a three-byte
/// disc address in 256-byte units, and an attribute byte (bit 0 R, 1 W,
/// 2 L, 3 directory, 4 r, 5 w). Files are placed one after another from
/// &E00, and the free space map gets the rest of the drive.
public enum ADFSHardDiscBuilder {
    public struct Item: Sendable {
        /// RISC OS path components below "$", e.g. ["!SC2000", "!Run"].
        public var path: [String]
        public var data: [UInt8]
        public var load: UInt32
        public var exec: UInt32
        public var attributes: UInt8

        public init(path: [String], data: [UInt8], load: UInt32, exec: UInt32, attributes: UInt8 = 0x03) {
            self.path = path; self.data = data; self.load = load; self.exec = exec; self.attributes = attributes
        }

        /// A typed, date-stamped file (`type` is the 12-bit RISC OS filetype).
        public init(path: [String], data: [UInt8], type: UInt16, date: Date = Date(timeIntervalSince1970: 0)) {
            let stamp = ADFSVolume.stamp(type: type, date: date)
            self.init(path: path, data: data, load: stamp.load, exec: stamp.exec)
        }
    }

    public enum BuildError: Error, CustomStringConvertible {
        case badName(String)
        case tooManyEntries(String, Int)
        case doesNotFit(needed: Int, available: Int)
        case conflict(String)

        public var description: String {
            switch self {
            case .badName(let s): return "\"\(s)\" can't be an ADFS name (at most 10 characters, none of $&@^%\\:.#*\"| or control characters)"
            case .tooManyEntries(let d, let n): return "\(d) has \(n) entries; an old-map ADFS directory holds at most 77"
            case .doesNotFit(let n, let a): return "the files need \(n / 1024) KB but the drive has \(a / 1024) KB free"
            case .conflict(let s): return "\(s) is both a file and a directory"
            }
        }
    }

    /// Creates `path` with the files in `items` on a freshly formatted drive.
    public static func create(path: String, geometry: HardDiscGeometry, name: String, items: [Item], directories: [[String]] = [],
                              bootOption: UInt8 = 0) throws {
        _ = try Core.call("adfs.create", path, Args.fields(geometry), name, items.map(\.wire), directories, Int(bootOption))
    }

    /// The used part of the drive (everything after it is zero).
    /// `directories` adds directories that may be empty. `bootOption` is
    /// *Opt 4's: 0 none, 1 load, 2 run, 3 exec $.!Boot at start-up.
    public static func build(geometry g: HardDiscGeometry, name: String, items: [Item], directories: [[String]] = [],
                             bootOption: UInt8 = 0) throws -> [UInt8] {
        try Core.call("adfs.build", Args.fields(g), name, items.map(\.wire), directories, Int(bootOption)).value.bytes
    }

    // MARK: - Sources

    /// The files in a ZIP archive, under a folder, or on an ADFS D or E
    /// format floppy image.
    public static func items(from path: String) throws -> [Item] { try Core.call("adfs.itemsFrom", path).value.items }

    /// The files in a ZIP archive. Acorn extra fields give filetypes and
    /// dates; other members are typed from their names (see `hostItem`).
    /// A top-level folder of the archive's own name is kept, so an archive
    /// of "!App" gives "$.!App".
    public static func items(fromZip bytes: [UInt8]) throws -> [Item] {
        try Core.call("adfs.itemsFromZip", bytes.data).value.items
    }

    /// The files under a folder on the Mac. A ",xxx" suffix on a name gives
    /// the filetype (the convention RISC OS emulators and NFS servers use).
    public static func items(fromFolder url: URL) throws -> [Item] { try Core.call("adfs.itemsFromFolder", url.path).value.items }
}

extension ADFSHardDiscBuilder.Item {
    /// As the core takes one.
    var wire: Any {
        ["path": path, "data": data.data, "load": Int(load), "exec": Int(exec), "attributes": Int(attributes)] as [String: Any]
    }
}

extension Value {
    var items: [ADFSHardDiscBuilder.Item] {
        list.map { i in
            ADFSHardDiscBuilder.Item(path: i["path"]!.strings, data: i["data"]!.bytes, load: i["load"]!.uint32, exec: i["exec"]!.uint32,
                                     attributes: i["attributes"]!.uint8)
        }
    }
}
