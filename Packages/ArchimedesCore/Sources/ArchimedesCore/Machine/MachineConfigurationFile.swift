import Foundation

/// The same JSON object as MachineConfiguration, with paths relative to its file.
/// CMOS travels in a neighbouring file; ROMs and discs remain external references.
public enum MachineConfigurationFile {
    public static func load(from url: URL) throws -> MachineConfiguration {
        try JSONDecoder().decode(MachineConfiguration.self, from: Data(Core.call("configuration.load", url.path).value.bytes))
    }

    /// Points a configuration file's missing ArcLibre ROMs at the releases
    /// that replaced them in `romDirectory` (`ROMImporter.arcLibreReplacement`),
    /// rewriting the file. Returns whether it changed it.
    @discardableResult
    public static func replaceMissingArcLibre(in url: URL, romDirectory: String) -> Bool {
        Core.ask("configuration.replaceMissingArcLibre", url.path, romDirectory).value.bool
    }

    public static func validate(_ c: MachineConfiguration) throws { _ = try Core.call("configuration.validate", Args.json(c)) }

    /// Save the current CMOS, not an old boot-time file. A unique sidecar avoids
    /// overwriting a file referenced by another configuration. JSON is replaced last.
    public static func save(_ configuration: MachineConfiguration, cmos: [UInt8], to url: URL) throws {
        _ = try Core.call("configuration.save", Args.json(configuration), cmos.data, url.path, UUID().uuidString)
    }
}
