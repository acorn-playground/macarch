/// The ST506 controller's drives, on 400-series machines.
public final class HD63463 {
    private let core: MachineCore
    init(_ core: MachineCore) { self.core = core }

    public var drives: [HardDiscImage?] { core.hardDiscImages }
}
