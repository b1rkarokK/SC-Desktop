//! "Скачать": a track saved as a plain audio file into Music\SC Desk.
//! Downloaded tracks also play from that file (offline, no stream quota).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::{
    error::{AppError, AppResult},
    models::TrackDto,
    state::AppState,
};

const KEY: &str = "downloads";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Download {
    pub track: TrackDto,
    pub path: String,
    /// unix seconds
    pub at: i64,
}

pub async fn list(state: &AppState) -> AppResult<Vec<Download>> {
    Ok(state.db.kv_get::<Vec<Download>>(KEY).await?.map(|(v, _)| v).unwrap_or_default())
}

async fn save_list(state: &AppState, list: &[Download]) -> AppResult<()> {
    state.db.kv_put(KEY, &list.to_vec()).await
}

/// Downloaded files that still exist (the user may have deleted some by hand).
pub async fn existing(state: &AppState) -> AppResult<Vec<Download>> {
    let _guard = state.downloads.files.lock().await;
    let all = list(state).await?;
    let kept: Vec<Download> = all.iter().filter(|d| Path::new(&d.path).is_file()).cloned().collect();
    if kept.len() != all.len() {
        save_list(state, &kept).await?;
    }
    Ok(kept)
}

/// Local file of a downloaded track, if any.
pub async fn file_of(state: &AppState, track_id: u64) -> Option<PathBuf> {
    let list = list(state).await.ok()?;
    let d = list.into_iter().find(|d| d.track.id == track_id)?;
    let p = PathBuf::from(d.path);
    p.is_file().then_some(p)
}

const DIR_KEY: &str = "downloads:dir";

fn default_folder(app: &AppHandle) -> AppResult<PathBuf> {
    let base = app.path().audio_dir().or_else(|_| app.path().download_dir()).map_err(|e| AppError::Other(e.to_string()))?;
    Ok(base.join("SC Desk"))
}

/// Where tracks are saved: the folder the user picked, or Music\SC Desk.
pub async fn folder(app: &AppHandle) -> AppResult<PathBuf> {
    let state = app.state::<AppState>();
    match state.db.kv_get::<String>(DIR_KEY).await? {
        Some((dir, _)) if !dir.is_empty() => Ok(PathBuf::from(dir)),
        _ => default_folder(app),
    }
}

/// Windows folder picker; returns the new folder (unchanged if cancelled).
pub async fn pick_folder(app: &AppHandle) -> AppResult<PathBuf> {
    use tauri_plugin_dialog::DialogExt;
    let current = folder(app).await?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut dialog = app.dialog().file().set_title(crate::lang::pick("Куда сохранять музыку", "Where to save music"));
    if current.is_dir() {
        dialog = dialog.set_directory(&current);
    }
    dialog.pick_folder(move |p| {
        let _ = tx.send(p.and_then(|p| p.into_path().ok()));
    });
    let Some(dir) = rx.await.ok().flatten() else { return Ok(current) };
    app.state::<AppState>().db.kv_put(DIR_KEY, &dir.to_string_lossy().into_owned()).await?;
    tracing::info!(dir = %dir.display(), "download folder changed");
    Ok(dir)
}

/// Windows-safe file name: no reserved characters, sane length.
fn file_name(t: &TrackDto, ext: &str) -> String {
    let raw = if t.artist.trim().is_empty() || t.title.to_lowercase().contains(&t.artist.to_lowercase()) {
        t.title.clone()
    } else {
        format!("{} - {}", t.artist, t.title)
    };
    let mut name: String = raw
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .collect();
    name = name.trim().trim_end_matches(['.', ' ']).to_owned();
    if name.chars().count() > 150 {
        name = name.chars().take(150).collect();
    }
    if name.is_empty() {
        name = t.id.to_string();
    }
    format!("{name}.{ext}")
}

fn extension(data: &[u8]) -> &'static str {
    if data.starts_with(b"fLaC") {"flac"}
    else if data.starts_with(b"RIFF") && data.get(8..12)==Some(b"WAVE") {"wav"}
    else if data.starts_with(b"OggS") {
        "ogg"
    } else if data.len() > 1 && data[0] == 0xff && data[1] & 0xf6 == 0xf0 {
        "aac"
    } else if data.len() > 8 && &data[4..8] == b"ftyp" {
        "m4a"
    } else {
        "mp3"
    }
}

pub async fn download(app: &AppHandle, state: &AppState, track: TrackDto) -> AppResult<Download> {
    if crate::catalog_core::is_external(track.id) {
        let (track,bytes)=crate::catalog::audio(state,track.id,true).await?;
        return store(app,state,track,&bytes).await;
    }
    let sc = state.sc()?;
    let full = sc.track(track.id).await?;
    let data = match Box::pin(sc.download_audio(&full)).await {
        Ok(d) => d,
        Err(AppError::NotFound | AppError::UnsupportedStream(_)) if crate::api::soundcloud::has_drm_stream(&full) => {
            return Err(AppError::Other("Этот трек SoundCloud отдаёт только с защитой (DRM): слушать в программе можно, скачать нельзя".into()))
        }
        Err(e) => return Err(e),
    };
    state.db.log_stream().await?;
    store(app, state, TrackDto::from(&full), &data).await
}

/// Writes audio already in hand to the folder and adds it to the list.
async fn store(app: &AppHandle, state: &AppState, track: TrackDto, data: &[u8]) -> AppResult<Download> {
    let dir = folder(app).await?;
    store_at(app, state, track, data, &dir).await
}

pub(crate) async fn store_at(_app: &AppHandle, state: &AppState, track: TrackDto, data: &[u8], dir: &Path) -> AppResult<Download> {
    use tokio::io::AsyncWriteExt;
    let _guard = state.downloads.files.lock().await;
    if data.is_empty() { return Err(AppError::Other("Получен пустой аудиофайл".into())); }
    let mut all = list(state).await?;
    if let Some(item) = all.iter().find(|d| d.track.id == track.id && Path::new(&d.path).is_file()) { return Ok(item.clone()); }
    if let Some(item) = crate::download_parts::recover_completed::<Download>(dir, track.id)?.filter(|d| d.track.id == track.id) {
        all.retain(|d| d.track.id != item.track.id);
        all.insert(0, item.clone());
        save_list(state, &all).await?;
        let _ = crate::download_parts::forget_completed(dir, item.track.id);
        return Ok(item);
    }
    tokio::fs::create_dir_all(&dir).await.map_err(|e| AppError::Other(format!("папка {}: {e}", dir.display())))?;
    let ext = extension(data);
    let base = file_name(&track, ext);
    let name = base.strip_suffix(&format!(".{ext}")).unwrap_or(&base);
    let mut path = dir.join(format!("{name} [{}].{ext}", track.id));
    let mut suffix = 1usize;
    while path.exists() {
        path = dir.join(format!("{name} [{}] ({suffix}).{ext}", track.id));
        suffix += 1;
    }
    let parts_dir = dir.join(".scdesk-parts");
    tokio::fs::create_dir_all(&parts_dir).await?;
    let temporary = parts_dir.join(format!("{}.finished.tmp", track.id));
    let mut file = tokio::fs::File::create(&temporary).await?;
    file.write_all(data).await?;
    file.flush().await?;
    file.sync_all().await?;
    drop(file);
    let item = Download {
        track,
        path: path.to_string_lossy().into_owned(),
        at: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0),
    };
    crate::download_parts::journal_completed(dir, item.track.id, &path, data, &item)?;
    tokio::fs::rename(&temporary, &path).await.map_err(|e| AppError::Other(format!("не удалось сохранить файл: {e}")))?;
    tracing::info!(track = item.track.id, bytes = data.len(), "track downloaded");
    all.retain(|d| d.track.id != item.track.id);
    all.insert(0, item.clone());
    if let Err(e) = save_list(state, &all).await {
        let _ = tokio::fs::remove_file(&path).await;
        return Err(e);
    }
    let _ = crate::download_parts::forget_completed(dir, item.track.id);
    Ok(item)
}

pub(crate) async fn recover_completed(state: &AppState, dir: &Path, id: u64) -> AppResult<bool> {
    let _guard = state.downloads.files.lock().await;
    let Some(item) = crate::download_parts::recover_completed::<Download>(dir, id)? else { return Ok(false) };
    if item.track.id != id { return Ok(false); }
    let mut all = list(state).await?;
    all.retain(|d| d.track.id != id);
    all.insert(0, item);
    save_list(state, &all).await?;
    let _ = crate::download_parts::forget_completed(dir, id);
    Ok(true)
}

/// «Лайки без интернета» is on (Settings → Скачанные треки).
pub fn offline_likes_on(state: &AppState) -> bool {
    state.config.get().ui["offlineLikes"] == serde_json::Value::Bool(true)
}

/// A liked track that just played is kept from the audio already downloaded for playing: no extra traffic.
pub async fn keep_if_liked(app: &AppHandle, track: &TrackDto, data: &[u8]) {
    let state = app.state::<AppState>();
    if crate::catalog_core::is_external(track.id) && !state.db.catalog_track(track.id).await.ok().flatten().is_some_and(|t|t.capabilities.download_original) {return;}
    if !offline_likes_on(&state) || file_of(&state, track.id).await.is_some() {
        return;
    }
    if !state.db.likes_ids().await.is_ok_and(|ids| ids.contains(&track.id)) {
        return;
    }
    if crate::download_queue::list(&state).await.is_ok_and(|jobs| jobs.iter().any(|j| j.id == track.id && matches!(j.status, crate::download_jobs::Status::Paused | crate::download_jobs::Status::Removing))) {
        return;
    }
    match store(app, &state, track.clone(), data).await {
        Ok(_) => {
            tracing::info!(track = track.id, "liked track kept for offline from the playing audio");
            let _ = tauri::Emitter::emit(app, "downloads:changed", ());
        }
        Err(e) => tracing::warn!(error = %e, "keeping a liked track failed"),
    }
}

/// While «Лайки без интернета» is on: the liked tracks not saved yet are downloaded one by one, slowly
/// (one every half a minute, newest likes first), and never past a share of the daily stream limit.
pub fn start_offline_likes(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(90)).await;
        loop {
            let wait = match fill_one(&app).await {
                Ok(true) => 30,
                Ok(false) => 600,
                Err(e) => {
                    tracing::debug!(error = %e, "offline likes: download failed, later");
                    300
                }
            };
            tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
        }
    });
}

/// liked tracks that could not be saved in this run of the app
static SKIP: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());

/// One missing liked track downloaded; false: nothing to do now.
async fn fill_one(app: &AppHandle) -> AppResult<bool> {
    /// the player keeps its own limit at 14 500 a day: the background takes no more than a fifth of it
    const SHARE: u32 = 3_000;
    let state = app.state::<AppState>();
    if !offline_likes_on(&state) || state.db.streams_last_24h().await? >= SHARE {
        return Ok(false);
    }
    let jobs = crate::download_queue::list(&state).await?;
    if jobs.iter().any(|j| matches!(j.status, crate::download_jobs::Status::Queued | crate::download_jobs::Status::Downloading)) {
        return Ok(false);
    }
    let have: std::collections::HashSet<u64> = list(&state).await?.into_iter().filter(|d| Path::new(&d.path).is_file()).map(|d| d.track.id).collect();
    let liked = state.db.liked_full(5_000).await?;
    let failed = SKIP.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let Some(next) = liked.iter().find(|t| !have.contains(&t.id) && !failed.contains(&t.id) && !jobs.iter().any(|j| j.id == t.id) && t.is_fully_playable()) else { return Ok(false) };
    if recover_completed(&state, &folder(app).await?, next.id).await? {
        let _ = tauri::Emitter::emit(app, "downloads:changed", ());
        return Ok(true);
    }
    match download(app, &state, TrackDto::from(next)).await {
        Ok(_) => {
            let _ = tauri::Emitter::emit(app, "downloads:changed", ());
            Ok(true)
        }
        // this one cannot be saved (DRM, removed …): the next one, this one again after a restart
        Err(e) if e.is_track_specific() => {
            tracing::info!(track = next.id, error = %e, "offline likes: track skipped");
            SKIP.lock().unwrap_or_else(|e| e.into_inner()).push(next.id);
            Ok(true)
        }
        Err(e) => Err(e),
    }
}

/// Removes from the list and deletes the file (it is ours: we wrote it).
pub async fn remove(state: &AppState, track_id: u64) -> AppResult<()> {
    let _guard = state.downloads.files.lock().await;
    let mut all = list(state).await?;
    if let Some(d) = all.iter().find(|d| d.track.id == track_id) {
        match tokio::fs::remove_file(&d.path).await {
            Ok(()) => (), Err(e) if e.kind() == std::io::ErrorKind::NotFound => (), Err(e) => return Err(e.into()),
        }
    }
    all.retain(|d| d.track.id != track_id);
    save_list(state, &all).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(artist: &str, title: &str) -> TrackDto {
        TrackDto {
            id: 7,
            title: title.into(),
            artist: artist.into(),
            user_id: 1,
            duration_ms: 0,
            artwork_url: None,
            permalink_url: None,
            genre: None, origin: None, quality: None,
        }
    }

    #[test]
    fn safe_names() {
        assert_eq!(file_name(&t("dekma", "в узел"), "mp3"), "dekma - в узел.mp3");
        assert_eq!(file_name(&t("a", "x/y: z?"), "mp3"), "a - x_y_ z_.mp3");
        assert_eq!(file_name(&t("dekma", "dekma - tentacles"), "m4a"), "dekma - tentacles.m4a");
        assert_eq!(file_name(&t("", "..."), "mp3"), "7.mp3");
    }
}
