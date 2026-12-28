import Foundation

/// Reads the files off an ADFS floppy image (ADF, or JFD or HFE), D format (old map, "Hugo"
/// directories, disc addresses in 256-byte units) or E format (new map,
/// "Nick" directories, fragment addresses), for copying onto a hard disc.
///
/// The E format's map (from the PRM's FileCore chapter): one zone per
/// sector, each starting with a four-byte header; zone 0 also holds the
/// disc record in the 60 bytes after it, and its map bits start after that.
/// Each map bit stands for 2^log2bpmb bytes of disc. A fragment is `idlen`
/// bits of fragment id, then zero bits, ended by a set bit. A directory
/// entry's indirect address is the fragment id above bits 0-7, and in bits
/// 0-7 one more than the sector offset into the fragment (0 for none).
/// Free fragments are chained from the zone header's free link, each id
/// field holding the distance to the next.
public enum ADFSDiscReader {
    public enum ReadError: Error, CustomStringConvertible {
        case notADFS
        case badAddress(String)

        public var description: String {
            switch self {
            case .notADFS: return "not an ADFS D or E format disc"
            case .badAddress(let p): return "\(p) is not where the disc's map says"
            }
        }
    }

    /// The disc's files, as items for `ADFSHardDiscBuilder` and
    /// `ADFSHardDiscWriter`, and its directories (which may be empty).
    public static func read(bytes raw: [UInt8]) throws -> (items: [ADFSHardDiscBuilder.Item], directories: [[String]]) {
        let c = try Core.call("adfs.read", raw.data).value
        return (c[0].items, c[1].paths)
    }

    public static func read(path: String) throws -> (items: [ADFSHardDiscBuilder.Item], directories: [[String]]) {
        let c = try Core.call("adfs.readFile", path).value
        return (c[0].items, c[1].paths)
    }
}
