//! «Слух» of the wave: what a candidate sounds like, learned BEFORE it is played. The taste model already takes six
//! coarse numbers about a track's sound (audio_feat.rs), but only for tracks that were played, so a brand-new song
//! was judged by its name and tags alone. Here the runners-up of a batch (good candidates that were not chosen this
//! time) are listened to in the background: ~30 seconds around the middle, a few hundred KB, decoded in a fraction of a
//! second. The numbers are kept, and the next batches judge those songs by ear as well.
//!
//! It is meant to cost almost nothing: a few clips per batch, at most a dozen an hour, one at a time, on a thread
//! of the lowest priority, never while a game is in front or the microphone is in use. Transient failures may retry
//! after five minutes. Already downloaded playback bytes can teach the same model without another network request.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use crate::{api::soundcloud::{ScTrack, SoundCloud}, db::cache::Db};

/// HLS segments are about ten seconds: three of them cover a representative half-minute.
const SEGMENTS: usize = 3;
/// clips in one run, and in any hour
const PER_RUN: usize = 8;
#[cfg(test)]
const PER_HOUR: usize = 12;
/// a clip that takes longer than this (a slow link) is dropped
const CLIP_TIMEOUT: Duration = Duration::from_secs(25);
/// the pause between two clips: the machine is never kept busy
const BREATH: Duration = Duration::from_millis(1500);

static RUNNING: AtomicBool = AtomicBool::new(false);
static DONE: Mutex<VecDeque<Instant>> = Mutex::new(VecDeque::new());
static FAILED: Mutex<Option<HashMap<u64,Instant>>> = Mutex::new(None);

struct RunningGuard;
impl Drop for RunningGuard { fn drop(&mut self) { RUNNING.store(false, Ordering::SeqCst); } }

/// Whether another clip fits in the hour; counts it when it does.
fn allow(window: &mut VecDeque<Instant>, now: Instant, per_hour: usize) -> bool {
    while window.front().is_some_and(|t| now.duration_since(*t) > Duration::from_secs(3600)) {
        window.pop_front();
    }
    if window.len() >= per_hour {
        return false;
    }
    window.push_back(now);
    true
}

fn failed_before(id: u64) -> bool {
    let mut failed=FAILED.lock().unwrap_or_else(|e|e.into_inner());
    let failed=failed.get_or_insert_with(HashMap::new);
    failed.retain(|_,at|at.elapsed()<Duration::from_secs(300));
    failed.contains_key(&id)
}

fn remember_failure(id: u64) {
    let mut f = FAILED.lock().unwrap_or_else(|e| e.into_inner());
    let set = f.get_or_insert_with(HashMap::new);
    if set.len() > 5000 {
        set.clear();
    }
    set.insert(id,Instant::now());
}

pub fn clear_failures() { *FAILED.lock().unwrap_or_else(|p|p.into_inner()) = None; }

/// Also learn offline, local and public-catalog tracks from bytes the player already has.
/// Share the worker and hourly budget with network pre-analysis; never delay playback.
pub fn learn_cached(db: Db, id: u64, bytes: Arc<Vec<u8>>, settings: crate::wave_ai::WaveSettings, ai: Arc<crate::wave_ai::WaveAi>) {
    if crate::background_work::active()||!settings.background || settings.model == "basic" || !ai.ready(&settings.model) || crate::autopause::busy() { return; }
    let epoch = ai.generation.load(Ordering::SeqCst);
    let key = crate::wave_ai::cache_key(&settings.model);
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(3)).await;
        if crate::autopause::busy() || ai.generation.load(Ordering::SeqCst) != epoch { return; }
        // A DB failure must not trigger repeated expensive model loads.
        if !matches!(db.wave_embedding_has(key.clone(), id).await, Ok(false)) { return; }
        if RUNNING.swap(true, Ordering::SeqCst) { return; }
        let _running = RunningGuard;
        if !allow(&mut DONE.lock().unwrap_or_else(|p|p.into_inner()), Instant::now(), settings.clips_per_hour) { return; }
        let (dir,model) = (ai.dir.clone(),settings.model);
        let computed = tokio::task::spawn_blocking(move || at_low_priority(|| {
            let mut engine = crate::clap_audio::Engine::open(&dir,&model)?;
            engine.compute(&bytes)
        })).await;
        match computed {
            Ok(Ok(vector)) => {
                let _memory = ai.memory.lock().await;
                if ai.generation.load(Ordering::SeqCst) == epoch {
                    let _ = db.wave_embedding_put(key,id,vector).await;
                    ai.set_error(None);
                }
            },
            _ => tracing::debug!(track=id,"wave CLAP cached audio analysis failed"),
        }
    });
}

/// Runs `f` on this (blocking-pool) thread at the lowest priority, then puts the priority back.
#[cfg(windows)]
fn at_low_priority<T>(f: impl FnOnce() -> T) -> T {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_LOWEST, THREAD_PRIORITY_NORMAL};
    // SAFETY: the pseudo-handle of the current thread is always valid.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST) };
    let r = f();
    // SAFETY: as above.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_NORMAL) };
    r
}

#[cfg(not(windows))]
fn at_low_priority<T>(f: impl FnOnce() -> T) -> T {
    f()
}

/// Listens to up to `PER_RUN` of `candidates` (best first) in the background. Returns at once.
pub fn warm(sc: SoundCloud, db: Db, candidates: Vec<ScTrack>, settings: crate::wave_ai::WaveSettings, ai: Arc<crate::wave_ai::WaveAi>, embeddings: &HashSet<u64>) {
    if crate::background_work::active()||!settings.background || crate::autopause::busy() { return; }
    let neural = settings.model != "basic" && ai.ready(&settings.model);
    let key = crate::wave_ai::cache_key(&settings.model);
    let epoch = ai.generation.load(Ordering::SeqCst);
    let mut seen = HashSet::new();
    let todo: Vec<ScTrack> = candidates
        .into_iter()
        .filter(|t| seen.insert(t.id) && (crate::audio_feat::get(t.id).is_none() || neural && !embeddings.contains(&t.id)) && !failed_before(t.id) && t.is_fully_playable())
        .take(PER_RUN)
        .collect();
    if todo.is_empty() || RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let _running = RunningGuard;
        if crate::autopause::busy() || ai.generation.load(Ordering::SeqCst) != epoch { return; }
        let used = DONE.lock().unwrap_or_else(|p|p.into_inner()).iter().filter(|t|t.elapsed() <= Duration::from_secs(3600)).count();
        if used >= settings.clips_per_hour { return; }
        let mut engine = if neural {
            let (dir, id) = (ai.dir.clone(), settings.model.clone());
            let loaded = tokio::task::spawn_blocking(move || at_low_priority(|| crate::clap_audio::Engine::open(&dir, &id))).await;
            if ai.generation.load(Ordering::SeqCst) != epoch { return; }
            match loaded {
                Ok(Ok(engine)) => { ai.set_error(None); Some(engine) },
                other => { tracing::warn!(error=?other.err(), "wave CLAP could not load"); ai.set_error(Some("Анализ звучания недоступен. Используется базовый подбор; скачайте модель заново.".into())); None },
            }
        } else { None };
        let mut got = 0;
        for t in todo {
            // never in the way of a game or a call
            if crate::autopause::busy() || ai.generation.load(Ordering::SeqCst) != epoch {
                break;
            }
            if !allow(&mut DONE.lock().unwrap_or_else(|e| e.into_inner()), Instant::now(), settings.clips_per_hour) {
                break;
            }
            match tokio::time::timeout(CLIP_TIMEOUT, sc.download_clip(&t, SEGMENTS)).await {
                Ok(Ok(bytes)) => {
                    if crate::autopause::busy() || ai.generation.load(Ordering::SeqCst) != epoch { break; }
                    let running_engine = engine.take();
                    let computed = tokio::task::spawn_blocking(move || at_low_priority(|| {
                        let feat = crate::audio_feat::compute(&bytes);
                        let mut engine = running_engine;
                        let embedding = engine.as_mut().and_then(|e| match e.compute(&bytes) {
                            Ok(v) => Some(v), Err(error) => { tracing::debug!(%error, "wave CLAP clip failed"); None }
                        });
                        (feat, embedding, engine)
                    })).await;
                    let Ok((feat, embedding, next_engine)) = computed else { break; };
                    engine = next_engine;
                    let _memory = ai.memory.lock().await;
                    if ai.generation.load(Ordering::SeqCst) != epoch { break; }
                    if let Some(v) = embedding { let _ = db.wave_embedding_put(key.clone(), t.id, v).await; }
                    match feat {
                        Some(f) => {
                            crate::audio_feat::put(t.id, f);
                            let _ = db.audio_feat_put(t.id, f).await;
                            got += 1;
                        }
                        None => remember_failure(t.id),
                    }
                }
                _ => { if ai.generation.load(Ordering::SeqCst) == epoch { remember_failure(t.id); } },
            }
            tokio::time::sleep(BREATH).await;
        }
        if got > 0 {
            tracing::debug!(got, "wave ear: candidates listened to");
        }
        RUNNING.store(false, Ordering::SeqCst);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_more_than_the_allowed_clips_in_an_hour() {
        let mut w = VecDeque::new();
        let t0 = Instant::now();
        for _ in 0..PER_HOUR {
            assert!(allow(&mut w, t0, PER_HOUR));
        }
        assert!(!allow(&mut w, t0, PER_HOUR), "the thirteenth in the same hour");
        // an hour and a minute later the old ones have expired
        assert!(allow(&mut w, t0 + Duration::from_secs(3660), PER_HOUR));
    }

    #[test]
    fn a_track_that_failed_is_not_tried_again() {
        assert!(!failed_before(987_654_321));
        remember_failure(987_654_321);
        assert!(failed_before(987_654_321));
    }

    /// The real chain on a real clip (init + three segments of an AAC HLS stream, saved by hand):
    /// `CLIP=<file> cargo test real_clip -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_clip() {
        let Ok(path) = std::env::var("CLIP") else { return };
        let raw = std::fs::read(path).unwrap();
        let adts = crate::api::fmp4::to_adts(&raw).expect("the partial fMP4 unpacks");
        let started = Instant::now();
        let feat = at_low_priority(|| crate::audio_feat::compute(&adts));
        println!("raw {} bytes, adts {} bytes, features {:?} in {} ms", raw.len(), adts.len(), feat, started.elapsed().as_millis());
        assert!(feat.is_some(), "the clip is decoded");
    }

    #[test]
    fn the_work_runs_and_returns_its_result_at_low_priority() {
        assert_eq!(at_low_priority(|| 2 + 2), 4);
    }
}
