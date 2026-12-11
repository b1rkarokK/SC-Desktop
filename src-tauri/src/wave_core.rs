//! Pure model management and sound scoring, independent of the desktop command bridge.
use crate::error::{AppError, AppResult};
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64},
        Mutex, OnceLock,
    },
};
pub const MODELS: [&str; 4] = ["clap_fp32", "clap_fp16", "clap_int8", "basic"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WaveSettings {
    pub model: String,
    pub keep_models: bool,
    pub background: bool,
    pub clips_per_hour: usize,
    pub sound_weight: u8,
    pub discovery: u8,
    pub max_per_artist: usize,
    pub recent_tracks: u32,
}
impl Default for WaveSettings {
    fn default() -> Self {
        Self {
            model: "clap_int8".into(),
            keep_models: true,
            background: true,
            clips_per_hour: 12,
            sound_weight: 50,
            discovery: 50,
            max_per_artist: 2,
            recent_tracks: 300,
        }
    }
}
impl WaveSettings {
    pub fn validate(&self) -> AppResult<()> {
        if !MODELS.contains(&self.model.as_str())
            || ![6, 12, 24].contains(&self.clips_per_hour)
            || self.sound_weight > 100
            || self.discovery > 100
            || !(1..=3).contains(&self.max_per_artist)
            || ![100, 300, 1000].contains(&self.recent_tracks)
        {
            return Err(AppError::Config("Некорректные настройки Волны".into()));
        }
        Ok(())
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct PackageFile {
    pub id: String,
    pub file: String,
    pub bytes: u64,
    pub sha256: String,
}
#[derive(Deserialize)]
struct Manifest {
    files: Vec<PackageFile>,
}
pub fn files() -> &'static [PackageFile] {
    static M: OnceLock<Manifest> = OnceLock::new();
    &M.get_or_init(|| {
        serde_json::from_str(include_str!("wave_ai_manifest.json"))
            .expect("built-in model manifest")
    })
    .files
}
pub fn package(id: &str) -> Option<&'static PackageFile> {
    files().iter().find(|f| f.id == id)
}
pub fn cache_key(id: &str) -> String {
    format!(
        "clap-slaney-mid-v2-{}",
        package(id).map_or(id, |f| f.sha256.as_str())
    )
}

#[derive(Clone, Serialize)]
pub struct Progress {
    pub model: String,
    pub received: u64,
    pub total: u64,
    pub cancelling: bool,
}
pub struct WaveAi {
    pub dir: PathBuf,
    pub operation: tokio::sync::Mutex<()>,
    pub memory: tokio::sync::Mutex<()>,
    pub(crate) cancel: AtomicBool,
    pub(crate) wake: tokio::sync::Notify,
    pub generation: AtomicU64,
    pub(crate) progress: Mutex<Option<Progress>>,
    pub error: Mutex<Option<String>>,
}
impl WaveAi {
    pub fn new(dir: PathBuf) -> Self {
        // A crash during download must not leave large orphaned partial packages.
        for f in files() {
            let _ = std::fs::remove_file(dir.join(&f.file).with_extension("part"));
        }
        Self {
            dir,
            operation: tokio::sync::Mutex::new(()),
            memory: tokio::sync::Mutex::new(()),
            cancel: AtomicBool::new(false),
            wake: tokio::sync::Notify::new(),
            generation: AtomicU64::new(0),
            progress: Mutex::new(None),
            error: Mutex::new(None),
        }
    }
    pub fn ready(&self, id: &str) -> bool {
        id == "basic"
            || package(id).is_some_and(|f| self.has_file(f))
                && package("runtime").is_some_and(|f| self.has_file(f))
    }
    pub(crate) fn has_file(&self, f: &PackageFile) -> bool {
        std::fs::metadata(self.dir.join(&f.file)).is_ok_and(|m| m.len() == f.bytes)
    }
    pub(crate) fn progress(&self) -> Option<Progress> {
        self.progress
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
    pub fn set_error(&self, text: Option<String>) {
        *self.error.lock().unwrap_or_else(|p| p.into_inner()) = text;
    }
    pub(crate) fn prune(&self, selected: &str) -> AppResult<()> {
        for f in files()
            .iter()
            .filter(|f| f.id != "runtime" && f.id != selected)
        {
            let p = self.dir.join(&f.file);
            if p.exists() {
                std::fs::remove_file(p)?;
            }
        }
        // The runtime DLL can be mapped by Windows until exit. Keep the shared runtime.
        Ok(())
    }
}

pub fn verify(path: &Path, f: &PackageFile) -> AppResult<()> {
    use std::io::Read;
    let mut input = std::fs::File::open(path)?;
    if input.metadata()?.len() != f.bytes {
        return Err(AppError::Other(
            "Размер файла модели не совпадает. Скачайте модель заново.".into(),
        ));
    }
    let mut hash = sha2::Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    if hex::encode(hash.finalize()) != f.sha256 {
        return Err(AppError::Other(
            "Проверка файла модели не пройдена. Скачайте модель заново.".into(),
        ));
    }
    Ok(())
}

/// All variants share the same embedding space but keep their own cached results.
/// Unknown tracks get a neutral score; missing analysis must never ban a candidate.
pub fn reference_coverage(cache:&HashMap<u64,Vec<f32>>,references:&[u64])->usize {
    let mut seen=std::collections::HashSet::new();references.iter().filter(|id|seen.insert(**id)&&cache.get(id).is_some_and(|v|cosine(v,v).is_some())).count()
}
pub fn coherent_cache(current:HashMap<u64,Vec<f32>>,alternatives:Vec<HashMap<u64,Vec<f32>>>,references:&[u64])->HashMap<u64,Vec<f32>> {
    let mut coverage=reference_coverage(&current,references);if coverage>=3{return current;}
    let mut chosen=current;
    for cache in alternatives {let count=reference_coverage(&cache,references);if count>coverage {coverage=count;chosen=cache;}}
    chosen
}
pub struct SoundTaste {
    pub embeddings: HashMap<u64, Vec<f32>>,
    positive: Vec<u64>,
    negative: Vec<u64>,
    weight: f64,
    baseline: f64,
    confidence: f64,
}
impl SoundTaste {
    pub fn new(
        embeddings: HashMap<u64, Vec<f32>>,
        positive: Vec<u64>,
        negative: Vec<u64>,
        weight: u8,
    ) -> Self {
        let keep = |ids: Vec<u64>| {
            let mut seen = std::collections::HashSet::new();
            ids.into_iter()
                .filter(|id| embeddings.contains_key(id) && seen.insert(*id))
                .take(200)
                .collect()
        };
        let (mut positive, negative):(Vec<u64>,Vec<u64>) = (keep(positive), keep(negative));
        positive.retain(|id|!negative.contains(id));
        let mut within=Vec::new();
        for (i,id) in positive.iter().take(40).enumerate(){for other in positive.iter().take(40).skip(i+1){
            if let Some(s)=cosine(&embeddings[id],&embeddings[other]){within.push(s);}
        }}
        within.sort_by(f32::total_cmp);
        let baseline=if within.len()>=3 {f64::from(within[within.len()/2]).clamp(0.25,0.75)}else{0.55};
        let confidence=positive.len() as f64/(positive.len() as f64+6.0);
        Self {
            embeddings,
            positive,
            negative,
            weight: f64::from(weight) / 100.0,
            baseline,
            confidence,
        }
    }
    pub fn factor(&self, id: u64) -> f64 {
        let Some(v) = self.embeddings.get(&id) else {
            return 1.0;
        };
        let nearest = |ids: &[u64]| -> Option<f64> {
            let mut sims: Vec<f32> = ids
                .iter()
                .filter(|&&other| other != id)
                .filter_map(|id| self.embeddings.get(id))
                .filter_map(|other| cosine(v, other))
                .collect();
            sims.sort_by(|a, b| b.total_cmp(a));
            let n = sims.len().min(3);
            (n > 0).then(|| sims[..n].iter().map(|&x| f64::from(x)).sum::<f64>() / n as f64)
        };
        let good=nearest(&self.positive);let bad=nearest(&self.negative);
        let fit=good.map_or(0.0,|g|(g-self.baseline)*2.5*self.confidence);
        let avoid=match (good,bad){(Some(g),Some(b))=>(b-g+0.05).max(0.0)*4.0,(None,Some(b))=>(b-0.55).max(0.0)*4.0,_=>0.0};
        ((fit-avoid)*self.weight).exp().clamp(0.3,1.8)
    }
}
pub fn cosine(a: &[f32], b: &[f32]) -> Option<f32> {
    if a.len() != 512 || b.len() != 512 {
        return None;
    }
    let dot: f32 = a.iter().zip(b).map(|(a, b)| a * b).sum();
    let norm = (a.iter().map(|x| x * x).sum::<f32>() * b.iter().map(|x| x * x).sum::<f32>()).sqrt();
    (norm.is_finite() && norm > 1e-8 && dot.is_finite()).then(|| (dot / norm).clamp(-1.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn axis(i:usize)->Vec<f32>{let mut v=vec![0.0;512];v[i]=1.0;v}
    #[test]
    fn a_candidate_closer_to_dislikes_must_not_receive_a_sound_boost(){
        let mut candidate=axis(0);candidate[0]=0.6;candidate[1]=0.8;
        let taste=SoundTaste::new(HashMap::from([(1,axis(0)),(2,axis(1)),(3,candidate)]),vec![1],vec![2],100);
        assert!(taste.factor(3)<0.5,"a disliked sound was boosted: {}",taste.factor(3));
    }
    #[test]
    fn one_reference_does_not_make_the_model_overconfident_and_negative_only_evidence_still_works(){
        let embeddings=HashMap::from([(1,axis(0)),(2,axis(0))]);
        let taste=SoundTaste::new(embeddings.clone(),vec![1],vec![],100);
        assert!(taste.factor(2)>1.0&&taste.factor(2)<1.25);
        let negative=SoundTaste::new(embeddings.clone(),vec![],vec![1],100);assert!(negative.factor(2)<0.5);
        assert_eq!(SoundTaste::new(embeddings,vec![1],vec![],0).factor(2),1.0);
    }
    #[test]
    fn precision_switch_uses_one_complete_cache_and_never_blends_track_vectors(){
        let current=HashMap::from([(1,axis(0)),(99,axis(0))]);
        let older=HashMap::from([(1,axis(1)),(2,axis(1)),(3,axis(1))]);
        let selected=coherent_cache(current,vec![older],&[1,2,3]);assert!(!selected.contains_key(&99));assert_eq!(selected[&1],axis(1));
        let current=HashMap::from([(1,axis(0)),(2,axis(0)),(3,axis(0))]);
        assert_eq!(coherent_cache(current.clone(),vec![HashMap::from([(4,axis(1))])],&[1,2,3]),current);
    }
    #[test]
    fn old_settings_and_invalid_settings() {
        let s: WaveSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.model, "clap_int8");
        assert!(s.keep_models);
        assert!(s.validate().is_ok());
        let mut s = s;
        s.sound_weight = 101;
        assert!(s.validate().is_err());
    }
    #[test]
    fn sound_similarity_is_neutral_without_evidence_and_favors_liked_sound() {
        let mut a = vec![0.; 512];
        a[0] = 1.;
        let mut b = vec![0.; 512];
        b[1] = 1.;
        let t = SoundTaste::new(
            HashMap::from([(1, a.clone()), (2, a), (3, b)]),
            vec![1],
            vec![3],
            100,
        );
        assert!(t.factor(2) > t.factor(3));
        assert_eq!(t.factor(999), 1.0);
        assert_eq!(cosine(&vec![0.; 512], &vec![0.; 512]), None);
    }
    #[test]
    fn package_hash_and_length_are_both_required() {
        let path = std::env::temp_dir().join(format!("scdesk-model-test-{}", std::process::id()));
        std::fs::write(&path, b"good").unwrap();
        let f = PackageFile {
            id: "x".into(),
            file: "x".into(),
            bytes: 4,
            sha256: hex::encode(sha2::Sha256::digest(b"good")),
        };
        assert!(verify(&path, &f).is_ok());
        std::fs::write(&path, b"evil").unwrap();
        assert!(verify(&path, &f).is_err());
        let _ = std::fs::remove_file(path);
    }
    #[test]
    fn retention_deletes_only_other_weights() {
        let dir = std::env::temp_dir().join(format!("scdesk-retain-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ai = WaveAi::new(dir.clone());
        for f in files() {
            std::fs::write(dir.join(&f.file), b"fixture").unwrap();
        }
        std::fs::write(dir.join("unrelated"), b"keep").unwrap();
        ai.prune("clap_int8").unwrap();
        for f in files() {
            assert_eq!(
                dir.join(&f.file).exists(),
                f.id == "clap_int8" || f.id == "runtime"
            );
        }
        assert!(dir.join("unrelated").exists());
        for f in files() {
            let _ = std::fs::remove_file(dir.join(&f.file));
        }
        let _ = std::fs::remove_file(dir.join("unrelated"));
        let _ = std::fs::remove_dir(dir);
    }
}
