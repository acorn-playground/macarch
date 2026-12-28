import Foundation

/// Finds RISC OS ROMs among files the user offers (single images, sets of
/// chip dumps, folders, ZIP archives of any of these), says what each one
/// is and how sure we are, and installs them as single images.
///
/// A ROM is accepted when, in some chip layout, its first word is the ARM
/// branch of the reset vector, an "Arthur" or "RISC OS" version string
/// reads correctly (with byte-wide chips in the wrong order its bytes come
/// out scrambled, so it also proves the layout), and the image is the size
/// that version shipped as: 512 KB for Arthur and RISC OS 2, 2 MB for
/// RISC OS 3. (Some dumps split RISC OS 3 into four consecutive 512 KB
/// files, and the first of them alone would otherwise pass.) Images whose SHA-256
/// is in `known` are reported as known-good dumps.
public enum ROMImporter {
    /// A file offered for scanning: where it came from (for messages) and
    /// which folder it sat in (chip sets are looked for within one folder).
    public struct Entry: Sendable {
        public var name: String
        public var folder: String
        public var data: [UInt8]
        public init(name: String, folder: String, data: [UInt8]) { self.name = name; self.folder = folder; self.data = data }
    }

    public struct Found: Sendable, Identifiable {
        public var rom: ROMImage
        /// Where it came from, e.g. "riscos311.zip: IC24.ROM–IC27.ROM".
        public var origin: String
        public var known: Known?
        public var id: String { rom.sha256 }
    }

    public struct Rejected: Sendable, Identifiable {
        public var name: String
        public var reason: String
        public var id: String { name }
        public init(name: String, reason: String) { self.name = name; self.reason = reason }
    }

    public struct Result: Sendable {
        public var found: [Found] = []
        public var rejected: [Rejected] = []
    }

    public struct Known: Sendable {
        public var title: String
        public var note: String
    }

    /// Dumps checked by hand against their machines (SHA-256 of the
    /// combined image, as MacArch stores it).
    public static let known = Dictionary(uniqueKeysWithValues: Core.ask("rom.known").value.list.map {
        ($0[0].string, Known(title: $0[1].string, note: $0[2].string))
    })

    // MARK: Gathering files

    /// Reads the files, folders and ZIP archives at `urls` (folders to a
    /// few levels; archives inside archives one level).
    public static func entries(from urls: [URL]) -> (entries: [Entry], rejected: [Rejected]) {
        let r = Core.ask("rom.entries", urls.map(\.path)).value
        return (r[0].list.map { Entry(name: $0[0].string, folder: $0[1].string, data: $0[2].bytes) }, r[1].list.map(Rejected.init(wire:)))
    }

    // MARK: Recognising

    public static func scan(urls: [URL]) -> Result { Result(wire: Core.ask("rom.scanPaths", urls.map(\.path)).value) }

    public static func scan(_ entries: [Entry]) -> Result {
        Result(wire: Core.ask("rom.scan", entries.map { [$0.name, $0.folder, $0.data.data] as [Any] }).value)
    }

    // MARK: Installing

    /// Models this ROM can drive.
    public static func models(for rom: ROMImage) -> [MachineModel] {
        models(version: rom.versionString, size: rom.data.count)
    }

    /// Models a ROM of this version and size can drive. The A5000 family's
    /// ADFS needs RISC OS 3, or ArcLibre 0.9 or later (0.8 had only the
    /// earlier machines' drivers). ArcLibre's 4 MB ROM is for the A5000
    /// family alone: the earlier machines' sockets take at most 2 MB.
    public static func models(version: String, size: Int) -> [MachineModel] { Core.ask("rom.models", version, size).decoded() }

    /// An ArcLibre version string's release number as components: "ArcLibre
    /// 0.10.0 (7 Dec 2026)" is [0, 10, 0]. A *Help-style two-decimal number,
    /// as ROMs before 0.10 were named by, is major.minor-digit.patch-digit:
    /// "ArcLibre 0.91 (30 Oct 2026)" is [0, 9, 1].
    public static func arcLibreRelease(_ version: String) -> [Int] { Core.ask("rom.arcLibreRelease", version).decoded() }

    /// Whether an ArcLibre ROM is an earlier release than another ArcLibre
    /// of the same size (2 MB or 4 MB) in `others` (each a version string and
    /// size). Apps keep such ROMs, so what was made with them still starts,
    /// but leave them out of pickers unless asked.
    public static func isSupersededArcLibre(version: String, size: Int, among others: [(version: String, size: Int)]) -> Bool {
        Core.ask("rom.isSuperseded", version, size, others.map { [$0.version, $0.size] as [Any] }).value.bool
    }

    /// Why a ROM can't drive a model ("Not for the A3000: …"), or nil if it can.
    public static func whyNot(version: String, size: Int, on model: MachineModel) -> String? {
        Core.ask("rom.whyNot", version, size, model.rawValue).optional?.string
    }

    /// Writes the ROM as a single image in `directory` (named after its
    /// version) unless an image with the same contents is already there.
    /// Returns the image's path.
    @discardableResult
    public static func install(_ rom: ROMImage, into directory: String) throws -> String {
        try Core.call("rom.install", rom.wire, directory).value.string
    }

    /// An image in `directory` with these contents, if any.
    public static func installedPath(sha256: String, in directory: String) -> String? {
        Core.ask("rom.installedPath", sha256, directory).optional?.string
    }

    /// The ArcLibre ROM that replaced `path`, if `path` named a copy of a
    /// shipped ArcLibre that the app kept in `directory` (as `install` names
    /// them: "ArcLibre 0.91 (30 Oct 2026).rom", with " 4 MB" for the 4 MB
    /// ROM) and that copy has gone, as an earlier release does when the app
    /// brings a new one: the latest shipped ArcLibre of the same size there.
    /// Machines saved with the earlier release then start with the new one
    /// instead of failing for a missing file.
    public static func arcLibreReplacement(forMissing path: String, in directory: String) -> String? {
        Core.ask("rom.replacement", path, directory).optional?.string
    }
}

extension ROMImporter.Rejected {
    init(wire r: Value) { self.init(name: r[0].string, reason: r[1].string) }
}

extension ROMImporter.Result {
    init(wire r: Value) {
        found = r[0].list.map { f in
            ROMImporter.Found(rom: ROMImage(wire: f["rom"]!), origin: f["origin"]!.string,
                              known: f["known"].map { ROMImporter.Known(title: $0["title"]!.string, note: $0["note"]!.string) })
        }
        rejected = r[1].list.map(ROMImporter.Rejected.init(wire:))
    }
}
