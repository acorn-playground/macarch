import CArc
import Foundation

/// Machine snapshots: a complete, versioned capture of emulated state.
///
/// Layout:
///   "MACARCHS"  u32 format version
///   u32 header length, header JSON (`SnapshotHeader`: configuration, ROM
///       SHA-256, guest time, media references)
///   u32 body length, u32 body CRC-32, u32 compressed length, zlib body
///
/// The body is a sequence of tagged sections (CPU, MEMC, IOC, ...), each
/// written by the component that owns the state. Restoring builds a fresh
/// machine, so a bad snapshot never leaves a half-loaded one behind.
/// Disc images are referenced by path and SHA-256, not embedded; their
/// copy-on-write overlays are embedded.
public enum SnapshotError: Error, CustomStringConvertible {
    case notASnapshot
    case unsupportedVersion(UInt32)
    case corrupt(String)
    case romMismatch(expected: String, actual: String)
    case mediaMissing(drive: Int, path: String?, sha256: String)

    public var description: String {
        switch self {
        case .notASnapshot: return "Not a MacArch snapshot file."
        case .unsupportedVersion(let v): return "Snapshot format version \(v) is not supported by this build (supports \(Snapshot.formatVersion))."
        case .corrupt(let s): return "Snapshot is corrupt: \(s)"
        case .romMismatch(let e, let a): return "Snapshot was taken with ROM \(e.prefix(16))…; the configured ROM is \(a.prefix(16))…"
        case .mediaMissing(let d, let p, let s): return "Snapshot needs the disc in drive \(d) (\(p ?? "unknown path"), sha256 \(s.prefix(16))…), which could not be found."
        }
    }
}

public struct SnapshotMedia: Codable, Sendable {
    public var drive: Int
    public var path: String?
    public var sha256: String
    public var format: String
}

public struct SnapshotHeader: Codable, Sendable {
    public var configuration: MachineConfiguration
    public var romSHA256: String
    public var romVersion: String
    public var guestTicks: UInt64
    public var frameCount: UInt64
    public var media: [SnapshotMedia]
    public var createdBy: String
    /// Hard discs are not captured: their paths and write counts are, so a
    /// restore can tell whether the disc has changed since.
    public var hardDiscs: [SnapshotHardDisc]?
    /// Optional extension: old snapshots had no per-drive change latch model.
    public var floppyDiscChanged: [Bool]? = nil
}

public struct SnapshotHardDisc: Codable, Sendable {
    public var unit: Int
    public var path: String
    public var writeCount: UInt64
}

public enum Snapshot {
    public static let magic = Array("MACARCHS".utf8)
    public static let formatVersion: UInt32 = 2

    /// Read just the header (for listing/validation without a ROM).
    public static func header(of data: [UInt8]) throws -> SnapshotHeader {
        let json = try Core.call("bytes.snapshotHeader", data.data).value.raw as! Data
        return try JSONDecoder().decode(SnapshotHeader.self, from: json)
    }
}

extension Machine {
    public func snapshot(createdBy: String = "MacArch", compressionLevel: Int32 = 6) -> [UInt8] {
        core.ask("snapshot", createdBy, Int(compressionLevel)).value.bytes
    }

    /// Every part's state, for comparing two machines (tests and tools).
    public func stateSections() -> [(String, [UInt8])] {
        core.ask("sections").value.list.map { ($0[0].string, $0[1].bytes) }
    }

    /// Rebuild a machine. The ROM must match the snapshot's hash. Media are
    /// looked up through `resolveDisc` (default: reopen by path) and must
    /// match by SHA-256. `hardDiscs` hands over images that are already open
    /// (rewind), rather than reopening them by path.
    public static func restore(snapshot data: [UInt8], rom: ROMImage,
                               resolveDisc: (SnapshotMedia) -> FloppyImage? = Machine.reopenDisc,
                               hardDiscs: [HardDiscImage?]? = nil) throws -> Machine {
        let header = try Snapshot.header(of: data)
        guard header.romSHA256 == rom.sha256 else { throw SnapshotError.romMismatch(expected: header.romSHA256, actual: rom.sha256) }
        let floppies = header.media.compactMap { m in resolveDisc(m).map { (drive: m.drive, image: $0) } }
        let args: [Any] = [data.data, rom.wire, floppies.map(\.drive)]
        let handles = floppies.map { Optional($0.image.handle) }
        let handle = try withExtendedLifetime(floppies) {
            try Core.make(args) { a, n, fault in
                withOptionalHandles(hardDiscs) { arc_machine_restore(a, n, handles, $0, $1, fault) }
            }
        }
        return Machine(core: MachineCore(handle), rom: rom, hardDiscs: hardDiscs)
    }

    public static func reopenDisc(_ media: SnapshotMedia) -> FloppyImage? {
        guard let p = media.path else { return nil }
        return try? FloppyImage.open(path: p)
    }

    /// The hard discs handed over, or null for the configuration's own.
    static func withOptionalHandles<R>(_ discs: [HardDiscImage?]?, _ body: (UnsafePointer<OpaquePointer?>?, Int) -> R) -> R {
        guard let discs else { return body(nil, 0) }
        return withExtendedLifetime(discs) { discs.map { $0?.handle }.withUnsafeBufferPointer { body($0.baseAddress, $0.count) } }
    }
}
