import CArc

/// The I/O controller, as far as anything outside the core needs it.
public final class IOC {
    private let core: MachineCore
    init(_ core: MachineCore) { self.core = core }

    /// The four timers' latches.
    public var timerLatches: [UInt16] { core.ask("timerLatches").value.list.map { UInt16($0.int) } }

    /// Sends the keyboard's next byte if the IOC has room for it. Hosts call
    /// this once a frame.
    public func pumpKeyboard() { arc_machine_pump_keyboard(core.handle) }
}
