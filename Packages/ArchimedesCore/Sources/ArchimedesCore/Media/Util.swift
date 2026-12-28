import CArc
import Foundation

public enum SHA256 {
    public static func hex(_ data: [UInt8]) -> String { Core.ask("bytes.sha256", data.data).value.string }
}

public enum Gzip {
    /// Fully decompress a gzip file, concatenating all members (RISC OS
    /// tools often write a JFD as several members).
    public static func inflate(_ d: [UInt8], limit: Int = 64 << 20) -> [UInt8]? {
        Core.ask("bytes.gunzip", d.data, limit).optional?.bytes
    }
}

enum Zlib {
    static func compress(_ b: [UInt8], level: Int = 6) -> [UInt8] { Core.ask("bytes.compress", b.data, level).value.bytes }
}

enum CRC16 {
    static func ccitt(_ d: [UInt8]) -> UInt16 { arc_crc16(d, d.count) }
}

/// A value several threads may use, one at a time.
final class Locked<T>: @unchecked Sendable {
    private let lock = NSLock()
    private var value: T
    init(_ value: T) { self.value = value }
    func withLock<R>(_ body: (inout T) -> R) -> R { lock.withLock { body(&value) } }
}
