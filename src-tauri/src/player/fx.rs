//! Effects after the equalizer: reverb (Freeverb: 8 combs + 4 allpasses per
//! channel) and the loudness-normalization gain of the track. Peak protection
//! runs once at the master output, after tracks are mixed. Settings change live.
//!
//! Speed (slowed / sped up) is not here: the sink plays faster or slower,
//! pitch included, the way those edits sound.
//!
//! Loudness: one decoding pass measures integrated LUFS, oversampled source
//! true peaks and silence boundaries. Gain preserves source dynamics.

use std::{
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
    time::Duration,
};

use rodio::{source::SeekError, Source};

/// Live effect settings shared with the audio thread.
pub struct FxShared {
    /// 0.0 … 1.0
    reverb: AtomicU32,
    /// playback rate 0.7 … 1.3
    speed: AtomicU32,
    normalize: AtomicU32,
    /// in a room the speed stays normal for everybody, whatever is set
    locked: AtomicU32,
}

impl FxShared {
    pub fn new(reverb: f32, speed: f32, normalize: bool) -> Arc<Self> {
        let s = Arc::new(Self {
            reverb: AtomicU32::new(0),
            speed: AtomicU32::new(0),
            normalize: AtomicU32::new(0),
            locked: AtomicU32::new(0),
        });
        s.set(reverb, speed, normalize);
        s
    }

    pub fn set(&self, reverb: f32, speed: f32, normalize: bool) {
        self.reverb.store(reverb.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        self.speed.store(speed.clamp(0.7, 1.3).to_bits(), Ordering::Relaxed);
        self.normalize.store(normalize as u32, Ordering::Relaxed);
    }

    pub fn reverb(&self) -> f32 {
        f32::from_bits(self.reverb.load(Ordering::Relaxed))
    }

    pub fn speed(&self) -> f32 {
        if self.locked.load(Ordering::Relaxed) != 0 {
            return 1.0;
        }
        f32::from_bits(self.speed.load(Ordering::Relaxed))
    }

    pub fn set_locked(&self, locked: bool) {
        self.locked.store(locked as u32, Ordering::Relaxed);
    }

    pub fn locked(&self) -> bool {
        self.locked.load(Ordering::Relaxed) != 0
    }

    pub fn normalize(&self) -> bool {
        self.normalize.load(Ordering::Relaxed) != 0
    }
}

// ------------------------------------------------------------- loudness

/// Gain that brings the track to the common level; 1.0 if it can't be decoded.
/// What one pass over a track tells: its loudness gain and where the sound really starts and ends.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Analysis {
    pub gain: f32,
    pub lufs: Option<f32>,
    pub true_peak_db: Option<f32>,
    /// silence at the start worth skipping, ms (0: none)
    pub start_ms: u64,
    /// where the sound ends when a long silence follows, ms
    pub end_ms: Option<u64>,
}

impl Default for Analysis {
    fn default() -> Self {
        Self {
            gain: 1.0,
            lufs: None,
            true_peak_db: None,
            start_ms: 0,
            end_ms: None,
        }
    }
}

/// Below this a frame counts as silence (about -50 dB).
const SILENT: f32 = 0.003;

pub fn analyse(data: &std::sync::Arc<Vec<u8>>) -> Analysis {
    let Ok(src) = super::decode::open(data.clone()) else {
        return Analysis::default();
    };
    let channels = src.channels().max(1) as usize;
    let rate = f64::from(src.sample_rate().max(1));
    let mut meter = crate::loudness::Meter::new(channels as u32, src.sample_rate());
    let mut block = Vec::with_capacity(channels * 2048);
    let (mut first, mut last, mut frames) = (None::<u64>, 0u64, 0u64);
    let mut peak = 0f32;
    for (i, s) in src.enumerate() {
        let s = if s.is_finite() { s } else { 0.0 };
        block.push(s);
        if block.len() == channels * 2048 {
            if meter.as_mut().is_some_and(|m| !m.add(&block)) {
                meter = None;
            }
            block.clear();
        }
        peak = peak.max(s.abs());
        if i % channels == channels - 1 {
            if peak > SILENT {
                first.get_or_insert(frames);
                last = frames;
            }
            peak = 0.0;
            frames += 1;
        }
    }
    let ms = |f: u64| (f as f64 * 1000.0 / rate) as u64;
    let total = ms(frames);
    block.truncate(block.len() / channels * channels);
    if !block.is_empty() && meter.as_mut().is_some_and(|m| !m.add(&block)) {
        meter = None;
    }
    let levels = meter.map(|m| m.finish());
    // a little of the quiet is kept on both sides: a fade-in or a last breath must not be cut
    let lead = first.map_or(0, ms).saturating_sub(80);
    let tail = ms(last) + 300;
    Analysis {
        gain: levels.map_or(1.0, |v| v.gain),
        lufs: levels.and_then(|v| v.lufs),
        true_peak_db: levels.and_then(|v| v.true_peak_db),
        start_ms: if lead >= 400 { lead } else { 0 },
        end_ms: (first.is_some() && total > tail + 1_200).then_some(tail),
    }
}

// --------------------------------------------------------------- reverb

const COMBS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASSES: [usize; 4] = [556, 441, 341, 225];
/// right channel lines are a little longer (stereo width)
const SPREAD: usize = 23;
const FEEDBACK: f32 = 0.84;
const DAMP: f32 = 0.2;
const INPUT_GAIN: f32 = 0.015;

struct Comb {
    buf: Vec<f32>,
    pos: usize,
    store: f32,
}

impl Comb {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            pos: 0,
            store: 0.0,
        }
    }

    fn process(&mut self, x: f32) -> f32 {
        let out = self.buf[self.pos];
        self.store = out * (1.0 - DAMP) + self.store * DAMP;
        self.buf[self.pos] = x + self.store * FEEDBACK;
        self.pos = (self.pos + 1) % self.buf.len();
        out
    }
}

struct Allpass {
    buf: Vec<f32>,
    pos: usize,
}

impl Allpass {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            pos: 0,
        }
    }

    fn process(&mut self, x: f32) -> f32 {
        let b = self.buf[self.pos];
        self.buf[self.pos] = x + b * 0.5;
        self.pos = (self.pos + 1) % self.buf.len();
        b - x
    }
}

struct Lane {
    combs: Vec<Comb>,
    allpasses: Vec<Allpass>,
}

impl Lane {
    fn new(rate: u32, spread: usize) -> Self {
        let scale = rate as f32 / 44_100.0;
        let len = |l: usize| ((l + spread) as f32 * scale) as usize;
        Self {
            combs: COMBS.iter().map(|&l| Comb::new(len(l))).collect(),
            allpasses: ALLPASSES.iter().map(|&l| Allpass::new(len(l))).collect(),
        }
    }

    fn process(&mut self, x: f32) -> f32 {
        let input = x * INPUT_GAIN;
        let mut out: f32 = self.combs.iter_mut().map(|c| c.process(input)).sum();
        for a in &mut self.allpasses {
            out = a.process(out);
        }
        out
    }

    fn clear(&mut self) {
        for c in &mut self.combs {
            c.buf.iter_mut().for_each(|v| *v = 0.0);
            c.store = 0.0;
        }
        for a in &mut self.allpasses {
            a.buf.iter_mut().for_each(|v| *v = 0.0);
        }
    }
}

pub struct Effects<S> {
    inner: S,
    shared: Arc<FxShared>,
    /// loudness gain of this track (1.0 = as is)
    gain: f32,
    live_gain: Arc<AtomicU32>,
    channels: u16,
    channel: u16,
    lanes: Vec<Lane>,
    /// reverb wet level, read every 1024 samples
    wet: f32,
    norm: bool,
    counter: u32,
    /// samples left of the fade-in after a seek (no click at the jump)
    ramp: u32,
    ramp_len: u32,
}

impl<S: Source<Item = f32>> Effects<S> {
    pub fn new(inner: S, shared: Arc<FxShared>, gain: f32) -> Self {
        Self::new_live(inner,shared,Arc::new(AtomicU32::new(gain.to_bits())))
    }
    pub fn new_live(inner:S,shared:Arc<FxShared>,live_gain:Arc<AtomicU32>)->Self {
        let gain=f32::from_bits(live_gain.load(Ordering::Relaxed));
        let channels = inner.channels().max(1);
        // the reverb lanes are allocated only once reverb is turned on
        Self {
            inner,
            wet: shared.reverb(),
            norm: shared.normalize(),
            shared,
            gain,
            live_gain,
            channels,
            channel: 0,
            lanes: Vec::new(),
            counter: 0,
            ramp: 0,
            ramp_len: 1,
        }
    }
}

impl<S: Source<Item = f32>> Iterator for Effects<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let x = self.inner.next()?;
        if self.counter == 0 && self.channel == 0 {
            self.gain=f32::from_bits(self.live_gain.load(Ordering::Relaxed));
            self.wet = self.shared.reverb();
            self.norm = self.shared.normalize();
            if self.wet > 0.0 && self.lanes.is_empty() {
                let rate = self.inner.sample_rate();
                self.lanes = (0..self.channels).map(|c| Lane::new(rate, c as usize * SPREAD)).collect();
            }
        }
        self.counter = (self.counter + 1) % 1024;
        let ch = self.channel as usize;
        self.channel = (self.channel + 1) % self.channels;

        let mut y = if self.norm { x * self.gain } else { x };
        if self.wet > 0.0 {
            if let Some(lane) = self.lanes.get_mut(ch) {
                let r = lane.process(y);
                // the dry part dips a little as the room grows, so the sum stays even
                y = y * (1.0 - 0.35 * self.wet) + r * self.wet * 3.0;
            }
        }
        if self.ramp > 0 {
            // a short rise after a seek: the jump in the wave would click
            y *= 1.0 - self.ramp as f32 / self.ramp_len as f32;
            self.ramp -= 1;
        }
        if ch == 0 && crate::viz::TAP.on.load(Ordering::Relaxed) {
            crate::viz::TAP.push(y);
        }
        Some(y)
    }
}

impl<S: Source<Item = f32>> Source for Effects<S> {
    fn current_frame_len(&self) -> Option<usize> {
        self.inner.current_frame_len()
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.inner.try_seek(pos)?;
        self.lanes.iter_mut().for_each(Lane::clear);
        self.channel = 0;
        // 25 ms
        self.ramp_len = (self.inner.sample_rate() / 40 * u32::from(self.channels)).max(1);
        self.ramp = self.ramp_len;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deferred_analysis_updates_normalization_without_restarting_audio(){
        let shared=FxShared::new(0.0,1.0,false);let gain=Arc::new(AtomicU32::new(1.0f32.to_bits()));
        let mut source=Effects::new_live(rodio::buffer::SamplesBuffer::new(1,48_000,vec![0.1;12_000]),shared.clone(),gain.clone());
        assert!((&mut source).take(2048).all(|v|(v-0.1).abs()<1e-6));
        gain.store(2.0f32.to_bits(),Ordering::Relaxed);
        assert!((&mut source).take(2048).all(|v|(v-0.1).abs()<1e-6));
        shared.set(0.0,1.0,true);
        for _ in (&mut source).take(2048){}
        assert!((&mut source).take(2048).all(|v|(v-0.2).abs()<1e-6));
    }

    #[test]
    fn normalization_can_be_enabled_mid_track_without_losing_the_measured_gain() {
        let shared=FxShared::new(0.0,1.0,false);
        let mut src=Effects::new(rodio::buffer::SamplesBuffer::new(1,48_000,vec![0.1;10_000]),shared.clone(),2.0);
        assert!((&mut src).take(2048).all(|v|(v-0.1).abs()<1e-6));
        shared.set(0.0,1.0,true);
        for _ in (&mut src).take(2048) {}
        assert!((&mut src).take(2048).all(|v|(v-0.2).abs()<1e-6));
    }

    #[test]
    fn lufs_analysis_keeps_the_existing_silence_boundaries() {
        let pcm:Vec<u8>=(0..168_000).flat_map(|i|{
            let sample=if (28_800..76_800).contains(&i){0.3*(i as f32*std::f32::consts::TAU/48.0).sin()}else{0.0};sample.to_le_bytes()
        }).collect();
        let mut wav=Vec::new();wav.extend_from_slice(b"RIFF");wav.extend_from_slice(&(36+pcm.len() as u32).to_le_bytes());wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());wav.extend_from_slice(&3u16.to_le_bytes());wav.extend_from_slice(&1u16.to_le_bytes());wav.extend_from_slice(&48_000u32.to_le_bytes());
        wav.extend_from_slice(&192_000u32.to_le_bytes());wav.extend_from_slice(&4u16.to_le_bytes());wav.extend_from_slice(&32u16.to_le_bytes());wav.extend_from_slice(b"data");wav.extend_from_slice(&(pcm.len() as u32).to_le_bytes());wav.extend_from_slice(&pcm);
        let analysis=analyse(&Arc::new(wav));
        assert!((515..525).contains(&analysis.start_ms));
        assert!(analysis.end_ms.is_some_and(|ms|(1895..1905).contains(&ms)));
        assert!(analysis.lufs.is_some_and(f32::is_finite));assert!(analysis.true_peak_db.is_some_and(f32::is_finite));
        assert!(analysis.gain.is_finite()&&analysis.gain>0.0);
    }

    #[test]
    fn reverb_tail_decays() {
        let mut lane = Lane::new(44_100, 0);
        let first = lane.process(1.0);
        let mut energy_late = 0.0;
        for i in 0..200_000 {
            let y = lane.process(0.0);
            if i > 190_000 {
                energy_late += y * y;
            }
        }
        assert!(first.abs() < 1.0);
        assert!(energy_late < 1e-6, "{energy_late}");
    }
}
