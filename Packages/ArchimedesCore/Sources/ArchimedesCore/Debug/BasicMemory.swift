import Foundation

// BBC BASIC V as a debugger sees it: the interpreter in the ROM, and the
// program, variables and PROC/FN calls in memory. (After MacBeeb's BASIC 2
// version; the layout here was found by watching the RISC OS 2 and 3 ROMs'
// BASIC run.)
//
// BASIC keeps its workspace pointer (ARGP, &8700) in R8, the text pointer in
// R12 between statements and its stack in R13, full descending from HIMEM.
// Relative to ARGP:
//   -&700 the command line (typed, then tokenised at -&500)
//   -&200 the heads of the variable lists, a word per initial character
//         from @ (the list for c at -&200 + 4 * (c - &40))
//   -&100 @% to Z%
//   -&94 PAGE  -&90 TOP  -&8C the end of the variables  -&88 LOMEM
//   -&84 HIMEM  -&80 ERR  -&7C the ON ERROR handler  -&74 ERL
// A variable is a link word, the rest of its name (with its % $ or (), a
// 0, then its value: an integer's 4 bytes; a real's 4-byte mantissa (its
// top bit the sign, the 1 it stands for implied) and exponent (excess
// &80); a string's address (4 bytes) and length; an array's block's
// address. An array's block is its dimensions' sizes (each its highest
// index plus one), a 0, the number of elements, then the elements.
//
// A PROC or FN call pushes a frame on BASIC's stack: the token (a word,
// &F2 PROC or &A4 FN), the text pointer after the call, the PROC's name
// (or the start of the statement calling the FN), then its LOCALs, each saved as the value's address,
// its type and its old value. A GOSUB pushes RETURN's token (&F8) and the
// text pointer after it.

/// The BASIC module in the ROM, found by the code in it.
public struct BasicInterpreter: Sendable, Equatable {
    /// E.g. "BASIC V 1.05".
    public var name: String
}

/// Where a statement is.
public struct BasicLocation: Sendable, Equatable, Hashable, Codable, CustomStringConvertible {
    public var line: Int
    /// 1 for the first in the line; each colon starts another.
    public var statement: Int
    /// The statement's first character (or, for an error or a call, the
    /// text pointer's place in it).
    public var address: UInt32

    public init(line: Int, statement: Int = 1, address: UInt32 = 0) {
        self.line = line
        self.statement = statement
        self.address = address
    }

    public var description: String {
        statement > 1 ? "line \(line) statement \(statement)" : "line \(line)"
    }
}

/// A BASIC number or string.
public enum BasicValue: Sendable, Equatable, Codable, CustomStringConvertible {
    case integer(Int32)
    case real(Double)
    case string(String)

    /// As PRINT shows it, with strings in quotes.
    public var description: String { Core.ask("basic.valueText", Args.fields(self)).value.string }
}

/// A variable, from BASIC's lists.
public struct BasicVariable: Sendable, Equatable, Codable {
    public enum Kind: String, Sendable, Codable { case integer, real, string }

    /// With its % or $, and ( for an array.
    public var name: String
    public var kind: Kind
    /// An array's highest index in each dimension (as DIMmed).
    public var dimensions: [Int]?
    /// A scalar's value.
    public var value: BasicValue?
    /// The value's address (an array's first element's).
    public var address: UInt32
    /// Saved by a LOCAL (or as a parameter) in the PROC or FN running now.
    public var isLocal = false
    /// One of @% to Z%.
    public var isResident = false
}

/// A PROC or FN call being run, or the main program.
public struct BasicFrame: Sendable, Equatable, Codable {
    /// "PROCname" or "FNname", or nil for the main program.
    public var name: String?
    /// Where it is: the statement running, or for a caller, the call.
    /// Nil when that's a command typed in, not a program line.
    public var location: BasicLocation?
}

extension BasicValue {
    private enum CodingKeys: CodingKey { case integer, real, string }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        if let n = try c.decodeIfPresent(Int32.self, forKey: .integer) { self = .integer(n); return }
        if let x = try c.decodeIfPresent(Double.self, forKey: .real) { self = .real(x); return }
        self = .string(try c.decode(String.self, forKey: .string))
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .integer(let n): try c.encode(n, forKey: .integer)
        case .real(let x): try c.encode(x, forKey: .real)
        case .string(let s): try c.encode(s, forKey: .string)
        }
    }
}
