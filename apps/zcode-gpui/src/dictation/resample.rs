//! Interleaved device audio -> 16 kHz mono for Hex (DICTATION.md).

pub(crate) const TARGET_RATE: u32 = 16_000;

/// Streaming linear resampler with a one-pole low-pass in front when it
/// downsamples, so 44.1/48 kHz input doesn't fold its top octave into speech.
pub(crate) struct Resampler {
    channels: usize,
    /// Input samples per output sample.
    step: f64,
    /// Next output position relative to the current chunk; `-1..0` points
    /// between the previous chunk's last sample and this chunk's first.
    pos: f64,
    prev: f32,
    alpha: f32,
    filtered: f32,
}

impl Resampler {
    pub(crate) fn new(input_rate: u32, channels: u16) -> Self {
        let step = f64::from(input_rate) / f64::from(TARGET_RATE);
        let alpha = if step > 1.0 {
            let cutoff = 0.45 * f64::from(TARGET_RATE);
            (1.0 - (-2.0 * std::f64::consts::PI * cutoff / f64::from(input_rate)).exp()) as f32
        } else {
            1.0
        };
        Self {
            channels: usize::from(channels.max(1)),
            step,
            pos: 0.0,
            prev: 0.0,
            alpha,
            filtered: 0.0,
        }
    }

    /// Appends the 16 kHz mono samples for one interleaved chunk to `out`.
    pub(crate) fn push(&mut self, interleaved: &[f32], out: &mut Vec<f32>) {
        let mono: Vec<f32> = interleaved
            .chunks(self.channels)
            .map(|frame| {
                let mean = frame.iter().sum::<f32>() / frame.len() as f32;
                self.filtered += self.alpha * (mean - self.filtered);
                self.filtered
            })
            .collect();
        let Some(&last) = mono.last() else { return };
        let len = mono.len() as f64;
        let at = |i: isize| if i < 0 { self.prev } else { mono[i as usize] };
        while self.pos < len - 1.0 {
            let i = self.pos.floor() as isize;
            let frac = (self.pos - i as f64) as f32;
            let (a, b) = (at(i), at(i + 1));
            out.push((a + (b - a) * frac).clamp(-1.0, 1.0));
            self.pos += self.step;
        }
        self.pos -= len;
        self.prev = last;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(rate: u32, channels: u16, frames: usize, chunk: usize) -> Vec<f32> {
        let mut resampler = Resampler::new(rate, channels);
        let input: Vec<f32> = (0..frames * usize::from(channels))
            .map(|i| ((i / usize::from(channels)) as f32 * 0.001).sin() * 0.5)
            .collect();
        let mut out = Vec::new();
        for piece in input.chunks(chunk * usize::from(channels)) {
            resampler.push(piece, &mut out);
        }
        out
    }

    #[test]
    fn one_second_lands_near_sixteen_thousand_samples() {
        for (rate, channels) in [(48_000, 2), (44_100, 1), (16_000, 1), (8_000, 1)] {
            let out = run(rate, channels, rate as usize, 480);
            let diff = (out.len() as i64 - 16_000).abs();
            assert!(diff <= 2, "{rate} Hz x{channels}: {} samples", out.len());
        }
    }

    #[test]
    fn chunking_does_not_change_the_output() {
        let whole = run(48_000, 2, 9_600, 9_600);
        let pieces = run(48_000, 2, 9_600, 137);
        assert_eq!(whole.len(), pieces.len());
        for (a, b) in whole.iter().zip(&pieces) {
            assert!((a - b).abs() < 1e-5);
        }
    }

    #[test]
    fn stereo_is_averaged_to_mono() {
        let mut resampler = Resampler::new(16_000, 2);
        let mut out = Vec::new();
        resampler.push(&[1.0, 0.0, 1.0, 0.0, 1.0, 0.0], &mut out);
        assert!(out.iter().all(|s| (s - 0.5).abs() < 1e-6), "{out:?}");
    }
}
