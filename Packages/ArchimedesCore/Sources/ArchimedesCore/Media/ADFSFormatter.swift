import Foundation

/// Lays out an empty ADFS filing system on a new hard disc image, as
/// !HForm's old-map option does, so RISC OS 2 and 3.1 can use the drive
/// without the Apps disc. The layout ("D" format, from the PRM's FileCore
/// chapter and RISC OS Open's documentation):
///
///   &000  old free space map (two 256-byte halves, each with a check byte)
///   &400  root directory "$" (new 2048-byte directory, "Hugo")
///   &C00  boot block: defect list, ST506 parameters, disc record, checksum
///   &E00  free space to the end of the drive
public enum ADFSFormatter {
    /// `system`: with !System and !Scrap on it (see `withSystem`).
    public static func createFormattedImage(path: String, geometry: HardDiscGeometry, name: String, system: Bool = false) throws {
        _ = try Core.call("adfs.format", path, Args.fields(geometry), name, Args.maybe(system ? Date().coreTime : nil))
    }

    /// `items` with !System and !Scrap added, set up as Acorn's RISC OS 3.1
    /// hard discs had them (see `SystemApplications`), and an empty Library
    /// directory, leaving out any that `items` already has. Installers such
    /// as Acorn C/C++'s put their modules in System:Modules, so need a
    /// !System they can write to, and their tools in the library: RISC OS
    /// makes $.Library the library when it starts on the disc (a machine
    /// with a hard disc starts on drive 4; see `Machine`).
    public static func withSystem(_ items: [ADFSHardDiscBuilder.Item], date: Date = Date())
        -> (items: [ADFSHardDiscBuilder.Item], directories: [[String]]) {
        let r = Core.ask("adfs.withSystem", items.map(\.wire), date.coreTime).value
        return (r[0].items, r[1].paths)
    }

    /// The first &E00 bytes of the disc.
    public static func layout(geometry g: HardDiscGeometry, name: String, id: UInt16) -> [UInt8] {
        Core.ask("adfs.layout", Args.fields(g), name, Int(id)).value.bytes
    }
}
