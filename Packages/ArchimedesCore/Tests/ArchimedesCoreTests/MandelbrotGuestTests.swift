import Foundation
import XCTest
@testable import ArchimedesCore

// The Distributed Mandelbrot's guest programs: sources in
// Examples/distributed-mandelbrot, assembled into media/src/mandelbrot (which
// the demo network puts on its file server). They're assembled again here
// and must match; MACARCH_WRITE_MANDELBROT=1 cargo test -p arc-media --test
// mandelbrot writes them afresh. (core/tests/mandelbrot_worker.rs runs the
// worker's compute routine on an ARM2.)
final class MandelbrotGuestTests: XCTestCase {
    static let folder = GameSmokeTests.root.appendingPathComponent("Examples/distributed-mandelbrot")
    static let programs: [(source: String, name: String, type: UInt16)] = [("worker", "Worker", 0xFFC), ("mandel", "Mandel", 0xFF8)]

    static func assemble(_ source: String) throws -> ARMAssembler.Assembly {
        try ARMAssembler.assemble(file: folder.appendingPathComponent("\(source).s").path)
    }

    func testBuiltFromTheSources() throws {
        let built = try Self.programs.map { MandelbrotNetwork.GuestFile(name: $0.name, type: $0.type, contents: try Self.assemble($0.source).bytes) }
        XCTAssertEqual(built.map(\.name), MandelbrotNetwork.guestFiles.map(\.name))
        for (b, embedded) in zip(built, MandelbrotNetwork.guestFiles) {
            XCTAssertEqual(b, embedded, "\(b.name) differs from the sources: MACARCH_WRITE_MANDELBROT=1 cargo test -p arc-media --test mandelbrot")
        }
    }

    /// The worker fits the 4K the protocol gives it.
    func testWorkerFitsIn4K() throws {
        XCTAssertLessThanOrEqual(try Self.assemble("worker").bytes.count, 4096)
    }
}
