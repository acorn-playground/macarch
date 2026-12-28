//! Sound on its way to the host: what VIDC played, and a resampler to the
//! host's rate.

/// The samples VIDC has played (already converted to linear stereo) that
/// the host hasn't taken yet, in runs of one sample rate.
#[derive(Default)]
pub struct AudioQueue {
    /// Whether anyone is listening: nothing is kept otherwise.
    pub enabled: bool,
    pub samples: Vec<[f32; 2]>,
    pub runs: Vec<Samples>,
}

/// How many samples at which rate.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Samples {
    pub rate: f64,
    pub count: usize,
}

impl AudioQueue {
    #[inline(always)]
    pub fn push(&mut self, left: f32, right: f32, rate: f64) {
        self.samples.push([left, right]);
        match self.runs.last_mut() {
            Some(run) if run.rate == rate => run.count += 1,
            _ => self.runs.push(Samples { rate, count: 1 }),
        }
    }

    pub fn clear(&mut self) {
        self.samples.clear();
        self.runs.clear();
    }

    /// Hands every sample over, resampled.
    pub fn drain(&mut self, resampler: &mut BoxResampler, mut emit: impl FnMut(f32, f32)) {
        let mut samples = self.samples.iter();
        for &Samples { rate, count } in &self.runs {
            for &[left, right] in samples.by_ref().take(count) {
                resampler.push(left, right, rate, &mut emit);
            }
        }
        self.clear();
    }
}

/// Area-averaging (box filter) resampler from the VIDC byte rate to a fixed
/// host rate. Each guest sample covers output_rate/input_rate output samples:
/// more than one when upsampling (1 channel at 48 µs is 20.8 kHz), a fraction
/// when downsampling (4 or 8 channels give 83–166 kHz byte rates).
#[derive(Clone, Debug)]
pub struct BoxResampler {
    pub output_rate: f64,
    /// VIDC time-multiplexes channels, so each of N channels reaches the DAC
    /// 1/N of the time and centre-panned output peaks at half scale.
    pub gain: f32,
    left: f32,
    right: f32,
    fill: f64,
}

impl BoxResampler {
    pub fn new(output_rate: f64, gain: f32) -> Self {
        BoxResampler { output_rate, gain, left: 0.0, right: 0.0, fill: 0.0 }
    }

    /// Feed one guest sample; `emit` is called for each completed output sample.
    #[inline(always)]
    pub fn push(&mut self, left: f32, right: f32, input_rate: f64, mut emit: impl FnMut(f32, f32)) {
        let mut span = self.output_rate / input_rate;
        while span > 0.0 {
            let take = span.min(1.0 - self.fill);
            self.left += left * take as f32;
            self.right += right * take as f32;
            self.fill += take;
            span -= take;
            if self.fill >= 1.0 - 1e-9 {
                emit((self.left * self.gain).clamp(-1.0, 1.0), (self.right * self.gain).clamp(-1.0, 1.0));
                self.left = 0.0;
                self.right = 0.0;
                self.fill = 0.0;
            }
        }
    }
}
