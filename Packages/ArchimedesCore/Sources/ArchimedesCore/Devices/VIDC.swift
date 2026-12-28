import CArc

/// A completed guest video frame (the border/display area as programmed in VIDC).
public struct VideoFrame: Sendable {
    public var width: Int
    public var height: Int
    /// 0xAARRGGBB pixels, row-major.
    public var pixels: [UInt32]
    public var frameNumber: UInt64
    /// Suggested host pixel scaling to approximate the monitor's aspect ratio.
    public var scaleX: Int
    public var scaleY: Int
    public var pixelClockMHz: Int
    public var bitsPerPixel: Int
    /// Where the display area (the screen memory's pixels) sits in the
    /// frame, inside the border; nil when there isn't one.
    public var displayArea: Area?

    /// A rectangle of frame pixels.
    public struct Area: Sendable, Equatable {
        public var x, y, width, height: Int
        public init(x: Int, y: Int, width: Int, height: Int) {
            self.x = x; self.y = y; self.width = width; self.height = height
        }
    }

    public static let blank = VideoFrame(width: 640, height: 256, pixels: [UInt32](repeating: 0xFF00_0000, count: 640 * 256),
                                         frameNumber: 0, scaleX: 1, scaleY: 2, pixelClockMHz: 16, bitsPerPixel: 4)

    /// FNV-1a hash of the pixel data, stable across runs.
    public var checksum: UInt64 {
        pixels.withUnsafeBufferPointer { arc_frame_checksum($0.baseAddress, $0.count, width, height) }
    }
}

extension VideoFrame {
    /// A copy of the core's.
    init(_ f: ArcFrame) {
        self.init(width: f.width, height: f.height, pixels: Array(UnsafeBufferPointer(start: f.pixels, count: f.width * f.height)),
                  frameNumber: f.number, scaleX: Int(f.scale_x), scaleY: Int(f.scale_y), pixelClockMHz: Int(f.pixel_clock_mhz),
                  bitsPerPixel: Int(f.bits_per_pixel),
                  displayArea: f.has_display
                      ? Area(x: Int(f.display_x), y: Int(f.display_y), width: Int(f.display_width), height: Int(f.display_height)) : nil)
    }
}

/// Receives VIDC sound bytes (already converted to linear stereo).
public protocol AudioSink: AnyObject {
    func audioSamples(left: Float, right: Float, count: Int, sampleRate: Double)
}

/// The video controller's picture and sound.
public final class VIDC {
    private let core: MachineCore
    init(_ core: MachineCore) { self.core = core }

    /// Called as each frame is completed, during `Machine.run`.
    public var frameCompleted: ((VideoFrame) -> Void)?
    /// Hears what's played, during `Machine.run`.
    public weak var audioSink: AudioSink? {
        didSet { arc_machine_listen(core.handle, audioSink != nil) }
    }

    /// What the machine's done since the last time: a completed frame, if
    /// it has completed one, and sound.
    func drain(frame: Bool) {
        if let audioSink {
            let sound = arc_machine_sound(core.handle)
            var i = 0
            for run in UnsafeBufferPointer(start: sound.runs, count: sound.run_count) {
                for _ in 0..<run.count {
                    audioSink.audioSamples(left: sound.samples[i].0, right: sound.samples[i].1, count: 1, sampleRate: run.rate)
                    i += 1
                }
            }
            arc_machine_sound_taken(core.handle)
        }
        if frame, let frameCompleted { frameCompleted(lastFrame) }
    }

    public var lastFrame: VideoFrame { VideoFrame(arc_machine_frame(core.handle)) }
    /// `lastFrame.checksum`, without copying the frame: for polling.
    public var lastFrameChecksum: UInt64 { arc_machine_frame_checksum(core.handle) }
    public var frameCount: UInt64 { core.status.frame_count }
    /// The raster line being drawn.
    public var raster: Int { Int(core.status.raster) }
    public var bitsPerPixel: Int { core.ask("video").value[0].int }
    public var pixelClockMHz: Int { core.ask("video").value[1].int }

    // MARK: The pointer

    /// The top left of the pointer's shape, in the frame.
    public var pointerPosition: (x: Int, y: Int) {
        let p = arc_machine_pointer(core.handle)
        return (Int(p.x), Int(p.y))
    }
    /// Where RISC OS says the pointer is, in the frame.
    public var pointerHotspot: (x: Int, y: Int) {
        let p = arc_machine_pointer(core.handle)
        return (Int(p.hotspot_x), Int(p.hotspot_y))
    }
    /// Whether there's a pointer on the screen.
    public var pointerShown: Bool { arc_machine_pointer(core.handle).shown }

    // MARK: Diagnostics

    public var soundBytesOutput: UInt64 { core.ask("sound").value[0].uint64 }
    public var soundBytesNonSilent: UInt64 { core.ask("sound").value[1].uint64 }
    /// A running hash of every sound byte output.
    public var soundHash: UInt64 { core.ask("sound").value[2].uint64 }

    /// The display's timing registers, by name.
    public var timingSummary: [String: Int] {
        Dictionary(uniqueKeysWithValues: core.ask("timing").value.list.map { ($0[0].string, $0[1].int) })
    }

    /// Starts keeping what's written to the registers (and, with
    /// `interrupts`, the IOC's events among them): the latest `capacity`.
    public func keepRegisterLog(capacity: Int?, interrupts: Bool = false) {
        core.ask("keepRegisterLog", Args.maybe(capacity), interrupts)
    }
    public var registerLog: [String]? { core.ask("registerLog").optional?.strings }
}
