/// The A5000 family's I/O chip.
public final class SuperIO {
    /// Its IDE interface's drives, on machines that have one.
    public final class IDE {
        private let core: MachineCore
        init(_ core: MachineCore) { self.core = core }

        public var drives: [HardDiscImage?] { core.hardDiscImages }
    }

    public let ide: IDE?

    init(_ core: MachineCore, hasIDE: Bool) { ide = hasIDE ? IDE(core) : nil }
}
