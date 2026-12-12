//! Audio-only CLAP, with the official unfused/rand_trunc Slaney front end.
//! No Python, text encoder, CUDA or system-wide runtime installation.
use crate::error::{AppError, AppResult};
use rodio::Source;
use rustfft::{num_complex::Complex, FftPlanner};
use std::{path::Path, sync::{Arc,OnceLock},time::Duration};

const RATE: usize = 48000;
const SAMPLES: usize = RATE * 10;
const FFT: usize = 1024;
const HOP: usize = 480;
const MELS: usize = 64;
const FRAMES: usize = SAMPLES / HOP + 1;

fn error(e: impl std::fmt::Display) -> AppError {
    AppError::Other(format!("Не удалось запустить анализ звучания: {e}"))
}

pub struct Engine {
    session: ort::session::Session,
    _budget:crate::background_work::Permit,
}
impl Engine {
    pub fn open(dir: &Path, id: &str) -> AppResult<Self> {
        let budget=crate::background_work::acquire().ok_or_else(||error("другой анализ ещё выполняется"))?;
        let file = crate::wave_ai::package(id).ok_or_else(|| error("неизвестная модель"))?;
        let runtime =
            crate::wave_ai::package("runtime").ok_or_else(|| error("нет среды выполнения"))?;
        crate::wave_ai::verify(&dir.join(&file.file), file)?;
        static INIT: OnceLock<Result<(), String>> = OnceLock::new();
        INIT.get_or_init(|| {
            crate::wave_ai::verify(&dir.join(&runtime.file), runtime).map_err(|e| e.to_string())?;
            ort::init_from(dir.join(&runtime.file).to_string_lossy())
                .with_name("SC Desk Wave")
                .commit()
                .map_err(|e| e.to_string())?;
            Ok(())
        })
        .as_ref()
        .map_err(error)?;
        let session = ort::session::Session::builder()
            .map_err(error)?
            .with_log_level(ort::logging::LogLevel::Error)
            .map_err(error)?
            .with_intra_threads(1)
            .map_err(error)?
            .with_inter_threads(1)
            .map_err(error)?
            .commit_from_file(dir.join(&file.file))
            .map_err(error)?;
        Ok(Self { session,_budget:budget })
    }
    pub fn compute(&mut self, bytes: &[u8]) -> AppResult<Vec<f32>> {
        let _compute=crate::background_work::wait().ok_or_else(||error("анализ занят"))?;
        let _priority=crate::background_work::LowPriority::new();
        let pcm = representative_pcm(bytes)?;
        // Avoid always judging by an intro: use the middle 10 s of the bounded clip.
        let start = pcm.len().saturating_sub(SAMPLES) / 2;
        self.of_pcm(&pcm[start..(start + SAMPLES).min(pcm.len())])
    }
    fn of_pcm(&mut self, pcm: &[f32]) -> AppResult<Vec<f32>> {
        let values = features(pcm).ok_or_else(|| error("пустой или повреждённый фрагмент"))?;
        let input =
            ort::value::Tensor::from_array(([1usize, 1, FRAMES, MELS], values)).map_err(error)?;
        let outputs = self
            .session
            .run(ort::inputs!["input_features" => input])
            .map_err(error)?;
        let (_, data) = outputs[0].try_extract_tensor::<f32>().map_err(error)?;
        let mut v = data.to_vec();
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        if v.len() != 512 || !norm.is_finite() || norm < 1e-8 {
            return Err(error("модель вернула некорректные признаки"));
        }
        for x in &mut v {
            *x /= norm;
        }
        Ok(v)
    }
}

fn representative_pcm(bytes:&[u8])->AppResult<Vec<f32>> {
    let data=Arc::new(bytes.to_vec());
    let mut decoder=crate::audio_decode::open(data.clone()).map_err(error)?;
    let at=decoder.total_duration().unwrap_or_default().saturating_sub(Duration::from_secs(30))/2;
    let seeked=at>Duration::ZERO&&decoder.try_seek(at).is_ok();
    if at>Duration::ZERO&&!seeked {decoder=crate::audio_decode::open(data.clone()).map_err(error)?;}
    let mut pcm:Vec<f32>=rodio::source::UniformSourceIterator::new(decoder,1,RATE as u32).take(SAMPLES*3).collect();
    // A clipped HLS file may still advertise the full song's duration.
    if seeked&&pcm.len()<RATE {pcm=rodio::source::UniformSourceIterator::new(crate::audio_decode::open(data).map_err(error)?,1,RATE as u32).take(SAMPLES*3).collect();}
    if pcm.len()<RATE{return Err(error("аудиофрагмент слишком короткий"));}
    Ok(pcm)
}

/// Same Slaney triangular bank and area normalization as transformers.audio_utils.
fn bank() -> &'static Vec<Vec<f64>> {
    static BANK: OnceLock<Vec<Vec<f64>>> = OnceLock::new();
    BANK.get_or_init(|| {
        let log_step = 6.4f64.ln() / 27.;
        let min_mel = 50. / (200. / 3.);
        let max_mel = 15. + (14000f64 / 1000.).ln() / log_step;
        let hz: Vec<f64> = (0..MELS + 2)
            .map(|i| {
                let mel = min_mel + i as f64 * (max_mel - min_mel) / (MELS + 1) as f64;
                if mel < 15. {
                    mel * 200. / 3.
                } else {
                    1000. * ((mel - 15.) * log_step).exp()
                }
            })
            .collect();
        (0..MELS)
            .map(|m| {
                (0..=FFT / 2)
                    .map(|k| {
                        let f = k as f64 * RATE as f64 / FFT as f64;
                        ((f - hz[m]) / (hz[m + 1] - hz[m]))
                            .min((hz[m + 2] - f) / (hz[m + 2] - hz[m + 1]))
                            .max(0.)
                            * 2.
                            / (hz[m + 2] - hz[m])
                    })
                    .collect()
            })
            .collect()
    })
}

pub(crate) fn features(pcm: &[f32]) -> Option<Vec<f32>> {
    if pcm.is_empty() || pcm.iter().any(|x| !x.is_finite()) {
        return None;
    }
    let mut samples = vec![0f64; SAMPLES];
    let n = pcm.len().min(SAMPLES);
    // Official repeatpad: repeat whole copies, then pad the remainder with silence.
    let copies = SAMPLES / n;
    for c in 0..copies {
        for i in 0..n {
            samples[c * n + i] = f64::from(pcm[i]);
        }
    }
    let mut planner = FftPlanner::<f64>::new();
    let fft = planner.plan_fft_forward(FFT);
    let window: Vec<f64> = (0..FFT)
        .map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / FFT as f64).cos())
        .collect();
    let mut buf = vec![Complex::new(0., 0.); FFT];
    let mut power = vec![0.; FFT / 2 + 1];
    let mut result = Vec::with_capacity(FRAMES * MELS);
    for frame in 0..FRAMES {
        for i in 0..FFT {
            let mut j = (frame * HOP + i) as isize - (FFT / 2) as isize;
            if j < 0 {
                j = -j;
            }
            if j >= SAMPLES as isize {
                j = 2 * SAMPLES as isize - 2 - j;
            }
            buf[i] = Complex::new(samples[j as usize] * window[i], 0.);
        }
        fft.process(&mut buf);
        for (k, p) in power.iter_mut().enumerate() {
            *p = buf[k].norm_sqr();
        }
        for mel in bank() {
            let energy: f64 = mel.iter().zip(&power).map(|(a, b)| a * b).sum();
            result.push((10. * energy.max(1e-10).log10()) as f32);
        }
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opus_uses_the_same_decoder_as_playback_for_model_input(){
        use ogg::writing::{PacketWriter,PacketWriteEndInfo};
        let encoder=audiopus::coder::Encoder::new(audiopus::SampleRate::Hz48000,audiopus::Channels::Mono,audiopus::Application::Audio).unwrap();
        let mut writer=PacketWriter::new(std::io::Cursor::new(Vec::new()));
        let mut head=b"OpusHead".to_vec();head.extend([1,1,0,0]);head.extend(48000u32.to_le_bytes());head.extend([0,0,0]);
        writer.write_packet(head,1,PacketWriteEndInfo::EndPage,0).unwrap();
        let mut tags=b"OpusTags".to_vec();tags.extend([0;8]);writer.write_packet(tags,1,PacketWriteEndInfo::EndPage,0).unwrap();
        for frame in 0..100 {let pcm:Vec<f32>=(0..960).map(|i|(std::f32::consts::TAU*440.0*(frame*960+i) as f32/48000.0).sin()*0.1).collect();
            let mut packet=vec![0u8;4000];let n=encoder.encode_float(&pcm,&mut packet).unwrap();packet.truncate(n);
            writer.write_packet(packet,1,if frame==99 {PacketWriteEndInfo::EndStream}else{PacketWriteEndInfo::NormalPacket},((frame+1)*960) as u64).unwrap();
        }
        let bytes=writer.into_inner().into_inner();assert!(crate::audio_decode::is_opus(&bytes));
        let pcm=representative_pcm(&bytes).unwrap();assert!(pcm.len()>RATE);assert!(pcm.iter().all(|v|v.is_finite()));
        assert!(pcm.iter().map(|v|v*v).sum::<f32>()/pcm.len() as f32>0.001);
    }
    #[test]
    fn representative_audio_uses_the_body_of_a_long_track_instead_of_a_silent_intro(){
        let rate=8000usize;let samples=rate*60;let mut wav=vec![0u8;44+samples*2];
        wav[..4].copy_from_slice(b"RIFF");wav[4..8].copy_from_slice(&((36+samples*2) as u32).to_le_bytes());wav[8..16].copy_from_slice(b"WAVEfmt ");
        wav[16..20].copy_from_slice(&16u32.to_le_bytes());wav[20..22].copy_from_slice(&1u16.to_le_bytes());wav[22..24].copy_from_slice(&1u16.to_le_bytes());
        wav[24..28].copy_from_slice(&(rate as u32).to_le_bytes());wav[28..32].copy_from_slice(&((rate*2) as u32).to_le_bytes());wav[32..34].copy_from_slice(&2u16.to_le_bytes());wav[34..36].copy_from_slice(&16u16.to_le_bytes());wav[36..40].copy_from_slice(b"data");wav[40..44].copy_from_slice(&((samples*2) as u32).to_le_bytes());
        for i in rate*22..rate*38 {let sample=((std::f32::consts::TAU*440.0*i as f32/rate as f32).sin()*16000.0) as i16;wav[44+i*2..46+i*2].copy_from_slice(&sample.to_le_bytes());}
        let pcm=representative_pcm(&wav).unwrap();assert!(pcm.len()<=SAMPLES*3);
        let middle=&pcm[10*RATE..20*RATE];let rms=(middle.iter().map(|s|s*s).sum::<f32>()/middle.len() as f32).sqrt();assert!(rms>0.1,"CLAP still analyzed the silent intro: {rms}");
    }
    fn floats(p: impl AsRef<Path>) -> Vec<f32> {
        std::fs::read(p)
            .unwrap()
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
            .collect()
    }
    #[test]
    fn silence_is_finite_and_short_audio_repeats() {
        let f = features(&vec![0.; 48000]).unwrap();
        assert_eq!(f.len(), FRAMES * MELS);
        assert!(f.iter().all(|x| x.is_finite()));
        assert!(features(&[]).is_none());
        assert!(features(&[f32::NAN]).is_none());
    }
    /// Export fixtures are generated from the official model by export-wave-clap.py.
    #[test]
    #[ignore]
    fn official_frontend_and_all_three_exports() {
        let dir = std::path::PathBuf::from(std::env::var("CLAP_TEST_DIR").unwrap());
        let pcm = floats(dir.join("test-pcm.f32"));
        let expected = floats(dir.join("test-features.f32"));
        let actual = features(&pcm).unwrap();
        assert_eq!(actual.len(), expected.len());
        let max = actual
            .iter()
            .zip(&expected)
            .map(|(a, b)| (a - b).abs())
            .fold(0f32, f32::max);
        assert!(max < 0.003, "front end max error {max}");
        let reference = floats(dir.join("test-embedding.f32"));
        for id in ["clap_int8", "clap_fp16", "clap_fp32"] {
            let started = std::time::Instant::now();
            let mut engine = Engine::open(&dir, id).unwrap();
            let result = engine.of_pcm(&pcm).unwrap();
            let sim = crate::wave_ai::cosine(&result, &reference).unwrap();
            println!("{id}: cosine={sim}, load+inference={:?}", started.elapsed());
            assert!(sim > 0.97);
        }
    }
}
