/// The Archimedes models MacArch emulates and what each one fits.
///
/// Raw values are what `MachineConfiguration` stores (and what snapshots
/// written before models existed recorded: "A3000").
public enum MachineModel: String, CaseIterable, Codable, Sendable {
    /// What the core knows of each.
    private struct Facts: Decodable {
        var name: MachineModel, displayName: String
        var hasNewIo: Bool, hasIde: Bool, hasSt506: Bool, takesEconet: Bool
        var monitorChoices: [MonitorType], cpuChoices: [CPUType], defaultCpu: CPUType
        var ramChoices: [Int], defaultRam: Int
        var hardDiscSlots: Int, hardDiscSectorSize: Int, memoryClock: Int
    }

    private static let table = Dictionary(uniqueKeysWithValues: Core.ask("configuration.models").decoded(as: [Facts].self).map { ($0.name, $0) })
    private var facts: Facts { Self.table[self]! }

    case a305 = "A305"
    case a310 = "A310"
    case a3000 = "A3000"
    case a410 = "A410/1"
    case a420 = "A420/1"
    case a440 = "A440/1"
    case a540 = "A540"
    case a5000 = "A5000"
    case a3010 = "A3010"
    case a3020 = "A3020"
    case a4000 = "A4000"

    public var displayName: String { facts.displayName }

    /// The A5000 family replaced the WD1772 and the backplane latches with
    /// an 82C711 (765-style floppy controller, IDE, serial, parallel) and
    /// the IOEB.
    public var hasNewIO: Bool { facts.hasNewIo }

    /// Monitors the machine can tell apart. The IOEB machines read the
    /// monitor's ID lines; the others assume a standard monitor unless
    /// RISC OS is configured otherwise (*Configure MonitorType).
    public var monitorChoices: [MonitorType] { facts.monitorChoices }

    /// IDE interface (in the 82C711) with a drive bay.
    public var hasIDE: Bool { facts.hasIde }

    /// Memory sizes a buyer could have (KB). The 300 and 400 series and the
    /// A3000 take up to 4 MB on one MEMC; the A540 adds slave MEMCs.
    public var ramChoices: [Int] { facts.ramChoices }

    public var defaultRAMKB: Int { facts.defaultRam }

    /// Processors that fit: the ARM2 machines took third-party ARM3 cards.
    public var cpuChoices: [CPUType] { facts.cpuChoices }

    /// What Acorn fitted: an ARM2 where there's a choice, else the first.
    public var defaultCPU: CPUType { facts.defaultCpu }

    /// The 400 series has an HD63463 ST506 controller on the I/O backplane.
    public var hasST506: Bool { facts.hasSt506 }

    /// Hard disc drives the built-in controller can take.
    public var hardDiscSlots: Int { facts.hardDiscSlots }

    /// Sector size of the built-in hard disc interface.
    public var hardDiscSectorSize: Int { facts.hardDiscSectorSize }

    /// Takes Acorn's Econet module: every model with the internal header
    /// (ADF10 on the 300 and 400 series, A3000, A540 and A5000; AEH52 on the
    /// A3020 and A4000). The A3010 has none.
    public var takesEconet: Bool { facts.takesEconet }

    /// DRAM cycle rate: 8 MHz MEMC1a, 12 MHz on the A540 and the A5000 family.
    public var memoryClockMHz: Int { facts.memoryClock }
}

public enum CPUType: String, CaseIterable, Codable, Sendable {
    private static let table = Dictionary(uniqueKeysWithValues: Core.ask("configuration.cpus").value.list.map {
        ($0[0].string, (displayName: $0[1].string, isARM3: $0[2].bool, turboShift: UInt64($0[3].int)))
    })
    private var facts: (displayName: String, isARM3: Bool, turboShift: UInt64) { Self.table[rawValue]! }

    case arm2 = "ARM2"
    case arm3 = "ARM3"
    case arm250 = "ARM250"
    /// Faster than any real ARM3, for games that wanted a RiscPC: only the
    /// processor speeds up; see `MEMC.turboShift`.
    case arm3x2 = "ARM3x2"
    case arm3x4 = "ARM3x4"

    /// An ARM3 (with its cache), at any speed.
    public var isARM3: Bool { facts.isARM3 }
    public var turboShift: UInt64 { facts.turboShift }

    public var displayName: String { facts.displayName }
}

/// The monitor plugged into the video socket.
public enum MonitorType: String, CaseIterable, Codable, Sendable {
    private static let table = Dictionary(uniqueKeysWithValues: Core.ask("configuration.monitors").value.list.map {
        ($0[0].string, (displayName: $0[1].string, name: $0[0].string))
    })
    private var facts: (displayName: String, name: String) { Self.table[rawValue]! }

    /// 15 kHz TV-rate colour monitor (Acorn AKF11/AKF12 and similar).
    case standard
    /// Multiscan monitor (Acorn AKF18 and similar): 15 kHz modes and VGA/SVGA.
    case multisync
    /// Fixed 31 kHz colour VGA monitor.
    case vga

    public var displayName: String { facts.displayName }
}
