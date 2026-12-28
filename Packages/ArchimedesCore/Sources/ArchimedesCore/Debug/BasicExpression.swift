import Foundation

/// A BASIC expression, for breakpoint conditions and watching values (after
/// MacBeeb's):
/// numbers (&hex too), strings, variables and array elements, ? ! and $
/// indirection, PAGE, TOP, LOMEM, HIMEM, ERR, ERL, TRUE and FALSE, and
/// BASIC's operators, with its precedence:
///   ^, then * / DIV MOD, + -, = <> < > <= >=, AND, OR EOR.
/// No functions: evaluating mustn't run any BASIC.
public struct BasicExpression: Sendable, CustomStringConvertible {
    public let source: String

    public struct ParseError: Error, CustomStringConvertible, Equatable {
        public var message: String
        public var description: String { message }
    }

    public init(_ source: String) throws(ParseError) {
        self.source = source
        do { _ = try Core.call("basic.checkExpression", source) } catch { throw error as! ParseError }
    }

    public var description: String { source }

    // MARK: Parsing
}
