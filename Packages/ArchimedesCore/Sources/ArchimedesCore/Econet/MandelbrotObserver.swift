import CArc

/// Follows a Distributed Mandelbrot render from the frames on the line:
/// who's working, what they've been given, what they've sent back, and
/// the picture so far. It only watches. The picture is made of the counts
/// the workers sent, for the tiles the coordinator accepted; a tile that
/// wasn't accepted stays missing, and nothing is ever worked out here.
/// (After MacBeeb's.)
///
/// Feed it every frame, in order (`EconetTrace`'s ids); it pairs each
/// data frame with its scout itself. Times are the network's ticks.
public struct MandelbrotObserver: Sendable {
    /// All of it but the picture, as the core has it.
    fileprivate struct State: Sendable {
        var coordinator: UInt8?
        var runId: UInt32?
        var maxIterations = MandelbrotProtocol.defaultMaxIterations
        var workers: [UInt8: Worker] = [:]
        var assignments: [Int: Assignment] = [:]
        var received: [TileEpoch: Received] = [:]
        var accepted: [Int: Accepted] = [:]
        var completeSeen = false
        var runStart: UInt64?
        var completedAt: UInt64?
        var now: UInt64 = 0
        var malformed = 0
        var missedFrames = 0
        var messages = 0
        var inFlight: [Assignment] = []
        var elapsedTicks: UInt64?
    }

    private var observer = Boxed(arc_observer_new()!, copy: arc_observer_copy, free: arc_observer_free)
    private var state = State()

    /// A tile and the epoch it was handed out in.
    public struct TileEpoch: Sendable, Hashable, Comparable, Codable {
        public var tile: Int
        public var epoch: Int
        public init(tile: Int, epoch: Int) { self.tile = tile; self.epoch = epoch }
        public static func < (a: TileEpoch, b: TileEpoch) -> Bool { (a.tile, a.epoch) < (b.tile, b.epoch) }
    }

    public struct Assignment: Sendable, Equatable, Decodable {
        public var tile: Int
        public var epoch: Int
        public var station: UInt8
        public var x: Int, y: Int, width: Int, height: Int
        /// When the coordinator sent it.
        public var ticks: UInt64
    }

    /// A RESULT as a worker sent it (the first copy: resends are the same).
    public struct Received: Sendable, Equatable {
        public var station: UInt8
        public var tile: Int
        public var epoch: Int
        public var x: Int, y: Int, width: Int, height: Int
        public var counts: [UInt8]
        public var ticks: UInt64
    }

    /// A tile the coordinator accepted (an ACK with status 0, or 1 for one
    /// whose acceptance wasn't heard).
    public struct Accepted: Sendable, Equatable, Decodable {
        public var epoch: Int
        public var station: UInt8
        public var ticks: UInt64
        /// Whether its RESULT was seen too, so it's in the picture.
        public var drawn: Bool
    }

    public struct Worker: Sendable, Equatable, Identifiable, Decodable {
        public enum State: String, Sendable, Codable {
            /// Running, and not working for this coordinator yet.
            case waiting
            /// Waiting for work, or with none to do.
            case idle
            /// Given a tile, and nothing back yet.
            case computing
            /// Sent its RESULT, and not acknowledged yet.
            case sending
            /// Had its tile longer than the coordinator waits (20s).
            case unresponsive
        }

        public var station: UInt8
        public var id: UInt8 { station }
        /// It's said HELLO (or been sent something of the render's).
        public var registered = false
        /// The tile it's on, if any, and whether it's sent it back.
        public var current: TileEpoch?
        public var sent = false
        /// When it was given its current tile.
        public var assignedAt: UInt64 = 0
        /// When it last sent anything.
        public var lastHeard: UInt64 = 0

        /// Tiles the coordinator accepted from it, their pixels, and the
        /// sum of their counts (the iterations it did for them).
        public var tiles = 0
        public var pixels = 0
        public var iterations = 0
        /// The Mandelbrot messages' bytes it sent (headers included,
        /// Econet's own bytes not), and how many times it sent a RESULT.
        public var bytes = 0
        public var resultsSent = 0
        /// ACKs that said duplicate (1) or stale (2).
        public var duplicates = 0
        public var stale = 0

        public var state = State.waiting
    }

    /// How long the coordinator waits for a tile.
    public static let timeout: UInt64 = 20 * EconetTime.ticksPerSecond

    /// The coordinator's station, once something's gone to or from it.
    public var coordinator: UInt8? { state.coordinator }
    /// The render being followed (the coordinator's runId).
    public var runId: UInt32? { state.runId }
    public var maxIterations: Int { state.maxIterations }
    public var workers: [UInt8: Worker] { state.workers }
    /// Each tile's latest assignment.
    public var assignments: [Int: Assignment] { state.assignments }
    /// RESULTs received, whether or not the coordinator took them.
    public var received: [TileEpoch: Received] { state.received }
    /// Tiles the coordinator accepted.
    public var accepted: [Int: Accepted] { state.accepted }
    /// The coordinator sent COMPLETE.
    public var completeSeen: Bool { state.completeSeen }
    /// When the run began (its first message from the coordinator), and
    /// when it was complete.
    public var runStart: UInt64? { state.runStart }
    public var completedAt: UInt64? { state.completedAt }
    /// The latest time seen, from a frame or `advance(to:)`.
    public var now: UInt64 { state.now }
    /// Frames on the demo's ports that weren't messages, and frames that
    /// went from the trace before they were read (so may be missing).
    public var malformed: Int { state.malformed }
    public var missedFrames: Int { state.missedFrames }
    /// Mandelbrot messages read.
    public var messages: Int { state.messages }

    /// Escape counts, 640 × 240, row by row; only those in `accepted` (and
    /// drawn) tiles mean anything: see `count(x:y:)`.
    public private(set) var image = [UInt8](repeating: 0, count: MandelbrotProtocol.imageWidth * MandelbrotProtocol.imageHeight)
    /// Which pixels are in the picture.
    public private(set) var covered = [Bool](repeating: false, count: MandelbrotProtocol.imageWidth * MandelbrotProtocol.imageHeight)

    public init() {}

    /// Nothing of the demo's seen yet.
    public var isEmpty: Bool { messages == 0 && malformed == 0 }

    public var tilesCompleted: Int { accepted.count }

    public var sortedWorkers: [Worker] { workers.values.sorted { $0.station < $1.station } }

    /// Tiles given out and not yet accepted.
    public var inFlight: [Assignment] { state.inFlight }

    /// The run so far, or until it was complete, in network ticks.
    public var elapsedTicks: UInt64? { state.elapsedTicks }

    public var elapsedSeconds: Double? { elapsedTicks.map { Double($0) / Double(EconetTime.ticksPerSecond) } }

    /// A pixel's count, if its tile's in the picture.
    public func count(x: Int, y: Int) -> UInt8? {
        guard x >= 0, y >= 0, x < MandelbrotProtocol.imageWidth, y < MandelbrotProtocol.imageHeight else { return nil }
        let i = y * MandelbrotProtocol.imageWidth + x
        return covered[i] ? image[i] : nil
    }

    public mutating func observe<Frames: Sequence<EconetFrame>>(_ frames: Frames) {
        let wire = frames.map(\.wire)
        guard !wire.isEmpty else { return }
        let handle = observer.unique()
        _ = try! Core.with([wire]) { arc_observer_observe(handle, $0, $1) }
        update()
    }

    public mutating func observe(_ frame: EconetFrame) { observe([frame]) }

    /// Time passing with nothing on the line (a worker can still time out).
    public mutating func advance(to ticks: UInt64) {
        arc_observer_advance(observer.unique(), ticks)
        update()
    }

    // MARK: Messages
}

extension MandelbrotObserver {
    /// Reads what the core's found since.
    private mutating func update() {
        let tiles = state.accepted
        state = State(wire: try! arc_observer_state(observer.handle).take().value)
        guard state.accepted != tiles else { return }
        let picture = try! arc_observer_picture(observer.handle).take().value
        image = picture[0].bytes
        covered = picture[1].bytes.map { $0 != 0 }
    }
}

extension MandelbrotObserver.State {
    fileprivate init(wire s: Value) {
        coordinator = s["coordinator"]?.uint8
        runId = s["runId"]?.uint32
        maxIterations = s["maxIterations"]!.int
        workers = Dictionary(uniqueKeysWithValues: s["workers"]!.decoded(as: [MandelbrotObserver.Worker].self).map { ($0.station, $0) })
        assignments = Dictionary(uniqueKeysWithValues: s["assignments"]!.decoded(as: [MandelbrotObserver.Assignment].self).map { ($0.tile, $0) })
        received = Dictionary(uniqueKeysWithValues: s["received"]!.list.map { ($0[0].decoded(), MandelbrotObserver.Received(wire: $0[1])) })
        accepted = Dictionary(uniqueKeysWithValues: s["accepted"]!.list.map { ($0[0].int, $0[1].decoded()) })
        completeSeen = s["completeSeen"]!.bool
        runStart = s["runStart"]?.uint64
        completedAt = s["completedAt"]?.uint64
        now = s["now"]!.uint64
        malformed = s["malformed"]!.int
        missedFrames = s["missedFrames"]!.int
        messages = s["messages"]!.int
        inFlight = s["inFlight"]!.decoded()
        elapsedTicks = s["elapsedTicks"]?.uint64
    }
}

extension MandelbrotObserver.Received {
    fileprivate init(wire r: Value) {
        self.init(station: r["station"]!.uint8, tile: r["tile"]!.int, epoch: r["epoch"]!.int, x: r["x"]!.int, y: r["y"]!.int,
                  width: r["width"]!.int, height: r["height"]!.int, counts: r["counts"]!.bytes, ticks: r["ticks"]!.uint64)
    }
}
