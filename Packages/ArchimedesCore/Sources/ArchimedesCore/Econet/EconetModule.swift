/// The Econet module in a machine: what plugs into an `EconetLine`.
public final class EconetModule {
    let core: MachineCore
    public let station: UInt8

    init(_ core: MachineCore, station: UInt8) {
        self.core = core
        self.station = station
    }

    /// Its registers and what it's doing, for diagnostics.
    public func statusReport() -> String { core.ask("econetReport").optional?.string ?? "" }
}
