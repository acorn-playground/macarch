/// The clock chip, whose memory is the machine's CMOS RAM.
public final class PCF8583 {
    private let core: MachineCore
    init(_ core: MachineCore) { self.core = core }

    /// The 256 bytes of its memory.
    public var ram: [UInt8] {
        get { core.ask("cmos").value.bytes }
        set { core.ask("loadCMOS", newValue.data) }
    }
}
