import Foundation

/// The Distributed Mandelbrot demo's network (after MacBeeb's): Acorn's
/// Level 4 File Server with the demo's programs in `$.LIBRARY`, workers
/// that boot from the network into `Worker`, and a coordinator that runs
/// `Mandel`. See Examples/distributed-mandelbrot/protocol.md.
public enum MandelbrotNetwork {
    /// The guest programs (Examples/distributed-mandelbrot), as the file
    /// server has them. The bytes are in MandelbrotGuestFiles.swift.
    public struct GuestFile: Sendable, Equatable {
        public var name: String
        /// The RISC OS filetype: Utility (&FFC) for Worker, which runs in
        /// the RMA; Absolute (&FF8) for Mandel, at &8000.
        public var type: UInt16
        public var contents: [UInt8]

        public init(name: String, type: UInt16, contents: [UInt8]) {
            self.name = name
            self.type = type
            self.contents = contents
        }

        init(name: String, type: UInt16, base64: String) {
            self.init(name: name, type: type, contents: [UInt8](Data(base64Encoded: base64) ?? Data()))
        }
    }

    /// The file server's station.
    public static let fileServer = 254

    /// The library the programs go in, where every logged-on station finds them.
    public static let library = "LIBRARY"

    /// NetFS's network boot logs on as BOOT (it's built in: `Logon Boot`)
    /// and runs `!ArmBoot` in its directory. (Not `!Boot`: a Level 4
    /// disc's `$.!Boot` is the server's own.) Level 4's supplied Users
    /// file has BOOT, with boot option 2 (*Run) and `BOOT` for its
    /// directory.
    public static let bootUser = "BOOT"
    public static let bootFile = Core.ask("mandelbrot.texts").value[0].string

    /// The server's files: Level 4's from the user's disc, the programs
    /// in `$.LIBRARY`, and the workers' boot file.
    public static func serverItems(fromLevel4Disc bytes: [UInt8]) throws -> [ADFSHardDiscBuilder.Item] {
        try Core.call("mandelbrot.serverItems", bytes.data).value.items
    }

    /// The file server's hard disc, as an image.
    public static func fileServerDisc(fromLevel4Disc bytes: [UInt8], geometry: HardDiscGeometry) throws -> [UInt8] {
        try Core.call("mandelbrot.fileServerDisc", bytes.data, Args.fields(geometry)).value.bytes
    }

    /// Makes the file server's hard disc at `path`.
    public static func createFileServerDisc(path: String, geometry: HardDiscGeometry, fromLevel4Disc bytes: [UInt8]) throws {
        _ = try Core.call("mandelbrot.createFileServerDisc", path, Args.fields(geometry), bytes.data)
    }

    /// The Guide's hard disc: a boot file that selects the network, logs
    /// on as GUEST and leaves the teacher at a `*` prompt to type Mandel.
    /// (Nothing of Acorn's on it: only MacArch's boot file.)
    public static let guideBootFile = Core.ask("mandelbrot.texts").value[1].string

    public static func guideItems() -> [ADFSHardDiscBuilder.Item] { Core.ask("mandelbrot.guideItems").value.items }

    /// Makes the Guide's hard disc at `path`.
    public static func createGuideDisc(path: String, geometry: HardDiscGeometry) throws {
        _ = try Core.call("mandelbrot.createGuideDisc", path, Args.fields(geometry))
    }

    /// The Guide's configuration: boot from its hard disc (ADFS drive 4),
    /// with the file server's station for its log-on.
    public static func guideCMOSSettings(fileServer station: Int = fileServer) -> [CMOSSetting] {
        Core.ask("mandelbrot.guideSettings", station).decoded()
    }

    /// A worker's configuration: NetFS at start-up (FileSystem 5), the
    /// file server's station (bytes 1-2), and boot (byte 16 bit 4), so it
    /// logs on and runs its boot file at power-on.
    public static func workerCMOSSettings(fileServer station: Int = fileServer) -> [CMOSSetting] {
        Core.ask("mandelbrot.workerSettings", station).decoded()
    }

    /// The coordinator's: NetFS and the file server, but no boot (the
    /// network boot's for workers: it would log on as BOOT, and work).
    public static func coordinatorCMOSSettings(fileServer station: Int = fileServer) -> [CMOSSetting] {
        Core.ask("mandelbrot.coordinatorSettings", station).decoded()
    }
}

extension MandelbrotNetwork {
    /// The demo's guest programs, as MacArch's assembler assembled them
    /// (media/src/mandelbrot has them).
    public static let guestFiles = Core.ask("mandelbrot.guestFiles").value.list.map {
        GuestFile(name: $0[0].string, type: $0[1].uint16, contents: $0[2].bytes)
    }
}
