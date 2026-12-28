import Foundation

/// Read-only ADFS catalogue reader for `disk_inspect`. It is an inspection
/// convenience only; the emulated machine always reads discs through the
/// WD1772 model.
public enum ADFSInspector {
    public struct Entry: Codable, Sendable {
        public var name: String
        public var load: UInt32
        public var exec: UInt32
        public var length: UInt32
        public var discAddress: UInt32
        public var isDirectory: Bool
        public var fileType: String?
        public var children: [Entry]?
    }

    public struct Report: Codable, Sendable {
        public var format: String
        public var notes: String
        public var geometry: DiscGeometry?
        public var sha256: String
        public var size: Int
        public var directoryFormat: String?
        public var discTitle: String?
        public var root: [Entry]
        public var warnings: [String]
    }

    public static func inspect(path: String) throws -> Report { try Core.call("adfs.inspectFile", path).decoded() }

    public static func inspect(bytes d: [UInt8]) -> Report { Core.ask("adfs.inspect", d.data).decoded() }
}
