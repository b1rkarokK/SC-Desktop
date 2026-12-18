//! Tauri IPC surface. Every command returns `Result<_, AppError>`; the error
//! serialises to `{ kind, message }` and is shown in the UI — never a panic.

use std::{
    sync::{atomic::Ordering, Arc},
    time::Instant,
};

use serde::{de::DeserializeOwned, Serialize};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;
use url::Url;

use crate::{
    api::{
        genius,
        lyrics::{self, Query},
        proxy,
        soundcloud::{SoundCloud, UserSection},
    },
    config::{AppConfig, DiscordConfig, EqConfig, NetMode},
    db::cache::now,
    error::{AppError, AppResult},
    models::{
        ArtistSection, AuthStatus, DislikedArtist, LibraryCounts, LyricsDto, NetCheck, PlaylistDto, PlaylistPage,
        SearchAll, SearchPage, TrackDto, TrackPage, UserDto, WaveInfo,
    },
    net::{HttpClient, Profile},
    player::{Player, QueueSource, RepeatMode, Snapshot},
    secrets::{self, Credentials},
    state::AppState,
    wave,
};

type Cmd<T> = AppResult<T>;

/// "Not found" lyrics are re-checked after 3 days.
const LYRICS_NEGATIVE_TTL: i64 = 3 * 86_400;
/// Library lists (liked playlists, followings) are refreshed after 6 h.
const LIBRARY_TTL: i64 = 6 * 3600;

// ------------------------------------------------------------------ auth

pub fn auth_status_of(state: &AppState) -> AuthStatus {
    let me = state.me();
    AuthStatus {
        has_credentials: state.credentials().is_some(),
        username: me.as_ref().map(|m| m.username.clone()),
        user_id: me.as_ref().map(|m| m.id),
        avatar_url: me.and_then(|m| m.avatar_url),
    }
}

#[tauri::command]
pub fn auth_status(state: State<'_, AppState>) -> AuthStatus {
    auth_status_of(&state)
}

/// Checks the token against `/me`.
#[tauri::command]
pub async fn auth_verify(state: State<'_, AppState>) -> Cmd<AuthStatus> {
    state.current_user().await?;
    Ok(auth_status_of(&state))
}

#[tauri::command]
pub async fn auth_save(app: AppHandle, state: State<'_, AppState>, client_id: String, oauth_token: String) -> Cmd<AuthStatus> {
    let client_id = client_id.trim().to_owned();
    // people paste the whole header value
    let oauth_token = oauth_token.trim().trim_start_matches("OAuth ").trim().to_owned();
    if oauth_token.is_empty() {
        return Err(AppError::Config("укажите oauth_token".into()));
    }
    // the public client_id can be read from soundcloud.com by the app itself: only the token is a must
    let client_id = if client_id.is_empty() {
        crate::api::soundcloud::discover_client_id(&state.http())
            .await
            .map_err(|_| AppError::Config("не удалось определить client_id само, введите его вручную".into()))?
    } else {
        client_id
    };
    // the playback account stays when the main one is changed
    let stream_token = state.credentials().and_then(|c| c.stream_token);
    let creds = Credentials { client_id, oauth_token, genius_token: None, stream_token };
    let me = SoundCloud::new(state.http(), &creds).me().await?;
    let to_save = creds.clone();
    tauri::async_runtime::spawn_blocking(move || secrets::save(&to_save))
        .await
        .map_err(|e| AppError::Keyring(e.to_string()))??;
    state.set_credentials(Some(creds));
    tracing::info!(user = %me.username, "credentials saved");
    state.set_me(me);
    {
        let app = app.clone();
        tauri::async_runtime::spawn(async move { crate::sync::start_account_services(&app).await });
    }
    Ok(auth_status_of(&state))
}

/// The playback account: the name of the account whose token gets the audio (None = the main one plays).
#[tauri::command]
pub async fn stream_token_state(state: State<'_, AppState>) -> Cmd<Option<String>> {
    if state.credentials().and_then(|c| c.stream_token).is_none() {
        return Ok(None);
    }
    let second = state.sc_second().ok_or(AppError::NotAuthorized)?;
    Ok(Some(second.me().await?.username))
}

/// Saves the token of the playback account after checking it; returns that account's name.
#[tauri::command]
pub async fn stream_token_save(state: State<'_, AppState>, token: String) -> Cmd<String> {
    let token = token.trim().trim_start_matches("OAuth ").trim().to_owned();
    if token.is_empty() {
        return Err(AppError::Config("укажите oauth_token второго аккаунта".into()));
    }
    let mut creds = state.credentials().ok_or(AppError::NotAuthorized)?;
    let probe = Credentials { client_id: creds.client_id.clone(), oauth_token: token.clone(), genius_token: None, stream_token: None };
    let me = SoundCloud::new(state.http(), &probe).without_renewal().me().await?;
    creds.stream_token = Some(token);
    let to_save = creds.clone();
    tauri::async_runtime::spawn_blocking(move || secrets::save(&to_save))
        .await
        .map_err(|e| AppError::Keyring(e.to_string()))??;
    let main = state.current_user().await.ok();
    state.set_credentials(Some(creds));
    if let Some(m) = main {
        state.set_me(m);
    }
    tracing::info!(user = %me.username, "playback account set");
    Ok(me.username)
}

#[tauri::command]
pub async fn stream_token_clear(state: State<'_, AppState>) -> Cmd<()> {
    let Some(mut creds) = state.credentials() else { return Ok(()) };
    creds.stream_token = None;
    let to_save = creds.clone();
    tauri::async_runtime::spawn_blocking(move || secrets::save(&to_save))
        .await
        .map_err(|e| AppError::Keyring(e.to_string()))??;
    let main = state.current_user().await.ok();
    state.set_credentials(Some(creds));
    if let Some(m) = main {
        state.set_me(m);
    }
    Ok(())
}

/// Opens the soundcloud.com sign-in window; result arrives as `auth:changed`.
/// Must be async: creating a webview window from a sync command deadlocks on
/// Windows (the window stays white).
#[tauri::command]
pub async fn auth_login(app: AppHandle) -> Cmd<()> {
    crate::login::open(&app)
}

#[tauri::command]
pub async fn auth_clear(state: State<'_, AppState>) -> Cmd<()> {
    tauri::async_runtime::spawn_blocking(secrets::clear)
        .await
        .map_err(|e| AppError::Keyring(e.to_string()))??;
    state.set_credentials(None);
    Ok(())
}

// --------------------------------------------------------------- library

#[tauri::command]
pub async fn likes_sync(app: AppHandle, state: State<'_, AppState>) -> Cmd<u64> {
    if state.likes_syncing.swap(true, Ordering::AcqRel) {
        return Err(AppError::Other("Синхронизация уже идёт".into()));
    }
    let result = sync_likes(&app, &state).await;
    state.likes_syncing.store(false, Ordering::Release);
    let n = result?;
    tracing::info!(count = n, "likes synced");
    Ok(n)
}

/// The likes are in the user's own order (dragged): a sync keeps it.
const LIKES_CUSTOM: &str = "likes:custom_order";

/// A liked track dragged to another place. SoundCloud keeps likes by date only: the order lives in the app.
#[tauri::command]
pub async fn likes_move(state: State<'_, AppState>, from: usize, to: usize) -> Cmd<()> {
    state.db.likes_move(from, to).await?;
    state.db.kv_put(LIKES_CUSTOM, &true).await
}

pub async fn sync_likes(app: &AppHandle, state: &AppState) -> AppResult<u64> {
    let me = state.current_user().await?;
    let progress_app = app.clone();
    let items = state
        .sc()?
        .likes_all(me.id, move |n| {
            let _ = progress_app.emit("likes:progress", n);
        })
        .await?;
    let mut ids: Vec<(u64, String)> = items.iter().map(|(t, at)| (t.id, at.clone())).collect();
    // the user put the likes in an order of their own: kept; likes new on SoundCloud go on top
    if state.db.kv_get::<bool>(LIKES_CUSTOM).await?.is_some() {
        let local = state.db.likes_order().await?;
        let mut rest: std::collections::HashMap<u64, String> = ids.iter().cloned().collect();
        let fresh: Vec<(u64, String)> = ids.iter().filter(|(id, _)| !local.contains(id)).cloned().collect();
        for (id, _) in &fresh {
            rest.remove(id);
        }
        let kept: Vec<(u64, String)> = local.into_iter().filter_map(|id| rest.remove(&id).map(|at| (id, at))).collect();
        ids = fresh.into_iter().chain(kept).collect();
    }
    // likes of «Мои файлы» are not on SoundCloud: a sync keeps them
    let local_likes: Vec<u64> = state.db.likes_order().await?.into_iter().filter(|id| crate::local::is_local(*id)).collect();
    state.db.upsert_tracks(items.into_iter().map(|(t, _)| t).collect()).await?;
    state.db.replace_likes(ids).await?;
    for id in local_likes.into_iter().rev() {
        state.db.like_add(id).await?;
    }
    for (id, liked) in pending_likes(state).await? {
        if liked {
            state.db.like_add(id).await?;
        } else {
            state.db.like_remove(id).await?;
        }
    }
    state.db.likes_count().await
}

/// Background: likes made on the website show up without pressing "Синхронизировать".
/// Every 3 min the first page is compared with the cache; a full sync runs only on change.
/// Tracks referenced by likes / history without their metadata get it back.
async fn heal_orphan_tracks(state: &AppState) {
    let Ok(ids) = state.db.orphan_track_ids().await else { return };
    if ids.is_empty() || state.credentials().is_none() {
        return;
    }
    let result = async {
        let tracks = state.sc()?.tracks_by_ids(&ids).await?;
        let n = tracks.len();
        state.db.upsert_tracks(tracks).await?;
        AppResult::Ok(n)
    }
    .await;
    match result {
        Ok(n) => tracing::info!(missing = ids.len(), restored = n, "track metadata restored"),
        Err(e) => tracing::warn!(error = %e, "restoring track metadata failed"),
    }
}

pub fn start_likes_watch(app: &AppHandle) {
    use tauri::Manager;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
        heal_orphan_tracks(&app.state::<AppState>()).await;
        // pauses between retries of queued likes, growing while SoundCloud refuses
        const BACKOFF: [u64; 5] = [60, 120, 300, 600, 900];
        let mut fails = 0usize;
        loop {
            let state = app.state::<AppState>();
            // while a captcha waits for the user, quiet retries would only annoy DataDome
            let queued = if state.credentials().is_some() && !crate::bridge::captcha_waiting() {
                flush_pending_likes(&app, &state, true).await.unwrap_or(1) + flush_pending_follows(&app, &state, true).await.unwrap_or(1)
            } else {
                pending_likes(&state).await.map(|v| v.len()).unwrap_or(0) + pending_follows(&state).await.map(|v| v.len()).unwrap_or(0)
            };
            // while likes are queued the server list legitimately differs from ours
            let likes_queued = !pending_likes(&state).await.unwrap_or_default().is_empty();
            if !likes_queued && state.credentials().is_some() && !state.likes_syncing.load(Ordering::Acquire) {
                let changed = async {
                    let me = state.current_user().await?;
                    let remote = state.sc()?.likes_first_ids(me.id).await?;
                    let local: Vec<u64> = state.db.likes_page(0, remote.len() as u32).await?.iter().map(|t| t.id).collect();
                    AppResult::Ok(remote != local)
                }
                .await;
                match changed {
                    Ok(true) => {
                        state.likes_syncing.store(true, Ordering::Release);
                        let r = sync_likes(&app, &state).await;
                        state.likes_syncing.store(false, Ordering::Release);
                        match r {
                            Ok(n) => {
                                tracing::info!(count = n, "likes changed on SoundCloud, synced");
                                let _ = app.emit("likes:changed", n);
                            }
                            Err(e) => tracing::debug!(error = %e, "background likes sync failed"),
                        }
                    }
                    Ok(false) => {}
                    Err(e) => tracing::debug!(error = %e, "likes check failed"),
                }
            }
            let pause = if queued > 0 {
                fails += 1;
                BACKOFF[(fails - 1).min(BACKOFF.len() - 1)]
            } else {
                fails = 0;
                180
            };
            tokio::time::sleep(std::time::Duration::from_secs(pause)).await;
        }
    });
}

#[tauri::command]
pub async fn likes_count(state: State<'_, AppState>) -> Cmd<u64> {
    state.db.likes_count().await
}

#[tauri::command]
pub async fn likes_page(state: State<'_, AppState>, offset: u32, limit: u32) -> Cmd<Vec<TrackDto>> {
    state.db.likes_page(offset, limit.min(500)).await
}

#[tauri::command]
pub async fn likes_ids(state: State<'_, AppState>) -> Cmd<Vec<u64>> {
    Ok(state.db.likes_ids().await?.into_iter().collect())
}

/// Sends a write request through the browser bridge; "not found" on removal is fine.
async fn sc_write(app: &AppHandle, state: &AppState, req: (&'static str, Url), removing: bool) -> AppResult<()> {
    sc_write_body(app, state, req, None, removing).await
}

/// Queueable write (like, follow): a captcha is never popped up for it.
async fn sc_write_quiet(app: &AppHandle, state: &AppState, req: (&'static str, Url), removing: bool) -> AppResult<()> {
    if crate::bridge::captcha_waiting() {
        // it would only meet the same captcha: straight to the queue
        return write_result(crate::bridge::CAPTCHA, removing);
    }
    let sc = state.sc()?;
    let status = crate::bridge::send_quiet(app, req.0, &req.1, sc.auth_header()).await?;
    write_result(status, removing)
}

async fn sc_write_body(
    app: &AppHandle,
    state: &AppState,
    req: (&'static str, Url),
    body: Option<String>,
    removing: bool,
) -> AppResult<()> {
    let sc = state.sc()?;
    let status = crate::bridge::send(app, req.0, &req.1, sc.auth_header(), body.as_deref()).await?;
    write_result(status, removing)
}

fn write_result(status: u16, removing: bool) -> AppResult<()> {
    match status {
        200..=299 => Ok(()),
        404 if removing => Ok(()),
        0 => Err(AppError::Other("Нет связи с SoundCloud".into())),
        crate::bridge::BLOCKED => Err(AppError::Other("SoundCloud временно ограничил доступ".into())),
        crate::bridge::CAPTCHA => Err(AppError::Other("SoundCloud просит пройти проверку".into())),
        s => Err(AppError::from_status(reqwest::StatusCode::from_u16(s).unwrap_or(reqwest::StatusCode::BAD_GATEWAY))),
    }
}

const PENDING_LIKES: &str = "pending:likes";

async fn pending_likes(state: &AppState) -> AppResult<Vec<(u64, bool)>> {
    Ok(state.db.kv_get::<Vec<(u64, bool)>>(PENDING_LIKES).await?.map(|(v, _)| v).unwrap_or_default())
}

/// `quiet`: no captcha pops up (the like waits in the queue instead).
async fn send_like(app: &AppHandle, state: &AppState, track_id: u64, liked: bool, quiet: bool) -> AppResult<()> {
    let me = state.current_user().await?;
    let req = state.sc()?.like_request(me.id, track_id, liked)?;
    if quiet {
        sc_write_quiet(app, state, req, !liked).await
    } else {
        sc_write(app, state, req, !liked).await
    }
}

/// Like / unlike: applied locally at once, sent to SoundCloud right away or,
/// if SoundCloud refuses for now (anti-bot block, no network), queued and
/// retried in the background until it goes through. The user never waits.
#[tauri::command]
pub async fn like_set(app: AppHandle, state: State<'_, AppState>, track: TrackDto, liked: bool) -> Cmd<()> {
    like_one(&app, &state, track, liked).await
}

static LIKE_MANY_STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// «Лайкнуть всё» on a playlist: all of it in one go, from the last song to the first, so that the likes list shows
/// the songs in the playlist's order (it lists the newest like first). `likes:bulk` {done,total} while it runs.
#[tauri::command]
pub async fn likes_many(app: AppHandle, state: State<'_, AppState>, tracks: Vec<TrackDto>) -> Cmd<usize> {
    use std::sync::atomic::Ordering::Relaxed;
    LIKE_MANY_STOP.store(false, Relaxed);
    let total = tracks.len();
    let mut done = 0;
    for track in tracks.into_iter().rev() {
        if LIKE_MANY_STOP.load(Relaxed) {
            break;
        }
        like_one(&app, &state, track, true).await?;
        done += 1;
        if done % 5 == 0 || done == total {
            let _ = app.emit("likes:bulk", serde_json::json!({ "done": done, "total": total }));
        }
    }
    Ok(done)
}

#[tauri::command]
pub fn likes_many_stop() {
    LIKE_MANY_STOP.store(true, std::sync::atomic::Ordering::Relaxed);
}

async fn like_one(app: &AppHandle, state: &AppState, track: TrackDto, liked: bool) -> Cmd<()> {
    let app = app.clone();
    if crate::catalog_core::is_external(track.id) {
        if state.db.catalog_track(track.id).await?.is_none() {return Err(AppError::NotFound);}
        if liked {state.db.like_add(track.id).await?;}else{state.db.like_remove(track.id).await?;}
        let _=app.emit("like:set",serde_json::json!({"id":track.id,"liked":liked}));
        return Ok(());
    }
    if liked {
        if state.db.tracks_by_ids(vec![track.id]).await?.is_empty() {
            // a private or just uploaded track of your own may not open by id: the like still goes to SoundCloud
            match state.sc()?.track(track.id).await {
                Ok(full) => state.db.upsert_tracks(vec![full]).await?,
                Err(e @ (AppError::AuthExpired | AppError::NotAuthorized)) => return Err(e),
                Err(e) => tracing::info!(error = %e, track = track.id, "track card not fetched for a like"),
            }
        }
        state.db.like_add(track.id).await?;
    } else {
        state.db.like_remove(track.id).await?;
    }
    // the mini player is another window: it learns of the like from this
    let _ = app.emit("like:set", serde_json::json!({ "id": track.id, "liked": liked }));

    let mut pending = pending_likes(state).await?;
    let was_pending = pending.iter().any(|(id, _)| *id == track.id);
    pending.retain(|(id, _)| *id != track.id);
    state.db.kv_put(PENDING_LIKES, &pending).await?;
    match send_like(&app, state, track.id, liked, true).await {
        Ok(()) => {
            if was_pending {
                let _ = app.emit("likes:queue", ());
            }
            Ok(())
        }
        Err(e @ (AppError::AuthExpired | AppError::NotAuthorized)) => Err(e),
        Err(e) => {
            tracing::info!(error = %e, track = track.id, liked, "like queued");
            // undoing a like that never reached SoundCloud: nothing to send
            if !(was_pending && !liked) {
                pending.push((track.id, liked));
                state.db.kv_put(PENDING_LIKES, &pending).await?;
            }
            let _ = app.emit("likes:queue", ());
            Ok(())
        }
    }
}

#[derive(serde::Serialize)]
pub struct PendingLike {
    pub track: TrackDto,
    pub liked: bool,
}

/// Likes / unlikes not yet accepted by SoundCloud (shown in Профиль → В очереди).
#[tauri::command]
pub async fn likes_pending(state: State<'_, AppState>) -> Cmd<Vec<PendingLike>> {
    let pending = pending_likes(&state).await?;
    let tracks = state.db.tracks_by_ids(pending.iter().map(|(id, _)| *id).collect()).await?;
    Ok(pending
        .into_iter()
        .filter_map(|(id, liked)| tracks.iter().find(|t| t.id == id).map(|t| PendingLike { track: TrackDto::from(t), liked }))
        .collect())
}

/// SoundCloud wants a captcha before queued likes can go.
#[tauri::command]
pub fn captcha_waiting() -> bool {
    crate::bridge::captcha_waiting()
}

/// "Отправить сейчас": returns how many are still waiting.
#[tauri::command]
pub async fn likes_pending_flush(app: AppHandle, state: State<'_, AppState>) -> Cmd<usize> {
    // the user asked: a captcha may be shown now
    let left = flush_pending_likes(&app, &state, false).await? + flush_pending_follows(&app, &state, false).await?;
    let _ = app.emit("likes:queue", ());
    Ok(left)
}

// --------------------------------------------------------------- downloads

#[tauri::command]
pub async fn downloads_list(state: State<'_, AppState>) -> Cmd<Vec<crate::downloads::Download>> {
    crate::downloads::existing(&state).await
}

#[tauri::command]
pub async fn download_track(app: AppHandle, track: TrackDto) -> Cmd<usize> {
    crate::download_queue::enqueue(&app, vec![track]).await
}

#[tauri::command]
pub async fn downloads_queue(state: State<'_, AppState>) -> Cmd<Vec<crate::download_queue::DownloadJob>> {
    crate::download_queue::list(&state).await
}

#[tauri::command]
pub async fn download_queue_action(app: AppHandle, track_id: Option<u64>, operation: String) -> Cmd<()> {
    crate::download_queue::action(&app, track_id, &operation).await
}

/// Append to the durable offline queue. Existing files and duplicate jobs are skipped.
/// Progress comes as "downloads:queue"; the legacy cancel command now pauses the queue.
#[tauri::command]
pub async fn download_many(app: AppHandle, tracks: Vec<TrackDto>) -> Cmd<usize> {
    crate::download_queue::enqueue(&app, tracks).await
}

#[derive(Serialize)]
pub struct VpnDto {
    pub has_url: bool,
    pub servers: Vec<crate::net::vpn::Server>,
    pub selected: Option<usize>,
    pub running: bool,
}

fn vpn_dto(s: &crate::net::vpn::Saved) -> VpnDto {
    VpnDto { has_url: !s.url.is_empty(), servers: s.servers.clone(), selected: s.selected, running: crate::net::vpn::port() != 0 }
}

fn vpn_dir(app: &AppHandle) -> AppResult<std::path::PathBuf> {
    Ok(crate::portable::data(app)?.join("bin"))
}

#[tauri::command]
pub fn vpn_get() -> Cmd<VpnDto> {
    Ok(vpn_dto(&crate::net::vpn::load()))
}

/// A subscription (or one server link) pasted: its servers; an empty link forgets it all.
#[tauri::command]
pub async fn vpn_set_url(state: State<'_, AppState>, url: String, client: Option<String>) -> Cmd<VpnDto> {
    if url.trim().is_empty() {
        crate::net::vpn::stop();
        crate::net::vpn::save(&crate::net::vpn::Saved::default())?;
        return Ok(vpn_dto(&crate::net::vpn::Saved::default()));
    }
    // «Взять из Koala»: the servers Koala keeps on this computer
    let url = if client.as_deref() == Some("koala") { "koala:".to_owned() } else if url=="saved:"{let saved=crate::net::vpn::load();if saved.url.is_empty(){return Err(AppError::Config("Сначала вставьте ссылку на подписку или сервер".into()));}saved.url}else { url };
    let servers = crate::net::vpn::fetch(&state.http(), &url, client.as_deref().unwrap_or("auto")).await?;
    let s = crate::net::vpn::Saved { url: url.trim().to_owned(), servers, selected: None };
    crate::net::vpn::stop();
    crate::net::vpn::save(&s)?;
    Ok(vpn_dto(&s))
}

/// The server SoundCloud goes through (None: not used); sing-box is downloaded the first time.
#[tauri::command]
pub async fn vpn_select(app: AppHandle, state: State<'_, AppState>, index: Option<usize>) -> Cmd<VpnDto> {
    let mut s = crate::net::vpn::load();
    s.selected = index.filter(|i| *i < s.servers.len());
    crate::net::vpn::save(&s)?;
    match s.selected {
        Some(i) => {
            crate::net::vpn::start(&state.http(), &vpn_dir(&app)?, &s.servers[i].link).await?;
            // a server that does not carry SoundCloud would cut the app off it: checked at once, dropped if dead
            let check = tokio::time::timeout(std::time::Duration::from_secs(12), state.http().get("https://soundcloud.com/", Profile::Document, None)).await;
            if !matches!(check, Ok(Ok(_))) {
                crate::net::vpn::stop();
                s.selected = None;
                crate::net::vpn::save(&s)?;
                return Err(AppError::Other("через этот сервер SoundCloud не открывается (сервер не отвечает или это заглушка). Выберите другой".into()));
            }
        }
        None => crate::net::vpn::stop(),
    }
    Ok(vpn_dto(&s))
}

/// The picked server again at the start of the app.
pub fn vpn_resume(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let s = crate::net::vpn::load();
        let Some(server) = s.selected.and_then(|i| s.servers.get(i)) else { return };
        let (Ok(dir), state) = (vpn_dir(&app), app.state::<AppState>()) else { return };
        if let Err(e) = crate::net::vpn::start(&state.http(), &dir, &server.link).await {
            tracing::warn!(error = %e, "vpn: the picked server did not start");
            return;
        }
        // a dead server (or a stub picked by an older version) must not cut the app off SoundCloud
        let check = tokio::time::timeout(std::time::Duration::from_secs(12), state.http().get("https://soundcloud.com/", Profile::Document, None)).await;
        if !matches!(check, Ok(Ok(_))) {
            tracing::warn!("vpn: the picked server does not carry SoundCloud, dropped");
            crate::net::vpn::stop();
            let mut s = s.clone();
            s.selected = None;
            let _ = crate::net::vpn::save(&s);
        }
    });
}

#[tauri::command]
pub async fn local_list(app: AppHandle, state: State<'_, AppState>) -> Cmd<Vec<crate::local::LocalTrack>> {
    crate::local::sweep(&app, &state).await
}

/// «Мои файлы» → «Добавить»: files picked in the Windows dialog, each checked; returns what got in and what not.
#[tauri::command]
pub async fn local_add(app: AppHandle, state: State<'_, AppState>) -> Cmd<serde_json::Value> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title(crate::lang::pick("Добавить свои треки", "Add your tracks"))
        .add_filter(crate::lang::pick("Музыка", "Music"), &["mp3", "m4a", "aac", "opus", "ogg", "flac", "wav"])
        .pick_files(move |p| {
            let _ = tx.send(p.unwrap_or_default().into_iter().filter_map(|p| p.into_path().ok()).collect::<Vec<_>>());
        });
    let paths = rx.await.unwrap_or_default();
    let (mut added, mut refused) = (0usize, Vec::new());
    for p in paths {
        match crate::local::add(&app, &state, &p).await {
            Ok(_) => added += 1,
            Err(e) => refused.push(format!("{}: {e}", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())),
        }
    }
    let _ = app.emit("local:changed", ());
    Ok(serde_json::json!({ "added": added, "refused": refused }))
}

/// The storage file of «Мои файлы» shown in Explorer (created empty if there is none yet).
#[tauri::command]
pub async fn local_open(app: AppHandle, state: State<'_, AppState>) -> Cmd<()> {
    crate::local::sweep(&app, &state).await?;
    let path = crate::local::store_path(&app)?;
    app.opener().reveal_item_in_dir(path).map_err(|e| AppError::Other(e.to_string()))
}

#[tauri::command]
pub async fn local_clear(app: AppHandle, state: State<'_, AppState>) -> Cmd<()> {
    crate::local::clear(&app, &state).await?;
    let _ = app.emit("local:changed", ());
    Ok(())
}

/// The heart of a track of «Мои файлы»: kept (one from a room too) and shown in «Лайки»; SoundCloud knows nothing.
#[tauri::command]
pub async fn local_like(app: AppHandle, state: State<'_, AppState>, id: u64, liked: bool) -> Cmd<()> {
    if liked {
        let t = crate::local::keep_temp(&app, &state, id).await?;
        state.db.local_track_put(t.track).await?;
        state.db.like_add(id).await?;
    } else {
        state.db.like_remove(id).await?;
    }
    let _ = app.emit("like:set", serde_json::json!({ "id": id, "liked": liked }));
    Ok(())
}

/// A track received in a room kept in «Мои файлы».
#[tauri::command]
pub async fn local_keep(app: AppHandle, state: State<'_, AppState>, id: u64) -> Cmd<()> {
    crate::local::keep_temp(&app, &state, id).await?;
    let _ = app.emit("local:changed", ());
    Ok(())
}

#[tauri::command]
pub async fn local_remove(app: AppHandle, state: State<'_, AppState>, id: u64) -> Cmd<()> {
    crate::local::remove(&app, &state, id).await?;
    let _ = app.emit("local:changed", ());
    Ok(())
}

/// Bytes in a folder, all the way down.
fn dir_size(p: &std::path::Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(p) else { return 0 };
    rd.flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

#[derive(Serialize)]
pub struct StorageDto {
    /// bytes: the library cache (tracks, lyrics, history), covers, the browser's cache, the speech model, «Мои файлы»
    pub database: u64,
    pub covers: u64,
    pub browser: u64,
    pub model: u64,
    pub local: u64,
}

const WEB_CACHE_KEY: &str = "storage:clear_web_cache";

/// Settings → Хранилище: what the app keeps on this computer.
#[tauri::command]
pub async fn storage_info(app: AppHandle, state: State<'_, AppState>) -> Cmd<StorageDto> {
    let data = crate::portable::data(&app)?;
    let local_data = crate::portable::local(&app)?;
    let covers = state.covers.dir().to_path_buf();
    tokio::task::spawn_blocking(move || {
        let file = |n: &str| std::fs::metadata(data.join(n)).map(|m| m.len()).unwrap_or(0);
        StorageDto {
            database: file("cache.sqlite3") + file("cache.sqlite3-wal"),
            covers: dir_size(&covers),
            // only what «Очистить кэш» can remove: the profile's own data (sign-in, settings) is not counted
            browser: {
                let web = local_data.join("EBWebView");
                let profile = web.join("Default");
                crate::housekeeping::PROFILE_CACHE_DIRS.iter().map(|d| dir_size(&profile.join(d))).sum::<u64>()
                    + crate::housekeeping::ROOT_CACHE_DIRS.iter().map(|d| dir_size(&web.join(d))).sum::<u64>()
            },
            model: dir_size(&data.join("models")),
            local: file("local.sqlite3"),
        }
    })
    .await
    .map_err(|e| AppError::Other(e.to_string()))
}

/// Covers now; the browser's cache at the next start (it is in use while the app runs).
#[tauri::command]
pub async fn storage_clear_cache(state: State<'_, AppState>) -> Cmd<()> {
    state.covers.clear().await?;
    state.db.kv_put(WEB_CACHE_KEY, &true).await
}

/// The speech model (57 MB): downloaded again only if a song is to be recognised again.
#[tauri::command]
pub async fn storage_delete_model(app: AppHandle) -> Cmd<()> {
    let _ = tokio::fs::remove_dir_all(crate::portable::data(&app)?.join("models")).await;
    Ok(())
}

/// At the start, before any window: the browser's cache asked to be cleared last time.
pub async fn clear_web_cache_if_asked(app: &AppHandle) {
    let state = app.state::<AppState>();
    let Ok(dir) = crate::portable::local(app) else { return };
    let web = dir.join("EBWebView");
    let profile = web.join("Default");
    // asked in Settings, or the cache grew past its limit (older versions had none: hundreds of MB)
    let asked = state.db.kv_get::<bool>(WEB_CACHE_KEY).await.ok().flatten().is_some();
    let big = dir_size(&profile.join("Cache")) + dir_size(&profile.join("Code Cache")) > 24 * 1024 * 1024;
    if !asked && !big {
        return;
    }
    for sub in crate::housekeeping::PROFILE_CACHE_DIRS {
        let _ = tokio::fs::remove_dir_all(profile.join(sub)).await;
    }
    for sub in crate::housekeeping::ROOT_CACHE_DIRS {
        let _ = tokio::fs::remove_dir_all(web.join(sub)).await;
    }
    let _ = state.db.kv_delete(WEB_CACHE_KEY).await;
    tracing::info!(asked, "browser cache cleared");
}

/// Holding Alt over a track: a short listen without leaving the playing one.
#[tauri::command]
pub async fn preview_start(player: State<'_, Arc<Player>>, track: TrackDto) -> Cmd<()> {
    player.inner().preview(track).await
}

#[tauri::command]
pub fn preview_stop(player: State<'_, Arc<Player>>) {
    player.preview_stop();
}

#[tauri::command]
pub async fn download_many_cancel(app: AppHandle) -> Cmd<()> {
    crate::download_queue::action(&app, None, "pause").await
}

#[tauri::command]
pub async fn download_remove(app: AppHandle, state: State<'_, AppState>, track_id: u64) -> Cmd<()> {
    crate::downloads::remove(&state, track_id).await?;
    let _ = app.emit("downloads:changed", ());
    Ok(())
}

/// Opens Music\SC Desk in Explorer (or shows the given file there).
#[tauri::command]
pub async fn downloads_open(app: AppHandle, path: Option<String>) -> Cmd<()> {
    let target = match path {
        Some(p) => std::path::PathBuf::from(p),
        None => {
            let dir = crate::downloads::folder(&app).await?;
            let _ = tokio::fs::create_dir_all(&dir).await;
            return app.opener().open_path(dir.to_string_lossy(), None::<&str>).map_err(|e| AppError::Other(e.to_string()));
        }
    };
    app.opener().reveal_item_in_dir(target).map_err(|e| AppError::Other(e.to_string()))
}

#[tauri::command]
pub async fn downloads_dir(app: AppHandle) -> Cmd<String> {
    Ok(crate::downloads::folder(&app).await?.to_string_lossy().into_owned())
}

#[tauri::command]
pub async fn downloads_pick_dir(app: AppHandle) -> Cmd<String> {
    Ok(crate::downloads::pick_folder(&app).await?.to_string_lossy().into_owned())
}

/// Sends queued likes; returns how many are still waiting.
async fn flush_pending_likes(app: &AppHandle, state: &AppState, quiet: bool) -> AppResult<usize> {
    let pending = pending_likes(state).await?;
    if pending.is_empty() {
        return Ok(0);
    }
    let mut left = Vec::new();
    let mut halted = false;
    for (id, liked) in pending {
        // after a block / captcha / no net the rest would fail too: don't hammer SoundCloud
        if halted {
            left.push((id, liked));
            continue;
        }
        match send_like(app, state, id, liked, quiet).await {
            Ok(()) => {
                let _ = app.emit("likes:queue", ());
            }
            // the track is gone: this like can never go through, it must not hold the others back
            Err(AppError::NotFound) => {
                tracing::info!(track = id, "queued like dropped: the track is gone");
                let _ = app.emit("likes:queue", ());
            }
            // a refusal about this track only: keep it, go on with the next
            Err(e @ (AppError::Forbidden | AppError::Http(400..=499))) => {
                tracing::debug!(error = %e, track = id, "queued like refused, the next goes on");
                left.push((id, liked));
            }
            Err(e) => {
                tracing::debug!(error = %e, track = id, "queued like still refused");
                halted = true;
                left.push((id, liked));
            }
        }
    }
    state.db.kv_put(PENDING_LIKES, &left).await?;
    Ok(left.len())
}

/// Cached-with-TTL fetch for library lists; serves stale data if offline.
async fn cached_list<T, F, Fut>(state: &AppState, key: &str, force: bool, fetch: F) -> AppResult<Vec<T>>
where
    T: Serialize + DeserializeOwned + Send + 'static,
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = AppResult<Vec<T>>>,
{
    let cached = state.db.kv_get::<Vec<T>>(key).await?;
    let fresh_enough = cached.as_ref().is_some_and(|(_, at)| now() - at < LIBRARY_TTL);
    if !force && fresh_enough {
        if let Some((v, _)) = cached {
            return Ok(v);
        }
    }
    match fetch().await {
        Ok(fresh) => {
            state.db.kv_put(key, &fresh).await?;
            Ok(fresh)
        }
        Err(e) => match cached {
            Some((v, _)) => {
                tracing::warn!(error = %e, key, "serving stale library cache");
                Ok(v)
            }
            None => Err(e),
        },
    }
}

/// Liked playlists AND albums; the UI splits them by `is_album`.
#[tauri::command]
pub async fn library_playlists(state: State<'_, AppState>, force: bool) -> Cmd<Vec<PlaylistDto>> {
    library_playlists_fresh(&state, force).await
}

async fn library_playlists_fresh(state: &AppState, force: bool) -> AppResult<Vec<PlaylistDto>> {
    let me = state.current_user().await?;
    let sc = state.sc()?;
    cached_list(&state, "lib:playlists2", force, || async move {
        // own playlists first (marked), then liked ones not already listed
        let (own, liked) = futures::join!(sc.own_playlists(me.id), sc.playlist_likes(me.id));
        let mut out: Vec<PlaylistDto> = own?
            .iter()
            .map(|p| PlaylistDto { own: true, ..PlaylistDto::from(p) })
            .collect();
        for p in liked?.iter().map(PlaylistDto::from) {
            if !out.iter().any(|o| o.id == p.id) {
                out.push(p);
            }
        }
        Ok(out)
    })
    .await
}

// ---------------------------------------------------------------- upload

#[tauri::command]
pub async fn upload_pick(app: AppHandle, image: bool) -> Cmd<Option<crate::upload::PickedFile>> {
    crate::upload::pick(&app, image).await
}

#[tauri::command]
pub async fn upload_track(app: AppHandle, state: State<'_, AppState>, form: crate::upload::UploadForm) -> Cmd<TrackDto> {
    crate::upload::upload(&app, &state, form).await
}

#[tauri::command]
pub async fn upload_delete(app: AppHandle, state: State<'_, AppState>, track_id: u64) -> Cmd<()> {
    crate::upload::delete(&app, &state, track_id).await
}

/// The user's own uploads (newest first), private ones too.
#[tauri::command]
pub async fn my_tracks(state: State<'_, AppState>) -> Cmd<Vec<MyTrack>> {
    let me = state.current_user().await?;
    let tracks = state.sc()?.own_tracks(me.id).await?;
    state.db.upsert_tracks(tracks.clone()).await?;
    Ok(tracks
        .iter()
        .map(|t| MyTrack {
            private: t.sharing.as_deref() == Some("private"),
            plays: t.playback_count.unwrap_or(0),
            created_at: t.created_at.clone(),
            track: TrackDto::from(t),
        })
        .collect())
}

#[derive(serde::Serialize)]
pub struct MyTrack {
    track: TrackDto,
    private: bool,
    plays: u64,
    created_at: Option<String>,
}

/// Adds a track to one of the user's playlists (to the end).
#[tauri::command]
pub async fn playlist_add_track(app: AppHandle, state: State<'_, AppState>, playlist_id: u64, track_id: u64) -> Cmd<()> {
    let sc = state.sc()?;
    let mut ids = sc.playlist_track_ids(playlist_id).await?;
    if ids.contains(&track_id) {
        return Err(AppError::Other("Этот трек уже есть в плейлисте".into()));
    }
    ids.push(track_id);
    let (method, url, body) = sc.playlist_tracks_request(playlist_id, &ids)?;
    sc_write_body(&app, &state, (method, url), Some(body), false).await?;
    set_cached_track_count(&state, playlist_id, ids.len() as u64).await
}

/// Removes a track from one of the user's playlists.
#[tauri::command]
pub async fn playlist_remove_track(app: AppHandle, state: State<'_, AppState>, playlist_id: u64, track_id: u64) -> Cmd<()> {
    let sc = state.sc()?;
    let mut ids = sc.playlist_track_ids(playlist_id).await?;
    let before = ids.len();
    ids.retain(|&id| id != track_id);
    if ids.len() == before {
        return Ok(());
    }
    let (method, url, body) = sc.playlist_tracks_request(playlist_id, &ids)?;
    sc_write_body(&app, &state, (method, url), Some(body), false).await?;
    set_cached_track_count(&state, playlist_id, ids.len() as u64).await
}

/// New private playlist, optionally with a first track.
#[tauri::command]
pub async fn playlist_create(app: AppHandle, state: State<'_, AppState>, title: String, track_id: Option<u64>) -> Cmd<()> {
    let title = title.trim();
    if title.is_empty() {
        return Err(AppError::Other("Введите название плейлиста".into()));
    }
    let tracks: Vec<u64> = track_id.into_iter().collect();
    create_playlist(&app, &state, title, &tracks, true).await
}

/// New playlist with these tracks; the library list is refreshed so it shows up at once.
pub(crate) async fn create_playlist(app: &AppHandle, state: &AppState, title: &str, tracks: &[u64], private: bool) -> AppResult<()> {
    let (method, url, body) = state.sc()?.playlist_create_request(title, tracks, private)?;
    sc_write_body(app, state, (method, url), Some(body), false).await?;
    library_playlists_fresh(state, true).await.map(|_| ())
}

/// «Импорт»: what the link points to (name, number of songs).
#[tauri::command]
pub async fn import_preview(state: State<'_, AppState>, input: String) -> Cmd<(String, usize)> {
    crate::import::preview(&state, &input).await
}

#[tauri::command]
pub async fn import_run(app: AppHandle, state: State<'_, AppState>, input: String, title: String, private: bool) -> Cmd<crate::import::ImportResult> {
    Box::pin(crate::import::run(&app, &state, &input, &title, private)).await
}

async fn set_cached_track_count(state: &AppState, playlist_id: u64, n: u64) -> AppResult<()> {
    if let Some((mut list, _)) = state.db.kv_get::<Vec<PlaylistDto>>("lib:playlists2").await? {
        if let Some(p) = list.iter_mut().find(|p| p.id == playlist_id) {
            p.track_count = n;
            state.db.kv_put("lib:playlists2", &list).await?;
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn library_artists(state: State<'_, AppState>, force: bool) -> Cmd<Vec<UserDto>> {
    let me = state.current_user().await?;
    let sc = state.sc()?;
    let pending = pending_follows(&state).await?;
    cached_list(&state, "lib:artists", force, || async move {
        let mut list: Vec<UserDto> = sc.followings(me.id).await?.iter().map(UserDto::from).collect();
        apply_pending_follows(&mut list, &pending);
        Ok(list)
    })
    .await
}

#[tauri::command]
pub async fn library_counts(state: State<'_, AppState>) -> Cmd<LibraryCounts> {
    let tracks = state.db.likes_count().await?;
    let pls = state.db.kv_get::<Vec<PlaylistDto>>("lib:playlists2").await?.map(|(v, _)| v).unwrap_or_default();
    let artists = state.db.kv_get::<Vec<UserDto>>("lib:artists").await?.map(|(v, _)| v.len() as u64).unwrap_or(0);
    let albums = pls.iter().filter(|p| p.is_album).count() as u64;
    Ok(LibraryCounts { tracks, playlists: pls.len() as u64 - albums, albums, artists })
}

const PENDING_FOLLOWS: &str = "pending:follows";

async fn pending_follows(state: &AppState) -> AppResult<Vec<(UserDto, bool)>> {
    Ok(state.db.kv_get::<Vec<(UserDto, bool)>>(PENDING_FOLLOWS).await?.map(|(v, _)| v).unwrap_or_default())
}

async fn send_follow(app: &AppHandle, state: &AppState, user_id: u64, follow: bool, quiet: bool) -> AppResult<()> {
    let req = state.sc()?.follow_request(user_id, follow)?;
    if quiet {
        sc_write_quiet(app, state, req, !follow).await
    } else {
        sc_write(app, state, req, !follow).await
    }
}

/// Puts queued follows / unfollows on top of a list from the server.
fn apply_pending_follows(list: &mut Vec<UserDto>, pending: &[(UserDto, bool)]) {
    for (user, follow) in pending {
        list.retain(|u| u.id != user.id);
        if *follow {
            list.insert(0, user.clone());
        }
    }
}

/// Follow / unfollow: like `like_set`, applied locally at once and queued
/// if SoundCloud refuses for now.
#[tauri::command]
pub async fn follow_set(app: AppHandle, state: State<'_, AppState>, user: UserDto, follow: bool) -> Cmd<()> {
    if crate::catalog_core::is_external_artist(user.id) {return Err(AppError::Config("Подписка SoundCloud недоступна для автора другого источника".into()));}
    // keep the cached "Артисты" tab in sync without a refetch
    let mut list = state.db.kv_get::<Vec<UserDto>>("lib:artists").await?.map(|(v, _)| v).unwrap_or_default();
    apply_pending_follows(&mut list, &[(user.clone(), follow)]);
    state.db.kv_put("lib:artists", &list).await?;

    let mut pending = pending_follows(&state).await?;
    let was_pending = pending.iter().any(|(u, _)| u.id == user.id);
    pending.retain(|(u, _)| u.id != user.id);
    state.db.kv_put(PENDING_FOLLOWS, &pending).await?;
    match send_follow(&app, &state, user.id, follow, true).await {
        Ok(()) => {
            if was_pending {
                let _ = app.emit("likes:queue", ());
            }
            Ok(())
        }
        Err(e @ (AppError::AuthExpired | AppError::NotAuthorized)) => Err(e),
        Err(e) => {
            tracing::info!(error = %e, user = user.id, follow, "follow queued");
            if !(was_pending && !follow) {
                pending.push((user, follow));
                state.db.kv_put(PENDING_FOLLOWS, &pending).await?;
            }
            let _ = app.emit("likes:queue", ());
            Ok(())
        }
    }
}

async fn flush_pending_follows(app: &AppHandle, state: &AppState, quiet: bool) -> AppResult<usize> {
    let pending = pending_follows(state).await?;
    if pending.is_empty() {
        return Ok(0);
    }
    let mut left = Vec::new();
    for (user, follow) in pending {
        if !left.is_empty() {
            left.push((user, follow));
        } else if let Err(e) = send_follow(app, state, user.id, follow, quiet).await {
            tracing::debug!(error = %e, user = user.id, "queued follow still refused");
            left.push((user, follow));
        } else {
            let _ = app.emit("likes:queue", ());
        }
    }
    state.db.kv_put(PENDING_FOLLOWS, &left).await?;
    Ok(left.len())
}

#[derive(serde::Serialize)]
pub struct PendingFollow {
    user: UserDto,
    follow: bool,
}

#[tauri::command]
pub async fn follows_pending(state: State<'_, AppState>) -> Cmd<Vec<PendingFollow>> {
    Ok(pending_follows(&state).await?.into_iter().map(|(user, follow)| PendingFollow { user, follow }).collect())
}

// --------------------------------------------------------------- history

#[derive(serde::Serialize)]
pub struct HistoryItem {
    track: TrackDto,
    /// unix seconds
    played_at: i64,
}

#[tauri::command]
pub async fn history_page(state: State<'_, AppState>, offset: u32, limit: u32) -> Cmd<Vec<HistoryItem>> {
    Ok(state
        .db
        .history(offset, limit.min(5000))
        .await?
        .into_iter()
        .map(|(track, played_at)| HistoryItem { track, played_at })
        .collect())
}

#[tauri::command]
pub async fn history_clear(state: State<'_, AppState>) -> Cmd<()> {
    state.db.history_clear().await
}

#[derive(serde::Serialize)]
pub struct PlaylistHistoryItem {
    playlist: PlaylistDto,
    played_at: i64,
}

#[tauri::command]
pub async fn history_playlist_add(state: State<'_, AppState>, playlist: PlaylistDto) -> Cmd<()> {
    state.db.playlist_played(playlist.id, serde_json::to_string(&playlist)?).await
}

#[tauri::command]
pub async fn history_playlists(state: State<'_, AppState>, limit: u32) -> Cmd<Vec<PlaylistHistoryItem>> {
    Ok(state
        .db
        .playlist_history(limit.min(300))
        .await?
        .into_iter()
        .filter_map(|(json, played_at)| serde_json::from_str(&json).ok().map(|playlist| PlaylistHistoryItem { playlist, played_at }))
        .collect())
}

// ---------------------------------------------------------------- search

#[tauri::command]
pub async fn search_users(state: State<'_, AppState>, query: String) -> Cmd<Vec<UserDto>> {
    Ok(state.sc()?.search_users(query.trim(), 50).await?.iter().map(UserDto::from).collect())
}

#[tauri::command]
pub async fn search_playlists(state: State<'_, AppState>, query: String) -> Cmd<Vec<PlaylistDto>> {
    Ok(state.sc()?.search_playlists(query.trim(), 50).await?.iter().map(PlaylistDto::from).collect())
}

// ----------------------------------------------------------------- pages

#[tauri::command]
pub async fn track_page(state: State<'_, AppState>, id: u64) -> Cmd<TrackPage> {
    if crate::catalog_core::is_external(id) {
        let (track,_)=crate::catalog::resolve(&state,id).await?;
        let related=crate::catalog::search(&state,track.genre.as_deref().unwrap_or(&track.artist),0).await?.0.into_iter().filter(|t|t.id!=id).take(20).collect();
        return Ok(TrackPage{track:state.db.track_dto(id).await?.ok_or(AppError::NotFound)?,tags:vec![],year:None,plays:None,likes:None,related});
    }
    let sc = state.sc()?;
    let (track, related) = futures::join!(sc.track(id), sc.related(id));
    let track = track?;
    let related = related.unwrap_or_default();
    let page = TrackPage {
        track: TrackDto::from(&track),
        tags: wave::parse_tags(track.tag_list.as_deref().unwrap_or("")),
        year: track.release_date.as_deref().or(track.created_at.as_deref()).and_then(|d| d.get(..4)).map(str::to_owned),
        plays: track.playback_count,
        likes: track.likes_count,
        related: related.iter().map(TrackDto::from).collect(),
    };
    let mut all = related;
    all.push(track);
    state.db.upsert_tracks(all).await?;
    Ok(page)
}

#[tauri::command]
pub async fn artist_get(state: State<'_, AppState>, id: u64) -> Cmd<UserDto> {
    if crate::catalog_core::is_external_artist(id) {
        let tracks=state.db.catalog_tracks().await?;
        let t=tracks.iter().find(|t|t.user_id==id).ok_or(AppError::NotFound)?;
        return Ok(UserDto{id,username:t.artist.clone(),avatar_url:None,followers_count:None,track_count:None,city:None,permalink_url:None});
    }
    Ok(UserDto::from(&state.sc()?.user(id).await?))
}

#[tauri::command]
pub async fn artist_section(state: State<'_, AppState>, id: u64, section: String) -> Cmd<ArtistSection> {
    if crate::catalog_core::is_external_artist(id) {
        let tracks=state.db.catalog_tracks().await?;
        let seed=tracks.iter().find(|t|t.user_id==id).ok_or(AppError::NotFound)?;
        let mut found=crate::catalog::search(&state,&seed.artist,0).await?.0;
        found.retain(|t|t.user_id==id);
        return Ok(ArtistSection{tracks:found,playlists:vec![]});
    }
    Ok(match state.sc()?.user_section(id, &section).await? {
        UserSection::Tracks(t) => {
            let dtos = t.iter().map(TrackDto::from).collect();
            state.db.upsert_tracks(t).await?;
            ArtistSection { tracks: dtos, playlists: vec![] }
        }
        UserSection::Playlists(p) => ArtistSection { tracks: vec![], playlists: p.iter().map(PlaylistDto::from).collect() },
    })
}

#[tauri::command]
pub async fn playlist_page(state: State<'_, AppState>, id: u64) -> Cmd<PlaylistPage> {
    let (pl, tracks) = state.sc()?.playlist(id).await?;
    let dtos = tracks.iter().map(TrackDto::from).collect();
    state.db.upsert_tracks(tracks).await?;
    Ok(PlaylistPage { playlist: PlaylistDto::from(&pl), tracks: dtos })
}

// ---------------------------------------------------------------- home

/// SoundCloud's own shelves change a few times a day: 30 min cache.
const HOME_TTL: i64 = 30 * 60;

#[tauri::command]
pub async fn home_sections(state: State<'_, AppState>, force: bool) -> Cmd<Vec<crate::home::HomeSection>> {
    let cached = state.db.kv_get::<Vec<crate::home::HomeSection>>("home").await?;
    if !force {
        if let Some((v, at)) = &cached {
            if now() - at < HOME_TTL {
                return Ok(v.clone());
            }
        }
    }
    match state.sc()?.home().await {
        Ok(resp) => {
            let sections = crate::home::sections(&resp);
            state.db.kv_put("home", &sections).await?;
            Ok(sections)
        }
        // offline: yesterday's shelves are better than nothing
        Err(e) => cached.map(|(v, _)| v).ok_or(e),
    }
}

/// «Категории» tile backed by searches ("хиты 90-х", "suno ai" …): tracks the
/// most liked playlists for the theme agree on. Cached for a day.
#[tauri::command]
pub async fn category_tracks(state: State<'_, AppState>, key: String, queries: Vec<String>) -> Cmd<Vec<TrackDto>> {
    category_tracks_cached(&state, &key, &queries).await
}

async fn category_tracks_cached(state: &AppState, key: &str, queries: &[String]) -> AppResult<Vec<TrackDto>> {
    const TTL: i64 = 3 * 3600;
    let cache_key = format!("category2:{key}");
    if let Some((v, at)) = state.db.kv_get::<Vec<TrackDto>>(&cache_key).await? {
        if now() - at < TTL && !v.is_empty() {
            return Ok(v);
        }
    }
    let tracks = Box::pin(crate::home::category_tracks(&state.sc()?, queries)).await?;
    let list: Vec<TrackDto> = tracks.iter().map(TrackDto::from).collect();
    state.db.upsert_tracks(tracks).await?;
    state.db.kv_put(&cache_key, &list).await?;
    Ok(list)
}

#[derive(serde::Deserialize)]
pub struct CoverReq {
    key: String,
    mix: Option<String>,
    queries: Option<Vec<String>>,
    pick: Option<String>,
    #[serde(default)]
    chart: Option<String>,
}

/// Tile art for «Категории»: covers of the category's top-3 tracks (a fan of records).
/// Refreshed once a day in the background, one tile at a time; the page
/// listens to "categories:covers". Theme tracks get cached on the way, so
/// opening a theme is instant.
#[tauri::command]
pub async fn category_covers(app: AppHandle, state: State<'_, AppState>, tiles: Vec<CoverReq>,force:Option<bool>) -> Cmd<std::collections::HashMap<String, Vec<String>>> {
    const TTL: i64 = 3 * 3600;
    if force==Some(true) {
        let day=now().div_euclid(86400);
        state.db.refresh_categories(day).await?;
    }
    let mut out = std::collections::HashMap::new();
    let mut stale = Vec::new();
    for t in tiles {
        match state.db.kv_get::<Vec<String>>(&format!("cover3:{}", t.key)).await? {
            Some((urls, at)) => {
                if !urls.is_empty() {
                    out.insert(t.key.clone(), urls);
                }
                if now() - at >= TTL {
                    stale.push(t);
                }
            }
            None => stale.push(t),
        }
    }
    if !stale.is_empty() && !state.covers_busy.swap(true, Ordering::AcqRel) {
        let app2 = app.clone();
        tauri::async_runtime::spawn(async move {
            use tauri::Manager;
            let state = app2.state::<AppState>();
            for t in stale {
                let tracks: Vec<TrackDto> = if let Some(urn) = &t.mix {
                    match state.sc() {
                        Ok(sc) => Box::pin(crate::home::mix(&sc, urn)).await.map(|(p, _)| p.tracks).unwrap_or_default(),
                        Err(_) => Vec::new(),
                    }
                } else if let Some(q) = &t.queries {
                    category_tracks_cached(&state, &t.key, q).await.unwrap_or_default()
                } else if let Some(kind) = &t.pick {
                    crate::picks::get(&state, kind).await.unwrap_or_default()
                } else if let Some(kind) = &t.chart {
                    Box::pin(crate::charts::page(&state, kind)).await.map(|p| p.tracks).unwrap_or_default()
                } else {
                    Vec::new()
                };
                // top-3 distinct covers
                let mut urls: Vec<String> = Vec::new();
                for u in tracks.into_iter().filter_map(|t| t.artwork_url) {
                    if !urls.contains(&u) {
                        urls.push(u);
                    }
                    if urls.len() == 3 {
                        break;
                    }
                }
                let _ = state.db.kv_put(&format!("cover3:{}", t.key), &urls).await;
                let _ = app2.emit("categories:covers", ());
                // gentle on SoundCloud and the network
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            }
            state.covers_busy.store(false, Ordering::Release);
        });
    }
    Ok(out)
}

#[tauri::command]
pub async fn chart_history_status(state:State<'_,AppState>)->Cmd<std::collections::HashMap<String,crate::chart_history::Status>> {
    let rows=state.db.chart_snapshots().await?;
    let mut out=std::collections::HashMap::new();
    for (short,region) in [("ru","russia"),("world","world")] {
        let prefix=format!("yachart:{region}:");
        let snapshots:Vec<_>=rows.iter().filter_map(|(key,json,at)|Some((key.strip_prefix(&prefix)?.parse::<i64>().ok()?,*at,serde_json::from_str::<Vec<serde_json::Value>>(json).is_ok_and(|v|!v.is_empty())))).collect();
        for(kind,days)in [("day",1),("week",7),("month",30),("year",365)] {out.insert(format!("{short}:{kind}"),crate::chart_history::status(now(),days,&snapshots));}
    }Ok(out)
}

/// Real charts on SoundCloud: "ru:day" | "world:day" | "ru:week" | "ru:month" | "ru:year" | "ru:2021" | "world:2019" …
#[tauri::command]
pub async fn chart_page(state: State<'_, AppState>, kind: String) -> Cmd<crate::charts::ChartPage> {
    Box::pin(crate::charts::page(&state, &kind)).await
}

/// Debug builds only: run the news check as if the last one was at `since`.
#[cfg(debug_assertions)]
#[tauri::command]
pub async fn debug_news_check(app: AppHandle, since: String) -> Cmd<()> {
    crate::news::debug_check(&app, since).await
}

/// Debug builds only: bit error rate between two tracks' audio (tuning fingerprint.rs).
#[cfg(debug_assertions)]
#[tauri::command]
pub async fn debug_fp_compare(state: State<'_, AppState>, a: u64, b: u64) -> Cmd<(f32, f32)> {
    let sc = state.sc()?;
    let mut fps = Vec::new();
    for id in [a, b] {
        let t = sc.track(id).await?;
        let bytes = Box::pin(sc.download_audio(&t)).await?;
        let fp = tauri::async_runtime::spawn_blocking(move || crate::fingerprint::compute(&bytes))
            .await
            .map_err(|e| AppError::Other(e.to_string()))?
            .ok_or_else(|| AppError::Other("no fingerprint".into()))?;
        fps.push(fp);
    }
    Ok(crate::fingerprint::best_match(&fps[0], &fps[1]))
}

/// Years with a Russian year-end chart.
#[tauri::command]
pub fn chart_years() -> Vec<u16> {
    crate::charts::ya_years()
}

/// «Только в SC Desk»: forgotten | year-ago | repeat | radar.
#[tauri::command]
pub async fn picks(state: State<'_, AppState>, kind: String) -> Cmd<Vec<TrackDto>> {
    crate::picks::get(&state, &kind).await
}

#[tauri::command]
pub async fn mix_page(state: State<'_, AppState>, urn: String) -> Cmd<crate::home::MixPage> {
    let (page, tracks) = crate::home::mix(&state.sc()?, &urn).await?;
    state.db.upsert_tracks(tracks).await?;
    Ok(page)
}

#[tauri::command]
pub async fn feed_page(state: State<'_, AppState>, next: Option<String>) -> Cmd<crate::home::FeedPage> {
    let resp = state.sc()?.stream(next.as_deref()).await?;
    let (items, tracks) = crate::home::feed_items(&resp);
    state.db.upsert_tracks(tracks).await?;
    let next = resp["next_href"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    Ok(crate::home::FeedPage { items, next })
}

// ---------------------------------------------------------------- player

#[tauri::command]
pub async fn player_play_likes(state: State<'_, AppState>, player: State<'_, Arc<Player>>, index: usize) -> Cmd<()> {
    let tracks = state.db.likes_all().await?;
    player.play_queue(tracks, index, QueueSource::Likes);
    Ok(())
}

#[tauri::command]
pub fn player_play_tracks(player: State<'_, Arc<Player>>, tracks: Vec<TrackDto>, index: usize) {
    player.play_queue(tracks, index, QueueSource::List);
}

#[tauri::command]
pub fn player_enqueue(player: State<'_, Arc<Player>>, track: TrackDto, next: bool) {
    player.enqueue(track, next);
}

#[tauri::command]
pub fn player_toggle(player: State<'_, Arc<Player>>) {
    player.toggle();
}

#[tauri::command]
pub fn player_next(player: State<'_, Arc<Player>>) {
    player.next();
}

#[tauri::command]
pub fn player_prev(player: State<'_, Arc<Player>>) {
    player.prev();
}

#[tauri::command]
pub fn player_seek(player: State<'_, Arc<Player>>, position_ms: u64) {
    player.seek(position_ms);
}

/// `persist` = false while dragging the slider, true on release (one disk write).
#[tauri::command]
pub fn player_set_volume(
    state: State<'_, AppState>,
    player: State<'_, Arc<Player>>,
    volume: f32,
    persist: bool,
) -> Cmd<()> {
    player.set_volume(volume);
    if persist {
        state.config.update(|c| c.volume = volume.clamp(0.0, 1.0))?;
    }
    Ok(())
}

#[tauri::command]
pub fn player_set_shuffle(player: State<'_, Arc<Player>>, enabled: bool) {
    player.set_shuffle(enabled);
}

#[tauri::command]
pub fn player_set_smart_shuffle(player: State<'_, Arc<Player>>, enabled: bool) {
    player.inner().set_smart_shuffle(enabled);
}

#[tauri::command]
pub fn player_set_repeat(player: State<'_, Arc<Player>>, mode: RepeatMode) {
    player.set_repeat(mode);
}

#[tauri::command]
pub fn player_snapshot(player: State<'_, Arc<Player>>) -> Snapshot {
    player.snapshot()
}

#[tauri::command]
pub fn player_position(player: State<'_, Arc<Player>>) -> u64 {
    player.position_ms()
}

#[tauri::command]
pub fn player_upcoming(player: State<'_, Arc<Player>>, limit: usize) -> Vec<TrackDto> {
    player.upcoming(limit.min(100))
}

// ------------------------------------------------------------------ wave

#[tauri::command]
pub async fn wave_start(player: State<'_, Arc<Player>>) -> Cmd<usize> {
    player.inner().start_wave().await
}

#[tauri::command]
pub async fn wave_start_from(player: State<'_, Arc<Player>>, track_id: Option<u64>, artist_id: Option<u64>) -> Cmd<usize> {
    player.inner().start_wave_seeded(track_id, artist_id).await
}

#[tauri::command]
pub async fn wave_start_playlist(player: State<'_, Arc<Player>>, playlist_id: u64) -> Cmd<usize> {
    player.inner().start_wave_playlist(playlist_id).await
}

#[tauri::command]
pub async fn wave_set_mood(state: State<'_, AppState>, player: State<'_, Arc<Player>>, mood: String) -> Cmd<()> {
    if !["normal", "fresh", "familiar"].contains(&mood.as_str()) {
        return Err(AppError::Config(format!("неизвестное настроение {mood}")));
    }
    state.wave.set_mood(&mood);
    if player.snapshot().source == QueueSource::Wave {
        player.inner().restart_wave().await?;
    }
    Ok(())
}

/// The wave by mood: "any" | "calm" | "energetic" | "sad" | "happy" | "aggressive" | "romantic" | "party" | "focus" | "night".
// ------------------------------------------------------------ devices (devices.rs)

fn devices_of(app: &AppHandle) -> Cmd<Arc<crate::devices::Devices>> {
    app.try_state::<Arc<crate::devices::Devices>>().map(|d| d.inner().clone()).ok_or_else(|| AppError::Other("связь устройств ещё запускается".into()))
}

/// The address the QR code holds; the computer waits for the phone for five minutes.
#[tauri::command]
pub fn devices_pair_start(app: AppHandle) -> Cmd<String> {
    devices_of(&app)?.pair_start()
}

#[tauri::command]
pub async fn devices_pair_answer(app: AppHandle, allow: bool) -> Cmd<()> {
    devices_of(&app)?.pair_answer(allow).await
}

/// This computer has no account and a phone offered its own: the user said yes or no.
#[tauri::command]
pub async fn devices_account_answer(app: AppHandle, allow: bool) -> Cmd<()> {
    devices_of(&app)?.account_answer(allow).await
}

/// A phone asked for the servers of the VPN subscription: the user said yes or no.
#[tauri::command]
pub fn devices_vpn_answer(app: AppHandle, allow: bool) -> Cmd<()> {
    devices_of(&app)?.vpn_answer(allow);
    Ok(())
}

#[tauri::command]
pub fn devices_pair_cancel(app: AppHandle) -> Cmd<()> {
    devices_of(&app)?.pair_stop();
    Ok(())
}

#[tauri::command]
pub fn devices_view(app: AppHandle) -> Cmd<crate::devices::DevicesView> {
    Ok(devices_of(&app)?.view())
}

#[tauri::command]
pub async fn devices_unlink(app: AppHandle) -> Cmd<()> {
    devices_of(&app)?.unlink().await
}

#[tauri::command]
pub fn devices_command(app: AppHandle, to: String, op: String, value: Option<serde_json::Value>) -> Cmd<()> {
    devices_of(&app)?.command(&to, &op, value);
    Ok(())
}

/// `pull`: the other device gives its music to this computer; otherwise this computer gives its music to it.
#[tauri::command]
pub fn devices_transfer(app: AppHandle, to: String, pull: bool) -> Cmd<()> {
    devices_of(&app)?.transfer(&to, pull);
    Ok(())
}

#[tauri::command]
pub async fn wave_set_vibe(state: State<'_, AppState>, player: State<'_, Arc<Player>>, vibe: String) -> Cmd<()> {
    if !crate::wave_vibe::is_vibe(&vibe) {
        return Err(AppError::Config(format!("неизвестное настроение {vibe}")));
    }
    state.wave.set_vibe(&vibe);
    if player.snapshot().source == QueueSource::Wave {
        player.inner().restart_wave().await?;
    }
    Ok(())
}

#[tauri::command]
pub async fn wave_set_no_liked(state: State<'_, AppState>, player: State<'_, Arc<Player>>, enabled: bool) -> Cmd<()> {
    state.wave.set_no_liked(enabled);
    state.config.update(|c| c.wave_no_liked = enabled)?;
    if player.snapshot().source == QueueSource::Wave {
        player.inner().restart_wave().await?;
    }
    Ok(())
}

#[tauri::command]
pub async fn wave_info(state: State<'_, AppState>, track_id: Option<u64>) -> Cmd<WaveInfo> {
    Ok(WaveInfo {
        mood: state.wave.mood(),
        vibe: state.wave.vibe(),
        no_liked: state.wave.no_liked(),
        reason: track_id.and_then(|id| state.wave.reason(id)),
        context: state.wave.context().map(|c| c.label()),
        disliked_tracks: state.db.disliked_tracks_count().await?,
        disliked_artists: state.db.disliked_artists().await?,
    })
}

/// Persistent "не рекомендовать": excluded from the wave and recommendations forever.
#[tauri::command]
pub async fn dislike_set(
    state: State<'_, AppState>,
    player: State<'_, Arc<Player>>,
    track_id: u64,
    disliked: bool,
) -> Cmd<()> {
    if disliked {
        state.db.dislike_track(track_id).await?;
        if player.current().is_some_and(|t| t.id == track_id) {
            player.next();
        }
    } else {
        state.db.undislike_track(track_id).await?;
    }
    Ok(())
}

#[tauri::command]
pub async fn disliked_tracks(state: State<'_, AppState>) -> Cmd<Vec<TrackDto>> {
    state.db.disliked_tracks().await
}

#[tauri::command]
pub async fn disliked_ids(state: State<'_, AppState>) -> Cmd<Vec<u64>> {
    Ok(state.db.disliked_track_ids().await?.into_iter().collect())
}

#[tauri::command]
pub async fn wave_dislike_artist(
    app: AppHandle,
    state: State<'_, AppState>,
    player: State<'_, Arc<Player>>,
    user_id: u64,
    name: String,
) -> Cmd<()> {
    state.db.dislike_artist(user_id, name).await?;
    let _ = app.emit("wave:bans-changed", ());
    player.purge_artist(user_id);
    if player.current().is_some_and(|t| t.user_id == user_id) {
        player.next();
    }
    Ok(())
}

#[tauri::command]
pub async fn wave_disliked_artists(state: State<'_, AppState>) -> Cmd<Vec<DislikedArtist>> {
    state.db.disliked_artists().await
}

#[tauri::command]
pub async fn wave_undislike_artist(app: AppHandle, state: State<'_, AppState>, user_id: u64) -> Cmd<()> {
    state.db.undislike_artist(user_id).await?;
    let _ = app.emit("wave:bans-changed", ());
    Ok(())
}

#[tauri::command]
pub async fn wave_clear_dislikes(app: AppHandle, state: State<'_, AppState>) -> Cmd<()> {
    state.db.clear_dislikes().await?;
    let _ = app.emit("wave:bans-changed", ());
    Ok(())
}

// ---------------------------------------------------------------- lyrics

#[tauri::command]
pub async fn lyrics_get(state: State<'_, AppState>, track: TrackDto, force: bool) -> Cmd<LyricsDto> {
    if !force {
        if let Some((cached, fetched_at)) = state.db.lyrics_get(track.id).await? {
            if cached.found || now() - fetched_at < LYRICS_NEGATIVE_TTL {
                return Ok(cached);
            }
        }
    }
    let (artist, title) = genius::query_from(&track.artist, &track.title);
    // "love nwantiti slowed": searched without the mark; the original's text is the fallback
    let version_of = lyrics::version_base(&track.title).map(|b| genius::query_from(&track.artist, &b).1).filter(|b| !b.is_empty());
    let title = version_of.clone().unwrap_or(title);
    let q = Query { artist, title, duration_ms: track.duration_ms, version_of, kind: lyrics::version_kind(&track.title) };
    let http = state.http();
    // the Musixmatch token is kept between launches: asking for a new one on
    // every start gets the address rate-limited
    const MXM_KEY: &str = "mxm:session";
    if state.lyrics.mxm_session().is_none() {
        if let Some((saved, _)) = state.db.kv_get::<String>(MXM_KEY).await? {
            state.lyrics.mxm_restore(&saved);
        }
    }
    let before = state.lyrics.mxm_session();
    let (mut found, mut failed) = lyrics::find_counted(&http, &state.lyrics, &q).await?;
    // "Название - Исполнитель" (many uploads are named this way, the usual order is the other): nothing was found with the
    // first guess, so the halves of the title are swapped and the search is made again
    if found.is_none() {
        if let Some((left, right)) = [" - ", " – ", " — "].iter().find_map(|sep| track.title.split_once(sep)) {
            let (artist2, title2) = genius::query_from(right, left);
            if !artist2.is_empty() && !title2.is_empty() && (artist2 != q.artist || title2 != q.title) {
                let q2 = Query { artist: artist2, title: title2, duration_ms: track.duration_ms, version_of: None, kind: q.kind };
                tracing::debug!(artist = %q2.artist, title = %q2.title, "lyrics: trying the title the other way round");
                if let Ok((f2, e2)) = lyrics::find_counted(&http, &state.lyrics, &q2).await {
                    failed = failed.min(e2);
                    found = f2;
                }
            }
        }
    }
    let after = state.lyrics.mxm_session();
    if after != before {
        state.db.kv_put(MXM_KEY, &after.unwrap_or_default()).await?;
    }
    let dto = lyrics_dto(track.id, found);
    tracing::info!(track = track.id, source = ?dto.source, word = dto.word_level, failed, "lyrics resolved");
    // "not found" is kept for days; with a source down it is asked again next time instead
    if dto.found || failed == 0 {
        state.db.lyrics_put(dto.clone()).await?;
    }
    Ok(dto)
}

fn lyrics_dto(track_id: u64, found: Option<lyrics::Lyrics>) -> LyricsDto {
    match found {
        Some(l) => LyricsDto {
            auto_timed:false,
            track_id,
            found: true,
            source: Some(l.source),
            synced: l.synced,
            word_level: l.word_level,
            lines: l.lines,
            url: l.url,
            cached: false,
            original: l.original,
            length_off_ms: l.length_off_ms,
            scaled_by: l.scaled_by,
        },
        None => LyricsDto {
            auto_timed:false,
            track_id,
            found: false,
            source: None,
            synced: false,
            word_level: false,
            lines: vec![],
            url: None,
            cached: false,
            original: false,
            length_off_ms: None,
            scaled_by: None,
        },
    }
}

#[derive(Serialize)]
pub struct HearDto {
    /// the audio of the track is not loaded yet: ask again a bit later
    pub wait: bool,
    pub lyrics: Option<LyricsDto>,
}

#[tauri::command]
pub async fn lyrics_timing(app:AppHandle,state:State<'_,AppState>,player:State<'_,Arc<Player>>,track_id:u64)->Cmd<HearDto>{
    let none=HearDto{wait:false,lyrics:None};
    if !crate::hear::supported()||state.config.get().ui["lyricsWordAlign"]==false||player.current().map(|t|t.id)!=Some(track_id){return Ok(none);}
    let Some((mut lyrics,_))=state.db.lyrics_get(track_id).await? else{return Ok(none);};
    if !lyrics.found||lyrics.word_level{return Ok(none);}
    let Some(audio)=player.audio_of(track_id) else{return Ok(HearDto{wait:true,lyrics:None});};
    let duration=player.current().filter(|t|t.id==track_id).map_or(0,|t|t.duration_ms);
    if duration==0||duration>600_000{return Ok(none);}
    let models=crate::portable::data(&app)?.join("models");
    let small=state.config.get().ui["lyricsHearModel"].as_str()!=Some("base");
    let heard=crate::hear::timed_words(&state.http(),&models,audio,duration,small,player.inner().clone(),track_id).await?;
    let Some(heard)=heard else{return Ok(HearDto{wait:player.current().map(|t|t.id)==Some(track_id),lyrics:None});};
    let Some(lines)=crate::lyrics_word_align::align(&lyrics.lines,&heard) else{return Ok(none);};
    if player.current().map(|t|t.id)!=Some(track_id){return Ok(none);}
    lyrics.lines=lines;lyrics.synced=true;lyrics.word_level=true;lyrics.auto_timed=true;lyrics.original=false;lyrics.scaled_by=None;lyrics.length_off_ms=None;
    state.db.lyrics_put(lyrics.clone()).await?;
    tracing::info!(track=track_id,words=heard.len(),"lyrics word timings aligned to recording");
    Ok(HearDto{wait:false,lyrics:Some(lyrics)})
}

/// No lyrics under the track's name: listen to the track (hear.rs) and look the heard words up.
/// Once per track; `force` (the "search again" button) tries again.
#[tauri::command]
pub async fn lyrics_hear(app: AppHandle, state: State<'_, AppState>, player: State<'_, Arc<Player>>, track: TrackDto, force: bool) -> Cmd<HearDto> {
    let none = HearDto { wait: false, lyrics: None };
    if state.config.get().ui["lyricsHear"] == serde_json::Value::Bool(false) || !crate::hear::supported() {
        return Ok(none);
    }
    let small=state.config.get().ui["lyricsHearModel"].as_str()!=Some("base");
    let key = format!("lyr:hear3:{}:{}",if small{"small"}else{"base"},track.id);
    if !force && state.db.kv_get::<bool>(&key).await?.is_some_and(|(_,at)|crate::db::cache::now()-at<6*3600) {
        return Ok(none);
    }
    let Some(audio) = player.audio_of(track.id) else { return Ok(HearDto { wait: true, lyrics: None }) };
    let models = crate::portable::data(&app)?.join("models");
    let cyrillic = format!("{}{}", track.artist, track.title).chars().any(|c| ('\u{400}'..='\u{4ff}').contains(&c));
    let found = crate::hear::find(&state.http(), &state.lyrics, &models, audio, track.duration_ms, cyrillic,small).await?;
    let l=match found {
        crate::hear::Heard::Deferred=>return Ok(HearDto{wait:true,lyrics:None}),
        crate::hear::Heard::NotFound=>{state.db.kv_put(&key,&true).await?;return Ok(none);},
        crate::hear::Heard::Found(l)=>l,
    };
    let dto = lyrics_dto(track.id, Some(l));
    tracing::info!(track = track.id, source = ?dto.source, "lyrics found by ear");
    state.db.lyrics_put(dto.clone()).await?;
    Ok(HearDto { wait: false, lyrics: Some(dto) })
}

// ---------------------------------------------------------------- system

/// Opens supported music pages and exact Yandex device-login pages in the default browser.
#[tauri::command]
pub fn open_external(app: AppHandle, url: String) -> Cmd<()> {
    let parsed = Url::parse(&url)?;
    let allowed = crate::external_link::allowed(&parsed);
    if !allowed {
        return Err(AppError::Config("этот адрес нельзя открыть".into()));
    }
    app.opener().open_url(parsed.as_str(), None::<&str>).map_err(|e| AppError::Other(e.to_string()))
}

#[tauri::command]
pub fn config_get(state: State<'_, AppState>) -> AppConfig {
    state.config.get()
}

#[tauri::command]
pub fn config_set_network(
    state: State<'_, AppState>,
    net_mode: NetMode,
    proxy: Option<String>,
    chrome_version: u32,
) -> Cmd<AppConfig> {
    let proxy = proxy::validate(proxy.as_deref())?;
    if net_mode == NetMode::Proxy && proxy.is_none() {
        return Err(AppError::Config("укажите адрес прокси".into()));
    }
    if !(100..=400).contains(&chrome_version) {
        return Err(AppError::Config("версия Chrome должна быть числом 100–400".into()));
    }
    let previous = state.config.get();
    let cfg = state.config.update(|c| {
        c.net_mode = net_mode;
        c.proxy = proxy;
        c.chrome_version = chrome_version;
    })?;
    if let Err(e) = state.rebuild_http() {
        // roll back so a bad value can't leave the app without a client
        state.config.update(|c| *c = previous)?;
        return Err(e);
    }
    Ok(cfg)
}

/// Checks reachability of SoundCloud with the given (not yet saved) settings.
#[tauri::command]
pub async fn net_check(state: State<'_, AppState>, net_mode: NetMode, proxy: Option<String>) -> Cmd<NetCheck> {
    let mut cfg = state.config.get();
    cfg.net_mode = net_mode;
    cfg.proxy = proxy::validate(proxy.as_deref())?;
    let client = HttpClient::new(&cfg)?;
    let started = Instant::now();
    let result = client.get("https://api-v2.soundcloud.com/", Profile::ScApi, None).await;
    let ms = started.elapsed().as_millis() as u64;
    Ok(match result {
        Ok(r) => NetCheck { ok: true, status: Some(r.status().as_u16()), ms, message: "SoundCloud доступен".into() },
        Err(AppError::Forbidden) => NetCheck {
            ok: false,
            status: Some(403),
            ms,
            message: "403: SoundCloud не пускает этот адрес — нужен другой сервер".into(),
        },
        Err(AppError::NotFound | AppError::AuthExpired) => {
            NetCheck { ok: true, status: None, ms, message: "SoundCloud доступен".into() }
        }
        Err(AppError::Http(code)) => NetCheck {
            ok: code < 500,
            status: Some(code),
            ms,
            message: format!("ответ HTTP {code}"),
        },
        Err(e) => NetCheck { ok: false, status: None, ms, message: e.to_string() },
    })
}

/// Add SoundCloud hostnames to the domain list of an already installed Flowseal Zapret.
#[tauri::command]
pub async fn zapret_sync(app: AppHandle) -> Cmd<crate::net::zapret::SyncReport> {
    crate::net::zapret::sync(&app).await
}

#[tauri::command]
pub fn config_set_ui(app: AppHandle, state: State<'_, AppState>, ui: serde_json::Value) -> Cmd<()> {
    let lang_changed = crate::lang::set_from_ui(&ui);
    crate::net::bypass::set_mode_from_ui(&ui);
    let quality_changed=crate::audio_quality::Mode::from_ui(&state.config.get().ui)!=crate::audio_quality::Mode::from_ui(&ui);
    let enable_auto=ui["qualityAutoUpgrade"]==true&&state.config.get().ui["qualityAutoUpgrade"]!=true;
    state.config.update(|c| c.ui = ui)?;
    if enable_auto {if let Some(player)=app.try_state::<Arc<Player>>() {if let Some(track)=player.current(){state.quality.auto_upgrade(&app,track.id,true);}}}
    if quality_changed {if let Some(player)=app.try_state::<Arc<Player>>() {player.clear_audio_prefetch();}}
    if lang_changed {
        crate::tray::refresh_menu(&app);
    }
    Ok(())
}

#[tauri::command]
pub async fn main_window_close(app: AppHandle, quit: bool) {
    if quit {
        app.exit(0);
    } else {
        crate::tray::hide_main(&app);
    }
}

/// Effects (speed, reverb, loudness, crossfade): live; `persist` on release of a slider.
#[tauri::command]
pub fn fx_set(state: State<'_, AppState>, player: State<'_, Arc<Player>>, fx: crate::config::FxConfig, persist: bool) -> Cmd<()> {
    player.set_fx(&fx);
    if persist {
        state.config.update(|c| c.fx = fx)?;
    }
    Ok(())
}

/// A speed hotkey pressed inside the window (the global ones go through hotkeys.rs).
#[tauri::command]
pub fn speed_preset(app: AppHandle, player: State<'_, Arc<Player>>, action: String) {
    crate::hotkeys::speed_preset(&app, player.inner(), &action);
}

#[tauri::command]
pub fn sleep_set(player: State<'_, Arc<Player>>, minutes: Option<u32>, end_of_track: bool) -> crate::player::SleepState {
    player.inner().set_sleep(minutes, end_of_track);
    player.sleep_state()
}

#[tauri::command]
pub fn queue_get(player: State<'_, Arc<Player>>, limit: usize) -> crate::player::QueueView {
    player.queue_view(limit.clamp(1, 500))
}

#[tauri::command]
pub fn queue_move(player: State<'_, Arc<Player>>, from: usize, to: usize) {
    player.inner().queue_move(from, to);
}

#[tauri::command]
pub fn queue_remove(player: State<'_, Arc<Player>>, at: usize) {
    player.inner().queue_remove(at);
}

#[tauri::command]
pub fn queue_clear(player: State<'_, Arc<Player>>) {
    player.inner().queue_clear();
}

#[tauri::command]
pub fn queue_undo(player:State<'_,Arc<Player>>) -> Cmd<()> {player.inner().undo_queue()}

#[tauri::command]
pub fn queue_play(player: State<'_, Arc<Player>>, at: usize) {
    player.inner().queue_play(at);
}

/// Own playlist edited (order changed / tracks removed): the full new order.
#[tauri::command]
pub async fn playlist_set_tracks(app: AppHandle, state: State<'_, AppState>, playlist_id: u64, track_ids: Vec<u64>) -> Cmd<()> {
    let sc = state.sc()?;
    let (method, url, body) = sc.playlist_tracks_request(playlist_id, &track_ids)?;
    sc_write_body(&app, &state, (method, url), Some(body), false).await?;
    set_cached_track_count(&state, playlist_id, track_ids.len() as u64).await
}

/// Deletes one of the user's own playlists on SoundCloud and drops it from the library list.
#[tauri::command]
pub async fn playlist_delete(app: AppHandle, state: State<'_, AppState>, playlist_id: u64) -> Cmd<()> {
    let req = state.sc()?.playlist_delete_request(playlist_id)?;
    sc_write(&app, &state, req, true).await?;
    library_playlists_fresh(&state, true).await.map(|_| ())
}

/// Mini player: open (the big window goes to the tray).
#[tauri::command]
pub async fn mini_open(app: AppHandle) -> Cmd<()> {
    crate::mini::open(&app).await.map_err(AppError::from)
}

/// `restore`: back to the big window. Async: on Windows a window created from
/// a sync command hangs (blank) — the sign-in window had the same problem.
#[tauri::command]
pub async fn mini_close(app: AppHandle, restore: bool) -> Cmd<()> {
    crate::mini::close(&app, restore);
    Ok(())
}

/// «Отчёт об ошибке»: a text file on the desktop with the facts and the end of the log, secrets cut out.
#[tauri::command]
pub async fn report_save(app: AppHandle) -> Cmd<String> {
    crate::report::save(&app).await
}

/// «Для стрима»: starts, restarts or stops the OBS page by the saved settings; the port it listens on (None: off).
#[tauri::command]
pub async fn overlay_apply(app: AppHandle) -> Cmd<Option<u16>> {
    crate::overlay::apply(&app).await.map_err(AppError::Other)
}

/// The plate over a game: the song (or its lyrics, `lyrics`) for a few seconds.
#[tauri::command]
pub async fn np_show(app: AppHandle, lyrics: bool) {
    crate::nowplaying::show(&app, lyrics).await;
}

#[tauri::command]
pub fn mini_interact(app: AppHandle) {
    crate::mini::toggle_interactive(&app);
}

#[tauri::command]
pub async fn mini_is_pinned(app: AppHandle) -> bool {
    crate::mini::pinned(&app).await
}

#[tauri::command]
pub async fn mini_set_pinned(app: AppHandle, on: bool) {
    crate::mini::set_pinned(&app, on).await;
}

#[tauri::command]
pub fn mini_resize(app: AppHandle, height: f64) {
    crate::mini::resize(&app, height);
}

/// «Итоги»: "day" | "week" | "month" | "year" | "all". For "day", `days_ago` picks the day (0 = today).
#[tauri::command]
pub async fn stats_get(state: State<'_, AppState>, period: String, days_ago: Option<i64>) -> Cmd<crate::db::cache::Stats> {
    let day = 86_400;
    let (since, until) = match period.as_str() {
        "day" => state.db.day_bounds(days_ago.unwrap_or(0)).await?,
        "week" => (now() - 7 * day, i64::MAX),
        "month" => (now() - 30 * day, i64::MAX),
        "year" => (now() - 365 * day, i64::MAX),
        _ => (0, i64::MAX),
    };
    state.db.stats(since, until).await
}

#[tauri::command]
pub fn sleep_get(player: State<'_, Arc<Player>>) -> crate::player::SleepState {
    player.sleep_state()
}

#[tauri::command]
pub fn eq_set(app: AppHandle, state: State<'_, AppState>, player: State<'_, Arc<Player>>, eq: EqConfig, persist: bool) -> Cmd<()> {
    crate::audio_commands::set_equalizer(&app,&state,&player,eq,persist)
}

#[tauri::command]
pub fn eq_comparison_get(player: State<'_,Arc<Player>>) -> crate::player::compare::Status { player.eq_comparison() }

#[tauri::command]
pub fn eq_comparison_prepare(player: State<'_,Arc<Player>>) -> Cmd<crate::player::compare::Status> { player.inner().prepare_eq_comparison() }

#[tauri::command]
pub fn eq_comparison_select(player: State<'_,Arc<Player>>, original: bool) -> Cmd<crate::player::compare::Status> { player.select_eq_comparison(original) }

#[tauri::command]
pub fn eq_comparison_stop(player: State<'_,Arc<Player>>) -> crate::player::compare::Status { player.reset_eq_comparison() }

#[derive(serde::Serialize)]
pub struct EqDevice {
    device: Option<String>,
    per_device: bool,
    /// this device already has its own equalizer
    known: bool,
}

#[derive(serde::Serialize)]
pub struct AudioDevices {
    /// every output device
    devices: Vec<String>,
    /// the picked one (None: follow the system)
    picked: Option<String>,
    /// where the sound goes now
    current: Option<String>,
    /// the system's default
    system: Option<String>,
}

#[tauri::command]
pub async fn audio_devices(state: State<'_, AppState>, player: State<'_, Arc<Player>>) -> Cmd<AudioDevices> {
    let picked = state.config.get().output_device;
    let current = player.current_device();
    // listing the devices asks the sound system and can take a few hundred ms: not on the window's thread
    let (devices, system) = tauri::async_runtime::spawn_blocking(|| (crate::player::audio::output_device_names(), crate::player::audio::system_device_name()))
        .await
        .map_err(|e| AppError::Other(e.to_string()))?;
    Ok(AudioDevices { devices, picked, current, system })
}

/// Pick the output device (None: the system's, followed as it changes).
#[tauri::command]
pub fn audio_device_set(state: State<'_, AppState>, player: State<'_, Arc<Player>>, name: Option<String>) -> Cmd<()> {
    state.config.update(|c| c.output_device = name.clone())?;
    player.set_output_device(name);
    Ok(())
}

#[tauri::command]
pub fn eq_device_get(state: State<'_, AppState>, player: State<'_, Arc<Player>>) -> EqDevice {
    let cfg = state.config.get();
    let device = player.current_device();
    EqDevice { known: device.as_ref().is_some_and(|d| cfg.eq_by_device.contains_key(d)), device, per_device: cfg.eq_per_device }
}

/// «Свой эквалайзер для каждого устройства» on / off.
#[tauri::command]
pub fn eq_per_device_set(state: State<'_, AppState>, player: State<'_, Arc<Player>>, on: bool) -> Cmd<()> {
    let device = player.current_device();
    state.config.update(|c| {
        c.eq_per_device = on;
        // switched on: the equalizer as it is now becomes this device's
        if on {
            if let Some(d) = device {
                let eq = c.eq.clone();
                c.eq_by_device.entry(d).or_insert(eq);
            }
        }
    })?;
    Ok(())
}

#[tauri::command]
pub fn discord_set(state: State<'_, AppState>, player: State<'_, Arc<Player>>, discord: DiscordConfig) -> Cmd<()> {
    let discord = DiscordConfig { app_id: discord.app_id.trim().to_owned(), ..discord };
    if !discord.app_id.is_empty() && !discord.app_id.chars().all(|c| c.is_ascii_digit()) {
        return Err(AppError::Config("Application ID — это число из discord.com/developers".into()));
    }
    state.config.update(|c| c.discord = discord.clone())?;
    player.set_discord(discord);
    Ok(())
}

#[derive(serde::Serialize)]
pub struct SystemPrefs {
    autostart: bool,
    start_minimized: bool,
    fast_protected: bool,
    notify_new: bool,
    notify_rooms: bool,
    share_listening: bool,
    stats_anon: bool,
}

/// The corners of the program's window itself (the rest of the roundness is drawn by the style sheet): Windows 11 rounds
/// a window by its own rule and lets only three choices through. "sharp" takes the rounding away, anything else keeps
/// the usual one of the system.
#[tauri::command]
pub fn window_corners(app: AppHandle, sharp: bool) {
    #[cfg(windows)]
    if let Some(w) = app.get_webview_window("main") {
        if let Ok(hwnd) = w.hwnd() {
            // DWMWA_WINDOW_CORNER_PREFERENCE = 33; 1 = do not round, 2 = round
            let pref: i32 = if sharp { 1 } else { 2 };
            // SAFETY: a valid window of this process and a four-byte value of the size the call is told
            unsafe {
                windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(hwnd.0 as _, 33, &pref as *const i32 as *const _, 4);
            }
        }
    }
    #[cfg(not(windows))]
    let _ = (app, sharp);
}

/// «Уведомлять о новых треках подписок».
#[tauri::command]
pub fn news_set(state: State<'_, AppState>, enabled: bool) -> Cmd<()> {
    state.config.update(|c| c.notify_new = enabled)?;
    Ok(())
}

/// «Уведомлять, когда друг открыл комнату».
#[tauri::command]
pub fn rooms_notify_set(state: State<'_, AppState>, enabled: bool) -> Cmd<()> {
    state.config.update(|c| c.notify_rooms = enabled)?;
    Ok(())
}

#[tauri::command]
pub fn system_get(app: AppHandle, state: State<'_, AppState>) -> SystemPrefs {
    let cfg = state.config.get();
    SystemPrefs {
        autostart: crate::autostart::is_enabled(&app),
        start_minimized: cfg.start_minimized,
        fast_protected: cfg.fast_protected,
        notify_new: cfg.notify_new,
        notify_rooms: cfg.notify_rooms,
        share_listening: cfg.share_listening,
        stats_anon: cfg.stats_anon,
    }
}

#[tauri::command]
pub fn system_set(
    app: AppHandle,
    state: State<'_, AppState>,
    player: State<'_, Arc<Player>>,
    autostart: bool,
    start_minimized: bool,
    fast_protected: bool,
) -> Cmd<()> {
    let was = state.config.get().fast_protected;
    state.config.update(|c| {
        c.start_minimized = start_minimized;
        c.fast_protected = fast_protected;
    })?;
    if was != fast_protected {
        player.set_fast_protected(fast_protected);
    }
    if autostart != crate::autostart::is_enabled(&app) {
        crate::autostart::set(&app, autostart)?;
    }
    Ok(())
}

#[tauri::command]
pub fn sync_url_get(state: State<'_, AppState>) -> String {
    crate::config::sync_base(&state.config.get().sync_url)
}

#[tauri::command]
pub fn sync_url_set(app: AppHandle, state: State<'_, AppState>, url: String) -> Cmd<()> {
    let url = url.trim().trim_end_matches('/').to_owned();
    if !url.is_empty() && !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(AppError::Config("Адрес сервера должен начинаться с https://".into()));
    }
    state.config.update(|c| c.sync_url = url)?;
    tauri::async_runtime::spawn(async move {
        app.state::<crate::sync::shared::SharedPlaylists>().reconnect(&app).await;
    });
    Ok(())
}

// ---- shared playlists

#[tauri::command]
pub async fn sp_list(app: AppHandle, sp: State<'_, crate::sync::shared::SharedPlaylists>) -> Cmd<Vec<crate::sync::shared::SpInfo>> {
    Ok(sp.list(&app).await)
}

#[derive(serde::Serialize)]
pub struct SpCreated {
    info: crate::sync::shared::SpInfo,
    link: String,
}

#[tauri::command]
pub async fn sp_create(app: AppHandle, sp: State<'_, crate::sync::shared::SharedPlaylists>, title: String, access: String) -> Cmd<SpCreated> {
    let (info, link) = sp.create(&app, title, parse_access(&access)).await?;
    Ok(SpCreated { info, link })
}

fn parse_access(s: &str) -> crate::shared_playlist::Access {
    use crate::shared_playlist::Access;
    match s {
        "closed" => Access::Closed,
        "invite" => Access::Invite,
        "open" => Access::Open,
        _ => Access::Link,
    }
}

#[tauri::command]
pub async fn sp_join(app: AppHandle, sp: State<'_, crate::sync::shared::SharedPlaylists>, link: String) -> Cmd<String> {
    Ok(sp.join(&app, &link).await?)
}

#[tauri::command]
pub async fn sp_leave(app: AppHandle, sp: State<'_, crate::sync::shared::SharedPlaylists>, channel: String) -> Cmd<()> {
    sp.leave(&app, &channel).await;
    Ok(())
}

#[tauri::command]
pub async fn sp_get(app: AppHandle, sp: State<'_, crate::sync::shared::SharedPlaylists>, channel: String) -> Cmd<crate::sync::shared::SpDetail> {
    Ok(sp.detail(&app, &channel).await?)
}

#[tauri::command]
pub fn sp_add(sp: State<'_, crate::sync::shared::SharedPlaylists>, channel: String, track_id: u64) -> Cmd<()> {
    Ok(sp.add(&channel, track_id)?)
}

#[tauri::command]
pub fn sp_remove(sp: State<'_, crate::sync::shared::SharedPlaylists>, channel: String, entry: String) -> Cmd<()> {
    Ok(sp.remove(&channel, &entry)?)
}

#[tauri::command]
pub fn sp_move(sp: State<'_, crate::sync::shared::SharedPlaylists>, channel: String, entry: String, index: usize) -> Cmd<()> {
    Ok(sp.move_to(&channel, &entry, index)?)
}

#[tauri::command]
pub fn sp_access(sp: State<'_, crate::sync::shared::SharedPlaylists>, channel: String, access: String) -> Cmd<()> {
    Ok(sp.set_access(&channel, parse_access(&access))?)
}

#[tauri::command]
pub fn sp_cover(sp: State<'_, crate::sync::shared::SharedPlaylists>, channel: String, color: Option<String>, image: Option<String>, avatar: Option<String>) -> Cmd<()> {
    Ok(sp.set_cover(&channel, color, image, avatar)?)
}

#[tauri::command]
pub fn sp_title(sp: State<'_, crate::sync::shared::SharedPlaylists>, channel: String, title: String) -> Cmd<()> {
    Ok(sp.set_title(&channel, title)?)
}

#[tauri::command]
pub fn sp_invite(sp: State<'_, crate::sync::shared::SharedPlaylists>, channel: String, user_id: u64, name: String, role: String) -> Cmd<()> {
    use crate::shared_playlist::Role;
    Ok(sp.invite(&channel, user_id, name, if role == "viewer" { Role::Viewer } else { Role::Editor })?)
}

#[tauri::command]
pub fn sp_remove_member(sp: State<'_, crate::sync::shared::SharedPlaylists>, channel: String, user_id: u64) -> Cmd<()> {
    Ok(sp.remove_member(&channel, user_id)?)
}

/// Play a shared playlist from `index`, optionally shuffled.
#[tauri::command]
pub async fn sp_play(app: AppHandle, sp: State<'_, crate::sync::shared::SharedPlaylists>, player: State<'_, Arc<Player>>, channel: String, index: usize, shuffle: bool) -> Cmd<()> {
    let d = sp.detail(&app, &channel).await?;
    let tracks: Vec<TrackDto> = d.tracks.into_iter().filter_map(|t| t.track).collect();
    if tracks.is_empty() {
        return Err(AppError::Other(crate::lang::pick("В плейлисте нет треков, которые можно включить", "There are no playable tracks in the playlist").into()));
    }
    player.set_shuffle(shuffle);
    let at = index.min(tracks.len() - 1);
    player.play_queue(tracks, at, QueueSource::List);
    Ok(())
}

#[derive(serde::Deserialize)]
pub struct NewRoom {
    name: String,
    password: String,
    /// "link" | "friends"
    access: String,
    queue_everyone: bool,
}

/// A room of our own: this device is its host.
#[tauri::command]
pub async fn room_create(app: AppHandle, state: State<'_, AppState>, rooms: State<'_, crate::sync::service::Rooms>, room: NewRoom) -> Cmd<crate::sync::service::Created> {
    use crate::{rooms::{Access, Who}, sync::{crypto, service}};
    let channel = crypto::new_channel_id();
    let name = if room.name.trim().is_empty() { state.me().map(|u| u.username).unwrap_or_else(|| "Комната".into()) } else { room.name.trim().to_owned() };
    let settings = service::default_settings(
        name,
        !room.password.is_empty(),
        if room.access == "friends" { Access::Friends } else { Access::Link },
        if room.queue_everyone { Who::Everyone } else { Who::HostOnly },
    );
    rooms.open(&app, &state, channel.clone(), room.password, true, settings).await?;
    Ok(service::Created { link: format!("{}{channel}", service::LINK_PREFIX), channel })
}

/// Join a room by link, code or the entry of a friend's live room.
#[tauri::command]
pub async fn room_join(app: AppHandle, state: State<'_, AppState>, rooms: State<'_, crate::sync::service::Rooms>, link: String, password: String) -> Cmd<()> {
    use crate::sync::service;
    let channel = service::channel_of(&link).ok_or_else(|| AppError::Other(crate::lang::pick("Это не ссылка и не код комнаты", "This is not a room link or code").into()))?;
    rooms.open(&app, &state, channel, password, false, crate::rooms::Settings::default()).await?;
    Ok(())
}

/// A `scdesk://` link that arrived before the window was ready.
#[tauri::command]
pub fn deeplink_take() -> Option<String> {
    crate::deeplink::take()
}

/// The section the window is on (for the Discord status).
#[tauri::command]
pub fn discord_section(player: State<'_, Arc<Player>>, section: String) {
    player.discord_section(Some(section));
}

/// Our rooms, with who is in them right now.
#[tauri::command]
pub async fn rooms_mine(state: State<'_, AppState>, rooms: State<'_, crate::sync::service::Rooms>) -> Cmd<Vec<crate::sync::service::MineView>> {
    Ok(rooms.mine(&state).await)
}

/// Go into one of our rooms (as its host if nobody is there).
#[tauri::command]
pub async fn room_enter(app: AppHandle, state: State<'_, AppState>, rooms: State<'_, crate::sync::service::Rooms>, channel: String) -> Cmd<()> {
    rooms.enter(&app, &state, &channel).await?;
    Ok(())
}

/// Take a room off our list (it stays for the others).
#[tauri::command]
pub async fn room_forget(state: State<'_, AppState>, rooms: State<'_, crate::sync::service::Rooms>, channel: String) -> Cmd<()> {
    if rooms.view().channel == channel {
        rooms.leave(&state).await;
    }
    crate::sync::service::mine_forget(&state, &channel).await;
    Ok(())
}

#[tauri::command]
pub async fn room_leave(state: State<'_, AppState>, rooms: State<'_, crate::sync::service::Rooms>) -> Cmd<()> {
    rooms.leave(&state).await;
    Ok(())
}

#[tauri::command]
pub fn room_view(rooms: State<'_, crate::sync::service::Rooms>) -> crate::sync::engine::RoomView {
    rooms.view()
}

#[derive(serde::Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum RoomCmd {
    Enqueue { track: TrackDto },
    Next,
    Prev,
    Play { playing: bool },
    Seek { ms: i64 },
    Kick { id: String },
    Remove { index: usize, track_id: u64 },
    Move { from: usize, to: usize, track_id: u64 },
    GiveHost { id: String },
    VoteSkip,
    VoteSkipEnabled { on: bool },
    Unban { id: String },
    QueueEveryone { on: bool },
}

#[tauri::command]
pub async fn room_cmd(state: State<'_, AppState>, rooms: State<'_, crate::sync::service::Rooms>, cmd: RoomCmd) -> Cmd<()> {
    use crate::sync::engine::Cmd as C;
    let me = state.me().map(|u| u.id.to_string()).unwrap_or_default();
    match cmd {
        RoomCmd::Enqueue { track } => rooms.cmd(C::Enqueue(crate::rooms::QueueItem { track_id: track.id, title: track.title, artist: track.artist, added_by: me, duration_ms: track.duration_ms })),
        RoomCmd::Next => rooms.cmd(C::Next),
        RoomCmd::Prev => rooms.cmd(C::Prev),
        RoomCmd::Play { playing } => rooms.cmd(C::Play(playing)),
        RoomCmd::Seek { ms } => rooms.cmd(C::Seek(ms)),
        RoomCmd::Kick { id } => rooms.cmd(C::Kick(id)),
        RoomCmd::Unban { id } => rooms.cmd(C::Unban(id)),
        RoomCmd::Remove { index, track_id } => rooms.cmd(C::Remove { index, track_id }),
        RoomCmd::Move { from, to, track_id } => rooms.cmd(C::Move { from, to, track_id }),
        RoomCmd::GiveHost { id } => rooms.cmd(C::GiveHost(id)),
        RoomCmd::VoteSkip => rooms.cmd(C::VoteSkip),
        RoomCmd::VoteSkipEnabled { on } => {
            let mut s = rooms.view_settings();
            s.vote_skip = on;
            rooms.cmd(C::Settings(s));
        }
        RoomCmd::QueueEveryone { on } => {
            let mut s = rooms.view_settings();
            s.who_can_queue = if on { crate::rooms::Who::Everyone } else { crate::rooms::Who::HostOnly };
            rooms.cmd(C::Settings(s));
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ lyrics against the sound

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct AlignDto {
    /// add this to the timestamps (positive: the lyrics are early); None: they fit as they are
    pub offset_ms: Option<i64>,
    pub confidence: f32,
}

/// How far the timed lyrics of the playing track are from the recording, from the sound itself
/// (see lyrics_align.rs). Asked once per track: the answer is kept, also "no change needed".
#[tauri::command]
pub async fn lyrics_align(state: State<'_, AppState>, player: State<'_, Arc<Player>>, track_id: u64) -> Cmd<Option<AlignDto>> {
    let key = format!("lyr:align:{track_id}");
    if let Some((cached, _)) = state.db.kv_get::<AlignDto>(&key).await? {
        return Ok(Some(cached));
    }
    let Some((lyrics, _)) = state.db.lyrics_get(track_id).await? else { return Ok(None) };
    if !lyrics.found || !lyrics.synced || lyrics.original {
        return Ok(None);
    }
    let Some(audio) = player.audio_of(track_id) else { return Ok(None) };
    let starts: Vec<u64> = lyrics.lines.iter().filter(|l| !l.text.trim().is_empty()).filter_map(|l| l.start_ms).collect();
    let found = tokio::task::spawn_blocking(move || {
        use rodio::Source;
        let dec = crate::audio_decode::open(audio).ok()?;
        let (channels, rate) = (dec.channels().max(1) as usize, dec.sample_rate().max(1));
        let samples = crate::fingerprint::mono_resampled(dec, channels, rate, 600);
        Some(crate::lyrics_align::align(&samples, &starts))
    })
    .await
    .map_err(|e| AppError::Other(e.to_string()))?;
    let Some(estimate) = found else { return Ok(None) };
    let dto = AlignDto { offset_ms: estimate.map(|e| e.offset_ms), confidence: estimate.map_or(0.0, |e| e.confidence) };
    tracing::info!(track = track_id, offset = ?dto.offset_ms, confidence = dto.confidence, "lyrics aligned to the sound");
    state.db.kv_put(&key, &dto).await?;
    Ok(Some(dto))
}

/// Debug only: what the alignment reads on up to `n` liked tracks that have timed lyrics (downloads their audio).
#[cfg(debug_assertions)]
#[tauri::command]
pub async fn lyrics_align_probe(state: State<'_, AppState>, n: usize, dump: Option<String>) -> Cmd<Vec<serde_json::Value>> {
    let ids = state.db.likes_ids().await?;
    let mut out = Vec::new();
    for id in ids.into_iter() {
        if out.len() >= n {
            break;
        }
        let Some((l, _)) = state.db.lyrics_get(id).await? else { continue };
        if !l.found || !l.synced || l.original {
            continue;
        }
        if dump.as_ref().is_some_and(|d| std::path::Path::new(d).join(format!("{id}.f32")).exists()) {
            continue;
        }
        let Some(track) = state.db.tracks_by_ids(vec![id]).await?.into_iter().next() else { continue };
        let Ok(audio) = state.sc()?.download_audio(&track).await else { continue };
        let starts: Vec<u64> = l.lines.iter().filter(|x| !x.text.trim().is_empty()).filter_map(|x| x.start_ms).collect();
        let nlines = starts.len();
        let source_name = l.source.clone().unwrap_or_default();
        let ends: Vec<u64> = l.lines.iter().filter(|x| !x.text.trim().is_empty() && x.start_ms.is_some()).map(|x| x.end_ms.unwrap_or(0)).collect();
        let words: Vec<u64> = l.lines.iter().flat_map(|x| x.words.iter().map(|w| w.start_ms)).collect();
        let dump_to = dump.clone();
        let reading = tokio::task::spawn_blocking(move || {
            use rodio::Source;
            let dec = rodio::Decoder::new(std::io::Cursor::new(audio)).ok()?;
            let (channels, rate) = (dec.channels().max(1) as usize, dec.sample_rate().max(1));
            let samples = crate::fingerprint::mono_resampled(dec.convert_samples::<f32>(), channels, rate, 600);
            if let Some(dir) = dump_to {
                let bytes: Vec<u8> = samples.iter().flat_map(|x| x.to_le_bytes()).collect();
                let _ = std::fs::create_dir_all(&dir);
                let _ = std::fs::write(std::path::Path::new(&dir).join(format!("{id}.f32")), bytes);
                let _ = std::fs::write(std::path::Path::new(&dir).join(format!("{id}.json")), serde_json::json!({ "starts": starts, "ends": ends, "words": words, "source": source_name }).to_string());
            }
            let env = crate::lyrics_align::envelope(&samples);
            crate::lyrics_align::reading(&env, &starts)
        })
        .await
        .map_err(|e| AppError::Other(e.to_string()))?;
        out.push(serde_json::json!({ "id": id, "title": track.title, "lines": nlines, "source": l.source, "reading": reading }));
    }
    Ok(out)
}

// ------------------------------------------------------------------ theme picture

/// The background picture of a custom theme (a data URL made by the editor): in the database, not in
/// config.json, which is rewritten whenever the volume or the equalizer changes.
const THEME_BG_MAX: usize = 2_000_000;

#[tauri::command]
pub async fn theme_bg_get(state: State<'_, AppState>, id: String) -> Cmd<Option<String>> {
    Ok(state.db.kv_get::<String>(&format!("theme:bg:{id}")).await?.map(|(v, _)| v))
}

#[tauri::command]
pub async fn theme_bg_set(state: State<'_, AppState>, id: String, data: String) -> Cmd<()> {
    if data.len() > THEME_BG_MAX || !data.starts_with("data:image/") {
        return Err(AppError::Config("картинка слишком большая или не картинка".into()));
    }
    state.db.kv_put(&format!("theme:bg:{id}"), &data).await?;
    Ok(())
}

#[tauri::command]
pub async fn theme_bg_delete(state: State<'_, AppState>, id: String) -> Cmd<()> {
    state.db.kv_delete(&format!("theme:bg:{id}")).await?;
    Ok(())
}

// ------------------------------------------------------------------ friends

#[tauri::command]
pub fn friends_list(friends: State<'_, crate::sync::friends::Friends>) -> crate::sync::friends::FriendsView {
    friends.view()
}

#[tauri::command]
pub fn friend_ids(friends: State<'_, crate::sync::friends::Friends>) -> Vec<u64> {
    friends.ids()
}

#[tauri::command]
pub async fn friend_request(app: AppHandle, friends: State<'_, crate::sync::friends::Friends>, user: UserDto) -> Cmd<()> {
    Ok(friends.request(&app, user.id, user.username, user.avatar_url).await?)
}

#[tauri::command]
pub async fn friend_accept(app: AppHandle, friends: State<'_, crate::sync::friends::Friends>, id: u64) -> Cmd<()> {
    Ok(friends.accept(&app, id).await?)
}

#[tauri::command]
pub fn friend_decline(app: AppHandle, friends: State<'_, crate::sync::friends::Friends>, id: u64) {
    friends.decline(&app, id);
}

#[tauri::command]
pub fn friend_cancel(app: AppHandle, friends: State<'_, crate::sync::friends::Friends>, id: u64) {
    friends.cancel(&app, id);
}

#[tauri::command]
pub async fn friend_remove(app: AppHandle, friends: State<'_, crate::sync::friends::Friends>, id: u64) -> Cmd<()> {
    Ok(friends.remove(&app, id).await?)
}

/// A friend is invited to a room (`kind` "room", `link` the room link; its password comes from our list) or to a
/// shared playlist (`kind` "playlist", the link with its key).
#[tauri::command]
pub async fn friend_invite(app: AppHandle, state: State<'_, AppState>, friends: State<'_, crate::sync::friends::Friends>, id: u64, kind: String, link: String, title: String) -> Cmd<()> {
    let mut password = String::new();
    if kind == "room" {
        let channel = link.rsplit('/').next().unwrap_or_default();
        if let Some(r) = crate::sync::service::mine_load(&state).await.into_iter().find(|r| r.channel == channel) {
            password = r.password;
        }
    }
    Ok(friends.invite(&app, id, &kind, link, title, password).await?)
}

/// What the friends are listening to right now (only those who share it with us).
#[tauri::command]
pub async fn friends_listening(app: AppHandle, friends: State<'_, crate::sync::friends::Friends>) -> Cmd<Vec<crate::sync::friends::Listening>> {
    Ok(friends.listening(&app).await?)
}

/// «Считать меня в общей статистике» (anonymous, see stats.rs).
#[tauri::command]
pub fn stats_set(state: State<'_, AppState>, on: bool) -> Cmd<()> {
    state.config.update(|c| c.stats_anon = on)?;
    Ok(())
}

/// Whether friends see what we listen to.
#[tauri::command]
pub async fn friends_share_set(app: AppHandle, state: State<'_, AppState>, friends: State<'_, crate::sync::friends::Friends>, on: bool) -> Cmd<()> {
    state.config.update(|c| c.share_listening = on)?;
    friends.publish_now(&app).await;
    Ok(())
}

#[tauri::command]
pub fn friend_invite_dismiss(app: AppHandle, friends: State<'_, crate::sync::friends::Friends>, id: String) {
    friends.dismiss(&app, &id);
}

/// Live rooms of our friends.
#[tauri::command]
pub async fn rooms_live(state: State<'_, AppState>, host_ids: Vec<u64>) -> Cmd<Vec<crate::sync::service::LiveRoom>> {
    // a raw network error would show the server address: say what it means instead
    crate::sync::service::live_rooms(&state, host_ids).await.map_err(|e| {
        tracing::debug!(error = %e, "live rooms failed");
        AppError::Network(crate::lang::pick(
            "Сервер синхронизации сейчас недоступен. Проверьте интернет и попробуйте позже.",
            "The sync server is unreachable right now. Check your connection and try again later.",
        ).into())
    })
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct AutoPause {
    call: bool,
    game: bool,
}

#[tauri::command]
pub fn autopause_get(state: State<'_, AppState>) -> AutoPause {
    let c = state.config.get();
    AutoPause { call: c.auto_pause_call, game: c.auto_pause_game }
}

#[tauri::command]
pub fn autopause_set(state: State<'_, AppState>, value: AutoPause) -> Cmd<()> {
    state.config.update(|c| {
        c.auto_pause_call = value.call;
        c.auto_pause_game = value.game;
    })?;
    Ok(())
}

/// Backup file with likes, dislikes, history, wave signals and settings. `None`: cancelled.
#[tauri::command]
pub async fn backup_export(app: AppHandle, state: State<'_, AppState>) -> Cmd<Option<String>> {
    crate::backup::export(&app, &state).await
}

#[tauri::command]
pub async fn backup_import(app: AppHandle, state: State<'_, AppState>) -> Cmd<Option<crate::backup::BackupStats>> {
    let r = crate::backup::import(&app, &state).await?;
    if r.is_some() {
        let _ = app.emit("likes:changed", ());
    }
    Ok(r)
}

/// The end of today's log, for «Скопировать лог» in Настройки (to send with an error report).
#[tauri::command]
pub async fn log_tail(app: AppHandle, lines: usize) -> Cmd<String> {
    let dir = crate::portable::log(&app).map_err(|e| AppError::Other(e.to_string()))?;
    let mut newest: Option<(std::time::SystemTime, std::path::PathBuf)> = None;
    if let Ok(mut rd) = tokio::fs::read_dir(&dir).await {
        while let Ok(Some(e)) = rd.next_entry().await {
            if let Ok(m) = e.metadata().await {
                let t = m.modified().unwrap_or(std::time::UNIX_EPOCH);
                if newest.as_ref().map_or(true, |(n, _)| t > *n) {
                    newest = Some((t, e.path()));
                }
            }
        }
    }
    let Some((_, path)) = newest else { return Ok(String::new()) };
    let bytes = tokio::fs::read(&path).await?;
    let text = String::from_utf8_lossy(&bytes);
    let all: Vec<&str> = text.lines().collect();
    let from = all.len().saturating_sub(lines.clamp(1, 2000));
    Ok(format!("SC Desk {}\n{}", env!("CARGO_PKG_VERSION"), all[from..].join("\n")))
}

/// Liked tracks whose (cached) lyrics contain the words typed: the track and the matching line.
#[derive(serde::Serialize)]
pub struct LyricHit {
    pub track: TrackDto,
    pub line: String,
}

#[tauri::command]
pub async fn lyrics_search_global(state: State<'_, AppState>, query: String) -> Cmd<Vec<TrackDto>> {
    use futures::StreamExt;
    let q = query.trim();
    if q.chars().count() < 4 {
        return Ok(Vec::new());
    }
    let http = state.http();
    let songs = crate::api::lyrics::search_by_lyrics(&http, &state.lyrics, q).await?;
    let sc = state.sc()?;
    // each song found on SoundCloud (in the order of the search), a few at a time
    let found: Vec<Option<crate::api::soundcloud::ScTrack>> = futures::stream::iter(songs)
        .map(|(artist, title, ms)| {
            let sc = &sc;
            async move { crate::charts::find_by_name(sc, &artist, &title, ms).await }
        })
        .buffered(4)
        .collect()
        .await;
    let tracks: Vec<crate::api::soundcloud::ScTrack> = found.into_iter().flatten().collect();
    state.db.upsert_tracks(tracks.clone()).await?;
    Ok(crate::home::unique_songs(tracks).iter().map(TrackDto::from).collect())
}

/// The same song liked more than once (uploaded by several people, or twice): groups of two and more, the most
/// played upload first (the one to keep). Songs of the same length (within 4 s) and the same title by the strict rule.
#[tauri::command]
pub async fn likes_duplicates(state: State<'_, AppState>) -> Cmd<Vec<Vec<TrackDto>>> {
    let liked = state.db.liked_full(1_000_000).await?;
    let keys: Vec<crate::dedupe::TitleKey> = liked.iter().map(crate::dedupe::key).collect();
    let mut by_length: Vec<usize> = (0..liked.len()).collect();
    by_length.sort_by_key(|&i| liked[i].duration);
    // union-find over the pairs of equal length that are the same song
    let mut parent: Vec<usize> = (0..liked.len()).collect();
    fn root(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    for (a, &i) in by_length.iter().enumerate() {
        for &j in by_length[a + 1..].iter().take_while(|&&j| liked[j].duration - liked[i].duration <= 4_000) {
            if crate::dedupe::same_song_strict(&keys[i], &keys[j]) {
                let (ri, rj) = (root(&mut parent, i), root(&mut parent, j));
                if ri != rj {
                    parent[ri] = rj;
                }
            }
        }
    }
    let mut groups: std::collections::HashMap<usize, Vec<usize>> = std::collections::HashMap::new();
    for i in 0..liked.len() {
        let r = root(&mut parent, i);
        groups.entry(r).or_default().push(i);
    }
    let mut out: Vec<Vec<TrackDto>> = groups
        .into_values()
        .filter(|g| g.len() >= 2)
        .map(|mut g| {
            g.sort_by_key(|&i| std::cmp::Reverse(liked[i].playback_count.unwrap_or(0)));
            g.into_iter().map(|i| TrackDto::from(&liked[i])).collect()
        })
        .collect();
    out.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a[0].title.cmp(&b[0].title)));
    out.truncate(300);
    Ok(out)
}

/// «Перевод» of the lines of a song into `to` ("ru", "en"), kept for the track.
#[tauri::command]
pub async fn lyrics_translate(state: State<'_, AppState>, track_id: u64, lines: Vec<String>, to: String) -> Cmd<Vec<String>> {
    let to: String = to.chars().filter(|c| c.is_ascii_alphabetic() || *c == '-').take(8).collect();
    let key = format!("lyr:tr:{track_id}:{to}");
    if let Some((cached, _)) = state.db.kv_get::<Vec<String>>(&key).await? {
        if cached.len() == lines.len() {
            return Ok(cached);
        }
    }
    let out = crate::api::translate::translate_lines(&state.http(), &lines, &to).await?;
    // all failed (offline, both services refuse): not kept, asked again next time, and said so
    if lines.iter().any(|l| !l.trim().is_empty()) && !out.iter().zip(&lines).any(|(t, l)| !l.trim().is_empty() && !t.is_empty()) {
        return Err(AppError::Network("Перевод сейчас недоступен: сервис отказывает, попробуйте позже".into()));
    }
    state.db.kv_put(&key, &out).await?;
    Ok(out)
}

#[tauri::command]
pub async fn likes_search_lyrics(state: State<'_, AppState>, query: String) -> Cmd<Vec<LyricHit>> {
    let q = query.trim().to_lowercase();
    if q.chars().count() < 3 {
        return Ok(Vec::new());
    }
    let rows = state.db.likes_by_lyrics(q.clone(), 40).await?;
    Ok(rows
        .into_iter()
        .map(|(track, text)| {
            let line = text.lines().find(|l| l.to_lowercase().contains(&q)).unwrap_or_default().to_owned();
            LyricHit { track, line }
        })
        .collect())
}

#[derive(serde::Serialize, Clone)]
pub struct LyricsIndex {
    done: u64,
    total: u64,
    running: bool,
}

static LYRICS_INDEXING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

async fn index_status(state: &AppState) -> LyricsIndex {
    let (done, total) = state.db.lyrics_index_status().await.unwrap_or((0, 0));
    LyricsIndex { done, total, running: LYRICS_INDEXING.load(std::sync::atomic::Ordering::SeqCst) }
}

#[tauri::command]
pub async fn lyrics_index_status(state: State<'_, AppState>) -> Cmd<LyricsIndex> {
    Ok(index_status(&state).await)
}

/// Looks lyrics up for every liked track that has none cached, slowly (one every 1.5 s) in the
/// background, so that "search by lyrics" covers the whole library. `stop` ends it.
#[tauri::command]
pub async fn lyrics_index_run(app: AppHandle, start: bool) -> Cmd<()> {
    use std::sync::atomic::Ordering;
    if !start {
        LYRICS_INDEXING.store(false, Ordering::SeqCst);
        return Ok(());
    }
    if LYRICS_INDEXING.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    tauri::async_runtime::spawn(async move {
        loop {
            if !LYRICS_INDEXING.load(Ordering::SeqCst) {
                break;
            }
            let state = app.state::<AppState>();
            let Ok(batch) = state.db.likes_without_lyrics(10).await else { break };
            if batch.is_empty() {
                break;
            }
            for track in batch {
                if !LYRICS_INDEXING.load(Ordering::SeqCst) {
                    break;
                }
                // an error is stored as "none found" for now: such a record is looked up again once its
                // time-to-live has run out, so the run never loops on one track
                if lyrics_get(app.state::<AppState>(), track.clone(), false).await.is_err() {
                    let _ = state.db.lyrics_put(LyricsDto { track_id: track.id, found: false, ..Default::default() }).await;
                }
                let _ = app.emit("lyrics:index", index_status(&state).await);
                tokio::time::sleep(Duration::from_millis(1500)).await;
            }
        }
        LYRICS_INDEXING.store(false, Ordering::SeqCst);
        let state = app.state::<AppState>();
        let _ = app.emit("lyrics:index", index_status(&state).await);
    });
    Ok(())
}

/// Own hotkeys changed in Настройки: re-register the global ones.
#[tauri::command]
pub fn hotkeys_apply(app: AppHandle, hotkeys: serde_json::Value) {
    crate::hotkeys::apply(&app, &hotkeys);
}

/// Full-screen visualizer on / off (the spectrum is computed only while on).
#[tauri::command]
pub fn viz_set(app: AppHandle, on: bool) {
    crate::viz::set(&app, on);
}

#[tauri::command]
pub async fn track_dates(state:State<'_,AppState>,ids:Vec<u64>)->Cmd<Vec<serde_json::Value>>{
    if ids.len()>500{return Err(AppError::Config("Слишком много треков в запросе дат".into()));}state.db.track_dates(ids).await
}
