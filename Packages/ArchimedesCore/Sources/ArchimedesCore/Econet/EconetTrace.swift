import CArc
import Foundation

// What's been on a network's line, as frames: each station's symbols
// between flags, put back together, then read as Econet reads them (the
// four-way handshake's scout, acknowledgement and data). A bounded ring:
// old frames go as new ones arrive. (From MacBeeb.)

/// One frame seen on the line.
public struct EconetFrame: Sendable, Equatable, Codable, Identifiable {
    public enum Status: String, Sendable, Codable {
        /// Closed with its check bytes: as good as a receiver would take.
        case valid
        /// Spoiled by another station transmitting at the same time.
        case collided
        /// The transmitter gave up part way (an abort, or it ran dry).
        case aborted
    }

    /// What the frame is in Econet's four-way handshake.
    public enum Kind: String, Sendable, Codable {
        /// The first frame of a transaction: who it's for, the control
        /// byte and the port.
        case scout
        /// Four bytes: received, carry on.
        case acknowledgement
        /// The transaction's data, after the scout's acknowledgement.
        case data
        /// To station 255: everyone.
        case broadcast
        case unknown
    }

    /// Counts frames since the trace began.
    public var id: Int
    /// When its first byte went out, and when its closing flag did, in the
    /// network's ticks (24 MHz).
    public var start: UInt64
    public var end: UInt64
    /// The station that transmitted it.
    public var transmitter: UInt8
    public var bytes: [UInt8]
    public var status: Status
    public var kind: Kind = .unknown
    /// Which transaction it's part of (scout, acknowledgement, data,
    /// acknowledgement), when that's known.
    public var transaction: Int?

    public var destinationStation: UInt8? { bytes.count > 0 ? bytes[0] : nil }
    public var destinationNetwork: UInt8? { bytes.count > 1 ? bytes[1] : nil }
    public var sourceStation: UInt8? { bytes.count > 2 ? bytes[2] : nil }
    public var sourceNetwork: UInt8? { bytes.count > 3 ? bytes[3] : nil }
    /// A scout's control byte and port.
    public var control: UInt8? { (kind == .scout || kind == .broadcast) && bytes.count > 4 ? bytes[4] : nil }
    public var port: UInt8? { (kind == .scout || kind == .broadcast) && bytes.count > 5 ? bytes[5] : nil }
    /// A data frame's payload (after its four address bytes).
    public var payload: ArraySlice<UInt8> { bytes.count > 4 ? bytes[4...] : [] }

    /// What a port's for, where it's a well-known one.
    public static func portName(_ port: UInt8) -> String? { Core.ask("names.port", Int(port)).optional?.string }

    /// A one-line description, as the inspector lists it.
    public var summary: String { Core.ask("names.frame", wire).value.string }
}

/// Builds frames from the line's symbols (see EconetLine.observer).
public final class EconetTrace {
    /// The most frames kept.
    public let capacity: Int
    private let handle: OpaquePointer
    public var frames: [EconetFrame] { frames(after: nil) }
    /// Every frame ever assembled (the next one's id).
    public var count: Int { Int(arc_trace_count(handle)) }
    /// Collecting, or not (frames in progress still finish).
    public var recording = true {
        didSet { arc_trace_set_recording(handle, recording) }
    }

    public init(capacity: Int = 4096) {
        self.capacity = capacity
        handle = arc_trace_new(capacity)
    }

    deinit { arc_trace_free(handle) }

    public func clear() { arc_trace_clear(handle) }

    public func observe(_ event: EconetLineEvent) { arc_trace_observe(handle, event.core) }

    /// Frames after `id` (all, if nil), newest last, at most `limit`.
    public func frames(after id: Int?, limit: Int = .max) -> [EconetFrame] {
        try! arc_trace_frames(handle, Int64(id ?? -1), limit).take().value.list.map(EconetFrame.init(wire:))
    }
}

extension EconetFrame {
    init(wire f: Value) {
        self.init(id: f["id"]!.int, start: f["start"]!.uint64, end: f["end"]!.uint64, transmitter: f["transmitter"]!.uint8,
                  bytes: f["bytes"]!.bytes, status: Status(rawValue: f["status"]!.string)!, kind: Kind(rawValue: f["kind"]!.string)!,
                  transaction: f["transaction"]?.int)
    }

    var wire: Any {
        var f: [String: Any] = ["id": id, "start": start, "end": end, "transmitter": Int(transmitter), "bytes": bytes.data,
                                "status": status.rawValue, "kind": kind.rawValue]
        f["transaction"] = transaction
        return f
    }
}
