import CArc
import Foundation

/// The core's machine, which a `Machine` and its parts all work on. It's
/// freed with the last of them.
final class MachineCore: @unchecked Sendable {
    let handle: OpaquePointer
    /// What the machine belongs to, if it isn't this object's to free.
    private let owner: AnyObject?

    /// Takes over a machine, or borrows one of `owner`'s.
    init(_ handle: OpaquePointer, owner: AnyObject? = nil) {
        self.handle = handle
        self.owner = owner
    }

    deinit { if owner == nil { arc_machine_free(handle) } }

    @discardableResult
    func call(_ name: String, _ args: Any...) throws -> Reply {
        try Core.with(args) { arc_machine_call(handle, name, $0, $1) }
    }

    /// A call that can't go wrong.
    @discardableResult
    func ask(_ name: String, _ args: Any...) -> Reply {
        try! Core.with(args) { arc_machine_call(handle, name, $0, $1) }
    }

    var status: ArcStatus { arc_machine_status(handle) }
    var ticks: UInt64 { arc_machine_ticks(handle) }

    // The discs' objects are kept while their discs are in, so a drive's
    // disc is the same object each time it's asked for.
    private var floppies = [FloppyImage?](repeating: nil, count: 4)
    private var hardDiscs: [HardDiscImage?] = []

    func floppy(_ drive: Int) -> FloppyImage? {
        let disc = arc_machine_floppy(handle, drive)
        if floppies[drive]?.handle != disc { floppies[drive] = disc.map(FloppyImage.shared) }
        return floppies[drive]
    }

    func setFloppy(_ image: FloppyImage?, drive: Int, log: Bool) {
        arc_machine_set_floppy(handle, image?.handle, drive, log)
        floppies[drive] = image
    }

    /// The images its hard discs were given as.
    func adopt(hardDiscs: [HardDiscImage?]) { self.hardDiscs = hardDiscs }

    var hardDiscImages: [HardDiscImage?] {
        let count = arc_machine_hard_disc_count(handle)
        while hardDiscs.count < count { hardDiscs.append(nil) }
        for drive in 0..<count {
            let disc = arc_machine_hard_disc(handle, drive)
            if hardDiscs[drive]?.handle != disc { hardDiscs[drive] = disc.map(HardDiscImage.init(sharing:)) }
        }
        return Array(hardDiscs[..<count])
    }

    /// One of its logs.
    func log<T>(_ name: String, capacity: Int, _ item: (Value) -> T) -> RingBuffer<T> {
        let log = ask(name).value
        return RingBuffer(log[0].list.map(item), of: log[1].uint64, capacity: capacity)
    }
}
