import Foundation

/// Loader for JFD ("JFDI") track-level floppy images, the format ADFFS uses
/// for copy-protected Archimedes software. Usually gzip-compressed.
///
/// Layout (little-endian words):
///   +0  "JFDI"            +4  minimum reader version   +8  image size
///   +12 sequence number   +16 game ID                  +20 image version
///   +24 track table       +28 sector table base        +32 data base
///   +36..+44 delta (written-data) tables, 0 when absent
///   +48 title (256 bytes, CR or NUL terminated), then flags/fps/obey length
///
/// The track table holds one word per physical track and side
/// (`track * 2 + side`): 0xFFFFFFFF for an unformatted track, otherwise an
/// offset from the sector table base to a list of 8-byte entries
/// (header word, data offset from the data base) ending with 0xFFFFFFFF.
///
/// Sector header word: bits 0-1 size code (128 << n), bit 4 ID CRC error,
/// bit 5 data CRC error, bits 8-15 sector ID, bits 16-19 density
/// (2 = double), bits 24-31 ID position in ms after index (0xFF = unknown).
public enum JFDImage {
    public struct Info: Sendable {
        public var title: String
        public var tracks: Int
        public var formattedTracks: Int
        public var sectors: Int
        public var hasDeltaData: Bool
    }

    public static func load(_ file: [UInt8], sourcePath: String?, writeProtected: Bool) throws -> FloppyImage {
        try FloppyImage.make("jfd", file.data, Args.maybe(sourcePath), writeProtected)
    }

    public static func info(_ file: [UInt8]) throws -> Info {
        let i = try Core.call("bytes.jfd", file.data).value
        return Info(title: i[0].string, tracks: i[1].int, formattedTracks: i[2].int, sectors: i[3].int, hasDeltaData: i[4].bool)
    }
}
