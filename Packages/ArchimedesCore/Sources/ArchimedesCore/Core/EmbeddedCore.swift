import CArc

/// The core's embeddable machine, for ArchimedesEmbedding: the same one the
/// WebAssembly module has.
package final class EmbeddedCore {
    private let handle: OpaquePointer

    package init(model: String, ramKB: Int, cmosReset: Bool, rom: [UInt8]) throws {
        handle = try Core.make([model, ramKB, cmosReset, rom.data]) { arc_embedded_new($0, $1, $2) }
    }

    deinit { arc_embedded_free(handle) }

    /// Its machine as it is now (a snapshot's may be a different model).
    package func machine(rom: ROMImage) -> Machine {
        Machine(core: MachineCore(arc_embedded_machine(handle), owner: self), rom: rom)
    }

    @discardableResult
    package func with(_ name: String, _ args: [Any]) throws -> Reply {
        try Core.with(args) { arc_embedded_call(handle, name, $0, $1) }
    }
}
