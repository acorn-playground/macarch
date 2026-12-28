import CArc
import Foundation

/// An assembler for ARM2, ARM3 and ARM250 code, so programs can be
/// written and debugged on MacArch (VS Code's launch with `source`, the
/// MCP `assemble` tool, `macarch-cli assemble`). The syntax is BBC BASIC
/// V's assembler as a file of its own, with some ObjAsm spellings:
///
///             ORG &8000               ; where it loads (the default)
///     .start  ADR R0, message         ; labels: .name, name:, or a name in column 1
///             SWI "OS_Write0"         ; or SWI OS_Write0, SWI XOS_Write0, SWI &02
///             SWI OS_NewLine
///             SWI OS_Exit
///     .message
///             EQUS "Hello, world!"
///             EQUB 0
///             ALIGN
///
/// Instructions: everything the ARM2 has (data processing with S, and P
/// for TSTP and the like; MUL, MLA; LDR/STR with B and T and every
/// addressing mode, `LDR R0, =value` from a literal pool, `LDR R0, label`;
/// LDM/STM with IA IB DA DB FD ED FA EA, ! and ^; B, BL; SWI by name or
/// number; CDP, MRC, MCR, LDC, STC), SWP (ARM3 and ARM250), and ADR,
/// ADRL and NOP. Conditions go before or after the suffixes (ADDEQS or
/// ADDSEQ). An immediate that doesn't fit is tried the other way round
/// (MOV R0, #-1 becomes MVN R0, #0). Registers: R0-R15, PC, LR, SP, the
/// APCS names (a1-a4, v1-v6, sl, fp, ip), and `name RN 5`.
///
/// Directives: ORG, ENTRY (start here rather than at the first byte),
/// ALIGN [n], EQUB/DCB, EQUW/DCW, EQUD/DCD, EQUS/DCS (bytes, words and
/// strings, comma separated), SKIP/SPACE n, LTORG (place the literal pool;
/// otherwise it goes at the end), INCLUDE "file", INCBIN "file", END;
/// and constants: `name EQU value`, `name * value` or `name = value`.
/// Expressions are the debugger's (&hex, $hex, 0x, %binary, 'c', the C
/// operators), with labels, constants, SWI names, and `.` for the address
/// of the current statement. Comments start with ; \ or //.
public enum ARMAssembler {
    public struct Diagnostic: Sendable, CustomStringConvertible {
        public let location: SourceLocation
        public let message: String
        public var description: String { "\(location): \(message)" }
    }

    /// What went wrong: every error found, with its line.
    public struct Failure: Error, CustomStringConvertible {
        public let diagnostics: [Diagnostic]
        public var description: String { diagnostics.map(\.description).joined(separator: "\n") }
    }

    public struct Assembly: Sendable {
        /// Where the code loads.
        public let origin: UInt32
        public let bytes: [UInt8]
        /// Where it starts: ENTRY, or the origin.
        public let entry: UInt32
        /// The labels, and the source line of every instruction.
        public let symbols: SymbolTable
        public let warnings: [Diagnostic]
        public var end: UInt32 { origin &+ UInt32(bytes.count) }

        /// A program built some other way: its bytes, where they load and start.
        public init(origin: UInt32, bytes: [UInt8], entry: UInt32, symbols: SymbolTable = SymbolTable(), warnings: [Diagnostic] = []) {
            self.origin = origin; self.bytes = bytes; self.entry = entry; self.symbols = symbols; self.warnings = warnings
        }
    }

    /// Assembles a file (and the files it includes).
    public static func assemble(file path: String) throws -> Assembly { try assemble(nil, file: path) }

    /// Assembles source text; INCLUDEs are found beside `file`.
    public static func assemble(source: String, file: String = "source.s") throws -> Assembly { try assemble(source, file: file) }

    // MARK: Mnemonics

    /// The 12-bit operand for an immediate, if it is an 8-bit value rotated
    /// right by an even amount.
    private static func assemble(_ source: String?, file: String) throws -> Assembly {
        var symbols: OpaquePointer?
        let reply = arc_assemble(source, file, &symbols)
        let failed = reply.failed
        let a = Reply(data: reply.takeData()).value
        if failed { throw Failure(diagnostics: a.list.map(Diagnostic.init(wire:))) }
        return Assembly(origin: a[0].uint32, bytes: a[1].bytes, entry: a[2].uint32, symbols: SymbolTable(owning: symbols!),
                        warnings: a[3].list.map(Diagnostic.init(wire:)))
    }

    // MARK: Assembling
}

extension ARMAssembler.Diagnostic {
    fileprivate init(wire d: Value) {
        self.init(location: d["location"]!.decoded(), message: d["message"]!.string)
    }
}
