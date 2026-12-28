import CArc
import Foundation

// How this module talks to the core, which is Rust (core/ and media/; its C
// interface is ffi/include/arc.h). What runs often is a C function each.
// Everything else is a call by name, with its arguments as a binary property
// list and its answer the same way.

/// What a call answered.
package struct Reply {
    package let data: Data

    /// The answer, as property list objects.
    package var value: Value { values[0] }

    /// The answer, if there was one.
    package var optional: Value? { values.first }

    private var values: [Value] {
        if data.isEmpty { return [] }
        guard let list = try? PropertyListSerialization.propertyList(from: data, format: nil) as? [Any] else {
            fatalError("the core's answer isn't a list")
        }
        return list.map(Value.init)
    }

    /// The answer as a type whose fields are named as the core names them.
    package func decoded<T: Decodable>(as type: T.Type = T.self) -> T { decodedOptional()! }

    package func decodedOptional<T: Decodable>(as type: T.Type = T.self) -> T? {
        do { return try PropertyListDecoder().decode([T].self, from: data).first } catch {
            fatalError("the core's answer isn't a \(T.self): \(error)")
        }
    }
}

/// Part of an answer. Asking it for the wrong type is a mistake in this module.
package struct Value {
    package let raw: Any

    private var number: NSNumber { raw as! NSNumber }
    package var int: Int { number.intValue }
    package var uint8: UInt8 { UInt8(truncatingIfNeeded: int) }
    package var uint16: UInt16 { UInt16(truncatingIfNeeded: int) }
    package var uint32: UInt32 { UInt32(truncatingIfNeeded: int) }
    /// (One that's a hash crosses as a signed number: property lists have only those.)
    package var uint64: UInt64 { UInt64(bitPattern: number.int64Value) }
    package var double: Double { number.doubleValue }
    package var bool: Bool { number.boolValue }
    package var string: String { raw as! String }
    package var bytes: [UInt8] { [UInt8](raw as! Data) }
    package var list: [Value] { (raw as! [Any]).map(Value.init) }
    package var strings: [String] { raw as! [String] }
    package var paths: [[String]] { raw as! [[String]] }
    package var range: Range<Int> { self[0].int..<self[1].int }
    package subscript(i: Int) -> Value { Value(raw: (raw as! [Any])[i]) }
    package subscript(key: String) -> Value? { (raw as! [String: Any])[key].map(Value.init) }

    package func decoded<T: Decodable>(as type: T.Type = T.self) -> T { Reply(data: Args.encode([raw])).decoded() }
}

/// A call's arguments: numbers, strings, `Data`, and lists of them.
package enum Args {
    package static func encode(_ values: [Any]) -> Data {
        // (Only a type a property list can't hold fails, and none's passed.)
        try! PropertyListSerialization.data(fromPropertyList: values, format: .binary, options: 0)
    }

    /// Something with the same fields in the core.
    package static func fields(_ value: some Encodable) -> Any {
        let encoder = PropertyListEncoder()
        encoder.outputFormat = .binary
        let data = try! encoder.encode([value])
        return (try! PropertyListSerialization.propertyList(from: data, format: nil) as! [Any])[0]
    }

    /// Something in the JSON its files use.
    package static func json(_ value: some Encodable) -> Data { try! JSONEncoder().encode(value) }

    /// An argument that may be left out: a list of none or one. (An `Any`, as
    /// a call given just an `[Any]` takes it for all of its arguments.)
    package static func maybe(_ value: Any?) -> Any { value.map { [$0] } ?? [] }
}

extension ArcReply {
    /// The answer, taking it over; throws the core's error if that's what it is.
    func take() throws -> Reply {
        let reply = Reply(data: takeData())
        if failed { throw reply.decoded(as: Fault.self).error }
        return reply
    }

    /// Its bytes, taking it over.
    func takeData() -> Data {
        guard let bytes else { return Data() }
        return Data(bytesNoCopy: bytes, count: count, deallocator: .custom { p, n in
            arc_reply_free(ArcReply(bytes: p.assumingMemoryBound(to: UInt8.self), count: n, failed: false))
        })
    }

    /// Bytes that are text.
    func takeText() -> String { String(decoding: takeData(), as: UTF8.self) }
}

enum Core {
    /// Calls the core by name.
    static func call(_ name: String, _ args: Any...) throws -> Reply {
        try with(args) { arc_call(name, $0, $1) }
    }

    /// A call whose arguments can't be wrong.
    static func ask(_ name: String, _ args: Any...) -> Reply {
        try! with(args) { arc_call(name, $0, $1) }
    }

    static func with(_ args: [Any], _ body: (UnsafePointer<UInt8>?, Int) -> ArcReply) throws -> Reply {
        try Args.encode(args).withUnsafeBytes { body($0.bindMemory(to: UInt8.self).baseAddress, $0.count) }.take()
    }

    /// Makes one of the core's objects, or throws why not.
    static func make<T>(_ body: (UnsafeMutablePointer<ArcReply>) -> T?) throws -> T {
        var fault = ArcReply()
        if let made = body(&fault) { return made }
        _ = try fault.take()
        fatalError("the core made nothing, and didn't say why")
    }

    /// Makes one there may not be.
    static func makeOptional<T>(_ body: (UnsafeMutablePointer<ArcReply>) -> T?) throws -> T? {
        var fault = ArcReply()
        let made = body(&fault)
        if made == nil, fault.failed { _ = try fault.take() }
        return made
    }

    static func make<T>(_ args: [Any], _ body: (UnsafePointer<UInt8>?, Int, UnsafeMutablePointer<ArcReply>) -> T?) throws -> T {
        try Args.encode(args).withUnsafeBytes { bytes in
            try make { body(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count, $0) }
        }
    }
}

extension Array where Element == UInt8 {
    var data: Data { Data(self) }
}

extension Date {
    /// As the core has times: seconds since 1970.
    var coreTime: Double { timeIntervalSince1970 }
}
