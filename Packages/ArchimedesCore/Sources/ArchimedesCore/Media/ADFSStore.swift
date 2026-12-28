import CArc
import Foundation

/// Where an ADFS filing system lives: bytes by disc address, as FileCore
/// sees them (a floppy's sectors side by side for each track, a hard disc's
/// from its first sector).
public class ADFSStore {
    let handle: OpaquePointer
    public let size: Int
    /// Objects start on sector boundaries and are read and written in whole sectors.
    public let sectorSize: Int

    /// Takes over the core's store.
    fileprivate init(handle: OpaquePointer, sectorSize: Int) {
        self.handle = handle
        self.sectorSize = sectorSize
        size = Int(arc_store_size(handle))
    }

    deinit { arc_store_free(handle) }

    @discardableResult
    func call(_ name: String, _ args: Any...) throws -> Reply {
        try Core.with(args) { arc_store_call(handle, name, $0, $1) }
    }

    /// Byte ranges new objects keep clear of, even where the map says
    /// they're free: a copy protected floppy's odd tracks (all of each, as
    /// its protection may check the ordinary sectors on them too), or those
    /// an image is short of.
    public func unusableAreas() -> [Range<Int>] { try! call("unusableAreas").value.list.map(\.range) }

    public func read(_ address: Int, _ count: Int) throws -> [UInt8] { try call("read", address, count).value.bytes }

    public func write(_ address: Int, _ data: [UInt8]) throws { try call("write", address, data.data) }
}

/// A disc held in memory, such as a whole floppy image (with the parts
/// that couldn't be read from it, which stay unreadable here).
public final class ADFSMemoryStore: ADFSStore {
    public let unreadable: [Range<Int>]
    public var bytes: [UInt8] { try! call("bytes").value.bytes }

    public init(bytes: [UInt8], sectorSize: Int = 1024, unreadable: [Range<Int>] = []) {
        self.unreadable = unreadable
        let args: [Any] = [bytes.data, sectorSize, unreadable.map { [$0.lowerBound, $0.upperBound] }]
        super.init(handle: try! Core.make(args) { arc_store_memory($0, $1, $2) }, sectorSize: sectorSize)
    }
}

/// A floppy in a drive, through its sectors: writes go into the image's
/// changes, as the machine's own do, so they're kept or discarded with them.
public final class ADFSFloppyStore: ADFSStore {
    public let image: FloppyImage

    public init(image: FloppyImage) {
        self.image = image
        super.init(handle: arc_store_floppy(image.handle), sectorSize: image.geometry.sectorSize)
    }

    /// The sectors that can't be read: fewer than `unusableAreas`, as odd
    /// tracks can hold ordinary sectors too.
    public func unreadableAreas() -> [Range<Int>] { try! call("unreadableAreas").value.list.map(\.range) }
}

/// A hard disc image file. Its own descriptor: the machine's is left alone.
public final class ADFSFileStore: ADFSStore {
    public init(path: String, sectorSize: Int, writable: Bool) throws {
        super.init(handle: try Core.make { arc_store_file(path, Int64(sectorSize), writable, $0) }, sectorSize: sectorSize)
    }

    public func synchronize() { _ = try? call("synchronize") }
}

/// What a change to a disc replaced, block by block, so it can be undone.
public struct ADFSChange: Sendable {
    public struct Block: Sendable {
        public var address: Int
        public var before: [UInt8]
        public var after: [UInt8]
    }
    public var blocks: [Block]
    public var isEmpty: Bool { blocks.isEmpty }

    init(wire: Value) {
        blocks = wire.list.map { Block(address: $0[0].int, before: $0[1].bytes, after: $0[2].bytes) }
    }

    /// Puts back what the change replaced, provided nothing has written
    /// over it since, with a new disc ID (as any change gets). Returns the
    /// change that undoes this one.
    public func revert(on store: ADFSStore) throws -> ADFSChange {
        ADFSChange(wire: try store.call("revert", blocks.map { [$0.address, $0.before.data, $0.after.data] as [Any] }).value)
    }
}
