//! Integrated EBU R128 loudness and oversampled source true peaks.
//! https://docs.rs/ebur128/0.1.11/ebur128/struct.EbuR128.html
use ebur128::{EbuR128, Mode};

pub const TARGET_LUFS: f64 = -14.0;
pub const TARGET_DBTP: f64 = -1.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Levels {
    pub lufs: Option<f32>,
    pub true_peak_db: Option<f32>,
    pub gain: f32,
}
pub struct Meter {
    inner: EbuR128,
    channels: usize,
}
impl Meter {
    pub fn new(channels: u32, rate: u32) -> Option<Self> {
        EbuR128::new(channels, rate, Mode::I | Mode::TRUE_PEAK | Mode::HISTOGRAM)
            .ok()
            .map(|inner| Self {
                inner,
                channels: channels as usize,
            })
    }
    pub fn add(&mut self, samples: &[f32]) -> bool {
        self.inner.add_frames_f32(samples).is_ok()
    }
    pub fn finish(mut self) -> Levels {
        // Drain the FIR interpolator so the very last transient is measured too.
        let _ = self.inner.add_frames_f32(&vec![0.0; 32 * self.channels]);
        let lufs = self.inner.loudness_global().ok().filter(|v| v.is_finite());
        let peak = (0..self.channels).filter_map(|ch| self.inner.true_peak(ch as u32).ok()).fold(0.0f64, f64::max);
        let peak_db = (peak > 0.0 && peak.is_finite()).then(|| 20.0 * peak.log10());
        let desired = lufs.map_or(0.0, |v| (TARGET_LUFS - v).clamp(-12.0, 6.0));
        // Preserve dynamics: a high crest factor may prevent reaching the target.
        let gain_db = peak_db.map_or(desired, |p| desired.min(TARGET_DBTP - p)).max(-60.0);
        Levels {
            lufs: lufs.map(|v| v as f32),
            true_peak_db: peak_db.map(|v| v as f32),
            gain: 10f64.powf(gain_db / 20.0) as f32,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tone(amplitude: f32, frequency: f32, phase: f32) -> (Levels, f32) {
        let mut meter = Meter::new(2, 48000).unwrap();
        let mut sample_peak = 0.0f32;
        let samples: Vec<_> = (0..144000)
            .flat_map(|i| {
                let s = amplitude * (i as f32 * std::f32::consts::TAU * frequency / 48000.0 + phase).sin();
                sample_peak = sample_peak.max(s.abs());
                [s, s]
            })
            .collect();
        assert!(meter.add(&samples));
        (meter.finish(), sample_peak)
    }
    #[test]
    fn equal_music_at_two_levels_is_normalized_to_the_same_loudness() {
        let (quiet, _) = tone(0.1, 1000.0, 0.0);
        let (loud, _) = tone(0.2, 1000.0, 0.0);
        assert!((loud.lufs.unwrap() - quiet.lufs.unwrap() - 6.0206).abs() < 0.05);
        assert!((quiet.gain - 2.0 * loud.gain).abs() < 0.02);
        let normalized = quiet.lufs.unwrap() + 20.0 * quiet.gain.log10();
        assert!((normalized + 14.0).abs() < 0.1);
    }
    #[test]
    fn intersample_peaks_are_measured_and_gain_does_not_raise_them_past_the_target() {
        let (levels, sample) = tone(1.0, 12000.0, std::f32::consts::FRAC_PI_4);
        let true_peak = 10f32.powf(levels.true_peak_db.unwrap() / 20.0);
        assert!(true_peak > sample * 1.15, "true={true_peak},sample={sample}");
        assert!(levels.true_peak_db.unwrap() + 20.0 * levels.gain.log10() <= -0.999);
    }
    #[test]
    fn silence_and_invalid_configuration_do_not_produce_nan_or_infinite_gain() {
        assert!(Meter::new(0, 48000).is_none());
        let mut meter = Meter::new(2, 48000).unwrap();
        assert!(meter.add(&vec![0.0; 48000]));
        let levels = meter.finish();
        assert_eq!(levels.lufs, None);
        assert_eq!(levels.gain, 1.0);
    }
}
