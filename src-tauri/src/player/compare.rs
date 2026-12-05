//! Explicit EQ comparison. Match two short excerpts to the quieter LUFS level,
//! with peak headroom; this never turns track normalization on or changes settings.
use rodio::Source;
use serde::Serialize;
use std::{sync::Arc, time::Duration};
use crate::config::{EqConfig, FxConfig};
use super::{decode, eq::{EqShared, Equalizer}, fx::{Effects, FxShared}};

#[derive(Clone, Debug, Serialize)]
pub struct Match {
    pub original_lufs: f32,
    pub equalized_lufs: f32,
    pub original_gain: f32,
    pub equalized_gain: f32,
    pub start_ms: u64,
    pub seconds: f32,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all="snake_case")]
pub enum Phase { #[default] Off, Preparing, Ready, Error }

#[derive(Clone, Debug, Default, Serialize)]
pub struct Status {
    pub phase: Phase,
    pub original: bool,
    pub track_id: Option<u64>,
    pub matched: Option<Match>,
    pub error: Option<String>,
}

struct Measured { lufs: f32, peak_db: f32, seconds: f32, start_ms: u64 }

fn measure(data: Arc<Vec<u8>>, config: EqConfig, fx: &FxConfig, gain: f32, start_ms: u64, cancel: &impl Fn()->bool)
    -> Result<Option<Measured>, &'static str> {
    if cancel() { return Ok(None); }
    let mut source = decode::open(data).map_err(|_| "Не удалось прочитать звук для сравнения")?;
    let start_ms = if start_ms > 0 && source.try_seek(Duration::from_millis(start_ms)).is_ok() { start_ms } else { 0 };
    let shared_fx = FxShared::new(fx.reverb, fx.speed, fx.normalize);
    let speed = shared_fx.speed();
    let source = Effects::new(Equalizer::new(source, EqShared::new(config)), shared_fx, gain)
        .speed(speed).take_duration(Duration::from_secs(30));
    let channels = source.channels().max(1) as usize;
    let rate = source.sample_rate();
    let mut meter = crate::loudness::Meter::new(channels as u32, rate).ok_or("Этот формат не поддерживает сравнение громкости")?;
    let mut block = Vec::with_capacity(2048*channels);
    let mut samples = 0usize;
    for sample in source {
        block.push(sample); samples += 1;
        if block.len() == 2048*channels {
            if cancel() { return Ok(None); }
            if !meter.add(&block) { return Err("Не удалось измерить громкость"); }
            block.clear();
        }
    }
    block.truncate(block.len()/channels*channels);
    if !block.is_empty() && !meter.add(&block) { return Err("Не удалось измерить громкость"); }
    let levels = meter.finish();
    Ok(Some(Measured { lufs: levels.lufs.ok_or("В этом отрывке недостаточно звука для сравнения")?,
        peak_db: levels.true_peak_db.unwrap_or(0.0), seconds: samples as f32/channels as f32/rate as f32, start_ms }))
}

pub fn analyse(data: Arc<Vec<u8>>, config: EqConfig, fx: FxConfig, gain: f32, position_ms: u64, cancel: impl Fn()->bool)
    -> Result<Option<Match>, &'static str> {
    let start = position_ms.saturating_sub(5000);
    let mut original_config = config.clone(); original_config.enabled = false;
    let Some(original) = measure(data.clone(), original_config, &fx, gain, start, &cancel)? else { return Ok(None) };
    let Some(equalized) = measure(data, config, &fx, gain, start, &cancel)? else { return Ok(None) };
    if cancel() { return Ok(None); }
    let target = original.lufs.min(equalized.lufs)
        .min(original.lufs-original.peak_db.max(0.0)).min(equalized.lufs-equalized.peak_db.max(0.0));
    Ok(Some(Match { original_lufs: original.lufs, equalized_lufs: equalized.lufs,
        original_gain: 10f32.powf((target-original.lufs)/20.0).min(1.0),
        equalized_gain: 10f32.powf((target-equalized.lufs)/20.0).min(1.0),
        start_ms: original.start_ms, seconds: original.seconds.min(equalized.seconds) }))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn audio() -> Arc<Vec<u8>> {
        let pcm: Vec<u8> = (0..48_000*4).flat_map(|i| ((i as f32*std::f32::consts::TAU/48.0).sin()*0.1).to_le_bytes()).collect();
        let mut wav = b"RIFF".to_vec(); wav.extend((36+pcm.len() as u32).to_le_bytes()); wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes()); wav.extend(3u16.to_le_bytes()); wav.extend(1u16.to_le_bytes());
        wav.extend(48_000u32.to_le_bytes()); wav.extend(192_000u32.to_le_bytes()); wav.extend(4u16.to_le_bytes()); wav.extend(32u16.to_le_bytes());
        wav.extend(b"data"); wav.extend((pcm.len() as u32).to_le_bytes()); wav.extend(pcm); Arc::new(wav)
    }
    #[test]
    fn positive_preamp_is_matched_by_attenuation_without_enabling_normalization() {
        let config = EqConfig { enabled: true, preamp: 6.0, ..Default::default() };
        let fx = FxConfig { normalize: false, ..Default::default() };
        let matched = analyse(audio(),config,fx,0.1,0,||false).unwrap().unwrap();
        assert!((matched.original_gain-1.0).abs()<0.001);
        assert!((matched.equalized_gain-0.501187).abs()<0.001);
        let a=matched.original_lufs+20.0*matched.original_gain.log10();
        let b=matched.equalized_lufs+20.0*matched.equalized_gain.log10();
        assert!((a-b).abs()<0.01); assert!(matched.seconds>3.9);
    }
    #[test]
    fn cancelled_measurement_does_not_continue_decoding() {
        assert!(analyse(audio(),EqConfig::default(),FxConfig::default(),1.0,0,||true).unwrap().is_none());
    }
}
