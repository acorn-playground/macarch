import Foundation

/// Setting up Acorn's Level 4 File Server on a machine, from the Level 4
/// floppy (Release 3 or Issue 2): a hard disc with the server's
/// applications and a boot file that starts it, and the configuration it
/// needs. MacArch includes none of Acorn's software; it copies it from the
/// disc the user has.
///
/// From the release note and the disc's own files: !Server needs !System
/// (with ABCLib and WimpMan) seen first, RMASize configured to 1024K, and
/// exports what its `Exports` file lists (as supplied, ADFS drive 4's root).
/// Release 3 needs RISC OS 3.10 or later.
public enum Level4 {
    public enum SetupError: Error, CustomStringConvertible {
        case notLevel4

        public var description: String {
            "That disc doesn't have Acorn's Level 4 File Server on it (no !Server and !System). It's the \"Level 4\" disc of Release 3, or the \"FileServer\" disc of Issue 2."
        }
    }

    /// Whether a floppy image holds Level 4.
    public static func isLevel4Disc(_ bytes: [UInt8]) -> Bool { Core.ask("level4.isLevel4", bytes.data).value.bool }

    /// Whether the disc's server needs RISC OS 3 (Release 3's !Run says
    /// so; Issue 2's loads its own Econet and NetFS modules instead).
    public static func requiresRISCOS3(_ bytes: [UInt8]) -> Bool { Core.ask("level4.requiresRISCOS3", bytes.data).value.bool }

    /// The files for the server's hard disc.
    public static func serverItems(fromDisc bytes: [UInt8]) throws -> [ADFSHardDiscBuilder.Item] {
        try Core.call("level4.serverItems", bytes.data).value.items
    }

    /// Makes a hard disc at `path` that boots into the file server.
    public static func createServerDisc(path: String, geometry: HardDiscGeometry, fromDisc bytes: [UInt8]) throws {
        _ = try Core.call("level4.createServerDisc", path, Args.fields(geometry), bytes.data)
    }

    /// The configuration the server needs: ADFS drive 4 at start-up, its
    /// boot file run, and 1024K of RMA. (MEMC's pages are 8K per megabyte
    /// of memory, up to 32K.)
    public static func cmosSettings(ramKB: Int) -> [CMOSSetting] { Core.ask("level4.settings", ramKB).decoded() }
}
