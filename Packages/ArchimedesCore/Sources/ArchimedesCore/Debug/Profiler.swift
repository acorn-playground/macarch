import CArc
import Foundation

/// Counts where the time goes: master-clock ticks and executions for every
/// instruction address, time in interrupt handlers (IRQ and FIQ mode) and
/// frames. The address space is 64 MB, so the counters live in 32 KB pages
/// allocated as code is found in them. It is reached only through the
/// debugger's hooks, so it costs nothing when off.
public final class Profiler {
    private let core: MachineCore
    public let totalTicks: UInt64
    public let interruptTicks: UInt64
    public let frames: Int

    init(_ core: MachineCore, totals: Value) {
        self.core = core
        totalTicks = totals[0].uint64
        interruptTicks = totals[1].uint64
        frames = totals[2].int
    }

    public struct Entry: Sendable, Decodable {
        public var address: UInt32
        public var ticks: UInt64
        public var executions: UInt32
    }

    public struct Routine: Sendable, Decodable {
        public var name: String
        public var ticks: UInt64
    }

    public struct Report: Sendable {
        public var totalTicks: UInt64
        public var interruptTicks: UInt64
        public var frames: Int
        public var hottest: [Entry]
        public var routines: [Routine]
        /// Every counted instruction (for colouring the disassembly).
        public var ticksByAddress: [UInt32: UInt64]
        public var ticksPerFrame: Double { frames > 0 ? Double(totalTicks) / Double(frames) : 0 }
        public var interruptShare: Double { totalTicks > 0 ? Double(interruptTicks) / Double(totalTicks) : 0 }
    }

    /// The busiest `top` instructions, and routines grouped by the nearest
    /// symbol below (or by 4 KB page when there is none).
    public func report(top: Int, symbols: SymbolTable) -> Report {
        // (None if the debugger's been given another since.)
        guard let r = try! arc_machine_profile(core.handle, top, symbols.handle).take().optional else {
            return Report(totalTicks: 0, interruptTicks: 0, frames: 0, hottest: [], routines: [], ticksByAddress: [:])
        }
        return Report(totalTicks: r[0].uint64, interruptTicks: r[1].uint64, frames: r[2].int, hottest: r[3].decoded(), routines: r[4].decoded(),
                      ticksByAddress: Dictionary(uniqueKeysWithValues: r[5].list.map { ($0[0].uint32, $0[1].uint64) }))
    }
}
