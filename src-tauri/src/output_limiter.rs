//! One stereo-linked peak guard after mixing all tracks and previews.
//! This measures sample peaks, not BS.1770 true peaks. It never claims lossless restoration.
use rodio::Source;
use std::{collections::VecDeque, time::Duration};

pub const CEILING: f32 = 1.0; // Unity/full-scale bypass; reduce only actual overloads.

pub struct OutputLimiter<S> {
    inner: S,
    channels: usize,
    capacity: usize,
    samples: Vec<f32>,
    front: usize,
    frames: usize,
    read_index: u64,
    next_index: u64,
    peaks: VecDeque<(u64, f32)>,
    channel: usize,
    gain: f32,
    release: f32,
    initialized: bool,
    ended: bool,
}

impl<S: Source<Item = f32>> OutputLimiter<S> {
    pub fn new(inner: S) -> Self {
        let channels = inner.channels().max(1) as usize;
        let rate = inner.sample_rate().max(1);
        let capacity = (rate as usize / 200).max(1) + 1; // 5 ms lookahead
        Self {
            inner,
            channels,
            capacity,
            samples: vec![0.0; capacity * channels],
            front: 0,
            frames: 0,
            read_index: 0,
            next_index: 0,
            peaks: VecDeque::with_capacity(capacity + 1),
            channel: 0,
            gain: 1.0,
            release: (-1.0 / (0.08 * rate as f32)).exp(),
            initialized: false,
            ended: false,
        }
    }

    fn fill(&mut self) -> bool {
        if self.ended {
            return false;
        }
        let slot = (self.front + self.frames) % self.capacity;
        let mut peak = 0.0f32;
        for ch in 0..self.channels {
            let sample = match self.inner.next() {
                Some(x) if x.is_finite() => x,
                Some(_) => 0.0,
                None if ch == 0 => {
                    self.ended = true;
                    return false;
                }
                None => {
                    self.ended = true;
                    0.0
                }
            };
            self.samples[slot * self.channels + ch] = sample;
            peak = peak.max(sample.abs());
        }
        while self.peaks.back().is_some_and(|(_, p)| *p <= peak) {
            self.peaks.pop_back();
        }
        self.peaks.push_back((self.next_index, peak));
        self.next_index += 1;
        self.frames += 1;
        true
    }
}

impl<S: Source<Item = f32>> Iterator for OutputLimiter<S> {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        if !self.initialized {
            while self.frames < self.capacity && self.fill() {}
            self.initialized = true;
        }
        if self.frames == 0 {
            return None;
        }
        if self.channel == 0 {
            let peak = self.peaks.front().map_or(0.0, |(_, p)| *p);
            let target = if peak > CEILING { CEILING / peak } else { 1.0 };
            self.gain = if target < self.gain {
                target
            } else {
                target + (self.gain - target) * self.release
            };
        }
        let sample = self.samples[self.front * self.channels + self.channel] * self.gain;
        self.channel += 1;
        if self.channel == self.channels {
            self.channel = 0;
            self.front = (self.front + 1) % self.capacity;
            self.frames -= 1;
            self.read_index += 1;
            while self.peaks.front().is_some_and(|(i, _)| *i < self.read_index) {
                self.peaks.pop_front();
            }
            self.fill();
        }
        Some(sample)
    }
}

impl<S: Source<Item = f32>> Source for OutputLimiter<S> {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> u16 {
        self.channels as u16
    }
    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::buffer::SamplesBuffer;
    #[test]
    fn quiet_audio_is_bit_exact_and_no_frames_are_lost() {
        let input: Vec<f32> = (0..8000).map(|i| (i as f32 * 0.3).sin() * 0.5).collect();
        let output: Vec<_> = OutputLimiter::new(SamplesBuffer::new(2, 48000, input.clone())).collect();
        assert_eq!(output, input);
    }
    #[test]
    fn disabled_eq_and_normalization_preserve_full_scale_playback() {
        let input: Vec<f32> = (0..9600)
            .flat_map(|i| {
                let v = (i as f32 * std::f32::consts::TAU / 48.0).sin();
                [v, v]
            })
            .collect();
        let eq = crate::eq::Equalizer::new(
            SamplesBuffer::new(2, 48000, input.clone()),
            crate::eq::EqShared::new(crate::config::EqConfig::default()),
        );
        let fx = crate::fx::Effects::new(eq, crate::fx::FxShared::new(0.0, 1.0, false), 0.1);
        let (controller, mixer) = rodio::dynamic_mixer::mixer::<f32>(2, 48000);
        controller.add(fx);
        let output: Vec<_> = OutputLimiter::new(mixer).collect();
        assert_eq!(output, input, "bypassed playback must retain the original level");
    }
    #[test]
    fn stereo_is_linked_and_summed_overloads_stay_below_the_ceiling() {
        let input: Vec<f32> = (0..4000).flat_map(|_| [2.0, 1.0]).collect();
        let output: Vec<_> = OutputLimiter::new(SamplesBuffer::new(2, 48000, input)).collect();
        assert!(output.iter().all(|x| x.abs() <= CEILING + 1e-6));
        assert!(output.chunks_exact(2).all(|f| (f[0] - 2.0 * f[1]).abs() < 1e-6));
    }
    #[test]
    fn limiting_scales_a_sine_instead_of_bending_its_peaks() {
        let input: Vec<f32> = (0..4800).map(|i| 2.0 * (i as f32 * std::f32::consts::TAU / 48.0).sin()).collect();
        let output: Vec<_> = OutputLimiter::new(SamplesBuffer::new(1, 48000, input.clone())).collect();
        let error = output[..4000]
            .iter()
            .zip(&input)
            .map(|(a, b)| (a - b * CEILING / 2.0).abs())
            .fold(0.0f32, f32::max);
        assert!(error < 1e-5, "steady sine was distorted: {error}");
    }
    #[test]
    fn invalid_samples_and_short_streams_are_safe() {
        let output: Vec<_> = OutputLimiter::new(SamplesBuffer::new(2, 48000, vec![f32::NAN, f32::INFINITY, 2.0, -2.0])).collect();
        assert_eq!(output.len(), 4);
        assert!(output.iter().all(|x| x.is_finite() && x.abs() <= CEILING + 1e-6));
    }
}
