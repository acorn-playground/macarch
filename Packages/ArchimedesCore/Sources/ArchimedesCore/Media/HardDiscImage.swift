import CArc
import Foundation

/// Physical shape of a hard drive: ST506 drives under ADFS have 256-byte
/// sectors, IDE drives 512.
public struct HardDiscGeometry: Codable, Sendable, Equatable, Hashable {
    public var cylinders: Int
    public var heads: Int
    public var sectorsPerTrack: Int
    public var sectorSize: Int

    public init(cylinders: Int, heads: Int, sectorsPerTrack: Int = 32, sectorSize: Int = 256) {
        self.cylinders = cylinders; self.heads = heads; self.sectorsPerTrack = sectorsPerTrack; self.sectorSize = sectorSize
    }

    public var sectorCount: Int { cylinders * heads * sectorsPerTrack }
    public var byteCount: Int { sectorCount * sectorSize }
    public var megabytes: Double { Double(byteCount) / 1_048_576 }

    /// Drives of the period that ADFS formats with 32 sectors per track.
    /// The HD63463 addresses at most 1024 cylinders and 8 heads.
    public static let presets = table[0]

    /// IDE drives (512-byte sectors); RISC OS 3.1's ADFS addresses up to 512 MB.
    public static let idePresets = table[1]

    private static let table = Core.ask("configuration.hardDiscs").value.list.map { drives in
        drives.list.map { (name: $0[0].string, geometry: $0[1].decoded(as: HardDiscGeometry.self)) }
    }

    /// Geometry for an existing raw image: from the ADFS disc record in its
    /// boot block when the disc is formatted, else a preset of that size,
    /// else 8 heads and as many cylinders as fit.
    public static func infer(fileSize: Int, bootBlock: [UInt8]?, sectorSize: Int = 256) -> HardDiscGeometry? {
        Core.ask("configuration.inferGeometry", fileSize, Args.maybe(bootBlock?.data), sectorSize).decodedOptional()
    }
}

public enum HardDiscError: Error, CustomStringConvertible {
    case cannotOpen(String)
    case unknownGeometry(String, Int)
    case create(String)
    public var description: String {
        switch self {
        case .cannotOpen(let p): return "Cannot open the hard disc image \(p) for reading and writing."
        case .unknownGeometry(let p, let n): return "\(p) (\(n) bytes) is not a recognisable hard disc image: the size should be a whole number of cylinders (heads x sectors x sector size)."
        case .create(let s): return "Cannot create the hard disc image: \(s)"
        }
    }
}

/// A raw hard disc image (sectors in cylinder, head, sector order), written
/// straight through to its file as a real drive would keep its data.
/// Save states and rewind record the image's path and `writeCount`, not its
/// contents.
///
/// The image is the core's, which a machine's controller has a share in.
public final class HardDiscImage {
    /// The core's image, one of whose references this has.
    let handle: OpaquePointer
    public let path: String
    public let geometry: HardDiscGeometry

    /// Takes over a reference to the core's image.
    private init(owning handle: OpaquePointer) {
        self.handle = handle
        path = Self.call(handle, "path").value.string
        geometry = Self.call(handle, "geometry").decoded()
    }

    /// The object for an image a machine has.
    convenience init(sharing handle: OpaquePointer) {
        arc_hard_disc_retain(handle)
        self.init(owning: handle)
    }

    deinit { arc_hard_disc_release(handle) }

    private static func call(_ handle: OpaquePointer, _ name: String, _ args: Any...) -> Reply {
        try! Core.with(args) { arc_hard_disc_call(handle, name, $0, $1) }
    }

    public static func open(path: String, sectorSize: Int = 256) throws -> HardDiscImage {
        HardDiscImage(owning: try Core.make { arc_hard_disc_open(path, Int64(sectorSize), $0) })
    }

    /// A new, unformatted (zero-filled) image.
    @discardableResult
    public static func create(path: String, geometry g: HardDiscGeometry) throws -> HardDiscImage {
        HardDiscImage(owning: try Core.make {
            arc_hard_disc_create(path, Int64(g.cylinders), Int64(g.heads), Int64(g.sectorsPerTrack), Int64(g.sectorSize), $0)
        })
    }

    /// Sector writes since the image was opened.
    public var writeCount: UInt64 { arc_hard_disc_write_count(handle) }

    /// While the debugger searches the rewind history, replayed writes are
    /// dropped: the file already holds the latest data.
    public var suppressWrites: Bool {
        get { arc_hard_disc_suppress_writes(handle) }
        set { arc_hard_disc_set_suppress_writes(handle, newValue) }
    }

    /// One sector, or nil when (c, h, s) is not on the drive.
    public func read(cylinder: Int, head: Int, sector: Int) -> [UInt8]? {
        Self.call(handle, "read", cylinder, head, sector).optional?.bytes
    }

    @discardableResult
    public func write(cylinder: Int, head: Int, sector: Int, _ data: [UInt8]) -> Bool {
        Self.call(handle, "write", cylinder, head, sector, data.data).value.bool
    }

    /// Push written data to the disc (on eject and quit).
    public func synchronize() { _ = Self.call(handle, "synchronize") }
}
