import Foundation
@testable import ArchimedesCore

extension Machine {
    /// Puts instructions in physical RAM (at &2000000 and up), with the ROM
    /// no longer at 0 as it is after a reset.
    func write(program: [UInt32], at address: UInt32) {
        cpu.pc = 0x0380_0000
        step(1)
        debugger.resume()
        for (i, word) in program.enumerated() {
            for byte in 0..<4 {
                precondition(memc.debugWrite(address + UInt32(i * 4 + byte), UInt8(truncatingIfNeeded: word >> (8 * byte)), space: .logical))
            }
        }
    }
}

extension ROMImporter {
    /// What a scan makes of files that are the parts of one ROM.
    static func recognise(_ parts: [[UInt8]], sources: [String]) -> ROMImage? {
        scan(parts.enumerated().map { i, part in Entry(name: i < sources.count ? sources[i] : "part\(i).rom", folder: "", data: part) }).found.first?.rom
    }
}

extension ADFSVolume {
    /// Where an object is on the disc.
    func extents(_ address: UInt32, length: Int) throws -> [(start: Int, count: Int)] {
        try call("extents", Int(address), length).value.list.map { ($0[0].int, $0[1].int) }
    }

    func freeAreas() -> [Range<Int>] { try! call("freeAreas").value.list.map(\.range) }
}

extension ADFSFormatter {
    /// The new map and boot block's check byte for part of a disc.
    static func checksum(_ bytes: [UInt8], _ start: Int, _ size: Int) -> UInt8 {
        Core.ask("adfs.checksum", Data(bytes[start..<start + size])).value.uint8
    }

    static func directoryCheckByte(_ directory: [UInt8]) -> UInt8 {
        Core.ask("adfs.directoryCheckByte", directory.data).value.uint8
    }
}
