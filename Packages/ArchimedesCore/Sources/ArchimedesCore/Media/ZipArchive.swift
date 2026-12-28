import Foundation

/// Reads ZIP archives (stored, deflated and imploded members), including the Acorn
/// extra field ("AC", 0x4341) that RISC OS archivers such as SparkFS use to
/// keep a file's load and execution addresses and attributes:
///
///   +0 "ARC0"  +4 load address  +8 execution address  +12 attributes
///
/// Written from the PKWARE APPNOTE layout: the end of central directory
/// record, then one central directory header per member, each pointing at
/// a local header followed by the member's data.
public enum ZipArchive {
    public struct Member: Sendable {
        public var path: String
        public var data: [UInt8]
        public var isDirectory: Bool
        /// From the Acorn extra field, when present.
        public var load: UInt32?
        public var exec: UInt32?
        public var attributes: UInt32?
        public var modified: Date?
    }

    public static func isZip(_ d: [UInt8]) -> Bool { Core.ask("bytes.isZip", d.prefix(4).map { $0 }.data).value.bool }

    public static func read(_ d: [UInt8]) throws -> [Member] {
        try Core.call("bytes.zip", d.data).value.list.map { m in
            Member(path: m["path"]!.string, data: m["data"]!.bytes, isDirectory: m["isDirectory"]!.bool, load: m["load"]?.uint32,
                   exec: m["exec"]?.uint32, attributes: m["attributes"]?.uint32,
                   modified: m["modified"].map { Date(timeIntervalSince1970: $0.double) })
        }
    }
}
