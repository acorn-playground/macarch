import Foundation

/// BBC BASIC V programs as text: listing a tokenised program (as LIST does)
/// and tokenising text (as BASIC does with each line typed in). After
/// MacBeeb's BASIC 2 version, with BASIC V's tokens: &7F OTHERWISE, &C9-&CE
/// WHEN OF ENDCASE ELSE ENDIF ENDWHILE, and two-byte tokens after &C6
/// (functions), &C7 (commands) and &C8 (statements).
///
/// A program is lines of &0D, the line number (high byte first), the
/// line's length and its tokenised text, ending with &0D &FF.
public enum BBCBasic {
    public enum Error: Swift.Error, Equatable, LocalizedError {
        case badLineNumber(line: Int)
        case lineTooLong(lineNumber: Int)

        public var errorDescription: String? {
            switch self {
            case .badLineNumber(let line): "Line \(line) of the text has a line number BASIC can’t use."
            case .lineTooLong(let number): "Line \(number) is too long for BASIC."
            }
        }
    }

    // MARK: Listing

    /// Whether `bytes` look like a tokenised program: well-formed lines
    /// through to the end marker.
    public static func isProgram(_ bytes: [UInt8]) -> Bool { Core.ask("basic.isProgram", bytes.data).value.bool }

    /// The program as text, a line per line, as LIST shows it (with the
    /// line numbers right-aligned in 5 columns if `padded`).
    public static func list(_ program: [UInt8], padded: Bool = false) -> String {
        Core.ask("basic.list", program.data, padded).value.string
    }

    public static func listLine(_ line: [UInt8]) -> String { Core.ask("basic.listLine", line.data).value.string }

    // MARK: Tokenising

    /// Tokenises a program's text: a line per line, each starting with
    /// its number (lines without one are numbered on from the last, in
    /// tens). Blank lines are skipped.
    public static func tokenise(_ text: String) throws(Error) -> [UInt8] {
        do { return try Core.call("basic.tokenise", text).value.bytes } catch { throw error as! Error }
    }

    /// For each line of a program's text with something on it, its BASIC
    /// line number: `textLine` counts from 1. As `tokenise` numbers them.
    public static func lineNumbers(_ text: String) throws(Error) -> [(textLine: Int, number: Int)] {
        do { return try Core.call("basic.lineNumbers", text).value.list.map { ($0[0].int, $0[1].int) } } catch { throw error as! Error }
    }
}
