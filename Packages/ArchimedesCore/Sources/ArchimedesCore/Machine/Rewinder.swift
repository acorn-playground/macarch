import CArc
import Foundation

/// Rewind history: snapshots taken as the machine runs, with thumbnails.
///
/// Emulation is deterministic, so going back to any moment is restoring the
/// latest point at or before it and running forward to it, replaying the
/// live inputs (keys, buttons, mouse) recorded on their ticks. Points are
/// compressed snapshots (about 200 KB each); the default keeps two a second
/// for the last minute. Anything else from outside (discs, pokes, register
/// changes) should take a `keyframe`, so no replay crosses it.
public final class Rewinder {
    public struct Point: Sendable {
        /// Guest time (the scheduled run target; see `Machine.nominalTicks`).
        public let ticks: UInt64
        /// `thumbnailWidth` × `thumbnailHeight` pixels, 0xAARRGGBB.
        public let thumbnail: [UInt32]
        /// CPU instructions executed by then (each point is on an
        /// instruction boundary), for stepping back exactly.
        public let instructions: UInt64
    }

    public static let thumbnailWidth = arc_rewinder_thumbnail_width()
    public static let thumbnailHeight = arc_rewinder_thumbnail_height()

    public let interval: UInt64
    public let capacity: Int
    public private(set) var points: [Point] = []

    let handle: OpaquePointer

    public init(intervalSeconds: Double = 0.5, capacity: Int = 120) {
        interval = UInt64(intervalSeconds * Double(MasterClock.ticksPerSecond))
        self.capacity = capacity
        handle = arc_rewinder_new(intervalSeconds, capacity)
    }

    deinit { arc_rewinder_free(handle) }

    /// Brings `points` up to date with the core's.
    func sync() {
        let count = arc_rewinder_count(handle)
        var known = points[...]
        points = (0..<count).map { i in
            let p = arc_rewinder_point(handle, i)
            // (They're in order, so those already here come in turn.)
            while let k = known.first, k.ticks < p.ticks || (k.ticks == p.ticks && k.instructions < p.instructions) { known.removeFirst() }
            if let k = known.first, k.ticks == p.ticks, k.instructions == p.instructions { known.removeFirst(); return k }
            let pixels = UnsafeBufferPointer(start: p.thumbnail, count: Self.thumbnailWidth * Self.thumbnailHeight)
            return Point(ticks: p.ticks, thumbnail: Array(pixels), instructions: p.instructions)
        }
    }

    public var earliestTicks: UInt64? { points.first?.ticks }

    /// Take a point if one is due. Call between runs.
    public func captureIfDue(_ m: Machine) {
        if let last = points.last, m.nominalTicks < last.ticks &+ interval { return }
        arc_rewinder_capture(handle, m.core.handle, false)
        sync()
    }

    public func capture(_ m: Machine) {
        arc_rewinder_capture(handle, m.core.handle, true)
        sync()
    }

    /// A point now, after something from outside changed the machine.
    public func keyframe(_ m: Machine) { capture(m) }

    public func reset() {
        arc_rewinder_reset(handle)
        sync()
    }

    /// Records `m`'s live inputs (call when a machine joins the timeline).
    public func attach(_ m: Machine) { arc_rewinder_attach(handle, m.core.handle) }

    /// Whether the hard discs have been written since the point a rewind
    /// to `ticks` would restore. Hard discs keep their contents, so RISC OS
    /// would then find the disc changed under its feet.
    public func hardDiscChanged(goingBackTo ticks: UInt64, from current: Machine) -> Bool {
        arc_rewinder_hard_disc_changed(handle, ticks, current.core.handle)
    }

    /// A machine at guest time `ticks` (clamped to the history), built from
    /// the nearest earlier point and run forward. `current` lends its discs,
    /// hard discs and ROM. Later points are dropped: the timeline continues from here.
    public func machine(at ticks: UInt64, from current: Machine) throws -> Machine? {
        defer { sync() }
        return try Core.makeOptional { arc_rewinder_machine_at(handle, ticks, current.core.handle, $0) }.map(current.successor)
    }

    /// A machine just before instruction number `n` (as counted by the CPU)
    /// was executed, with any interrupt taken first as it was then.
    public func machine(atInstruction n: UInt64, ticks: UInt64, from current: Machine) throws -> Machine? {
        defer { sync() }
        return try Core.makeOptional { arc_rewinder_machine_at_instruction(handle, n, ticks, current.core.handle, $0) }.map(current.successor)
    }
}
