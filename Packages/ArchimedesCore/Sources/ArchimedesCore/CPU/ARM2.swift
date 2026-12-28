import CArc

/// The processor: an ARM2, or an ARM3 (see `CPUType`). Its registers can be
/// read and changed; the core runs it.
public final class ARM2<Bus> {
    public enum Mode: UInt32, CustomStringConvertible, Sendable {
        case user = 0, fiq = 1, irq = 2, supervisor = 3
        public var description: String {
            switch self {
            case .user: return "USR"
            case .fiq: return "FIQ"
            case .irq: return "IRQ"
            case .supervisor: return "SVC"
            }
        }
    }

    public static var pcMask: UInt32 { 0x03FF_FFFC }

    private let core: MachineCore
    init(_ core: MachineCore) { self.core = core }

    private var state: ArcCpu { arc_machine_cpu(core.handle) }

    /// R0 to R14 as the current mode sees them (R15 is `pc` and `psr`).
    public struct Registers {
        fileprivate let core: MachineCore
        public subscript(n: Int) -> UInt32 {
            get {
                precondition((0..<15).contains(n))
                return withUnsafeBytes(of: arc_machine_cpu(core.handle).r) { $0.load(fromByteOffset: n * 4, as: UInt32.self) }
            }
            nonmutating set {
                precondition((0..<15).contains(n))
                arc_machine_set_register(core.handle, n, newValue)
            }
        }
    }

    public var r: Registers { Registers(core: core) }
    /// The next instruction's address (without the PSR).
    public var pc: UInt32 {
        get { state.pc }
        set { arc_machine_set_register(core.handle, 16, newValue) }
    }
    /// The flags, interrupt disables and mode, in R15's places.
    public var psr: UInt32 {
        get { state.psr }
        set { arc_machine_set_register(core.handle, 17, newValue) }
    }
    public var r15: UInt32 { let s = state; return (s.pc & Self.pcMask) | s.psr }
    public var mode: Mode { Mode(rawValue: state.psr & 3)! }
    public var instructionCount: UInt64 { state.instruction_count }
    /// The address of the instruction being executed (or last executed).
    public var currentInstructionAddress: UInt32 { state.current_instruction_address }

    /// How many of each exception there have been, by vector.
    public var exceptionCounts: [UInt64] { core.ask("processor").value[0].list.map(\.uint64) }
    /// An ARM3 or ARM250, with SWP.
    public var hasSWP: Bool { core.ask("processor").value[1].bool }
    /// An ARM3, with its cache.
    public var hasCache: Bool { core.ask("processor").value[2].bool }

    /// R8 to R14 as `m` sees them.
    public func bankedRegisters(_ m: Mode) -> [UInt32] {
        [UInt32](unsafeUninitializedCapacity: 7) { registers, count in
            arc_machine_banked_registers(core.handle, m.rawValue, registers.baseAddress)
            count = 7
        }
    }
}
