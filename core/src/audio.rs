//! Sound on its way to the host: what VIDC played, and a resampler to the
//! host's rate.

use std::f64::consts::PI;
use std::sync::OnceLock;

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
    pub fn drain(&mut self, resampler: &mut Resampler, mut emit: impl FnMut(f32, f32)) {
        let mut samples = self.samples.iter();
        for &Samples { rate, count } in &self.runs {
            for &[left, right] in samples.by_ref().take(count) {
                resampler.push(left, right, rate, &mut emit);
            }
        }
        self.clear();
    }
}

/// Output samples each step in the sound is spread over, and the positions
/// between two of them it's worked out for (the rest are interpolated).
const TAPS: usize = 32;
const PHASES: usize = 128;

/// How far short of its full height a step is at each of those positions, once
/// it's been through a low-pass filter: -1 before it and 0 after. By output
/// sample, for each phase and the one after it.
///
/// The filter's a Kaiser-windowed sinc, flat to 0.36 of the output rate (17 kHz
/// at 48 kHz) and 70 dB down by half of it, above which anything let through
/// would fold back into what can be heard.
fn shortfall() -> &'static [[f32; TAPS]] {
    static TABLE: OnceLock<Vec<[f32; TAPS]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        const CUTOFF: f64 = 0.43;
        const BETA: f64 = 6.76;
        /// Slices to each phase, in adding up the area under the filter.
        const SLICES: usize = 8;
        // The modified Bessel function of order 0, by its series.
        let bessel = |x: f64| {
            let (mut sum, mut term) = (1.0, 1.0);
            for k in 1..40 {
                term *= (x / (2 * k) as f64).powi(2);
                sum += term;
            }
            sum
        };
        let half = (TAPS / 2) as f64;
        let impulse = |x: f64| {
            let angle = 2.0 * PI * CUTOFF * x;
            let sinc = if angle.abs() < 1e-9 { 1.0 } else { angle.sin() / angle };
            sinc * bessel(BETA * (1.0 - (x / half).powi(2)).max(0.0).sqrt())
        };
        let mut area = 0.0;
        let mut areas = vec![0.0];
        for i in 0..TAPS * PHASES {
            for j in 0..SLICES {
                let slice = (i * SLICES + j) as f64 + 0.5;
                area += impulse(slice / (PHASES * SLICES) as f64 - half);
            }
            areas.push(area);
        }
        (0..=PHASES)
            .map(|phase| std::array::from_fn(|i| (areas[(i + 1) * PHASES - phase] / area - 1.0) as f32))
            .collect()
    })
}

/// Resampler from the VIDC byte rate to a fixed host rate, either of which can
/// be the higher (1 channel at 48 µs is 20.8 kHz; 4 or 8 give 83-166 kHz).
///
/// VIDC holds each byte until the next, and with its channels taking turns
/// that leaves strong images of the sound around multiples of the sample rate.
/// Averaging over each output sample let those above half the host's rate fold
/// back as a hiss, so every step from one byte to the next is low-passed
/// instead. The output's 16 samples late.
#[derive(Clone, Debug)]
pub struct Resampler {
    pub output_rate: f64,
    /// VIDC time-multiplexes channels, so each of N channels reaches the DAC
    /// 1/N of the time and centre-panned output peaks at half scale.
    pub gain: f32,
    /// The byte VIDC's playing.
    now: [f32; 2],
    /// What the filter makes of the steps so far: the difference from `now` in
    /// each output sample, from the next one (`at`) on.
    difference: [[f32; 2]; TAPS],
    at: usize,
    /// How far it is from the last output sample to the next.
    fill: f64,
}

impl Resampler {
    pub fn new(output_rate: f64, gain: f32) -> Self {
        Resampler { output_rate, gain, now: [0.0; 2], difference: [[0.0; 2]; TAPS], at: 0, fill: 0.0 }
    }

    /// Feed one guest sample; `emit` is called for each completed output sample.
    #[inline(always)]
    pub fn push(&mut self, left: f32, right: f32, input_rate: f64, mut emit: impl FnMut(f32, f32)) {
        if [left, right] != self.now {
            self.step([left, right]);
        }
        self.fill += self.output_rate / input_rate;
        while self.fill >= 1.0 - 1e-9 {
            self.fill = (self.fill - 1.0).max(0.0);
            let [l, r] = std::mem::take(&mut self.difference[self.at]);
            self.at = (self.at + 1) % TAPS;
            emit(((left + l) * self.gain).clamp(-1.0, 1.0), ((right + r) * self.gain).clamp(-1.0, 1.0));
        }
    }

    fn step(&mut self, to: [f32; 2]) {
        let by = [to[0] - self.now[0], to[1] - self.now[1]];
        self.now = to;
        let position = self.fill * PHASES as f64;
        let phase = (position as usize).min(PHASES - 1);
        let between = (position - phase as f64) as f32;
        let (a, b) = (&shortfall()[phase], &shortfall()[phase + 1]);
        let (later, sooner) = self.difference.split_at_mut(self.at);
        for (difference, (a, b)) in sooner.iter_mut().chain(later).zip(a.iter().zip(b)) {
            let k = a + (b - a) * between;
            difference[0] += by[0] * k;
            difference[1] += by[1] * k;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How loud each frequency in `wanted` is, in dB, when four channels taking
    /// turns at 48 µs a sample each play a 1 kHz sine wave.
    fn levels(output_rate: f64, wanted: &[f64]) -> Vec<f64> {
        let mut resampler = Resampler::new(output_rate, 1.0);
        let mut out = Vec::new();
        for i in 0..90_000 {
            let t = (i / 4) as f64 * 48e-6;
            // One of the four, as a voice on its own is.
            let s = if i % 4 == 0 { (2.0 * PI * 1000.0 * t).sin() as f32 } else { 0.0 };
            resampler.push(s, s, 1e6 / 12.0, |l, _| out.push(l as f64));
        }
        let out = &out[1000..41_000];
        let n = out.len() as f64;
        let level = |f: f64| {
            let (mut re, mut im) = (0.0, 0.0);
            for (i, s) in out.iter().enumerate() {
                let window = 0.5 - 0.5 * (2.0 * PI * i as f64 / n).cos();
                let angle = 2.0 * PI * f * i as f64 / output_rate;
                re += s * window * angle.cos();
                im += s * window * angle.sin();
            }
            10.0 * (re * re + im * im).log10()
        };
        let reference = level(1000.0);
        wanted.iter().map(|f| level(*f) - reference).collect()
    }

    /// The image at 41.7 kHz used to come back at 6.3 kHz, or at 2.4 kHz on a
    /// host playing 44.1 kHz, as a hiss on every note.
    #[test]
    fn images_dont_fold_back() {
        for rate in [44_100.0_f64, 48_000.0] {
            let image = 1e6 / 24.0;
            let folded = [image - 1000.0, image + 1000.0].map(|f| (rate - f).abs());
            for (f, level) in folded.iter().zip(levels(rate, &folded)) {
                assert!(level < -60.0, "{level:.1} dB at {f:.0} Hz, playing at {rate} Hz");
            }
        }
    }

    #[test]
    fn a_held_sample_stays_its_own_height() {
        for input in [3_906.25, 20_833.3, 83_333.3, 166_666.7] {
            let mut resampler = Resampler::new(48_000.0, 1.0);
            let mut out = Vec::new();
            for i in 0..input as usize * 4 {
                let s = if i < input as usize * 3 { (i % 7) as f32 / 7.0 } else { 0.5 };
                resampler.push(s, -s, input, |l, r| out.push((l, r)));
            }
            assert!(out.len().abs_diff((input as usize * 4) * 48_000 / input as usize) < 60);
            let (l, r) = *out.last().unwrap();
            assert!((l - 0.5).abs() < 1e-6 && (r + 0.5).abs() < 1e-6, "{l} {r} from {input} Hz");
        }
    }
}
