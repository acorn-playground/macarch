import CArc
import Foundation

// The Archimedes Classics: a Top 25 of Archimedes games, each with the
// discs it comes on (from the Archimedes Archive, arcarc.top), the machine
// it plays on and how it's started, so playing one boots into the game.
// The catalogue is data (the app bundles classics.json); MacArch never
// downloads the discs itself. (After MacBeeb's BBC Micro Classics.)

public struct ClassicsCatalogue: Codable, Sendable {
    public var version: Int
    public var source: String
    public var archive: ClassicsArchive
    /// In rank order.
    public var games: [ClassicGame]

    public init(data: Data) throws {
        self = try JSONDecoder().decode(ClassicsCatalogue.self, from: data)
        games.sort { $0.rank < $1.rank }
    }

    public func game(id: String) -> ClassicGame? { games.first { $0.id == id } }

    /// The game a disc (or archive) is, and which of its discs, by SHA-256
    /// (lowercase hex). Only the digest identifies a disc; names are hints.
    public func disc(forDigest digest: String) -> (game: ClassicGame, index: Int)? {
        let digest = digest.lowercased()
        for game in games {
            if let i = game.discs.firstIndex(where: { $0.sha256 == digest }) { return (game, i) }
        }
        return nil
    }
}

/// The archive the discs come from: the special book at the end of the shelf.
public struct ClassicsArchive: Codable, Sendable, Hashable {
    public let id: String
    public let title: String
    public let subtitle: String
    public let pitch: String
    public let about: String
    public let url: URL
}

public struct ClassicGame: Codable, Sendable, Identifiable, Hashable {
    /// Stable, and its cover's name: "zarch" (Covers/zarch.jpg).
    public let id: String
    public let rank: Int
    public let title: String
    public let editionLabel: String?
    public let publisher: String?
    public let year: Int?
    public let authors: String?
    public let description: String
    /// Something the player needs to know to get going (a code sheet, a
    /// click on the icon bar).
    public let hint: String?
    /// The game's folder in the archive, listing its files.
    public let archivePageURL: URL
    public let machine: ClassicMachine
    /// In the order they're asked for; the first goes in drive 0.
    public let discs: [ClassicDisc]
    public let start: ClassicStart
    /// It loads onto the icon bar and waits there: its icon's clicked.
    public let clickIconBar: Bool?

    /// The floppies (not a hard disc built from an archive).
    public var floppies: [ClassicDisc] { discs.filter { $0.kind == .floppy } }
}

public struct ClassicDisc: Codable, Sendable, Hashable {
    public enum Kind: String, Codable, Sendable {
        /// A floppy image (ADFS, JFD or HFE).
        case floppy
        /// A ZIP of the game's files, which become a hard disc.
        case hardDiscArchive
    }

    /// "Disc 1", "Maps disc".
    public let label: String
    public let fileName: String
    public let url: URL
    public let sha256: String
    public let byteCount: Int
    public let kind: Kind
    /// The ADFS disc name, which the game's run by (so <Obey$Dir> stays
    /// with this disc when another goes in) and which prompts for it name.
    public let discName: String?

    enum CodingKeys: CodingKey { case label, fileName, url, sha256, byteCount, kind, discName }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        label = try c.decode(String.self, forKey: .label)
        fileName = try c.decode(String.self, forKey: .fileName)
        url = try c.decode(URL.self, forKey: .url)
        sha256 = try c.decode(String.self, forKey: .sha256).lowercased()
        byteCount = try c.decode(Int.self, forKey: .byteCount)
        kind = try c.decodeIfPresent(Kind.self, forKey: .kind) ?? .floppy
        discName = try c.decodeIfPresent(String.self, forKey: .discName)
    }
}

/// The machine a game's set up as when it's played.
public struct ClassicMachine: Codable, Sendable, Hashable {
    public let model: MachineModel
    public let ramKB: Int
    /// RISC OS versions it runs on, best first: "RISC OS 3", "RISC OS 2".
    public let roms: [String]
    /// For people: "Acorn A3000, 2 MB, RISC OS 2 or 3".
    public let summary: String
}

/// How a game's started once the desktop's up.
public enum ClassicStart: Codable, Sendable, Hashable {
    /// An application, as a double-click in the Filer starts it. On a hard
    /// disc game it's on drive 4. `openDirectory` opens the disc's window
    /// first, so the Filer sees its !System.
    case run(application: String, openDirectory: Bool)
    /// Commands at the desktop's command line (F12), one per line.
    case command(String)

    enum CodingKeys: CodingKey { case run, openDirectory, command }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        if let app = try c.decodeIfPresent(String.self, forKey: .run) {
            self = .run(application: app, openDirectory: try c.decodeIfPresent(Bool.self, forKey: .openDirectory) ?? false)
        } else {
            self = .command(try c.decode(String.self, forKey: .command))
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .run(let app, let open):
            try c.encode(app, forKey: .run)
            if open { try c.encode(true, forKey: .openDirectory) }
        case .command(let text):
            try c.encode(text, forKey: .command)
        }
    }
}

extension ClassicGame {
    /// What's typed at the command line (after F12) to start it: an empty
    /// line at the end takes the command line away again, back to the
    /// desktop, where a Filer_Run starts. RISC OS 2 has no Filer_Run, so
    /// there the application's run from the command line.
    public var commandLine: String { commandLine(riscOS2: false) }

    public func commandLine(riscOS2: Bool) -> String { Core.ask("names.commandLine", Args.json(self), riscOS2).value.string }
}

/// Boots a Classic: waits for the desktop, types its start at the command
/// line, then watches for the game asking for another of its discs and puts
/// it in. It's stepped (on the machine's thread) every so often by whoever
/// runs the machine: the app, or a test.
public final class ClassicLauncher {
    public enum Event: Equatable, Sendable {
        /// The command's been typed.
        case started
        /// The game asked for disc `index`, and it's gone in.
        case inserted(index: Int)
        /// Its icon on the icon bar's been clicked.
        case clickedIconBar
    }

    public let game: ClassicGame
    public var currentDisc: Int { arc_launcher_current_disc(handle) }
    public var started: Bool { arc_launcher_started(handle) }

    /// The machine must have been made for the game, with the first
    /// floppy in (or the hard disc fitted).
    private let handle: OpaquePointer

    public init(game: ClassicGame, floppies: [FloppyImage], machine m: Machine) {
        self.game = game
        let discs = floppies.map { Optional($0.handle) }
        handle = withExtendedLifetime((floppies, m)) {
            try! Core.make([Args.json(game)]) { arc_launcher_new($0, $1, discs, discs.count, m.core.handle, $2) }
        }
    }

    deinit { arc_launcher_free(handle) }

    /// Advances the launch; returns what happened, if anything.
    public func step(_ m: Machine) -> Event? {
        switch arc_launcher_step(handle, m.core.handle) {
        case -1: return nil
        case -2: return .started
        case -3: return .clickedIconBar
        case let disc: return .inserted(index: Int(disc))
        }
    }

    /// Puts another of the game's discs in (out, a moment, then in, as a
    /// person would); `step` finishes it.
    public func insert(_ index: Int, _ m: Machine) { arc_launcher_insert(handle, index, m.core.handle) }

    /// Which disc text asks for, if it does: "Please insert Disk Two",
    /// "insert disc 2", or a disc's name ("Please insert disc 'Planets'").
    public static func requestedDisc(in text: String, discs: [ClassicDisc]) -> Int? {
        Core.ask("names.requestedDisc", text, Args.json(discs)).optional?.int
    }
}
