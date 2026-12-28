import CArc
import Foundation

/// Physical sector layout of a disc as seen by the floppy controller.
public struct DiscGeometry: Equatable, Sendable, Codable {
    public var sides: Int
    public var tracks: Int
    public var sectorsPerTrack: Int
    public var sectorSize: Int
    public var firstSectorID: Int
    public var formatName: String

    public var sizeCode: UInt8 {
        switch sectorSize { case 128: return 0; case 256: return 1; case 512: return 2; default: return 3 }
    }
    public var totalBytes: Int { sides * tracks * sectorsPerTrack * sectorSize }
}

public enum MediaError: Error, CustomStringConvertible {
    case unreadable(String)
    case unsupportedFormat(String)
    public var description: String {
        switch self {
        case .unreadable(let s): return "Cannot read disc image: \(s)"
        case .unsupportedFormat(let s): return "Unsupported disc image format: \(s)"
        }
    }
}

/// One sector as it appears on a physical track: the ID field the
/// controller reads, where it sits in the revolution, and any recorded
/// CRC faults (copy-protected images rely on these).
public struct SectorHeader: Equatable, Sendable, Codable {
    public var cylinder: UInt8
    public var head: UInt8
    public var id: UInt8
    public var sizeCode: UInt8
    /// Start of the ID field as a fraction of a revolution after the index pulse.
    public var position: Double
    public var doubleDensity = true
    public var idCRCError = false
    public var dataCRCError = false
    /// Byte offset of the sector data in the image's backing store.
    var dataOffset: Int

    public var size: Int { 128 << Int(sizeCode & 3) }
}

/// A floppy disc image with a copy-on-write overlay. The base image bytes
/// are never modified; writes land in `overlay` keyed by the sector's byte
/// offset in the backing store.
///
/// Raw sector images (ADF, ADL, ...) derive each track's layout from their
/// geometry. Track-level images (JFD) carry an explicit per-track sector
/// list, so missing sectors, unformatted tracks and CRC errors survive.
///
/// The image is the core's, which a machine's drive has a share in: a drive's
/// disc is always the same object here as the one that was put in it.
public final class FloppyImage {
    /// The core's image, one of whose references this has.
    let handle: OpaquePointer
    public let geometry: DiscGeometry

    /// Takes over a reference to the core's image.
    private init(owning handle: OpaquePointer) {
        self.handle = handle
        geometry = Self.call(handle, "geometry").decoded()
        Self.known.withLock { $0[handle] = Weak(self) }
    }

    deinit {
        // (Another object for the same image may have taken this one's place.)
        Self.known.withLock { if $0[handle]?.object == nil { $0[handle] = nil } }
        arc_floppy_release(handle)
    }

    private struct Weak {
        weak var object: FloppyImage?
        init(_ object: FloppyImage) { self.object = object }
    }

    private static let known = Locked<[OpaquePointer: Weak]>([:])

    /// The object for an image a machine has in a drive.
    static func shared(_ handle: OpaquePointer) -> FloppyImage {
        if let image = known.withLock({ $0[handle]?.object }) { return image }
        arc_floppy_retain(handle)
        return FloppyImage(owning: handle)
    }

    static func make(_ kind: String, _ args: Any...) throws -> FloppyImage {
        FloppyImage(owning: try Core.make(args) { arc_floppy_new(kind, $0, $1, $2) })
    }

    private static func call(_ handle: OpaquePointer, _ name: String, _ args: [Any] = []) -> Reply {
        try! Core.with(args) { arc_floppy_call(handle, name, $0, $1) }
    }

    private func call(_ name: String, _ args: Any...) -> Reply { Self.call(handle, name, args) }

    public var sourcePath: String? { call("sourcePath").optional?.string }
    /// SHA-256 of the image file as loaded (or last saved).
    public var sha256: String { call("sha256").value.string }
    var base: [UInt8] { call("base").value.bytes }
    public var overlay: [Int: [UInt8]] {
        Dictionary(uniqueKeysWithValues: call("overlay").value.list.map { ($0[0].int, $0[1].bytes) })
    }
    public var writeProtected: Bool {
        get { arc_floppy_write_protected(handle) }
        set { arc_floppy_set_write_protected(handle, newValue) }
    }

    public var isModified: Bool { arc_floppy_is_modified(handle) }
    /// Sector writes so far, to notice the disc changing.
    public var writeCount: Int { Int(arc_floppy_write_count(handle)) }

    public convenience init(data: [UInt8], geometry: DiscGeometry, sourcePath: String? = nil, writeProtected: Bool = false) {
        let args: [Any] = [data.data, Args.fields(geometry), Args.maybe(sourcePath), writeProtected]
        self.init(owning: try! Core.make(args) { arc_floppy_new("new", $0, $1, $2) })
    }

    /// Open an image file, detecting its format from size and content.
    public static func open(path: String, writeProtected: Bool = false) throws -> FloppyImage {
        // Absolute, so snapshots can reopen it from any working directory.
        try make("open", path, writeProtected)
    }

    /// Sectors on a physical track in rotational order (empty if unformatted).
    public func layout(side: Int, track: Int) -> [SectorHeader] {
        guard side >= 0, track >= 0 else { return [] }
        return call("layout", side, track).decoded()
    }

    public func readData(_ h: SectorHeader) -> [UInt8] { call("readData", Args.fields(h)).value.bytes }

    @discardableResult
    public func writeData(_ h: SectorHeader, _ data: [UInt8]) -> Bool { call("writeData", Args.fields(h), data.data).value.bool }

    public func readSector(side: Int, track: Int, sectorID: Int) -> [UInt8]? {
        guard side >= 0, track >= 0, sectorID >= 0 else { return nil }
        return call("readSector", side, track, sectorID).optional?.bytes
    }

    @discardableResult
    public func writeSector(side: Int, track: Int, sectorID: Int, data: [UInt8]) -> Bool {
        guard side >= 0, track >= 0, sectorID >= 0 else { return false }
        return call("writeSector", side, track, sectorID, data.data).value.bool
    }

    /// Writes a sector as a format command lays it down: on a raw image,
    /// this also formats a track the image is short of.
    @discardableResult
    func formatSector(side: Int, track: Int, sectorID: Int, data: [UInt8]) -> Bool {
        call("formatSector", side, track, sectorID, data.data).value.bool
    }

    /// Full image contents with overlay applied, in raw (ADF-style) sector
    /// order. Track-level images are flattened: sectors outside the nominal
    /// geometry are dropped and missing ones read as zero.
    public func mergedImage() -> [UInt8] { call("mergedImage").value.bytes }

    public func discardChanges() { _ = call("discardChanges") }

    /// Whether the changes can be written back as a raw sector image. Track-
    /// level images (JFD, HFE) cannot: flattening would lose their protection.
    public var canSaveAsRawImage: Bool { call("canSaveAsRawImage").value.bool }

    /// Writes the image with its changes to `path` (atomically), then makes
    /// that file the image's source: the changes become its base and the
    /// overlay is cleared. Never called implicitly; the app asks first.
    public func saveChanges(to path: String? = nil) throws {
        _ = try Core.with([Args.maybe(path)]) { arc_floppy_call(handle, "saveChanges", $0, $1) }
    }

    /// Logical byte read (ADFS disc address order) for inspection tools.
    public func logicalBytes(at address: Int, count: Int) -> [UInt8] { call("logicalBytes", address, count).value.bytes }
}

/// Format detection by size and content (never by extension).
public enum MediaDetector {
    public struct Result: Sendable, Decodable {
        public var format: String
        public var geometry: DiscGeometry?
        public var notes: String
    }

    public static func detect(_ d: [UInt8]) -> Result { Core.ask("bytes.detect", d.data).decoded() }
}
