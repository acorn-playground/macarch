/// Debugger expressions, for breakpoint conditions, log points and
/// addresses:
///
///     R0 == &41 && [R1] > 3        registers, flags, memory
///     {&8000}                      a 32-bit little-endian word
///     PC >= &3800000 && MODE == 3
///     OS_WriteC_entry              a symbol
///
/// Numbers: &FF or $FF or 0xFF (hex), %1010 (binary), 42 (decimal), 'A'.
/// Names: R0-R15, SP (R13), LR (R14), PC, PSR (R15 with flags), MODE
/// (0 USR, 1 FIQ, 2 IRQ, 3 SVC), the flags N Z C V I F, CYCLES (24 MHz
/// ticks) and INSTRUCTIONS; anything else is looked up as a symbol.
/// [x] reads a byte, {x} a word, through the MEMC as the CPU would.
/// Operators, loosest first: || && == != < > <= >= | ^ & << >> + - * / %
/// and the unary ! - ~. Values are integers; true is non-zero.
public struct DebugExpression: Sendable, CustomStringConvertible {
    public let source: String

    public var description: String { source }

    public struct ParseError: Error, CustomStringConvertible {
        public let message: String
        public var description: String { message }
    }

    public init(_ source: String) throws {
        self.source = source
        _ = try Core.call("basic.checkDebugExpression", source)
    }

    // MARK: Evaluation
}
