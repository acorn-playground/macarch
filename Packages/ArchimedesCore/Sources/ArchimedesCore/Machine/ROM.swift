import Foundation

/// A loaded operating system ROM image (contiguous, little-endian words).
public struct ROMImage: Sendable {
    public var data: [UInt8]
    public var sha256: String
    public var versionString: String
    public var sources: [String]
    public var layoutNote: String

    public enum ROMError: Error, CustomStringConvertible {
        case notFound(String)
        case empty
        case invalid(String)
        public var description: String {
            switch self {
            case .notFound(let p): return "ROM not found: \(p)"
            case .empty: return "No ROM files supplied"
            case .invalid(let s): return "ROM image invalid: \(s)"
            }
        }
    }

    /// Load from one file, several files, or a directory of files. Multiple
    /// files are combined in alphabetical order; if the result does not start
    /// with an ARM branch instruction, byte-interleaved chip sets (4 x 8-bit
    /// or 2 x 16-bit) are tried as well.
    public static func load(paths: [String]) throws -> ROMImage { ROMImage(wire: try Core.call("rom.load", paths).value) }

    public static func build(parts: [[UInt8]], sources: [String]) throws -> ROMImage {
        ROMImage(wire: try Core.call("rom.build", parts.map(\.data), sources).value)
    }
}

extension ROMImage {
    init(wire r: Value) {
        self.init(data: r["data"]!.bytes, sha256: r["sha256"]!.string, versionString: r["versionString"]!.string,
                  sources: r["sources"]!.strings, layoutNote: r["layoutNote"]!.string)
    }

    var wire: Any {
        ["data": data.data, "sha256": sha256, "versionString": versionString, "sources": sources, "layoutNote": layoutNote] as [String: Any]
    }
}
