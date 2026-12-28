import CArc

/// The Archimedes keyboard (and attached mouse) as seen over the IOC KART
/// serial link. Implements the handshake protocol: HRST/RAK1/RAK2 reset,
/// two-byte key and mouse reports each acknowledged with BACK followed by a
/// scan-mode acknowledge (NACK/SACK/MACK/SMAK), and the request commands.
public final class Keyboard {
    /// Keys currently held (by code), including mouse buttons 0x70-0x72.
    public var held: Set<UInt8> { Set(core.ask("heldKeys").value.list.map(\.uint8)) }

    private let core: MachineCore
    init(_ core: MachineCore) { self.core = core }

    // MARK: Host input

    public func keyDown(_ code: UInt8) { arc_machine_key(core.handle, code, true) }

    public func keyUp(_ code: UInt8) { arc_machine_key(core.handle, code, false) }

    /// Relative mouse movement in guest units; +y is up.
    public func mouseMove(dx: Int, dy: Int) { arc_machine_mouse(core.handle, Int64(dx), Int64(dy)) }

    public func releaseAll() { arc_machine_release_keys(core.handle) }
}

/// Archimedes key matrix codes.
public enum ArcKey {
    public static let names = Dictionary(uniqueKeysWithValues: Core.ask("names.keys").value.list.map { ($0[0].string, $0[1].uint8) })

    /// Map a printable character to (key code, needs shift) on a UK layout.
    /// Key and Shift state that type `c` under RISC OS 3.11's UK keyboard
    /// handler (measured by typing every key with and without Shift at the
    /// command line). Used for scripted typing and the app's Mac-layout mode.
    public static func forCharacter(_ c: Character) -> (UInt8, Bool)? {
        Core.ask("names.keyFor", String(c)).optional.map { ($0[0].uint8, $0[1].bool) }
    }
}

// MARK: - Snapshot state
