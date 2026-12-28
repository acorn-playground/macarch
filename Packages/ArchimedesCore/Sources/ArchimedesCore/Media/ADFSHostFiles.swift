import Foundation

/// RISC OS filetypes, by the names the Filer shows.
public enum RISCOSFileType {
    public static let names = Dictionary(uniqueKeysWithValues: Core.ask("names.fileTypes").value.list.map { ($0[0].uint16, $0[1].string) })

    /// The Filer's name for a type, or its number ("&123") when it has none.
    public static func name(_ type: UInt16) -> String { Core.ask("names.fileType", Int(type)).value.string }

    /// A type from its name ("Text") or number ("fff", "&FFF").
    public static func type(named s: String) -> UInt16? { Core.ask("names.fileTypeNamed", s).optional?.uint16 }

    /// Mac file extensions that stand for a RISC OS type.
}

/// A file or folder from the Mac, ready to go on an ADFS disc.
///
/// Its RISC OS name and type come, in turn, from a ".inf" file beside it
/// (a BBC name and addresses, as MacBeeb and other emulators write), a
/// ",xxx" type suffix or ",llllllll-eeeeeeee" load and execution addresses
/// (the convention RISC OS emulators and file servers use), a known
/// extension (dropped), or the usual names (!Run is Obey, !Sprites a
/// sprite file); otherwise it's Data. A ".bas" file of text is tokenised
/// as a BASIC program. Names lose characters RISC OS can't hold ("."
/// becomes "/", spaces hard spaces, others "_") and are cut to ten.
public struct ADFSHostFile: Sendable {
    public var name: String
    public var load: UInt32
    public var exec: UInt32
    public var attributes: UInt8
    /// nil for a folder.
    public var data: [UInt8]?
    public var children: [ADFSHostFile]

    public var isFolder: Bool { data == nil }
    /// Files in all, counting those in folders.
    public var fileCount: Int { isFolder ? children.reduce(0) { $0 + $1.fileCount } : 1 }

    /// nil for things that don't go on the disc: hidden files and .inf files.
    public static func read(_ url: URL) throws -> ADFSHostFile? {
        try Core.call("adfs.hostFile", url.path).optional.map(ADFSHostFile.init(wire:))
    }

    /// A name's ",xxx" type or ",llllllll-eeeeeeee" addresses, and the name without them.
    public static func parse(_ macName: String) -> (name: String, type: UInt16?, addresses: (UInt32, UInt32)?) {
        let p = Core.ask("adfs.nameParts", macName).value
        return (p["name"]!.string, p["type"]?.uint16, p["load"].map { ($0.uint32, p["exec"]!.uint32) })
    }

    /// A Mac name as a RISC OS one (see the type's notes).
    public static func riscOSName(_ s: String) -> String { Core.ask("adfs.riscOSName", s).value.string }

    /// Puts it on the disc in the directory at `path`: a file replacing an
    /// unlocked one of the same name, a folder merging into a directory.
    public func add(to volume: ADFSVolume, at path: [String]) throws { _ = try volume.call("add", wire, path) }
}

/// Copying files off an ADFS disc to the Mac.
public enum ADFSExport {
    /// A name for the Mac: "/" back to ".", hard spaces to spaces, and a
    /// ",xxx" type suffix (or ",llllllll-eeeeeeee" addresses for an untyped
    /// file), so it comes back as it went.
    public static func macName(_ e: ADFSVolume.Entry) -> String { Core.ask("adfs.macName", Args.fields(e)).value.string }

    /// Writes the entry `e` (a file, or a directory and everything in it)
    /// from the directory at `path` to `url`, dated as it is on the disc.
    ///
    /// Inside a directory, files that can't be read (on a copy protected
    /// disc's odd sectors) are left out, and their paths returned.
    @discardableResult
    public static func write(_ e: ADFSVolume.Entry, from volume: ADFSVolume, at path: [String], to url: URL) throws -> [String] {
        try volume.call("export", Args.fields(e), path, url.path).value.strings
    }
}

/// Blank floppies, as *Format makes them.
public enum ADFSFloppyFormatter {
    public enum Format: String, CaseIterable, Sendable {
        /// 800K, new map: RISC OS 3's usual format.
        case e
        /// 800K, old map: what RISC OS 2 reads.
        case d
        /// 640K, old map and old directories: Arthur's, and the BBC Master's.
        case l

        public var name: String {
            switch self {
            case .e: return "ADFS E (800K, RISC OS 3)"
            case .d: return "ADFS D (800K, RISC OS 2)"
            case .l: return "ADFS L (640K, Arthur and BBC Master)"
            }
        }
    }

    /// An 819,200-byte image (2 sides, 80 tracks, 5 sectors of 1024 bytes),
    /// or for L format 655,360 (2 sides, 80 tracks, 16 sectors of 256).
    public static func blank(_ format: Format, name: String) -> [UInt8] {
        Core.ask("adfs.blank", format.rawValue, name).value.bytes
    }
}

extension FloppyImage {
    /// A newly formatted disc with no file: everything on it counts as a
    /// change, to be saved somewhere.
    public static func blank(_ format: ADFSFloppyFormatter.Format, name: String) -> FloppyImage {
        let bytes = ADFSFloppyFormatter.blank(format, name: name)
        let g = MediaDetector.detect(bytes).geometry!
        let image = FloppyImage(data: [UInt8](repeating: 0, count: bytes.count), geometry: g)
        let store = ADFSFloppyStore(image: image)
        for s in stride(from: 0, to: bytes.count, by: g.sectorSize) where bytes[s..<(s + g.sectorSize)].contains(where: { $0 != 0 }) {
            try? store.write(s, Array(bytes[s..<(s + g.sectorSize)]))
        }
        return image
    }
}

extension ADFSHostFile {
    fileprivate init(wire f: Value) {
        self.init(name: f["name"]!.string, load: f["load"]!.uint32, exec: f["exec"]!.uint32, attributes: f["attributes"]!.uint8,
                  data: f["data"]?.bytes, children: f["children"]!.list.map(ADFSHostFile.init(wire:)))
    }

    fileprivate var wire: [String: Any] {
        var f: [String: Any] = ["name": name, "load": Int(load), "exec": Int(exec), "attributes": Int(attributes), "children": children.map(\.wire)]
        if let data { f["data"] = data.data }
        return f
    }
}
