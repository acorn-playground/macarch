// An Internet gateway: a device on the local line that stands in for the
// stations on other Macs, so the machines here can talk to them with their
// own network software, unchanged. (MacBeeb's, in the network's 24 MHz
// ticks; the two apps' gateways speak the same protocol, so Archimedes and
// BBC Micros share rooms.)
//
// Econet's four-way handshake (scout, acknowledgement, data,
// acknowledgement) wants each frame answered within about 15 bit-times,
// far less than a trip across the Internet. So no frame is answered for
// the far station from here. Instead, when a local BBC sends a frame to a
// remote station, the gateway holds the line with flags (as a bridge does:
// a busy line isn't an idle one, so the sender keeps waiting) and sends
// the frame to the far gateway. That one puts it on its own line, as if
// from the sender, and sends back whatever the real station answers: its
// next frame, or nothing (it went quiet: it isn't listening, or the
// transaction's over). Only then does this gateway stop the flags and put
// the answer on the line here. Every frame crosses once, each line is held
// while it's in flight, and a sender only ever sees an acknowledgement its
// real destination sent.
//
// The frames alternate between the two stations, as Acorn's NFS sends them:
// scout, acknowledgement, data, acknowledgement; or for the immediate
// operations PEEK and machine type, scout and the answer carrying the data,
// and for HALT and CONTINUE, scout and acknowledgement. The scout says
// which, so the last frame isn't held for an answer that won't come.
//
// Broadcasts go to every other gateway and onto their lines; nobody
// answers them.
//
// One transaction at a time per gateway: a line held for one can't carry
// another. A frame that starts a transaction while the gateway's busy is
// refused (its sender sees "not listening", and NFS tries again), which
// also keeps two gateways each holding their line for the other from
// waiting on each other.

/// What gateways send each other, through the room.
public enum EconetGatewayMessage: Sendable, Equatable {
    /// A frame of a transaction, as it was on the line (addresses first;
    /// no flags or check bytes). `stage` counts the transaction's frames
    /// from the scout (0); a final one (the data's acknowledgement)
    /// expects no answer.
    case frame(transaction: UInt32, stage: Int, final: Bool, bytes: [UInt8])
    /// The station the last frame went to didn't answer it (from: that
    /// station, to: the one whose frame it was).
    case noReply(transaction: UInt32, from: UInt8, to: UInt8)
    /// A frame to station 255.
    case broadcast(bytes: [UInt8])

    /// The stations it's from and for, as the room routes it (255:
    /// everyone).
    public var route: (from: UInt8, to: UInt8) {
        switch self {
        case .frame(_, _, _, let bytes), .broadcast(let bytes):
            (bytes.count > 2 ? bytes[2] : 0, bytes.count > 0 ? bytes[0] : 0)
        case .noReply(_, let from, let to):
            (from, to)
        }
    }
}

/// (Sendable: what's shared with other threads is under its lock; the rest
/// is only used on the network's thread.)
public final class EconetGateway: @unchecked Sendable {
    /// Stations on other Macs, which this gateway answers for.
    let handle = arc_gateway_new()!

    @discardableResult
    private func ask(_ name: String, _ args: Any...) -> Reply {
        try! Core.with(args) { arc_gateway_call(handle, name, $0, $1) }
    }

    public var remoteStations: Set<UInt8> {
        get { Set(ask("remoteStations").value.list.map(\.uint8)) }
        set { ask("setRemoteStations", newValue.map { Int($0) }) }
    }
    /// The local stations shared into the room, or nil for all. Frames from
    /// the room for others are refused, and theirs aren't sent.
    public var sharedStations: Set<UInt8>? {
        get { ask("sharedStations").optional.map { Set($0.list.map(\.uint8)) } }
        set { ask("setSharedStations", Args.maybe(newValue.map { $0.map { Int($0) } })) }
    }
    /// What the gateway sends to the room (called on the network's thread).
    public var send: (EconetGatewayMessage) -> Void
    /// How long the line's held for an answer before giving up, in ticks
    /// (2 seconds).
    public var holdLimit: UInt64 {
        get { ask("limits").value[0].uint64 }
        set { ask("setLimits", newValue, lineWaitLimit) }
    }
    /// How long a frame from the room waits for the line to be free (0.1 s).
    public var lineWaitLimit: UInt64 {
        get { ask("limits").value[1].uint64 }
        set { ask("setLimits", holdLimit, newValue) }
    }

    /// What it's doing, for the inspector and tests.
    public enum Activity: Sendable, Equatable {
        case idle
        /// Holding the line for a remote station's answer.
        case holding(station: UInt8)
        /// Waiting for a local station to answer a frame from the room.
        case awaitingLocal(station: UInt8)
    }

    public struct Counters: Sendable, Equatable, Decodable {
        public var framesOut = 0
        public var framesIn = 0
        public var broadcastsOut = 0
        public var broadcastsIn = 0
        public var noReplies = 0
        public var refusedBusy = 0
        public var timeouts = 0
    }

    public var activity: Activity { Activity(wire: ask("activity").value) }
    public var counters: Counters { ask("counters").decoded() }

    public init(send: @escaping (EconetGatewayMessage) -> Void = { _ in }) { self.send = send }

    deinit { arc_gateway_free(handle) }

    /// A message from the room, for the network's thread to act on.
    public func receive(_ message: EconetGatewayMessage) { ask("receive", message.wire) }

    // MARK: The room
}

import CArc
import Foundation

extension EconetGateway {
    /// Sends the room what the line's last quantum had for it.
    func sendOutbox() {
        guard let messages = try! arc_gateway_take_outbox(handle).take().optional else { return }
        for message in messages.list { send(EconetGatewayMessage(wire: message)) }
    }
}

extension EconetGateway.Activity {
    fileprivate init(wire a: Value) {
        switch a["type"]!.string {
        case "holding": self = .holding(station: a["station"]!.uint8)
        case "awaitingLocal": self = .awaitingLocal(station: a["station"]!.uint8)
        default: self = .idle
        }
    }
}

// As they cross: the kind, transaction, stage, whether it's the last, who
// it's from and to, and the frame.
extension EconetGatewayMessage {
    init(wire m: Value) {
        switch m[0].int {
        case 1: self = .frame(transaction: m[1].uint32, stage: m[2].int, final: m[3].bool, bytes: m[6].bytes)
        case 2: self = .noReply(transaction: m[1].uint32, from: m[4].uint8, to: m[5].uint8)
        default: self = .broadcast(bytes: m[6].bytes)
        }
    }

    var wire: Any {
        switch self {
        case .frame(let transaction, let stage, let final, let bytes): [1, Int(transaction), stage, final, 0, 0, bytes.data] as [Any]
        case .noReply(let transaction, let from, let to): [2, Int(transaction), 0, false, Int(from), Int(to), Data()] as [Any]
        case .broadcast(let bytes): [3, 0, 0, false, 0, 0, bytes.data] as [Any]
        }
    }
}
