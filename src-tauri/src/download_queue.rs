//! One persistent offline queue; only the worker owns media transfers and partial-file removal.
use std::{path::Path, sync::atomic::{AtomicBool, Ordering}};
use tauri::{AppHandle, Emitter, Manager as _};
use tokio::sync::{watch, Mutex, OnceCell};
use crate::{download_jobs::{Job, Status}, download_parts::Progress, error::{AppError, AppResult}, models::TrackDto, state::AppState};

pub type DownloadJob = Job<TrackDto>;
const KEY: &str = "downloads:queue:v1";
const MAX_JOBS: usize = 5000;

pub struct Manager {
    jobs: OnceCell<Mutex<Vec<DownloadJob>>>,
    pub files: Mutex<()>,
    changed: watch::Sender<u64>,
    running: AtomicBool,
}
impl Manager {
    pub fn new() -> Self {
        Self { jobs: OnceCell::new(), files: Mutex::new(()), changed: watch::channel(0).0, running: AtomicBool::new(false) }
    }
    async fn jobs(&self, state: &AppState) -> AppResult<&Mutex<Vec<DownloadJob>>> {
        self.jobs.get_or_try_init(|| async {
            let mut jobs = state.db.kv_get::<Vec<DownloadJob>>(KEY).await?.map(|(v, _)| v).unwrap_or_default();
            crate::download_jobs::restore(&mut jobs);
            state.db.kv_put(KEY, &jobs).await?;
            Ok(Mutex::new(jobs))
        }).await
    }
    fn wake(&self) { self.changed.send_modify(|v| *v = v.wrapping_add(1)); }
}

pub async fn list(state: &AppState) -> AppResult<Vec<DownloadJob>> {
    Ok(state.downloads.jobs(state).await?.lock().await.clone())
}

pub async fn enqueue(app: &AppHandle, tracks: Vec<TrackDto>) -> AppResult<usize> {
    let state = app.state::<AppState>();
    let directory = crate::downloads::folder(app).await?.to_string_lossy().into_owned();
    let have: std::collections::HashSet<u64> = crate::downloads::list(&state).await?.into_iter()
        .filter(|d| Path::new(&d.path).is_file()).map(|d| d.track.id).collect();
    let pending = tracks.into_iter().filter(|t| t.id > 0 && !have.contains(&t.id));
    let mut guard = state.downloads.jobs(&state).await?.lock().await;
    let mut jobs = guard.clone();
    let mut added = 0;
    for track in pending {
        if let Some(job) = jobs.iter_mut().find(|j| j.id == track.id) {
            if matches!(job.status, Status::Failed | Status::Paused) { job.status = Status::Queued; job.error = None; added += 1; }
        } else {
            if jobs.len() >= MAX_JOBS { return Err(AppError::Other("Очередь скачивания заполнена (5000 треков)".into())); }
            jobs.push(Job { id: track.id, track, directory: directory.clone(), status: Status::Queued,
                progress: Progress::default(), error: None });
            added += 1;
        }
    }
    state.db.kv_put(KEY, &jobs).await?;
    *guard = jobs;
    let _ = app.emit("downloads:queue", &*guard);
    drop(guard);
    state.downloads.wake();
    start(app);
    Ok(added)
}

pub async fn action(app: &AppHandle, id: Option<u64>, operation: &str) -> AppResult<()> {
    let state = app.state::<AppState>();
    let mut guard = state.downloads.jobs(&state).await?.lock().await;
    let mut jobs = guard.clone();
    crate::download_jobs::action(&mut jobs, id, operation).map_err(|s| AppError::Config(s.into()))?;
    state.db.kv_put(KEY, &jobs).await?;
    *guard = jobs;
    let _ = app.emit("downloads:queue", &*guard);
    drop(guard);
    state.downloads.wake();
    start(app);
    Ok(())
}

pub fn start(app: &AppHandle) {
    if app.state::<AppState>().downloads.running.swap(true, Ordering::SeqCst) { return; }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        struct Reset(AppHandle);
        impl Drop for Reset {
            fn drop(&mut self) { self.0.state::<AppState>().downloads.running.store(false, Ordering::SeqCst); }
        }
        let reset = Reset(app.clone());
        if let Err(e) = worker(&app).await {
            tracing::error!(kind = e.kind(), "offline queue stopped");
            let state = app.state::<AppState>();
            if let Some(jobs) = state.downloads.jobs.get() {
                let mut jobs = jobs.lock().await;
                for j in jobs.iter_mut().filter(|j| j.status == Status::Downloading) {
                    j.status = Status::Failed; j.error = Some(e.to_string());
                }
                let _ = state.db.kv_put(KEY, &*jobs).await;
                drop(reset);
                let _ = app.emit("downloads:queue", &*jobs);
            }
        }
    });
}

async fn worker(app: &AppHandle) -> AppResult<()> {
    let state = app.state::<AppState>();
    let mut wake = state.downloads.changed.subscribe();
    {
        let mut jobs = state.downloads.jobs(&state).await?.lock().await;
        for j in jobs.iter_mut().filter(|j| j.status == Status::Downloading) { j.status = Status::Paused; }
        state.db.kv_put(KEY, &*jobs).await?;
    }
    loop {
        let selected = {
            let mut jobs = state.downloads.jobs(&state).await?.lock().await;
            wake.borrow_and_update();
            let index = jobs.iter().position(|j| j.status == Status::Removing)
                .or_else(|| jobs.iter().position(|j| j.status == Status::Queued));
            if let Some(index) = index {
                if jobs[index].status == Status::Queued { jobs[index].status = Status::Downloading; }
                state.db.kv_put(KEY, &*jobs).await?;
                let _ = app.emit("downloads:queue", &*jobs);
                Some(jobs[index].clone())
            } else { None }
        };
        let Some(job) = selected else { if wake.changed().await.is_err() { return Ok(()); } continue };
        if job.status == Status::Removing {
            let result = async {
                crate::downloads::recover_completed(&state, Path::new(&job.directory), job.id).await?;
                crate::download_parts::discard(Path::new(&job.directory), job.id).map_err(AppError::from)
            }.await;
            finish(app, &state, &job, result.map(|_| None)).await?;
            continue;
        }
        let (progress_tx, mut progress_rx) = watch::channel(job.progress.clone());
        let download = async {
            if crate::downloads::file_of(&state, job.id).await.is_some() { return Ok(None); }
            if crate::downloads::recover_completed(&state, Path::new(&job.directory), job.id).await? { return Ok(None); }
            for attempt in 0..3u32 {
                let result = async {
                    if crate::catalog_core::is_external(job.id) {
                        let (track,bytes)=crate::catalog::audio_progress(&state,job.id,true,Some(&progress_tx)).await?;
                        return Ok(Some((track,bytes)));
                    }
                    let sc = state.sc()?;
                    let full = sc.track(job.id).await?;
                    let bytes = sc.download_audio_parts(&full, Path::new(&job.directory), &progress_tx).await?;
                    state.db.log_stream().await?;
                    Ok::<_, AppError>(Some((TrackDto::from(&full), bytes)))
                }.await;
                match &result {
                    Err(AppError::Network(_) | AppError::Http(500..=599)) if attempt < 2 => {
                        tokio::time::sleep(std::time::Duration::from_secs(2u64 << attempt)).await;
                    }
                    _ => return result,
                }
            }
            unreachable!()
        };
        let mut download = Box::pin(download);
        let outcome = loop {
            tokio::select! { biased;
                _ = wake.changed() => {
                    let jobs = state.downloads.jobs(&state).await?.lock().await;
                    if !jobs.iter().any(|j| j.id == job.id && j.status == Status::Downloading) { break None; }
                }
                changed = progress_rx.changed() => {
                    if changed.is_ok() {
                        let progress = progress_rx.borrow_and_update().clone();
                        let mut jobs = state.downloads.jobs(&state).await?.lock().await;
                        if let Some(j) = jobs.iter_mut().find(|j| j.id == job.id && j.status == Status::Downloading) { j.progress = progress; }
                        let _ = app.emit("downloads:queue", &*jobs);
                    }
                }
                result = &mut download => break Some(result),
            }
        };
        // Dropping the transfer future stops the in-flight HTTP request before any partial cleanup.
        drop(download);
        if let Some(result) = outcome { finish(app, &state, &job, result).await?; }
        else {
            let mut jobs = state.downloads.jobs(&state).await?.lock().await;
            if let Some(j) = jobs.iter_mut().find(|j| j.id == job.id && j.status == Status::Downloading) { j.status = Status::Queued; }
            state.db.kv_put(KEY, &*jobs).await?;
            let _ = app.emit("downloads:queue", &*jobs);
        }
    }
}

async fn finish(app: &AppHandle, state: &AppState, job: &DownloadJob,
    result: AppResult<Option<(TrackDto, Vec<u8>)>>) -> AppResult<()> {
    let mut jobs = state.downloads.jobs(state).await?.lock().await;
    let Some(index) = jobs.iter().position(|j| j.id == job.id && j.status == job.status) else { return Ok(()) };
    let result = match result {
        Ok(Some((track, bytes))) => crate::downloads::store_at(app, state, track, &bytes, Path::new(&job.directory)).await.map(|_| ()),
        Ok(None) => Ok(()), Err(e) => Err(e),
    };
    match result {
        Ok(()) => {
            if let Err(e) = crate::download_parts::discard(Path::new(&job.directory), job.id) {
                tracing::warn!(error = %e, track = job.id, "partial download cleanup failed");
            }
            jobs.remove(index);
            let _ = app.emit("downloads:changed", ());
        }
        Err(e) => {
            tracing::warn!(kind = e.kind(), track = job.id, "offline download failed");
            jobs[index].status = Status::Failed;
            jobs[index].error = Some(e.to_string());
        }
    }
    state.db.kv_put(KEY, &*jobs).await?;
    let _ = app.emit("downloads:queue", &*jobs);
    Ok(())
}
