import Foundation

/// Adds files to an existing old-map hard disc (the layout `ADFSFormatter`
/// and `ADFSHardDiscBuilder` make, and !HForm's old-map option), so
/// software that came as archives can join what is already on the drive.
///
/// The old free space map lists up to 82 free areas: three-byte start
/// addresses from &000 and lengths from &100, both in 256-byte units, with
/// the list's end (three bytes per entry) at &1FE. Files are contiguous, so
/// each one takes the first free area big enough. Missing directories are
/// made, and a file of the same name is replaced (its space freed first).
/// A changed directory's master sequence number, at its start and at
/// &7FA, goes up by one as FileCore's own writes do.
///
/// With `compact`, the drive is first compacted as *Compact does: every
/// file and directory slides down, in address order, to close the gaps
/// below it, the directories are pointed at the new places (a moved
/// directory's children at it as their parent), and the free space becomes
/// one area at the end. Each move goes to a lower address, so copying them
/// in that order never overwrites data still to be moved.
///
/// Changes are made to a clone of the image that then takes its place, so
/// a failure part way leaves the drive as it was. The machine must not
/// have the drive open while this runs: RISC OS keeps the map and
/// directories in memory.
public enum ADFSHardDiscWriter {
    public struct Summary: Sendable, Equatable, Decodable {
        /// RISC OS paths below "$", e.g. "!NetUtils.!Run".
        public var added: [String] = []
        public var replaced: [String] = []
        public var directoriesMade: [String] = []
        public var bytesFree = 0
        /// Moved while compacting (0 when not compacted).
        public var bytesMoved = 0
    }

    public enum WriteError: Error, CustomStringConvertible {
        case notOldMap(String)
        case damaged(String)
        case mapFull
        case noRoom(path: String, needed: Int, largestFree: Int, totalFree: Int)
        case tooSmall(needed: Int, compacted: Int)
        case wrongSectorSize

        /// There is room in all, but not in one piece: compacting would help.
        public var isFragmented: Bool {
            switch self {
            case .mapFull: return true
            case .noRoom(_, let n, _, let t): return n <= t
            case .tooSmall: return true
            default: return false
            }
        }

        public var description: String {
            switch self {
            case .notOldMap(let s): return "Only old-map (\"D\" format) hard discs can be added to: \(s)"
            case .damaged(let s): return "The hard disc looks damaged (\(s)); nothing was changed."
            case .mapFull: return "The free space map is too fragmented to record any more free areas. Compact the drive, then try again."
            case .noRoom(let p, let n, let l, let t):
                if n <= t { return "\(p) needs \(n / 1024) KB in one piece, but the largest free area is \(l / 1024) KB (\(t / 1024) KB free in all). Compact the drive, then try again." }
                return "There isn't room: \(p) needs \(n / 1024) KB but only \(t / 1024) KB is free."
            case .tooSmall(let n, let c):
                return "Files on the drive reach \(n / 1024) KB in" + (c < n ? "; compacted, they'd need \(c / 1024) KB." : ".")
            case .wrongSectorSize: return "A drive keeps its sector size: ST506 drives have 256-byte sectors, IDE drives 512."
            }
        }
    }

    /// What `add` would do, without changing the image.
    public static func plan(path: String, items: [ADFSHardDiscBuilder.Item], compact: Bool = false) throws -> Summary {
        try Core.call("adfs.plan", path, items.map(\.wire), compact).decoded()
    }

    /// Adds `items` to the image at `path`.
    @discardableResult
    public static func add(path: String, items: [ADFSHardDiscBuilder.Item], compact: Bool = false) throws -> Summary {
        try Core.call("adfs.add", path, items.map(\.wire), compact).decoded()
    }

    public struct Usage: Sendable, Equatable, Decodable {
        public var geometry: HardDiscGeometry
        /// The drive's size, and the end of the highest file or directory on it.
        public var size: Int
        public var usedEnd: Int
        public var bytesFree: Int
        /// The smallest size the drive could have once compacted.
        public var compactedEnd: Int
    }

    public static func usage(path: String) throws -> Usage { try Core.call("adfs.usage", path).decoded() }

    /// Changes the drive's size to `geometry`'s, keeping its sector size.
    /// Disc addresses are byte offsets whatever the shape, so files stay
    /// where they are: the map's size and free space, the boot block's
    /// disc record (and, for ST506, the park address) and the file's length
    /// change. Shrinking needs everything to lie below the new end;
    /// `compact` closes up the gaps first.
    @discardableResult
    public static func resize(path: String, to geometry: HardDiscGeometry, compact: Bool = false) throws -> Usage {
        try Core.call("adfs.resize", path, Args.fields(geometry), compact).decoded()
    }

    /// The drive's contents: every file (with its addresses and
    /// attributes) and every directory, and the disc's name.
    public static func contents(path: String) throws -> (name: String, files: [ADFSHardDiscBuilder.Item], directories: [[String]]) {
        let c = try Core.call("adfs.contents", path).value
        return (c[0].string, c[1].items, c[2].paths)
    }

    /// A new drive of shape `geometry` at `destination`, holding what's on
    /// the drive at `source`: to move an ST506 drive's files to an IDE one,
    /// say, as the two have different sector sizes.
    public static func copy(from source: String, to destination: String, geometry: HardDiscGeometry) throws {
        _ = try Core.call("adfs.copy", source, destination, Args.fields(geometry))
    }

    // MARK: -
}
