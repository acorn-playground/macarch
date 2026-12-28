import Foundation

/// Loader for HxC Floppy Emulator ("HXCPICFE", HFE version 1) images: the
/// raw cell stream of each track, as a drive head would see it. The tracks
/// are decoded here into ID fields and sectors, so protection (odd sector
/// IDs, missing sectors, CRC errors) survives as it does for JFD.
///
/// Layout (little-endian):
///   +0  "HXCPICFE"       +8  format revision (0)
///   +9  tracks           +10 sides
///   +11 track encoding (0 = ISO/IBM MFM, 2 = ISO/IBM FM, ...)
///   +12 bit rate (kbit/s)  +14 RPM  +16 interface mode
///   +18 track list offset, in 512-byte blocks
///   +20 write allowed (0xFF = yes)
///
/// The track list has one 4-byte entry per track: the offset of its data
/// in 512-byte blocks and its length in bytes. A track's data runs in
/// 512-byte blocks, the first 256 bytes for side 0 and the next 256 for
/// side 1. Cells are stored least significant bit first; at 250 kbit/s a
/// revolution is about 100,000 cells (two per data bit).
public enum HFEImage {
    public struct Info: Sendable {
        public var tracks: Int
        public var sides: Int
        public var bitRate: Int
        public var encoding: String
        public var formattedTracks: Int
        public var sectors: Int
        public var crcErrors: Int
    }

    public static func load(_ file: [UInt8], sourcePath: String?, writeProtected: Bool) throws -> FloppyImage {
        try FloppyImage.make("hfe", file.data, Args.maybe(sourcePath), writeProtected)
    }

    public static func info(_ file: [UInt8]) throws -> Info {
        let i = try Core.call("bytes.hfe", file.data).value
        return Info(tracks: i[0].int, sides: i[1].int, bitRate: i[2].int, encoding: i[3].string, formattedTracks: i[4].int,
                    sectors: i[5].int, crcErrors: i[6].int)
    }
}
