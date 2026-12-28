import CArc

/// The machine's time: 24 MHz ticks, which every one of its clocks divides.
public enum MasterClock {
    public static let ticksPerSecond: UInt64 = 24_000_000
}

/// The memory controller: the guest's memory as the debugger sees it, and
/// the controller's own logs.
public final class MEMC {
    private let core: MachineCore
    init(_ core: MachineCore) { self.core = core }

    public var ticks: UInt64 { core.ticks }

    /// Its settings now, and the sizes of what it drives.
    public struct Registers: Decodable, Sendable {
        public let ramSize: Int
        /// The ROM as the sockets see it: mirrored to the next power of two.
        public let romSize: Int
        /// 4 KB pages, doubled this many times.
        public let pageSizeCode: UInt32
        /// The ROM is at 0 too, as after a reset.
        public let romOverlay: Bool
        public let videoDma: Bool
        public let soundDma: Bool
        public let vinit: UInt32
        public let vstart: UInt32
        public let vend: UInt32
        public let cinit: UInt32
        public let sstart: UInt32
        public let sendNext: UInt32
        /// Whether an ARM3's cache is on (nil without one).
        public let cacheEnabled: Bool?
    }
    public var registers: Registers { core.ask("memcRegisters").decoded() }
    public var ramSize: Int { registers.ramSize }
    public var romSize: Int { registers.romSize }

    /// How many of the page tables' entries are in use.
    public var mappedPages: (mapped: Int, total: Int) {
        let pages = core.ask("mappedPages").value
        return (pages[0].int, pages[1].int)
    }

    /// Every page mapping there's been (the latest of them).
    public var camLog: RingBuffer<String> { core.log("camLog", capacity: 256, \.string) }

    /// A physical page whose mappings `pageWatchLog` lists.
    public var watchedPage: UInt32? {
        didSet { core.ask("watchPage", Args.maybe(watchedPage.map { Int($0) })) }
    }
    public var pageWatchLog: [String] { core.ask("pageWatchLog").value.strings }

    // MARK: Debugger access (no side effects)

    public enum DebugSpace: String, Sendable {
        case logical, physical
    }

    /// Where a logical address is in the physical map, or nil if it's unmapped.
    public func debugTranslate(_ address: UInt32) -> UInt32? { UInt32(exactly: arc_machine_translate(core.handle, address)) }

    public func debugRead(_ address: UInt32, space: DebugSpace) -> UInt8? {
        UInt8(exactly: arc_machine_peek(core.handle, address, space == .logical))
    }

    /// RAM only; ROM and I/O refuse.
    public func debugWrite(_ address: UInt32, _ value: UInt8, space: DebugSpace) -> Bool {
        arc_machine_poke(core.handle, address, value, space == .logical)
    }

    public func debugReadWord(_ address: UInt32, space: DebugSpace) -> UInt32? {
        UInt32(exactly: arc_machine_peek_word(core.handle, address, space == .logical))
    }
}
