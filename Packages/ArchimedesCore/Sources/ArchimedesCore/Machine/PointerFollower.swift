import CArc

/// Moves RISC OS's pointer to a spot on the screen, for a Mac cursor the
/// machine follows without capturing it. The Archimedes mouse only counts
/// movement, and how far a count moves the pointer depends on the mode and
/// on *Configure MouseStep, so this steers: once a frame it looks at where
/// the hardware pointer is, sends the counts that should close the gap, and
/// learns from how far the last ones moved it.
///
/// It steers only for a while after the target moves, so a program that
/// puts the pointer somewhere itself isn't fought. While the hardware
/// pointer is off (games that draw their own), movement is passed on as
/// counts instead.
public final class PointerFollower {
    /// Where the pointer should be, in frame pixels; nil to leave it be.
    public var target: (x: Int, y: Int)? {
        didSet {
            guard target?.x != oldValue?.x || target?.y != oldValue?.y else { return }
            arc_follower_set_target(handle, target != nil, Int64(target?.x ?? 0), Int64(target?.y ?? 0))
        }
    }

    private let handle = arc_follower_new()!

    public init() {}

    deinit { arc_follower_free(handle) }

    /// Movement while the hardware pointer is off, in counts (+y up).
    public func moveBy(dx: Int, dy: Int, in m: Machine) { arc_follower_move_by(m.core.handle, Int64(dx), Int64(dy)) }

    /// Called once a frame.
    public func frame(_ m: Machine) { arc_follower_frame(handle, m.core.handle) }
}
