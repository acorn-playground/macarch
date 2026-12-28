import Foundation

/// One of the core's errors as it crosses: whose it is, its name there, what
/// it carries (a lone value is "0"), and it in words.
struct Fault: Decodable {
    var kind: String
    var name: String
    var text: [String: String]
    var numbers: [String: Int]
    var message: String

    private func text(_ key: String = "0") -> String { text[key] ?? "" }
    private func number(_ key: String = "0") -> Int { numbers[key] ?? 0 }

    /// It as this module's own error.
    var error: Error {
        switch kind {
        case "adfs": adfs ?? unexpected
        case "media": name == "unreadable" ? MediaError.unreadable(text()) : MediaError.unsupportedFormat(text())
        case "hardDisc": hardDisc
        case "build": build ?? unexpected
        case "write": write ?? unexpected
        case "read": name == "notADFS" ? ADFSDiscReader.ReadError.notADFS : ADFSDiscReader.ReadError.badAddress(text())
        case "rom": rom
        case "basic":
            name == "badLineNumber" ? BBCBasic.Error.badLineNumber(line: number("line")) : BBCBasic.Error.lineTooLong(lineNumber: number("lineNumber"))
        case "level4": Level4.SetupError.notLevel4
        case "machine": machine
        case "snapshot": snapshot ?? CoreError(description: message)
        case "reverse": Debugger.ReverseError.noHistory
        case "expression": DebugExpression.ParseError(message: message)
        case "basicExpression": BasicExpression.ParseError(message: message)
        case "basicLoad": name == "running" ? BasicDebugger.LoadError.running : BasicDebugger.LoadError.noBASIC
        case "basicSet": BasicDebugger.SetError.badValue(message)
        case "symbols": name == "empty" ? SymbolTable.LoadError.empty(text()) : SymbolTable.LoadError.unreadable(text())
        case "traffic": EconetTraffic.DecodeError(rawValue: name) ?? unexpected
        case "mandelbrot": mandelbrot ?? unexpected
        case "embedding": EmbeddingFault(code: number("code"), reason: text())
        // The host's file system saying no.
        case "io": host
        default: unexpected
        }
    }

    /// (A mistake in this module, not the user's.)
    private var unexpected: Error { CoreError(description: "\(kind).\(name): \(message)") }

    /// The host's own words for its usual refusals; Rust's, without the
    /// "(os error 2)" they end with, for the rest.
    private var host: Error {
        guard let words = message.range(of: " (os error ") else {
            return CocoaError(.fileWriteUnknown, userInfo: [NSLocalizedDescriptionKey: message])
        }
        return switch Int32(message[words.upperBound...].prefix { $0.isNumber }) {
        case ENOENT: CocoaError(.fileNoSuchFile)
        case EACCES, EPERM: CocoaError(.fileWriteNoPermission)
        case ENOSPC: CocoaError(.fileWriteOutOfSpace)
        case EROFS: CocoaError(.fileWriteVolumeReadOnly)
        default: CocoaError(.fileWriteUnknown, userInfo: [NSLocalizedDescriptionKey: String(message[..<words.lowerBound])])
        }
    }

    private var adfs: ADFSError? {
        switch name {
        case "notADFS": .notADFS
        case "unsupported": .unsupported(text())
        case "damaged": .damaged(text())
        case "unreadable": .unreadable(text())
        case "writeProtected": .writeProtected
        case "badName": .badName(text())
        case "exists": .exists(text())
        case "locked": .locked(text())
        case "notFound": .notFound(text())
        case "notEmpty": .notEmpty(text())
        case "directoryFull": .directoryFull(text())
        case "discFull": .discFull(needed: number("needed"), free: number("free"))
        case "mapFull": .mapFull
        case "changedSince": .changedSince
        default: nil
        }
    }

    private var hardDisc: HardDiscError {
        switch name {
        case "cannotOpen": .cannotOpen(text())
        case "unknownGeometry": .unknownGeometry(text("path"), number("size"))
        default: .create(text())
        }
    }

    private var build: ADFSHardDiscBuilder.BuildError? {
        switch name {
        case "badName": .badName(text())
        case "tooManyEntries": .tooManyEntries(text("directory"), number("count"))
        case "doesNotFit": .doesNotFit(needed: number("needed"), available: number("available"))
        case "conflict": .conflict(text())
        default: nil
        }
    }

    private var write: ADFSHardDiscWriter.WriteError? {
        switch name {
        case "notOldMap": .notOldMap(text())
        case "damaged": .damaged(text())
        case "mapFull": .mapFull
        case "noRoom":
            .noRoom(path: text("path"), needed: number("needed"), largestFree: number("largestFree"), totalFree: number("totalFree"))
        case "tooSmall": .tooSmall(needed: number("needed"), compacted: number("compacted"))
        case "wrongSectorSize": .wrongSectorSize
        default: nil
        }
    }

    private var rom: ROMImage.ROMError {
        switch name {
        case "notFound": .notFound(text())
        case "empty": .empty
        default: .invalid(text())
        }
    }

    private var machine: Error {
        switch name {
        case "noROM": MachineError.noROM
        case "rom": MachineError.rom(text())
        case "badConfiguration": MachineError.badConfiguration(text())
        // A hard disc's error, in words.
        default: CoreError(description: message)
        }
    }

    private var snapshot: SnapshotError? {
        switch name {
        case "notASnapshot": .notASnapshot
        case "unsupportedVersion": .unsupportedVersion(UInt32(number()))
        case "corrupt": .corrupt(text())
        case "romMismatch": .romMismatch(expected: text("expected"), actual: text("actual"))
        case "mediaMissing": .mediaMissing(drive: number("drive"), path: text["path"], sha256: text("sha256"))
        default: nil
        }
    }

    var mandelbrot: MandelbrotProtocol.DecodeError? {
        switch name {
        case "tooShort": .tooShort(number())
        case "badMagic": .badMagic
        case "badVersion": .badVersion(UInt8(number()))
        case "lengthMismatch": .lengthMismatch(declared: number("declared"), received: number("received"))
        case "unknownType": .unknownType(UInt8(number()))
        case "wrongPayloadLength":
            .wrongPayloadLength(type: text("name"), expected: text("expected"), received: number("received"))
        default: nil
        }
    }
}

/// An error with nothing but its description.
struct CoreError: Error, CustomStringConvertible {
    var description: String
}

/// The embeddable machine's error, for ArchimedesEmbedding to make its own.
package struct EmbeddingFault: Error {
    package var code: Int
    package var reason: String
}
