import CArc
import Foundation

// The Distributed Mandelbrot demo's own protocol (version 1, frozen in
// Examples/distributed-mandelbrot/protocol.md): what its guest programs
// put in their Econet frames on ports &C0 and &C1. Read here only to show
// the traffic and follow a render; nothing here takes part in one. (After
// MacBeeb's, whose demo this is.)

/// The protocol's constants, and reading and writing its messages.
public enum MandelbrotProtocol {
    public static let magic: [UInt8] = [0x4D, 0x41]   // "MA"
    public static let version: UInt8 = 1
    public static let headerLength = 14

    /// The ports, by who listens on them.
    public enum Port: UInt8, Sendable, CaseIterable {
        /// Mandel: HELLO, READY, RESULT, STATUS.
        case coordinator = 0xC0
        /// Worker: WELCOME, ASSIGN, ACK, COMPLETE, DISCOVER, START, STOP.
        case worker = 0xC1

        public var name: String {
            switch self {
            case .coordinator: "Mandelbrot coordinator"
            case .worker: "Mandelbrot worker"
            }
        }
    }

    public static let ports: ClosedRange<UInt8> = 0xC0...0xC1

    /// What a port's for, if it's one of the demo's.
    public static func portName(_ port: UInt8) -> String? { Port(rawValue: port)?.name }

    // The picture and its tiles: MODE 12's 640 × 256, less the two status
    // lines at the top.
    public static let imageWidth = 640
    public static let imageHeight = 240
    /// Screen rows above the picture.
    public static let imageTop = 16
    public static let tileWidth = 32
    public static let tileHeight = 16
    public static let tileColumns = imageWidth / tileWidth   // 20
    public static let tileRows = imageHeight / tileHeight    // 15
    public static let tileCount = tileColumns * tileRows     // 300
    public static let defaultMaxIterations = 64
    /// Colours 1-14 band the counts outside the set; 0 is inside.
    public static let bands = 14

    // The default view, in 4.28 fixed point: pixel (x, y) is at
    // (viewLeft + x × stepReal, viewTop + y × stepImag).
    public static let fractionBits = 28
    public static let viewLeft: Int32 = -671_088_640    // -2.5
    public static let viewTop: Int32 = 322_122_547      // 1.2
    public static let stepReal: Int32 = 1_342_177       // 3.2 / 640
    public static let stepImag: Int32 = -2_684_354      // -2.4 / 240

    /// A tile's origin: tiles go along each row, top row first.
    public static func origin(ofTile id: Int) -> (x: Int, y: Int) {
        ((id % tileColumns) * tileWidth, (id / tileColumns) * tileHeight)
    }

    /// The colour a count is drawn in: 0 inside the set, else a band.
    public static func colour(_ count: Int, max: Int) -> Int {
        count == max ? 0 : 1 + (count - 1) % bands
    }

    /// 4.28 as a number.
    public static func real(_ value: Int32) -> Double { Double(value) / Double(1 << fractionBits) }

    /// Why a frame isn't a message (a receiver would ignore it).
    public enum DecodeError: Error, Sendable, Equatable, CustomStringConvertible {
        case tooShort(Int)
        case badMagic
        case badVersion(UInt8)
        /// 14 + the header's payload length isn't the frame's length.
        case lengthMismatch(declared: Int, received: Int)
        case unknownType(UInt8)
        /// The payload isn't the length its type needs.
        case wrongPayloadLength(type: String, expected: String, received: Int)

        public var description: String {
            switch self {
            case .tooShort(let count): "Too short: \(count) byte\(count == 1 ? "" : "s"), not the header's 14"
            case .badMagic: "Not \"MA\""
            case .badVersion(let version): "Version \(version), not 1"
            case .lengthMismatch(let declared, let received):
                "The header says \(declared) payload bytes, but \(received) came"
            case .unknownType(let type): "Type \(type) isn't one of the protocol's"
            case .wrongPayloadLength(let type, let expected, let received):
                "\(type) needs \(expected) payload bytes, not \(received)"
            }
        }
    }

    /// Reads a frame's data (after Econet's four address bytes) as a message,
    /// checking it as a receiver does.
    public static func decode<Bytes: Collection<UInt8>>(_ bytes: Bytes) -> Result<MandelbrotMessage, DecodeError> {
        MandelbrotMessage.reading { try Core.call("mandelbrot.decode", Data(bytes)).value }
    }
}

/// One of the protocol's messages: its header and what it says.
public struct MandelbrotMessage: Sendable, Equatable {
    public struct Header: Sendable, Equatable, Codable {
        /// The render it's part of: the coordinator's start time (0 before
        /// a worker's first WELCOME).
        public var runId: UInt32
        /// The sender's own counter.
        public var messageId: UInt16
        /// The sender's station, as it says (diagnostic only).
        public var sender: UInt8
        public var flags: UInt8

        public init(runId: UInt32 = 0, messageId: UInt16 = 0, sender: UInt8 = 0, flags: UInt8 = 0) {
            self.runId = runId
            self.messageId = messageId
            self.sender = sender
            self.flags = flags
        }
    }

    public struct Hello: Sendable, Equatable, Codable {
        /// 1 = worker.
        public var role: UInt8 = 1
        public var reserved: UInt8 = 0
        /// Bit 0: 4.28.
        public var numericFormats: UInt8 = 1
        public var workerVersion: UInt8 = 1
        public init(role: UInt8 = 1, reserved: UInt8 = 0, numericFormats: UInt8 = 1, workerVersion: UInt8 = 1) {
            self.role = role; self.reserved = reserved; self.numericFormats = numericFormats; self.workerVersion = workerVersion
        }
    }

    public struct Welcome: Sendable, Equatable, Codable {
        public var width: UInt16 = 640
        public var height: UInt16 = 240
        public var maxIterations: UInt16
        public var tileWidth: UInt8 = 32
        public var tileHeight: UInt8 = 16
        public init(width: UInt16 = 640, height: UInt16 = 240, maxIterations: UInt16, tileWidth: UInt8 = 32, tileHeight: UInt8 = 16) {
            self.width = width; self.height = height; self.maxIterations = maxIterations
            self.tileWidth = tileWidth; self.tileHeight = tileHeight
        }
    }

    public struct Assign: Sendable, Equatable, Codable {
        public var tileId: UInt16
        public var epoch: UInt16
        public var x: UInt16, y: UInt16, width: UInt8, height: UInt8
        /// 4.28: the tile's top left, and the step from one pixel to the next.
        public var startReal: Int32, startImag: Int32, stepReal: Int32, stepImag: Int32
        public var maxIterations: UInt8
        /// The 28th byte, after maxIterations: 0.
        public var reserved: UInt8 = 0
        public init(tileId: UInt16, epoch: UInt16, x: UInt16, y: UInt16, width: UInt8, height: UInt8,
                    startReal: Int32, startImag: Int32, stepReal: Int32, stepImag: Int32, maxIterations: UInt8, reserved: UInt8 = 0) {
            self.tileId = tileId; self.epoch = epoch; self.x = x; self.y = y; self.width = width; self.height = height
            self.startReal = startReal; self.startImag = startImag; self.stepReal = stepReal; self.stepImag = stepImag
            self.maxIterations = maxIterations; self.reserved = reserved
        }

        /// The tile as the coordinator assigns it, in the default view.
        public static func standard(tile: Int, epoch: UInt16, maxIterations: UInt8 = 64) -> Assign {
            Core.ask("mandelbrot.standardAssign", tile, Int(epoch), Int(maxIterations)).decoded()
        }
    }

    public struct TileResult: Sendable, Equatable, Codable {
        public var tileId: UInt16
        public var epoch: UInt16
        public var x: UInt16, y: UInt16, width: UInt8, height: UInt8
        /// 1 = raw counts.
        public var format: UInt8 = 1
        /// Escape counts, row by row from the top.
        public var counts: [UInt8]
        public init(tileId: UInt16, epoch: UInt16, x: UInt16, y: UInt16, width: UInt8, height: UInt8, format: UInt8 = 1,
                    counts: [UInt8]) {
            self.tileId = tileId; self.epoch = epoch; self.x = x; self.y = y; self.width = width; self.height = height
            self.format = format; self.counts = counts
        }
    }

    public struct Ack: Sendable, Equatable, Codable {
        public var tileId: UInt16
        public var epoch: UInt16
        /// 0 = accepted (also for a resend of the accepted epoch), 1 =
        /// duplicate (done by another assignment), 2 = stale epoch or not
        /// assigned to the worker.
        public var status: UInt8
        public init(tileId: UInt16, epoch: UInt16, status: UInt8) {
            self.tileId = tileId; self.epoch = epoch; self.status = status
        }

        public var statusText: String { Core.ask("mandelbrot.ackText", Args.fields(self)).value.string }
    }

    public enum Body: Sendable, Equatable {
        private static let names = Dictionary(uniqueKeysWithValues: Core.ask("mandelbrot.bodyNames").value.list.map { ($0[0].uint8, $0[1].string) })

        case hello(Hello)
        case welcome(Welcome)
        /// The worker's station.
        case ready(station: UInt8)
        case assign(Assign)
        case result(TileResult)
        case ack(Ack)
        case complete(tiles: UInt16)
        case discover(nonce: UInt32)
        case start(nonce: UInt32, coordinator: UInt8)
        case stop(nonce: UInt32)
        /// state 2 = running, 3 = stopping; coordinator 0 = none yet.
        case status(nonce: UInt32, state: UInt8, workerVersion: UInt8, coordinator: UInt8)

        public var type: UInt8 {
            switch self {
            case .hello: 1
            case .welcome: 2
            case .ready: 3
            case .assign: 4
            case .result: 5
            case .ack: 6
            case .complete: 8
            case .discover: 11
            case .start: 13
            case .stop: 16
            case .status: 17
            }
        }

        public var name: String { Self.name(of: type) ?? "type \(type)" }

        public static func name(of type: UInt8) -> String? { names[type] }
    }

    public var header: Header
    public var body: Body

    public init(header: Header = Header(), body: Body) {
        self.header = header
        self.body = body
    }

    public var type: UInt8 { body.type }

    /// The message as a frame's data: the header, then the payload. (For
    /// tests: the guests write their own.)
    public func encoded() -> [UInt8] { Core.ask("mandelbrot.encode", wire).value.bytes }

    /// One line, as the traffic lists it: "ASSIGN tile 17 (x 32, y 16)
    /// epoch 1 → station 2". `to` is the frame's destination.
    public func summary(to destination: UInt8? = nil) -> String {
        Core.ask("mandelbrot.summary", wire, Args.maybe(destination.map { Int($0) })).value.string
    }

    /// Every field, labelled, as the traffic's detail shows them.
    public var fields: [(label: String, value: String)] {
        Core.ask("mandelbrot.fields", wire).value.list.map { ($0[0].string, $0[1].string) }
    }
}

// MARK: Frames

/// A data frame on one of the demo's ports, read as a message (or why it
/// can't be).
public struct MandelbrotReading: Sendable, Equatable {
    public var frame: Int
    public var port: UInt8
    /// Who sent it and who it was for.
    public var from: UInt8
    public var to: UInt8?
    public var message: Result<MandelbrotMessage, MandelbrotProtocol.DecodeError>

    public var summary: String {
        switch message {
        case .success(let message): message.summary(to: to)
        case .failure(let error): "Not a Mandelbrot message: \(error)"
        }
    }
}

/// Reads frames in the order they crossed the line, pairing each data
/// frame with its transaction's scout (which has the port: the data
/// doesn't), and reads those on &C0 and &C1 as the demo's messages.
public struct MandelbrotTraffic: Sendable {
    private var reader = Boxed(arc_reader_new()!, copy: arc_reader_copy, free: arc_reader_free)

    public init() {}

    public mutating func read(_ frame: EconetFrame) -> MandelbrotReading? {
        let handle = reader.unique()
        let reading = try! Core.with([frame.wire]) { arc_reader_read(handle, $0, $1) }
        return reading.optional.map(MandelbrotReading.init(wire:))
    }
}

// How messages cross: a header's or a body's fields, and the body by its name.
extension MandelbrotMessage {
    static func reading(_ message: () throws -> Value) -> Result<MandelbrotMessage, MandelbrotProtocol.DecodeError> {
        do { return .success(MandelbrotMessage(wire: try message())) } catch { return .failure(error as! MandelbrotProtocol.DecodeError) }
    }

    init(wire m: Value) {
        self.init(header: m["header"]!.decoded(), body: Body(wire: m["body"]!))
    }

    var wire: Any { ["header": Args.fields(header), "body": body.wire] }
}

extension MandelbrotMessage.Body {
    fileprivate init(wire b: Value) {
        let (name, fields) = (b.raw as! [String: Any]).first!
        let f = Value(raw: fields)
        switch name {
        case "hello": self = .hello(f.decoded())
        case "welcome": self = .welcome(f.decoded())
        case "ready": self = .ready(station: f["station"]!.uint8)
        case "assign": self = .assign(f.decoded())
        case "result": self = .result(f.decoded())
        case "ack": self = .ack(f.decoded())
        case "complete": self = .complete(tiles: f["tiles"]!.uint16)
        case "discover": self = .discover(nonce: f["nonce"]!.uint32)
        case "start": self = .start(nonce: f["nonce"]!.uint32, coordinator: f["coordinator"]!.uint8)
        case "stop": self = .stop(nonce: f["nonce"]!.uint32)
        default:
            self = .status(nonce: f["nonce"]!.uint32, state: f["state"]!.uint8, workerVersion: f["workerVersion"]!.uint8,
                           coordinator: f["coordinator"]!.uint8)
        }
    }

    fileprivate var wire: [String: Any] {
        switch self {
        case .hello(let h): ["hello": Args.fields(h)]
        case .welcome(let w): ["welcome": Args.fields(w)]
        case .ready(let station): ["ready": ["station": Int(station)]]
        case .assign(let a): ["assign": Args.fields(a)]
        case .result(let r): ["result": Args.fields(r)]
        case .ack(let a): ["ack": Args.fields(a)]
        case .complete(let tiles): ["complete": ["tiles": Int(tiles)]]
        case .discover(let nonce): ["discover": ["nonce": Int(nonce)]]
        case .start(let nonce, let coordinator): ["start": ["nonce": Int(nonce), "coordinator": Int(coordinator)]]
        case .stop(let nonce): ["stop": ["nonce": Int(nonce)]]
        case .status(let nonce, let state, let version, let coordinator):
            ["status": ["nonce": Int(nonce), "state": Int(state), "workerVersion": Int(version), "coordinator": Int(coordinator)]]
        }
    }
}

extension MandelbrotReading {
    fileprivate init(wire r: Value) {
        frame = r["frame"]!.int
        port = r["port"]!.uint8
        from = r["from"]!.uint8
        to = r["to"]?.uint8
        message = r["error"].map { .failure($0.decoded(as: Fault.self).mandelbrot!) } ?? .success(MandelbrotMessage(wire: r["message"]!))
    }
}
