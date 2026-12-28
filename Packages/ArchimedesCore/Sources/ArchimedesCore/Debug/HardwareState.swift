import Foundation

/// Every device's state, for the debugger's Hardware view.
public struct HardwareSection: Sendable, Identifiable, Decodable {
    public struct Row: Sendable, Identifiable, Decodable {
        public var label: String
        public var value: String
        public var id: String { label }
    }

    public var name: String
    public var rows: [Row]
    public var id: String { name }
}

extension Machine {
    public var hardwareState: [HardwareSection] { core.ask("hardware").decoded() }
}
