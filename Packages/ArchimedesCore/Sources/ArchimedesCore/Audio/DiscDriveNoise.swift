import Foundation

// The floppy drives' mechanical noises: the motor spinning up, running and
// down, the head stepping and seeking.
//
// As MacBeeb does it, after b2 (BBCMicro.cpp's StepSound and
// UpdateDiscDriveSound, Copyright (C) Tom Seddon, GPLv3), with MAME's
// recordings of a 3.5" drive (CC0). The controllers announce a seek with its
// steps and step rate, so a seek of more than one step plays MAME's seek
// sample for that rate (b2's choice of it) for as long as the seek lasts.

/// A drive's samples, mono, at their own rate.
public struct DiscDriveSounds: Sendable {
    public enum Sound: Int, CaseIterable, Sendable {
        case spinStartLoaded, spinStartEmpty, spinLoaded, spinEmpty, spinEnd
        case step, seek2ms, seek6ms, seek12ms, seek20ms

        /// MAME's name for the recording, after its drive type ("35_").
        public var fileName: String {
            switch self {
            case .spinStartLoaded: "spin_start_loaded"
            case .spinStartEmpty: "spin_start_empty"
            case .spinLoaded: "spin_loaded"
            case .spinEmpty: "spin_empty"
            case .spinEnd: "spin_end"
            case .step: "step_1_1"
            case .seek2ms: "seek_2ms"
            case .seek6ms: "seek_6ms"
            case .seek12ms: "seek_12ms"
            case .seek20ms: "seek_20ms"
            }
        }
    }

    public let rate: Double

    /// One recording for each `Sound`, in order.
    let samples: [[Float]]

    public init(rate: Double, samples: [[Float]]) {
        precondition(samples.count == Sound.allCases.count, "one sample for each sound")
        self.rate = rate
        self.samples = samples
    }

    subscript(sound: Sound) -> [Float] { samples[sound.rawValue] }

    /// MAME's 3.5" drive recordings ("35_spin_loaded.wav" and so on) from a
    /// folder; nil if any is missing or unreadable.
    public static func load(folder: String) -> DiscDriveSounds? {
        Core.ask("bytes.driveSounds", folder).optional.map { DiscDriveSounds(rate: $0[0].double, samples: $0[1].list.map(\.samples)) }
    }

    /// A 16-bit PCM WAV file's first channel and rate.
    public static func decodeWAV(_ bytes: [UInt8]) -> (rate: Double, samples: [Float])? {
        Core.ask("bytes.wav", bytes.data).optional.map { ($0[0].double, $0[1].samples) }
    }
}

extension DiscDriveSounds {
    /// As the core takes them.
    var wire: Any { [rate, samples.map { $0.withUnsafeBytes { Data($0) } }] as [Any] }
}

extension Value {
    /// Samples, which cross as data.
    package var samples: [Float] {
        let data = raw as! Data
        return [Float](unsafeUninitializedCapacity: data.count / 4) { samples, count in
            count = data.copyBytes(to: samples) / 4
        }
    }
}
