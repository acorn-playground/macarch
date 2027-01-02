import CArc

/// Resampler from the VIDC byte rate to a fixed host rate, either of which can
/// be the higher (1 channel at 48 µs is 20.8 kHz; 4 or 8 give 83–166 kHz). It
/// low-passes what it's given, so that the images VIDC leaves above half the
/// host's rate don't fold back as a hiss. The output's 16 samples late.
public struct Resampler {
    public let outputRate: Double
    /// VIDC time-multiplexes channels, so each of N channels reaches the DAC
    /// 1/N of the time and centre-panned output peaks at half scale.
    public var gain: Float {
        didSet { arc_resampler_set_gain(resampler.unique(), gain) }
    }
    private var resampler: Boxed

    public init(outputRate: Double, gain: Float = 2) {
        self.outputRate = outputRate
        self.gain = gain
        resampler = Boxed(arc_resampler_new(outputRate, gain)!, copy: arc_resampler_copy, free: arc_resampler_free)
    }

    /// Feed one guest sample; `emit` is called for each completed output sample.
    @inline(__always)
    public mutating func push(left: Float, right: Float, inputRate: Double, emit: (Float, Float) -> Void) {
        // (Room for rates down to 750 Hz at 48 kHz; the guest's slowest is 3.9 kHz.)
        withUnsafeTemporaryAllocation(of: (Float, Float).self, capacity: 64) { out in
            let count = arc_resample(resampler.unique(), left, right, inputRate, out.baseAddress, out.count)
            for i in 0..<count { emit(out[i].0, out[i].1) }
        }
    }
}
