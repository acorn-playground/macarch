import Foundation

public struct MachineStatus: Codable, Sendable {
    public var model: String
    public var cpu: String
    public var ramKB: Int
    public var romVersion: String
    public var romSHA256: String
    public var poweredOn: Bool
    public var guestTicks: UInt64
    public var guestSeconds: Double
    public var instructions: UInt64
    public var pc: String
    public var mode: String
    public var irqDisabled: Bool
    public var fiqDisabled: Bool
    public var frameCount: UInt64
    public var display: [String: Int]
    public var floppies: [FloppyStatus]
    public var lastException: String?
    public var recentDeviceLog: [String]
}

public struct FloppyStatus: Codable, Sendable {
    public var drive: Int
    public var path: String?
    public var format: String?
    public var sha256: String?
    public var modified: Bool
    public var writeProtected: Bool
    public var headTrack: Int
}

public struct RegisterDump: Codable, Sendable {
    public var registers: [String: String]
    public var r15: String
    public var pc: String
    public var flags: String
    public var mode: String
    public var irqDisabled: Bool
    public var fiqDisabled: Bool
    public var banked: [String: [String]]?
    public var disassembly: String
}

public struct DiagnosticsSummary: Codable, Sendable {
    public var exceptionCounts: [String: UInt64]
    public var lastException: String?
    public var interruptCounts: [String: UInt64]
    public var iocIRQA: String
    public var iocIRQB: String
    public var iocFIQ: String
    public var memc: [String: String]
    public var floppyCommands: UInt64
    public var recentFloppyTrace: [String]
    public var topSWIs: [String: UInt64]
    public var recentText: String
    public var deviceLog: [String]
    public var keyboard: String
    public var sound: [String: String]
}

public func hex32(_ v: UInt32) -> String { String(format: "0x%08X", v) }

extension Machine {
    public func status() -> MachineStatus { core.ask("status").decoded() }

    public func floppyStatus() -> [FloppyStatus] { core.ask("floppyStatus").decoded() }

    public func registerDump(banked: Bool = false) -> RegisterDump { core.ask("registerDump", banked).decoded() }

    public func disassemble(at address: UInt32, count: Int) -> [String] {
        core.ask("disassemble", Int(address), count).value.strings
    }

    public func diagnostics() -> DiagnosticsSummary { core.ask("diagnostics").decoded() }
}

public enum JSON {
    public static func encode<T: Encodable>(_ v: T, pretty: Bool = true) -> String {
        let e = JSONEncoder()
        e.outputFormatting = pretty ? [.prettyPrinted, .sortedKeys] : [.sortedKeys]
        return (try? String(data: e.encode(v), encoding: .utf8)) ?? "{}"
    }
}
