import CArc

/// ARM2 (26-bit) disassembler producing conventional Acorn-style syntax.
public enum Disassembler {
    /// With symbols: branch targets show their names.
    public static func disassemble(_ i: UInt32, at address: UInt32, symbols: SymbolTable) -> String {
        arc_disassemble(i, address, symbols.handle).takeText()
    }

    public static func disassemble(_ i: UInt32, at address: UInt32) -> String { arc_disassemble(i, address, nil).takeText() }
}
