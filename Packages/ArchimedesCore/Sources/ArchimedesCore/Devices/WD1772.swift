import CArc
import Foundation

/// The floppy drives, whichever controller works them.
public final class WD1772 {
    private let core: MachineCore
    init(_ core: MachineCore) { self.core = core }

    public struct Drive {
        /// The disc in it. Changing it is noticed as a person's would be.
        public var disc: FloppyImage?
        public let headTrack: Int
        /// The drive's disc change line: a disc has gone in or out since the
        /// head last stepped.
        public let discChanged: Bool
    }

    public struct TraceEvent: Sendable, CustomStringConvertible {
        public var tick: UInt64
        public var pc: UInt32
        public var text: String
        public var description: String { String(format: "%012llu pc=%07X ", tick, pc) + text }
    }

    public var drives: [Drive] {
        get {
            core.ask("headTracks").value.list.enumerated().map {
                Drive(disc: core.floppy($0.offset), headTrack: $0.element[0].int, discChanged: $0.element[1].bool)
            }
        }
        set {
            for (drive, d) in newValue.enumerated() where d.disc !== core.floppy(drive) { core.setFloppy(d.disc, drive: drive, log: false) }
        }
    }

    /// The status register, the command under way ("idle" for none) and how
    /// many there have been.
    public var state: (status: UInt8, command: String, commandCount: UInt64) {
        let s = core.ask("floppyController").value
        return (s[0].uint8, s[1].string, s[2].uint64)
    }

    /// What the controller's been asked to do (the latest of it).
    public var trace: RingBuffer<TraceEvent> {
        core.log("floppyTrace", capacity: 512) { TraceEvent(tick: $0[0].uint64, pc: $0[1].uint32, text: $0[2].string) }
    }
}
