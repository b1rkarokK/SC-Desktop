//! Audio-only CLAP, with the official unfused/rand_trunc Slaney front end.
//! No Python, text encoder, CUDA or system-wide runtime installation.
use crate::error::{AppError, AppResult};
use rodio::{Decoder, Source};
use rustfft::{num_complex::Complex, FftPlanner};
use std::{io::Cursor, path::Path, sync::OnceLock};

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
}
impl Engine {
    pub fn open(dir: &Path, id: &str) -> AppResult<Self> {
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
            .with_intra_threads(2)
            .map_err(error)?
            .with_inter_threads(1)
            .map_err(error)?
            .commit_from_file(dir.join(&file.file))
            .map_err(error)?;
        Ok(Self { session })
    }
    pub fn compute(&mut self, bytes: &[u8]) -> AppResult<Vec<f32>> {
        let decoder = Decoder::new(Cursor::new(bytes.to_vec())).map_err(error)?;
        let pcm: Vec<f32> = rodio::source::UniformSourceIterator::new(
            decoder.convert_samples::<f32>(),
            1,
            RATE as u32,
        )
        .take(SAMPLES * 3)
        .collect();
        if pcm.len() < RATE {
            return Err(error("аудиофрагмент слишком короткий"));
        }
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
