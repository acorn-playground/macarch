import Foundation

/// Debugging backwards, through the rewind history: replay windows of it
/// with an observer instead of breakpoints, newest first, and stop at the
/// last moment that matches.
extension Debugger {
    public enum ReverseError: Error, CustomStringConvertible {
        case noHistory
        public var description: String { "there's no rewind history to go back through" }
    }

    /// Goes back one instruction. Returns the machine to continue with.
    public func stepBack(_ rewinder: Rewinder) throws -> Machine { try goBack(rewinder, toBreakpoint: false) }

    /// Goes back to the last time a breakpoint or watchpoint would have hit.
    public func reverseContinue(_ rewinder: Rewinder) throws -> Machine { try goBack(rewinder, toBreakpoint: true) }
}
