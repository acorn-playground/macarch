import Foundation

// Econet traffic as the room protocol carries it (binary WebSocket
// messages, version 1): see cloudflare-econet's econet/docs/protocol.md. The
// test vectors there (protocol/fixtures/traffic.json) are checked against
// this in EconetTrafficTests.

public enum EconetTraffic {
    public static let version: UInt8 = 1
    public static let headerBytes = 12
    public static let maxFrameBytes = 2048

    public enum DecodeError: String, Error, Equatable {
        case malformed
        case unsupportedVersion
        case tooLarge
        case badAddress
    }

    public static func encode(_ message: EconetGatewayMessage) -> Data {
        Core.ask("traffic.encode", message.wire).value.raw as! Data
    }

    public static func decode(_ data: Data) throws -> EconetGatewayMessage {
        EconetGatewayMessage(wire: try Core.call("traffic.decode", data).value)
    }
}
