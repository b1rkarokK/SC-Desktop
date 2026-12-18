//! Queue + playback state. Lives in Rust so tray and global hotkeys work even
//! when the window (and its JS) is hidden.

pub mod audio;
pub mod eq;
pub mod fx;
pub use crate::audio_decode as decode;
pub mod compare;
mod widget;

use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::Duration,
};

use rand::seq::SliceRandom;
use serde::Serialize;
pub use crate::playback_session::{QueueSource, RepeatMode};
use crate::playback_session::{QueueSession, StoredPlayback, PlaybackCursor, SESSION_KEY, CURSOR_KEY};
use tauri::{AppHandle, Emitter, Manager};

use self::{
    audio::{AudioCmd, AudioEvent, AudioHandle},
    eq::EqShared,
    fx::FxShared,
};
use crate::{
    config::{DiscordConfig, EqConfig, FxConfig},
    discord::{Discord, Presence},
    error::{AppError, AppResult},
    models::TrackDto,
    state::AppState,
    tray, wave,
};

/// SoundCloud allows 15 000 play-stream resolutions per 24 h; stay below it.
const STREAM_QUOTA: u32 = 14_500;
/// Consecutive unplayable tracks to skip automatically before stopping.
const MAX_AUTO_SKIPS: u32 = 5;
/// "Previous" restarts the track if we're further in than this.
const PREV_RESTART_MS: u64 = 3_000;
/// Start fetching the next wave batch when this few tracks are left.
/// How many of the next tracks are downloaded ahead of time (each is a few MB in memory).
const PREFETCH_AHEAD: usize = 2;
const WAVE_PREFETCH_LEFT: usize = 3;
const WAVE_BATCH: usize = 25;
/// Smart Shuffle: a recommendation after every this many list tracks, at most this many.
const SMART_EVERY: usize = 3;
const SMART_MAX: usize = 40;
/// Moving on before this (or before this % of the track) counts as a skip.
const SKIP_EARLY_MS: u64 = 30_000;
const SKIP_EARLY_PCT: u64 = 35;

#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub track: Option<TrackDto>,
    pub playing: bool,
    pub loading: bool,
    pub position_ms: u64,
    pub volume: f32,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub source: QueueSource,
    pub queue_len: usize,
    pub queue_pos: usize,
    /// Smart Shuffle: recommendations are mixed into the list
    pub smart: bool,
    /// the current track is such a recommendation
    pub recommended: bool,
    /// playback rate (slowed / sped up): track time runs this fast; 1 for
    /// tracks in SoundCloud's widget, which effects don't touch
    pub speed: f32,
    /// the track plays in SoundCloud's own widget: the equalizer and effects cannot reach it
    pub widget: bool,
    pub can_undo_queue: bool,
}

/// Tracks skipped in a row because they are disliked.
static DISLIKE_SKIPS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

struct State {
    queue: Vec<TrackDto>,
    /// Play order (indices into `queue`); identity unless shuffled.
    order: Vec<usize>,
    pos: usize,
    active: bool,
    playing: bool,
    loading: bool,
    shuffle: bool,
    repeat: RepeatMode,
    volume: f32,
    source: QueueSource,
    failures: u32,
    wave_fetching: bool,
    smart: bool,
    /// tracks Smart Shuffle put into the queue
    smart_ids: HashSet<u64>,
    /// bumped on every new list: a late Smart Shuffle fill for an old list is dropped
    list_gen: u64,
    queue_context: serde_json::Value,
}

impl State {
    /// Wave tracks and Smart Shuffle recommendations teach the wave.
    fn learns_from_current(&self) -> bool {
        self.source == QueueSource::Wave || self.current().is_some_and(|t| self.smart_ids.contains(&t.id))
    }

    /// Takes upcoming tracks matching `drop` out of the play order.
    fn drop_upcoming(&mut self, drop: impl Fn(&TrackDto) -> bool) {
        let pos = self.pos;
        let keep: Vec<bool> = self.queue.iter().map(|t| !drop(t)).collect();
        let old_order = std::mem::take(&mut self.order);
        // played part + current stay untouched
        let preserved = pos.saturating_add(1).min(old_order.len());
        let mut new_order = old_order[..preserved].to_vec();
        new_order.extend(old_order.iter().skip(preserved).copied().filter(|&i| keep.get(i).copied().unwrap_or(false)));
        self.order = new_order;
    }

    fn current(&self) -> Option<&TrackDto> {
        if !self.active {
            return None;
        }
        self.order.get(self.pos).and_then(|&i| self.queue.get(i))
    }

    fn rebuild_order(&mut self, keep_index: Option<usize>) {
        let n = self.queue.len();
        let mut order: Vec<usize> = (0..n).collect();
        match (self.shuffle, keep_index) {
            (true, Some(cur)) => {
                order.retain(|&i| i != cur);
                order.shuffle(&mut rand::thread_rng());
                order.insert(0, cur);
                spread_order(&mut order, |i| self.queue[i].user_id);
                self.pos = 0;
            }
            (true, None) => {
                order.shuffle(&mut rand::thread_rng());
                spread_order(&mut order, |i| self.queue[i].user_id);
                self.pos = 0;
            }
            (false, Some(cur)) => self.pos = cur,
            (false, None) => self.pos = 0,
        }
        self.order = order;
    }
}

/// A shuffled order without one artist twice in a row where it can be helped: a track that follows the same artist
/// swaps with the nearest later one by somebody else. The first track stays where it is.
fn spread_order(order: &mut [usize], artist: impl Fn(usize) -> u64) {
    let n = order.len();
    // how many neighbours of this place share its artist
    let clashes = |order: &[usize], at: usize| -> usize {
        let mut c = 0;
        if at > 0 && artist(order[at]) == artist(order[at - 1]) {
            c += 1;
        }
        if at + 1 < n && artist(order[at]) == artist(order[at + 1]) {
            c += 1;
        }
        c
    };
    for i in 1..n {
        if artist(order[i]) != artist(order[i - 1]) {
            continue;
        }
        // the swap partner (anywhere but the first place) that leaves fewer same-artist neighbours than before
        let before = |order: &[usize], j: usize| clashes(order, i) + clashes(order, j);
        let mut best: Option<usize> = None;
        let mut best_score = before(order, i);
        for j in 1..n {
            if j == i || j + 1 == i || j == i + 1 {
                continue;
            }
            order.swap(i, j);
            let after = clashes(order, i) + clashes(order, j);
            order.swap(i, j);
            // compare with what both places had before the swap
            let was = clashes(order, i) + clashes(order, j);
            if after < was && after < best_score {
                best_score = after;
                best = Some(j);
            }
        }
        if let Some(j) = best {
            order.swap(i, j);
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct QueueItem {
    /// place in the play order
    pub at: usize,
    pub track: TrackDto,
    /// added by Smart Shuffle
    pub recommended: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct QueueView {
    /// place of the current track (None: nothing playing yet)
    pub current: Option<usize>,
    pub items: Vec<QueueItem>,
    /// how many follow the current one in total
    pub upcoming: usize,
    pub source: QueueSource,
    pub can_undo: bool,
}

#[derive(Default)]
struct SleepTimer {
    until: Option<std::time::Instant>,
    end_of_track: bool,
    /// bumped on every change: an older timer task finds it stale
    id: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SleepState {
    pub remaining_s: Option<u64>,
    pub end_of_track: bool,
}

const DRM_ONLY_KEY: &str = "drm_only";
/// a public DRM-only track (gazz / меня плавит), for the warm-up when none is known yet
const WARM_SAMPLE: u64 = 1_505_419_138;

enum Fetched {
    /// decoded natively
    Bytes(Vec<u8>),
    /// DRM-only: SoundCloud's widget plays it
    /// the track id the widget plays (a full upload may stand in for a Go+ preview)
    Widget(u64),
}

/// What the user asked of the player, for a room to take over.
#[derive(Debug, Clone)]
pub enum RoomAction {
    Play(bool),
    Seek(u64),
    Next,
    Prev,
    /// a track put in the queue: in a room it goes to the room's queue
    Enqueue(Vec<TrackDto>),
    /// a track clicked to play: the host's plays at once, a member's goes to the queue
    PlayNow(TrackDto),
    /// the wave would replace what the room plays
    NoWave,
}

/// Tracks this long and longer (mixes, podcasts) are continued from where they were left.
const RESUME_MIN_MS: u64 = 20 * 60_000;
/// …unless the place is within this much of the start or of the end
const RESUME_EDGE_MS: u64 = 15_000;

/// Where a long track was left (kv "resume:<id>"), if that is worth going back to.
async fn resume_at(state: &AppState, id: u64, duration_ms: u64) -> Option<u64> {
    let (ms, _) = state.db.kv_get::<u64>(&format!("resume:{id}")).await.ok().flatten()?;
    (ms > RESUME_EDGE_MS && ms + RESUME_EDGE_MS < duration_ms).then_some(ms)
}

pub struct Player {
    app: AppHandle,
    audio: AudioHandle,
    /// SoundCloud's own player for DRM-only tracks (see widget.rs)
    widget: widget::Widget,
    /// the current track plays in the widget, not natively
    external: std::sync::atomic::AtomicBool,
    /// while we are in a room the room decides: the play / seek / next / previous that come from the
    /// window, the keys, the media panel and the tray are handed to it (true = handled)
    room_route: Mutex<Option<Arc<dyn Fn(RoomAction) -> bool + Send + Sync>>>,
    /// tracks known to be DRM-only: go straight to the widget (kv "drm_only")
    drm_only: Mutex<HashSet<u64>>,
    /// a Go+ preview played through someone else's upload: (track id, seconds the
    /// recording is shifted by in that upload). The lyrics shift with it.
    stand_in: Mutex<Option<(u64, f32)>>,
    /// the next track's audio, fetched while the current one plays (one slot)
    prefetched: Mutex<Vec<(u64, Arc<Vec<u8>>, Option<f32>)>>,
    prefetch_pending: Arc<Mutex<HashSet<u64>>>,
    /// counts the starts and stops of the Alt preview: a start whose download ends after a stop is dropped
    preview_seq: AtomicU64,
    /// the audio of the track that plays now (for the lyrics alignment, see lyrics_align.rs)
    last_audio: Mutex<Option<(u64, Arc<Vec<u8>>)>>,
    eq: Arc<EqShared>,
    fx: Arc<FxShared>,
    compare_seq: Arc<AtomicU64>,
    compare_state: Mutex<compare::Status>,
    /// name of the output device the stream plays to
    device: Mutex<Option<String>>,
    /// generation of the track a room asked to hold paused at 0:00 once it is loaded (0: none)
    hold_gen: AtomicU64,
    /// the track now loading goes in held (set between Load and the state update)
    room_held: std::sync::atomic::AtomicBool,
    /// loudness gain per track, measured once
    gains: Mutex<std::collections::HashMap<u64, fx::Analysis>>,
    /// the next load crossfades from the playing track
    crossfade_next: std::sync::atomic::AtomicBool,
    crossfade: Mutex<f32>,
    /// sleep timer: (deadline, after this track, id)
    sleep: Mutex<SleepTimer>,
    /// the night's quieter volume: a factor 0.2 … 1 (bits of an f32), eased towards its target (see night_loop)
    night: std::sync::atomic::AtomicU32,
    discord: Discord,
    /// Windows media panel ("now playing" of the volume flyout, lock screen)
    smtc: crate::smtc::Smtc,
    st: Mutex<State>,
    /// Incremented on every load; stale downloads/events are dropped.
    generation: AtomicU64,
    /// the play that is going on now, written to the listening log when it ends (listening.rs)
    listen_open: Mutex<Option<OpenListen>>,
    self_ref: std::sync::OnceLock<std::sync::Weak<Player>>,
    needs_load: std::sync::atomic::AtomicBool,
    pending_resume: Mutex<Option<(u64,u64)>>,
    queue_undo: Mutex<Option<QueueSession<TrackDto>>>,
    session_dirty: std::sync::atomic::AtomicBool,
    session_changed: tokio::sync::Notify,
    session_io: tokio::sync::Mutex<()>,
    session_revision: AtomicU64,
}

/// A play in progress: what the listening log needs when it is over.
struct OpenListen {
    track_id: u64,
    at: i64,
    duration_ms: u64,
    wave: bool,
}

impl Player {
    pub fn start(app: AppHandle) -> AppResult<Arc<Self>> {
        let cfg = app.state::<AppState>().config.get();
        let eq = EqShared::new(cfg.eq.clone());
        let fx = FxShared::new(cfg.fx.reverb, cfg.fx.speed, cfg.fx.normalize);
        let (audio, mut events) = audio::spawn(eq.clone(), fx.clone())?;
        audio.send(AudioCmd::Crossfade(Duration::from_secs_f32(cfg.fx.crossfade.clamp(0.0, 12.0))));
        let volume = cfg.volume.clamp(0.0, 1.0);
        audio.send(AudioCmd::Volume(volume));

        let widget = widget::Widget::new(app.clone(), audio.events(), volume);
        let smtc = crate::smtc::Smtc::start(app.clone());
        let player = Arc::new(Self {
            app,
            audio,
            widget,
            external: std::sync::atomic::AtomicBool::new(false),
            drm_only: Mutex::new(HashSet::new()),
            stand_in: Mutex::new(None),
            prefetched: Mutex::new(Vec::new()),
            prefetch_pending: Arc::new(Mutex::new(HashSet::new())),
            preview_seq: AtomicU64::new(0),
            listen_open: Mutex::new(None),
            self_ref: std::sync::OnceLock::new(),
            needs_load: std::sync::atomic::AtomicBool::new(false),
            pending_resume: Mutex::new(None),
            queue_undo: Mutex::new(None),
            session_dirty: std::sync::atomic::AtomicBool::new(false),
            session_changed: tokio::sync::Notify::new(),
            session_io: tokio::sync::Mutex::new(()),
            session_revision: AtomicU64::new(0),
            last_audio: Mutex::new(None),
            eq,
            fx,
            compare_seq: Arc::new(AtomicU64::new(0)),
            compare_state: Mutex::new(compare::Status::default()),
            device: Mutex::new(None),
            hold_gen: AtomicU64::new(0),
            room_held: std::sync::atomic::AtomicBool::new(false),
            gains: Mutex::new(std::collections::HashMap::new()),
            crossfade_next: std::sync::atomic::AtomicBool::new(false),
            crossfade: Mutex::new(cfg.fx.crossfade.clamp(0.0, 12.0)),
            sleep: Mutex::new(SleepTimer::default()),
            night: std::sync::atomic::AtomicU32::new(1.0f32.to_bits()),
            discord: Discord::start(cfg.discord.clone()),
            room_route: Mutex::new(None),
            smtc,
            st: Mutex::new(State {
                queue: Vec::new(),
                order: Vec::new(),
                pos: 0,
                active: false,
                playing: false,
                loading: false,
                shuffle: false,
                repeat: RepeatMode::Off,
                volume,
                source: QueueSource::List,
                failures: 0,
                wave_fetching: false,
                smart: false,
                smart_ids: HashSet::new(),
                list_gen: 0,
                queue_context: serde_json::Value::Null,
            }),
            generation: AtomicU64::new(0),
        });

        let _ = player.self_ref.set(Arc::downgrade(&player));
        player.restore_session();
        let session = player.clone();
        tauri::async_runtime::spawn(async move { session.session_loop().await; });
        let night = player.clone();
        tauri::async_runtime::spawn(async move { night.night_loop().await });
        let resume = player.clone();
        tauri::async_runtime::spawn(async move { resume.resume_loop().await });

        let p = player.clone();
        tauri::async_runtime::spawn(async move {
            let known = p.app.state::<AppState>().db.kv_get::<Vec<u64>>(DRM_ONLY_KEY).await;
            if let Ok(Some((ids, _))) = known {
                p.drm_only.lock().unwrap_or_else(|e| e.into_inner()).extend(ids);
            }
            // once the app has settled, warm SoundCloud's player up for protected tracks
            tokio::time::sleep(std::time::Duration::from_secs(20)).await;
            let state = p.app.state::<AppState>();
            if state.credentials().is_some() && state.config.get().fast_protected {
                let sample = p.drm_only.lock().unwrap_or_else(|e| e.into_inner()).iter().next().copied().unwrap_or(WARM_SAMPLE);
                p.widget.warm_up(sample);
            }
        });
        let p = player.clone();
        tauri::async_runtime::spawn(async move {
            while let Some(ev) = events.recv().await {
                p.on_audio_event(ev);
            }
        });
        Ok(player)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn saved_queue(&self) -> Option<QueueSession<TrackDto>> {
        let s=self.lock();
        let track=s.order.get(s.pos).and_then(|&i|s.queue.get(i))?;
        let position_ms=if s.loading {
            self.pending_resume.lock().unwrap_or_else(|p|p.into_inner()).filter(|(id,_)|*id==track.id).map_or(0,|(_,ms)|ms)
        } else if s.active { self.position_ms() } else { 0 };
        let state=self.app.state::<AppState>();
        Some(QueueSession {queue:s.queue.clone(),order:s.order.clone(),pos:s.pos,position_ms,
            shuffle:s.shuffle,repeat:s.repeat,source:s.source,smart:s.smart,
            smart_ids:s.smart_ids.iter().copied().collect(),was_playing:s.playing||s.loading,
            wave_context:s.queue_context.clone(),mood:state.wave.mood(),vibe:state.wave.vibe()})
    }

    fn apply_saved_queue(&self, saved: QueueSession<TrackDto>) {
        let Some(track)=saved.current().cloned() else {return};
        let state=self.app.state::<AppState>();
        state.wave.set_mood(if ["normal","fresh","familiar"].contains(&saved.mood.as_str()) {&saved.mood} else {"normal"});
        state.wave.set_vibe(if crate::wave_vibe::is_vibe(&saved.vibe) {&saved.vibe} else {"any"});
        state.wave.set_context(crate::wave::WaveContext::restore(&saved.wave_context));
        let mut s=self.lock();
        s.queue=saved.queue;s.order=saved.order;s.pos=saved.pos;s.shuffle=saved.shuffle;
        s.repeat=saved.repeat;s.source=saved.source;s.smart=saved.smart;
        let known:HashSet<u64>=s.queue.iter().map(|t|t.id).collect();
        s.smart_ids=saved.smart_ids.into_iter().filter(|id|known.contains(id)).collect();
        s.active=true;s.playing=false;s.loading=false;s.wave_fetching=false;s.failures=0;s.list_gen+=1;
        s.queue_context=saved.wave_context;
        *self.pending_resume.lock().unwrap_or_else(|p|p.into_inner())=Some((track.id,saved.position_ms));
        self.needs_load.store(true,Ordering::SeqCst);
    }

    fn restore_session(&self) {
        let state=self.app.state::<AppState>();
        let saved=tauri::async_runtime::block_on(async {
            let mut saved=state.db.kv_get::<StoredPlayback<TrackDto>>(SESSION_KEY).await.ok().flatten()?.0;
            if saved.version!=1 || !saved.current.sanitize(|t|t.duration_ms) {return None;}
            if saved.previous.as_mut().is_some_and(|q|!q.sanitize(|t|t.duration_ms)) {saved.previous=None;}
            if let Ok(Some((cursor,_)))=state.db.kv_get::<PlaybackCursor>(CURSOR_KEY).await {
                saved.apply_cursor(&cursor,|t|t.id,|t|t.duration_ms);
            }
            Some(saved)
        });
        if let Some(saved)=saved {
            self.session_revision.store(saved.revision,Ordering::SeqCst);
            *self.queue_undo.lock().unwrap_or_else(|p|p.into_inner())=saved.previous;
            self.apply_saved_queue(saved.current);
            tracing::info!("playback session restored paused");
        }
    }

    /// One writer serializes snapshots and cursors; an old cursor never attaches
    /// to another queue revision, even if a track appears more than once.
    pub async fn persist_session(&self) -> AppResult<()> {
        let _io=self.session_io.lock().await;
        let state=self.app.state::<AppState>();
        if self.session_dirty.swap(false,Ordering::SeqCst) {
            if let Some(current)=self.saved_queue() {
                let revision=self.session_revision.load(Ordering::SeqCst).wrapping_add(1);
                let saved=StoredPlayback {version:1,revision,current,previous:self.queue_undo.lock().unwrap_or_else(|p|p.into_inner()).clone()};
                if let Err(e)=state.db.kv_put(SESSION_KEY,&saved).await {self.session_dirty.store(true,Ordering::SeqCst);return Err(e);}
                self.session_revision.store(revision,Ordering::SeqCst);
            } else {
                state.db.kv_delete(SESSION_KEY).await?;state.db.kv_delete(CURSOR_KEY).await?;return Ok(());
            }
        }
        let cursor={let s=self.lock();s.current().map(|t|PlaybackCursor {revision:self.session_revision.load(Ordering::SeqCst),track_id:t.id,pos:s.pos,
            position_ms:if s.loading {self.pending_resume.lock().unwrap_or_else(|p|p.into_inner()).filter(|(id,_)|*id==t.id).map_or(0,|(_,ms)|ms)} else {self.position_ms()}})};
        if let Some(cursor)=cursor {state.db.kv_put(CURSOR_KEY,&cursor).await?;}
        Ok(())
    }

    pub async fn shutdown_checkpoint(self:&Arc<Self>) -> AppResult<()> {
        let open=self.listen_open.lock().unwrap_or_else(|p|p.into_inner()).take();
        if let Some(open)=open {
            self.app.state::<AppState>().db.listen_put(open.track_id,open.at,self.position_ms().min(open.duration_ms),open.duration_ms,false,open.wave).await?;
        }
        self.persist_session().await
    }

    async fn session_loop(self:Arc<Self>) {
        let mut tick=tokio::time::interval(Duration::from_secs(5));
        loop {
            tokio::select! {_=tick.tick()=>{},_=self.session_changed.notified()=>{tokio::time::sleep(Duration::from_millis(200)).await;}}
            if let Err(error)=self.persist_session().await {tracing::debug!(%error,"saving playback session failed");}
        }
    }

    pub fn undo_queue(self:&Arc<Self>) -> AppResult<()> {
        if self.in_room() {return Err(AppError::Other("Очередью сейчас управляет комната".into()));}
        let Some(mut saved)=self.queue_undo.lock().unwrap_or_else(|p|p.into_inner()).take() else {return Ok(());};
        if !saved.sanitize(|t|t.duration_ms) {return Err(AppError::Other("Сохранённая очередь повреждена".into()));}
        let play=saved.was_playing;
        self.finalize_listen(false);self.generation.fetch_add(1,Ordering::SeqCst);self.out(AudioCmd::Stop);
        self.prefetched.lock().unwrap_or_else(|p|p.into_inner()).clear();
        self.apply_saved_queue(saved);self.emit();let _=self.app.emit("player:queue",());
        if play {self.resume_raw();}
        Ok(())
    }

    pub fn clear_audio_prefetch(&self) {
        self.prefetched.lock().unwrap_or_else(|e|e.into_inner()).clear();
    }

    pub fn switch_quality(&self,track_id:u64,ready:crate::quality_upgrade::Ready)->AppResult<()> {
        if self.external.load(Ordering::SeqCst) || self.in_room(){return Err(AppError::Other("Переключение качества доступно во встроенном плеере вне комнаты".into()));}
        let mut s=self.lock();
        if s.loading || s.current().map(|t|t.id)!=Some(track_id){return Err(AppError::Other("Трек уже изменился или ещё загружается".into()));}
        let playing=s.playing;let duration=s.current().map_or(0,|t|t.duration_ms);
        let at=self.position_ms();let generation=self.generation.fetch_add(1,Ordering::SeqCst)+1;
        for t in s.queue.iter_mut().filter(|t|t.id==track_id){t.quality=ready.quality.clone();}
        let dto=s.current().cloned();drop(s);
        self.reset_eq_comparison();
        *self.last_audio.lock().unwrap_or_else(|e|e.into_inner())=Some((track_id,ready.data.clone()));
        self.out(AudioCmd::Hold(!playing));
        self.out(AudioCmd::Load{data:ready.data,generation,gain:ready.analysis.gain,duration_ms:duration,fade:playing.then(||Duration::from_millis(40)),start_ms:at,end_ms:None});
        let state=self.app.state::<AppState>();state.quality.select(&self.app,track_id,&ready.kind);
        if let Some(dto)=dto {let _=self.app.emit("catalog:quality",dto);}
        let _=self.app.emit("player:seek",at);self.emit();
        tracing::info!(track=track_id,kind=%ready.kind,position_ms=at,"prepared quality switched");
        Ok(())
    }

    pub fn snapshot(&self) -> Snapshot {
        let s = self.lock();
        Snapshot {
            track: s.current().cloned(),
            playing: s.playing,
            loading: s.loading,
            position_ms: self.position_ms(),
            volume: s.volume,
            shuffle: s.shuffle,
            repeat: s.repeat,
            source: s.source,
            queue_len: s.queue.len(),
            queue_pos: s.pos,
            smart: s.smart,
            recommended: s.current().is_some_and(|t| s.smart_ids.contains(&t.id)),
            speed: self.speed(),
            widget: self.external.load(Ordering::SeqCst),
            can_undo_queue: self.queue_undo.lock().unwrap_or_else(|p|p.into_inner()).is_some(),
        }
    }

    /// «Мгновенный старт защищённых треков» switched in Settings.
    pub fn set_fast_protected(&self, on: bool) {
        if on {
            let sample = self.drm_only.lock().unwrap_or_else(|e| e.into_inner()).iter().next().copied().unwrap_or(WARM_SAMPLE);
            self.widget.warm_up(sample);
        } else {
            self.widget.cool_down();
        }
    }

    pub fn position_ms(&self) -> u64 {
        if let Some((_,ms)) = *self.pending_resume.lock().unwrap_or_else(|p|p.into_inner()) { return ms; }
        if self.external.load(Ordering::SeqCst) {
            self.widget.position_ms()
        } else {
            self.audio.position_ms()
        }
    }

    /// Sends a command to whichever engine plays the current track.
    fn out(&self, cmd: AudioCmd) {
        match cmd {
            AudioCmd::Stop => {
                self.external.store(false, Ordering::SeqCst);
                self.widget.stop();
                self.audio.send(AudioCmd::Stop);
            }
            AudioCmd::Volume(v) => {
                // quieter at night, if that is on
                let v = (v * self.night_factor()).clamp(0.0, 1.0);
                self.widget.send(AudioCmd::Volume(v));
                self.audio.send(AudioCmd::Volume(v));
            }
            AudioCmd::Load { .. } => {
                self.external.store(false, Ordering::SeqCst);
                self.widget.stop();
                self.audio.send(cmd);
            }
            cmd if self.external.load(Ordering::SeqCst) => self.widget.send(cmd),
            cmd => self.audio.send(cmd),
        }
    }

    pub fn current(&self) -> Option<TrackDto> {
        self.lock().current().cloned()
    }

    /// The queue window: the current track and what follows, in play order.
    /// `at` of an item is its place in the order (stable until the queue changes).
    pub fn queue_view(&self, limit: usize) -> QueueView {
        let s = self.lock();
        let start = if s.active { s.pos } else { s.pos.min(s.order.len()) };
        let items = s
            .order
            .iter()
            .enumerate()
            .skip(start)
            .take(limit)
            .filter_map(|(at, &i)| {
                s.queue.get(i).map(|t| QueueItem { at, track: t.clone(), recommended: s.smart_ids.contains(&t.id) })
            })
            .collect();
        QueueView {
            current: if s.active { Some(s.pos) } else { None },
            items,
            upcoming: s.order.len().saturating_sub(s.pos + 1),
            source: s.source,
            can_undo: self.queue_undo.lock().unwrap_or_else(|p|p.into_inner()).is_some(),
        }
    }

    /// Drag and drop: the upcoming track at `from` goes to `to` (both order places
    /// after the current one).
    pub fn queue_move(self: &Arc<Self>, from: usize, to: usize) {
        {
            let mut s = self.lock();
            let first = s.pos + 1;
            let len = s.order.len();
            if from < first || to < first || from >= len || to >= len || from == to {
                return;
            }
            let item = s.order.remove(from);
            s.order.insert(to, item);
        }
        self.after_queue_edit();
    }

    pub fn queue_remove(self: &Arc<Self>, at: usize) {
        {
            let mut s = self.lock();
            if at <= s.pos || at >= s.order.len() {
                return;
            }
            s.order.remove(at);
        }
        self.after_queue_edit();
    }

    /// Everything after the current track goes.
    pub fn queue_clear(self: &Arc<Self>) {
        {
            let mut s = self.lock();
            let keep = (s.pos + 1).min(s.order.len());
            s.order.truncate(keep);
        }
        self.after_queue_edit();
    }

    /// Click in the queue: play that one now (the ones before it are skipped).
    pub fn queue_play(self: &Arc<Self>, at: usize) {
        {
            let mut s = self.lock();
            if at >= s.order.len() {
                return;
            }
            s.pos = at;
            s.active = true;
            s.failures = 0;
        }
        self.load_current();
        self.maybe_prefetch_wave();
    }

    /// The next track may have changed: drop a stale prefetch, look ahead again.
    fn after_queue_edit(self: &Arc<Self>) {
        let next = self.upcoming(1).first().map(|t| t.id);
        {
            let mut slot = self.prefetched.lock().unwrap_or_else(|e| e.into_inner());
            let keep: Vec<u64> = self.upcoming(PREFETCH_AHEAD).iter().map(|t| t.id).collect();
            let _ = next;
            slot.retain(|(id, ..)| keep.contains(id));
        }
        self.emit();
        let _ = self.app.emit("player:queue", ());
        if self.lock().playing {
            self.lookahead();
        }
        self.maybe_prefetch_wave();
    }

    /// Next `n` tracks in play order (for "Далее в волне").
    pub fn upcoming(&self, n: usize) -> Vec<TrackDto> {
        let s = self.lock();
        s.order.iter().skip(s.pos + 1).take(n).filter_map(|&i| s.queue.get(i).cloned()).collect()
    }

    fn emit(&self) {
        self.session_dirty.store(true,Ordering::SeqCst);
        self.session_changed.notify_one();
        let snap = self.snapshot();
        tray::set_now_playing(&self.app, snap.track.as_ref(), snap.playing);
        self.push_presence(&snap, None);
        if let Err(e) = self.app.emit("player:state", &snap) {
            tracing::warn!(error = %e, "emit player:state");
        }
    }

    fn speed(&self) -> f32 {
        if self.external.load(Ordering::SeqCst) {
            1.0
        } else {
            self.fx.speed()
        }
    }

    fn push_presence(&self, snap: &Snapshot, position_ms: Option<u64>) {
        // Discord's progress runs in real time: at another speed the track is
        // longer or shorter by that much
        let rate = f64::from(snap.speed.max(0.1));
        let real = |ms: u64| (ms as f64 / rate) as u64;
        let presence = snap.track.as_ref().filter(|_| !snap.loading).map(|t| Presence {
            track_id: t.id,
            title: t.title.clone(),
            artist: t.artist.clone(),
            artwork: t.artwork_url.as_deref().map(|a| a.replace("-large.", "-t500x500.")),
            url: t.permalink_url.clone(),
            position_ms: real(position_ms.unwrap_or(snap.position_ms)),
            duration_ms: real(t.duration_ms),
            playing: snap.playing,
        });
        self.discord.update(presence);
        self.smtc.send(crate::smtc::Update::Track(snap.track.as_ref().map(|t| crate::smtc::NowPlaying {
            id: t.id,
            title: t.title.clone(),
            artist: t.artist.clone(),
            artwork: t.artwork_url.as_deref().map(|a| a.replace("-large.", "-t500x500.")),
            duration_ms: t.duration_ms,
        })));
        self.smtc.send(crate::smtc::Update::State {
            playing: snap.playing && !snap.loading,
            position_ms: position_ms.unwrap_or(snap.position_ms),
        });
    }

    /// Where in the app the user is, for the Discord status while nothing plays.
    pub fn discord_section(&self, key: Option<String>) {
        self.discord.set_section(key);
    }

    /// In a room the speed effect is off for everybody (it would pull the tracks apart).
    pub fn set_speed_lock(&self, locked: bool) {
        if self.fx.locked() != locked {
            self.reset_eq_comparison();
            self.fx.set_locked(locked);
            self.emit();
        }
    }

    /// The audio of the playing track, if it is this one.
    pub fn audio_of(&self, track_id: u64) -> Option<Arc<Vec<u8>>> {
        self.last_audio.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|(id, _)| *id == track_id).map(|(_, d)| d.clone())
    }

    pub fn speed_locked(&self) -> bool {
        self.fx.locked()
    }

    pub fn discord_room(&self, room: Option<crate::discord::RoomInfo>) {
        self.discord.set_room(room);
    }

    pub fn set_eq(&self, cfg: EqConfig) {
        if self.eq.set(cfg) { self.reset_eq_comparison(); }
    }

    pub fn set_fx(&self, cfg: &FxConfig) {
        self.reset_eq_comparison();
        self.fx.set(cfg.reverb, cfg.speed, cfg.normalize);
        let cross = cfg.crossfade.clamp(0.0, 12.0);
        *self.crossfade.lock().unwrap_or_else(|e| e.into_inner()) = cross;
        self.audio.send(AudioCmd::Crossfade(Duration::from_secs_f32(cross)));
        // the UI clock and Discord follow the new speed
        self.emit();
    }

    pub fn eq_comparison(&self) -> compare::Status {
        self.compare_state.lock().unwrap_or_else(|p|p.into_inner()).clone()
    }

    pub fn reset_eq_comparison(&self) -> compare::Status {
        self.compare_seq.fetch_add(1, Ordering::SeqCst);
        let mut status = self.compare_state.lock().unwrap_or_else(|p|p.into_inner());
        let changed = !matches!(status.phase, compare::Phase::Off);
        *status = compare::Status::default();
        self.eq.compare(1.0,0.0);
        if changed { let _ = self.app.emit("eq:comparison", &*status); }
        status.clone()
    }

    pub fn prepare_eq_comparison(self: &Arc<Self>) -> AppResult<compare::Status> {
        let ticket = self.compare_seq.fetch_add(1,Ordering::SeqCst)+1;
        let context=(|| {
        let snapshot = self.snapshot();
        if snapshot.widget { return Err(AppError::Other("Сравнение недоступно в плеере SoundCloud".into())); }
        if snapshot.loading { return Err(AppError::Other("Дождитесь загрузки трека".into())); }
        let config = self.eq.config();
        if !config.enabled { return Err(AppError::Other("Сначала включите эквалайзер".into())); }
        let id = snapshot.track.as_ref().ok_or_else(||AppError::Other("Сначала включите трек".into()))?.id;
        let data = self.audio_of(id).ok_or_else(||AppError::Other("Дождитесь загрузки трека".into()))?;
        let gain = self.gains.lock().unwrap_or_else(|p|p.into_inner()).get(&id).map(|a|a.gain)
            .ok_or_else(||AppError::Other("Дождитесь загрузки трека".into()))?;
        Ok::<_,AppError>((snapshot,config,id,data,gain))
        })();
        let (snapshot,config,id,data,gain)=match context {
            Ok(value)=>value,
            Err(error)=>{
                let mut status=self.compare_state.lock().unwrap_or_else(|p|p.into_inner());
                if self.compare_seq.load(Ordering::SeqCst)==ticket {
                    self.eq.compare(1.0,0.0);
                    *status=compare::Status {phase:compare::Phase::Error,error:Some(error.to_string()),..Default::default()};
                    let _ = self.app.emit("eq:comparison",&*status);
                }
                return Err(error);
            }
        };
        {
            let mut status = self.compare_state.lock().unwrap_or_else(|p|p.into_inner());
            if self.compare_seq.load(Ordering::SeqCst)!=ticket {return Ok(status.clone());}
            self.eq.compare(1.0,0.0);
            *status = compare::Status { phase:compare::Phase::Preparing,track_id:Some(id),..Default::default() };
            let _ = self.app.emit("eq:comparison", &*status);
        }
        let fx = FxConfig { speed:self.fx.speed(),reverb:self.fx.reverb(),normalize:self.fx.normalize(),crossfade:0.0 };
        let seq = self.compare_seq.clone();
        let prepared=self.eq_comparison();
        let this=self.clone();
        tauri::async_runtime::spawn(async move {
        let result = tauri::async_runtime::spawn_blocking(move ||
            compare::analyse(data,config,fx,gain,snapshot.position_ms,||seq.load(Ordering::SeqCst)!=ticket)).await;
        let mut status = this.compare_state.lock().unwrap_or_else(|p|p.into_inner());
        if this.compare_seq.load(Ordering::SeqCst)!=ticket { return; }
        match result {
            Ok(Ok(Some(matched))) => {
                this.eq.compare(matched.equalized_gain,0.0);
                *status=compare::Status { phase:compare::Phase::Ready,original:false,track_id:Some(id),matched:Some(matched),error:None };
            }
            Ok(Ok(None)) => { *status=compare::Status::default(); }
            error => {
                let message=match error {Ok(Err(e))=>e,_=>"Не удалось подготовить сравнение"};
                *status=compare::Status { phase:compare::Phase::Error,error:Some(message.into()),..Default::default() };
            }
        }
        let _ = this.app.emit("eq:comparison", &*status);
        });
        Ok(prepared)
    }

    pub fn select_eq_comparison(&self, original: bool) -> AppResult<compare::Status> {
        let current=self.current().map(|t|t.id);
        let mut status=self.compare_state.lock().unwrap_or_else(|p|p.into_inner());
        if status.track_id!=current { return Err(AppError::Other("Трек изменился: подготовьте сравнение заново".into())); }
        if !matches!(status.phase,compare::Phase::Ready) { return Err(AppError::Other("Сначала подготовьте сравнение".into())); }
        let matched=status.matched.as_ref().ok_or_else(||AppError::Other("Сначала подготовьте сравнение".into()))?;
        if original {self.eq.compare(0.0,matched.original_gain);} else {self.eq.compare(matched.equalized_gain,0.0);}
        status.original=original;
        let _ = self.app.emit("eq:comparison", &*status);
        Ok(status.clone())
    }

    /// Loudness gain of a track: measured once (a few tens of ms), then cached.
    /// Loudness and the silence at both ends of a track: one pass over it, kept for the session.
    /// Effects decides whether to apply this gain, so toggling normalization works mid-track.
    async fn gain_for(&self, track_id: u64, data: &Arc<Vec<u8>>) -> fx::Analysis {
        let cached = self.gains.lock().unwrap_or_else(|e| e.into_inner()).get(&track_id).copied();
        let a = match cached {
            Some(a) => a,
            None => {
                let bytes = data.clone();
                let started = std::time::Instant::now();
                let a = tauri::async_runtime::spawn_blocking(move || {let _priority=crate::background_work::LowPriority::new();fx::analyse(&bytes)}).await.unwrap_or_default();
                tracing::debug!(track = track_id, ms = started.elapsed().as_millis() as u64, "audio analysis finished");
                let mut gains = self.gains.lock().unwrap_or_else(|e| e.into_inner());
                if gains.len() > 2000 {
                    gains.clear();
                }
                gains.insert(track_id, a);
                tracing::debug!(track = track_id, gain = a.gain, lufs=?a.lufs, true_peak_db=?a.true_peak_db, start_ms = a.start_ms, end_ms = ?a.end_ms, "loudness and silence measured");
                a
            }
        };
        a
    }

    // ------------------------------------------------------- sleep timer

    /// `minutes`: pause that much later (fading out); `end_of_track`: pause
    /// when the current track ends. Both off = no timer.
    pub fn set_sleep(self: &Arc<Self>, minutes: Option<u32>, end_of_track: bool) {
        let id = {
            let mut s = self.sleep.lock().unwrap_or_else(|e| e.into_inner());
            s.id += 1;
            s.until = minutes.filter(|m| *m > 0).map(|m| std::time::Instant::now() + Duration::from_secs(m as u64 * 60));
            s.end_of_track = end_of_track;
            s.id
        };
        let _ = self.app.emit("player:sleep", self.sleep_state());
        let Some(m) = minutes.filter(|m| *m > 0) else { return };
        let this = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_secs(m as u64 * 60)).await;
            if this.sleep.lock().unwrap_or_else(|e| e.into_inner()).id == id {
                this.fade_to_sleep().await;
            }
        });
    }

    pub fn sleep_state(&self) -> SleepState {
        let s = self.sleep.lock().unwrap_or_else(|e| e.into_inner());
        SleepState {
            remaining_s: s.until.map(|u| u.saturating_duration_since(std::time::Instant::now()).as_secs()),
            end_of_track: s.end_of_track,
        }
    }

    /// Volume down over 8 s, pause, volume back for next time.
    async fn fade_to_sleep(self: &Arc<Self>) {
        let volume = self.lock().volume;
        for i in (0..=20).rev() {
            self.out(AudioCmd::Volume(volume * i as f32 / 20.0));
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        self.pause_raw();
        self.out(AudioCmd::Volume(volume));
        self.clear_sleep();
        tracing::info!("sleep timer: paused");
    }

    fn clear_sleep(&self) {
        {
            let mut s = self.sleep.lock().unwrap_or_else(|e| e.into_inner());
            s.id += 1;
            s.until = None;
            s.end_of_track = false;
        }
        let _ = self.app.emit("player:sleep", self.sleep_state());
    }

    /// The track ended and the timer says "after this track".
    fn sleep_after_track(&self) -> bool {
        let due = self.sleep.lock().unwrap_or_else(|e| e.into_inner()).end_of_track;
        if due {
            self.clear_sleep();
        }
        due
    }

    pub fn set_discord(&self, cfg: DiscordConfig) {
        self.discord.configure(cfg);
        let snap = self.snapshot();
        self.push_presence(&snap, None);
    }

    fn emit_error(&self, err: &AppError) {
        let track_id=self.lock().current().map(|t|t.id);
        let _ = self.app.emit("player:error", serde_json::json!({"kind":err.kind(),"message":err.to_string(),"track_id":track_id}));
    }

    // ------------------------------------------------------------ queue

    pub fn play_queue(self: &Arc<Self>, tracks: Vec<TrackDto>, start: usize, source: QueueSource) {
        // in a room the track chosen goes to the room's queue instead of replacing what plays
        if !tracks.is_empty() {
            let routed = if source == QueueSource::Wave { self.routed(RoomAction::NoWave) } else { self.routed(RoomAction::PlayNow(tracks[start.min(tracks.len() - 1)].clone())) };
            if routed {
                return;
            }
        }
        self.play_queue_raw(tracks, start, source);
    }

    fn play_queue_raw(self: &Arc<Self>, tracks: Vec<TrackDto>, start: usize, source: QueueSource) {
        if tracks.is_empty() {return;}
        let previous=self.saved_queue();
        *self.queue_undo.lock().unwrap_or_else(|p|p.into_inner())=previous;
        *self.pending_resume.lock().unwrap_or_else(|p|p.into_inner())=None;
        self.needs_load.store(false,Ordering::SeqCst);
        let context=if source==QueueSource::Wave {self.app.state::<AppState>().wave.context().map_or(serde_json::Value::Null,|c|c.snapshot())} else {serde_json::Value::Null};
        let smart = {
            let mut s = self.lock();
            if tracks.is_empty() {
                return;
            }
            let start = start.min(tracks.len() - 1);
            s.queue = tracks;
            s.source = source;
            s.queue_context = context;
            s.active = true;
            s.failures = 0;
            s.list_gen += 1;
            s.smart_ids.clear();
            if source == QueueSource::Wave {
                s.smart = false;
            }
            s.rebuild_order(Some(start));
            s.smart
        };
        self.load_current();
        if smart {
            self.smart_fill();
        }
    }

    // ---------------------------------------------------- smart shuffle

    /// Smart Shuffle (as in Spotify): the list plays shuffled and every few
    /// tracks a recommendation built around the list itself is mixed in.
    /// Recommendations that are skipped or listened to teach the wave too.
    pub fn set_smart_shuffle(self: &Arc<Self>, on: bool) {
        let fill = {
            let mut s = self.lock();
            if s.smart == on {
                return;
            }
            s.smart = on;
            if on {
                if !s.shuffle {
                    s.shuffle = true;
                    let cur = s.order.get(s.pos).copied();
                    s.rebuild_order(cur);
                }
            } else {
                let ids = std::mem::take(&mut s.smart_ids);
                s.drop_upcoming(|t| ids.contains(&t.id));
            }
            on && s.active && s.source != QueueSource::Wave
        };
        self.emit();
        if fill {
            self.smart_fill();
        }
    }

    fn smart_fill(self: &Arc<Self>) {
        let (gen, list): (u64, Vec<u64>) = {
            let s = self.lock();
            (s.list_gen, s.queue.iter().filter(|t| !s.smart_ids.contains(&t.id)).map(|t| t.id).collect())
        };
        if list.is_empty() {
            return;
        }
        let this = self.clone();
        tauri::async_runtime::spawn(async move {
            let result = this.smart_recommend(list).await;
            let mut s = this.lock();
            if s.list_gen != gen || !s.smart {
                return;
            }
            match result {
                Ok(recs) => {
                    // one recommendation after every SMART_EVERY upcoming tracks
                    let mut at = s.pos + 1 + SMART_EVERY;
                    let mut n = 0;
                    for t in recs {
                        if at > s.order.len() {
                            break;
                        }
                        let idx = s.queue.len();
                        s.smart_ids.insert(t.id);
                        s.queue.push(t);
                        s.order.insert(at, idx);
                        at += SMART_EVERY + 1;
                        n += 1;
                    }
                    tracing::info!(n, "smart shuffle: recommendations mixed in");
                    drop(s);
                    this.emit();
                }
                Err(e) => {
                    drop(s);
                    tracing::warn!(error = %e, "smart shuffle failed");
                    this.emit_error(&e);
                }
            }
        });
    }

    async fn smart_recommend(&self, list: Vec<u64>) -> AppResult<Vec<TrackDto>> {
        let state = self.app.state::<AppState>();
        // the list's own taste: a sample of its tracks with full metadata
        let mut sample = list.clone();
        sample.shuffle(&mut rand::thread_rng());
        sample.truncate(200);
        let mut tracks = state.db.tracks_by_ids(sample.clone()).await?;
        if tracks.len() < sample.len() {
            let have: HashSet<u64> = tracks.iter().map(|t| t.id).collect();
            let missing: Vec<u64> = sample.iter().copied().filter(|id| !have.contains(id)).take(100).collect();
            if let Ok(more) = state.sc()?.tracks_by_ids(&missing).await {
                state.db.upsert_tracks(more.clone()).await?;
                tracks.extend(more);
            }
        }
        let want = (list.len() / SMART_EVERY).clamp(1, SMART_MAX);
        let ctx = Arc::new(wave::WaveContext { kind: "shuffle", title: String::new(), tracks });
        let mut exclude: HashSet<u64> = list.into_iter().collect();
        let mut out: Vec<TrackDto> = Vec::new();
        // one batch gives up to ~25: ask again for long lists
        for _ in 0..3 {
            if out.len() >= want {
                break;
            }
            let gen = wave::Gen { context: Some(ctx.clone()), familiar: false, mood: Some("normal") };
            let batch = wave::generate_with(&state, want - out.len(), &exclude, gen).await?;
            exclude.extend(batch.iter().map(|t| t.id));
            if batch.is_empty() {
                break;
            }
            out.extend(batch);
        }
        Ok(out)
    }

    // ------------------------------------------------- wave feedback

    /// A play begins (the track is loaded and plays): the listening log will want to know how it went.
    fn open_listen(&self, track: &TrackDto, wave: bool) {
        if track.duration_ms == 0 || self.in_room() {
            return;
        }
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        *self.listen_open.lock().unwrap_or_else(|e| e.into_inner()) = Some(OpenListen { track_id: track.id, at, duration_ms: track.duration_ms, wave });
    }

    /// The play is over: `ended` it played to the end, otherwise it is left where the position is now.
    /// Safe to call when none is open.
    fn finalize_listen(self: &Arc<Self>, ended: bool) {
        let Some(open) = self.listen_open.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
        let listened = if ended { open.duration_ms } else { self.position_ms().min(open.duration_ms) };
        let this = self.clone();
        tauri::async_runtime::spawn(async move {
            let state = this.app.state::<AppState>();
            if let Err(e) = state.db.listen_put(open.track_id, open.at, listened, open.duration_ms, ended, open.wave).await {
                tracing::debug!(error = %e, "listen log");
            }
        });
    }

    /// The user moved on from the current track: a skip in its first seconds
    /// tells the wave this one missed.
    fn feedback_on_leave(self: &Arc<Self>) {
        let (track, learns) = {
            let s = self.lock();
            (s.current().cloned(), s.learns_from_current())
        };
        let Some(track) = track.filter(|_| learns) else { return };
        let pos = self.position_ms();
        let early = pos < SKIP_EARLY_MS || (track.duration_ms > 0 && pos * 100 < track.duration_ms * SKIP_EARLY_PCT);
        if early {
            self.feedback(track, wave::SKIPPED);
        }
    }

    fn feedback(self: &Arc<Self>, track: TrackDto, signal: i8) {
        let this = self.clone();
        tauri::async_runtime::spawn(async move {
            let state = this.app.state::<AppState>();
            if signal == wave::SKIPPED {
                // a liked song skipped means "not now", not "I don't like it"
                if state.db.likes_ids().await.is_ok_and(|l| l.contains(&track.id)) {
                    return;
                }
            }
            // an artist with several of the user's likes is never pushed out by skips
            let fan = state.db.liked_by_artist(track.user_id).await.unwrap_or(0) >= wave::FAN_LIKES;
            if !(fan && signal == wave::SKIPPED) {
                let skips = state.wave.note(track.id, track.user_id, signal);
                if skips >= 2 {
                    // skipped this artist twice now: the rest of the wave can do without
                    let mut s = this.lock();
                    if s.source == QueueSource::Wave {
                        s.drop_upcoming(|t| t.user_id == track.user_id);
                    } else {
                        let ids = s.smart_ids.clone();
                        s.drop_upcoming(|t| t.user_id == track.user_id && ids.contains(&t.id));
                    }
                }
            }
            if let Err(e) = state.db.wave_signal_put(track.id, signal).await {
                tracing::debug!(error = %e, "wave signal");
            }
        });
    }

    pub fn append(&self, tracks: Vec<TrackDto>) {
        let mut s = self.lock();
        let first_new = s.queue.len();
        s.queue.extend(tracks);
        let mut new_idx: Vec<usize> = (first_new..s.queue.len()).collect();
        if s.shuffle {
            new_idx.shuffle(&mut rand::thread_rng());
        }
        s.order.extend(new_idx);
    }

    /// "Играть следующим" (next = true) / "В конец очереди". With an empty
    /// queue the track simply starts playing.
    pub fn enqueue(self: &Arc<Self>, track: TrackDto, next: bool) {
        if self.routed(RoomAction::Enqueue(vec![track.clone()])) {
            return;
        }
        {
            let mut s = self.lock();
            if s.active && !s.queue.is_empty() {
                let idx = s.queue.len();
                s.queue.push(track);
                let at = if next { (s.pos + 1).min(s.order.len()) } else { s.order.len() };
                s.order.insert(at, idx);
                drop(s);
                self.emit();
                return;
            }
        }
        self.play_queue_raw(vec![track], 0, QueueSource::List);
    }

    // --------------------------------------------------------- controls

    pub fn toggle(self: &Arc<Self>) {
        let (active, playing, loading) = {
            let s = self.lock();
            (s.active, s.playing, s.loading)
        };
        if active && self.routed(RoomAction::Play(!playing)) {
            return;
        }
        if loading {
            return;
        }
        if !active {
            let has_queue = !self.lock().queue.is_empty();
            if has_queue {
                self.lock().active = true;
                self.load_current();
            } else {
                // nothing queued yet (fresh start): ▶ plays the likes from the top
                let this = self.clone();
                tauri::async_runtime::spawn(async move {
                    let state = this.app.state::<AppState>();
                    match state.db.likes_all().await {
                        Ok(tracks) if !tracks.is_empty() => this.play_queue(tracks, 0, QueueSource::Likes),
                        Ok(_) => this.emit_error(&AppError::Other("Лайков пока нет — откройте «Лайки» и синхронизируйте".into())),
                        Err(e) => this.emit_error(&e),
                    }
                });
            }
            return;
        }
        if playing {
            self.pause_raw();
        } else {
            self.resume_raw();
        }
    }

    /// Hand an action to the room we are in, if any; true when the room took it.
    fn routed(&self, a: RoomAction) -> bool {
        let hook = self.room_route.lock().unwrap_or_else(|e| e.into_inner()).clone();
        hook.is_some_and(|f| f(a))
    }

    /// Every half minute the place of a long track is kept (see resume_at).
    async fn resume_loop(self: Arc<Self>) {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            let (id, long, playing) = {
                let s = self.lock();
                match s.current() {
                    Some(t) => (t.id, t.duration_ms >= RESUME_MIN_MS, s.playing),
                    None => continue,
                }
            };
            if !long || !playing || self.external.load(Ordering::SeqCst) {
                continue;
            }
            let pos = self.position_ms();
            let _ = self.app.state::<AppState>().db.kv_put(&format!("resume:{id}"), &pos).await;
        }
    }

    /// A track that played to the end starts from the beginning next time.
    fn forget_resume(&self) {
        let Some(id) = self.lock().current().map(|t| t.id) else { return };
        let app = self.app.clone();
        tauri::async_runtime::spawn(async move {
            let _ = app.state::<AppState>().db.kv_delete(&format!("resume:{id}")).await;
        });
    }

    fn night_factor(&self) -> f32 {
        f32::from_bits(self.night.load(Ordering::Relaxed))
    }

    /// «Тише ночью» (Настройки → Система, ui.nightQuiet = {on, from, to, percent}): in the set hours the volume is
    /// brought down by that share, a little at a time, and back up in the morning. The slider keeps showing the
    /// volume the user set; only what goes to the speakers is quieter.
    async fn night_loop(self: Arc<Self>) {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let state = self.app.state::<AppState>();
            let cfg = state.config.get().ui["nightQuiet"].clone();
            let mut target = 1.0f32;
            if cfg["on"].as_bool().unwrap_or(false) {
                let (from, to) = (cfg["from"].as_u64().unwrap_or(23) as u32 % 24, cfg["to"].as_u64().unwrap_or(7) as u32 % 24);
                let percent = cfg["percent"].as_u64().unwrap_or(30).clamp(5, 80) as f32;
                if let Ok((hour, _)) = state.db.local_now().await {
                    let inside = if from <= to { hour >= from && hour < to } else { hour >= from || hour < to };
                    if inside && from != to {
                        target = 1.0 - percent / 100.0;
                    }
                }
            }
            let now = self.night_factor();
            if (now - target).abs() < 0.001 {
                continue;
            }
            // about a minute for the whole way
            let next = if now < target { (now + 0.02).min(target) } else { (now - 0.02).max(target) };
            self.night.store(next.to_bits(), Ordering::Relaxed);
            let v = self.lock().volume;
            self.out(AudioCmd::Volume(v));
        }
    }

    /// Is this player in a room (its controls go through the room)?
    fn in_room(&self) -> bool {
        self.room_route.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    pub fn set_room_route(&self, hook: Option<Arc<dyn Fn(RoomAction) -> bool + Send + Sync>>) {
        *self.room_route.lock().unwrap_or_else(|e| e.into_inner()) = hook;
    }

    pub fn resume(&self) {
        if !self.routed(RoomAction::Play(true)) {
            self.resume_raw();
        }
    }

    pub fn pause(&self) {
        if !self.routed(RoomAction::Play(false)) {
            self.pause_raw();
        }
    }

    pub fn seek(&self, ms: u64) {
        if !self.routed(RoomAction::Seek(ms)) {
            self.seek_raw(ms);
        }
    }

    pub fn resume_raw(&self) {
        if self.needs_load.swap(false,Ordering::SeqCst) {
            if let Some(player)=self.self_ref.get().and_then(|w|w.upgrade()) {player.load_current();}
            return;
        }
        let mut s = self.lock();
        if s.active && !s.loading {
            self.out(AudioCmd::Play);
            s.playing = true;
            drop(s);
            self.emit();
        }
    }

    pub fn pause_raw(&self) {
        let mut s = self.lock();
        if s.playing {
            self.out(AudioCmd::Pause);
            s.playing = false;
            drop(s);
            self.emit();
        }
    }

    pub fn seek_raw(&self, ms: u64) {
        self.reset_eq_comparison();
        let track=self.lock().current().cloned();
        if self.needs_load.load(Ordering::SeqCst) || self.lock().loading {
            if let Some(track)=track {
                let ms=crate::playback_session::clamp_position(ms,track.duration_ms);
                *self.pending_resume.lock().unwrap_or_else(|p|p.into_inner())=Some((track.id,ms));
                self.session_changed.notify_one();let _=self.app.emit("player:seek",ms);
            }
            return;
        }
        if self.lock().active {
            self.out(AudioCmd::Seek(Duration::from_millis(ms)));
            let snap = self.snapshot();
            self.push_presence(&snap, Some(ms));
            let _ = self.app.emit("player:seek", ms);
            self.session_changed.notify_one();
        }
    }

    pub fn set_volume(&self, v: f32) {
        let v = v.clamp(0.0, 1.0);
        self.lock().volume = v;
        self.out(AudioCmd::Volume(v));
    }

    pub fn set_shuffle(&self, on: bool) {
        {
            let mut s = self.lock();
            if s.shuffle == on {
                return;
            }
            s.shuffle = on;
            if !on && s.smart {
                s.smart = false;
                let ids = std::mem::take(&mut s.smart_ids);
                s.drop_upcoming(|t| ids.contains(&t.id));
            }
            let cur = s.order.get(s.pos).copied();
            s.rebuild_order(cur);
        }
        self.emit();
    }

    pub fn set_repeat(&self, mode: RepeatMode) {
        self.lock().repeat = mode;
        self.emit();
    }

    pub fn next(self: &Arc<Self>) {
        if self.routed(RoomAction::Next) {
            return;
        }
        self.feedback_on_leave();
        self.advance(false);
    }

    pub fn prev(self: &Arc<Self>) {
        if self.routed(RoomAction::Prev) {
            return;
        }
        if self.position_ms() > PREV_RESTART_MS {
            self.seek_raw(0);
            return;
        }
        {
            let mut s = self.lock();
            if !s.active || s.order.is_empty() {
                return;
            }
            if s.pos > 0 {
                s.pos -= 1;
            } else if s.repeat == RepeatMode::All {
                s.pos = s.order.len() - 1;
            } else {
                drop(s);
                self.seek_raw(0);
                return;
            }
            s.failures = 0;
        }
        self.load_current();
    }

    /// `auto`: called because the track ended / failed, not by the user.
    fn advance(self: &Arc<Self>, auto: bool) {
        enum Next {
            Load,
            ExtendWave,
            Stop,
            Nothing,
        }
        let next = {
            let mut s = self.lock();
            if s.order.is_empty() {
                Next::Nothing
            } else if s.pos + 1 < s.order.len() {
                s.pos += 1;
                s.active = true;
                Next::Load
            } else if s.source == QueueSource::Wave {
                Next::ExtendWave
            } else if s.repeat == RepeatMode::All {
                if s.shuffle {
                    let cur = s.order[s.pos];
                    s.order.shuffle(&mut rand::thread_rng());
                    {
                        let queue = s.queue.clone();
                        spread_order(&mut s.order, |i| queue[i].user_id);
                    }
                    // don't repeat the same track back-to-back
                    if s.order.len() > 1 && s.order[0] == cur {
                        let last = s.order.len() - 1;
                        s.order.swap(0, last);
                    }
                }
                s.pos = 0;
                Next::Load
            } else if auto {
                s.playing = false;
                Next::Stop
            } else {
                Next::Nothing
            }
        };
        match next {
            Next::Load => {
                self.load_current();
                self.maybe_prefetch_wave();
            }
            Next::ExtendWave => self.extend_wave(true),
            Next::Stop => {
                self.out(AudioCmd::Stop);
                self.emit();
            }
            Next::Nothing => {}
        }
    }

    // ------------------------------------------------------------- wave

    pub async fn start_wave(self: &Arc<Self>) -> AppResult<usize> {
        let state = self.app.state::<AppState>();
        state.db.kv_put(crate::catalog_wave::SEED,&0u64).await?;
        state.wave.set_context(None);
        let batch = wave::generate(&state, WAVE_BATCH, &Default::default()).await?;
        let n = batch.len();
        if n == 0 {
            return Err(AppError::Other("Волна пуста: не найдено подходящих треков".into()));
        }
        {
            // the wave is its own order; shuffle would only fight the weighting
            self.lock().shuffle = false;
        }
        self.play_queue(batch, 0, QueueSource::Wave);
        Ok(n)
    }

    /// "Волна по треку / по артисту": seed track (or the artist's popular
    /// tracks) first, then related; further batches stay around that track /
    /// artist (wave context).
    pub async fn start_wave_seeded(self: &Arc<Self>, track_id: Option<u64>, artist_id: Option<u64>) -> AppResult<usize> {
        use crate::api::soundcloud::UserSection;
        use rand::seq::SliceRandom;
        let state = self.app.state::<AppState>();
        if track_id.is_some_and(crate::catalog_core::is_external)||artist_id.is_some_and(crate::catalog_core::is_external_artist) {
            let id=if let Some(id)=track_id {id}else{state.db.catalog_tracks().await?.iter().find(|t|Some(t.user_id)==artist_id).map(|t|t.id).ok_or(AppError::NotFound)?};
            let seed=state.db.track_dto(id).await?.ok_or(AppError::NotFound)?;
            state.wave.set_context(None);
            state.db.kv_put(crate::catalog_wave::SEED,&id).await?;
            let mut batch=crate::wave::generate(&state,WAVE_BATCH,&Default::default()).await?;
            batch.retain(|t|t.id!=id);batch.insert(0,seed);batch.truncate(WAVE_BATCH);
            let n=batch.len();self.lock().shuffle=false;self.play_queue(batch,0,QueueSource::Wave);return Ok(n);
        }
        state.db.kv_put(crate::catalog_wave::SEED,&0u64).await?;
        let sc = state.sc()?;
        let disliked_tracks = state.db.disliked_track_ids().await?;
        let disliked_artists: HashSet<u64> =
            state.db.disliked_artists().await?.into_iter().map(|a| a.user_id).collect();

        let mut tracks = Vec::new();
        let mut context = None;
        if let Some(id) = track_id {
            let seed = sc.track(id).await?;
            context = Some(wave::WaveContext { kind: "track", title: seed.title.clone(), tracks: vec![seed.clone()] });
            tracks.push(seed);
            tracks.extend(sc.related(id).await?);
        } else if let Some(uid) = artist_id {
            if let UserSection::Tracks(mut top) = sc.user_section(uid, "popular").await? {
                if let Some(first) = top.first() {
                    context = Some(wave::WaveContext { kind: "artist", title: first.artist_name(), tracks: top.clone() });
                }
                top.shuffle(&mut rand::thread_rng());
                let related = match top.first() {
                    Some(t) => sc.related(t.id).await.unwrap_or_default(),
                    None => Vec::new(),
                };
                // alternate artist / similar so it doesn't become a one-artist playlist
                let mut rel = related.into_iter();
                for t in top.into_iter().take(12) {
                    tracks.push(t);
                    if let Some(r) = rel.next() {
                        tracks.push(r);
                    }
                }
                tracks.extend(rel);
            }
        }
        let liked: HashSet<u64> = if state.wave.no_liked() { state.db.likes_ids().await? } else { HashSet::new() };
        let mut seen = HashSet::new();
        tracks.retain(|t| {
            let is_seed = Some(t.id) == track_id;
            seen.insert(t.id)
                && t.is_fully_playable()
                && !disliked_tracks.contains(&t.id)
                && (is_seed || !disliked_artists.contains(&t.artist_id()))
                && (is_seed || !liked.contains(&t.id))
        });
        if tracks.is_empty() {
            return Err(AppError::Other("Не нашлось треков для волны".into()));
        }
        state.db.upsert_tracks(tracks.clone()).await?;
        state.wave.set_context(context);
        let dtos: Vec<TrackDto> = tracks.iter().map(TrackDto::from).collect();
        let n = dtos.len();
        self.lock().shuffle = false;
        self.play_queue(dtos, 0, QueueSource::Wave);
        Ok(n)
    }

    /// "Волна по плейлисту / по альбому": endless recommendations around the
    /// playlist, its own tracks mixed in now and then.
    pub async fn start_wave_playlist(self: &Arc<Self>, playlist_id: u64) -> AppResult<usize> {
        let state = self.app.state::<AppState>();
        state.db.kv_put(crate::catalog_wave::SEED,&0u64).await?;
        let (pl, tracks) = state.sc()?.playlist(playlist_id).await?;
        if tracks.is_empty() {
            return Err(AppError::Other("В плейлисте нет треков".into()));
        }
        state.db.upsert_tracks(tracks.clone()).await?;
        let kind = if pl.is_album.unwrap_or(false) { "album" } else { "playlist" };
        state.wave.set_context(Some(wave::WaveContext { kind, title: pl.title.clone(), tracks }));
        let batch = wave::generate(&state, WAVE_BATCH, &Default::default()).await?;
        let n = batch.len();
        if n == 0 {
            return Err(AppError::Other("Не нашлось треков для волны".into()));
        }
        self.lock().shuffle = false;
        self.play_queue(batch, 0, QueueSource::Wave);
        Ok(n)
    }

    /// Restart the wave with a new mood (keeps the current track playing).
    pub async fn restart_wave(self: &Arc<Self>) -> AppResult<usize> {
        let (is_wave, current) = {
            let s = self.lock();
            (s.source == QueueSource::Wave, s.current().cloned())
        };
        if !is_wave {
            return self.start_wave().await;
        }
        let exclude: HashSet<u64> = current.iter().map(|t| t.id).collect();
        let state = self.app.state::<AppState>();
        let batch = wave::generate(&state, WAVE_BATCH, &exclude).await?;
        let n = batch.len();
        let mut s = self.lock();
        let cur_idx = s.order.get(s.pos).copied();
        let keep: Vec<TrackDto> = cur_idx.and_then(|i| s.queue.get(i).cloned()).into_iter().collect();
        s.queue = keep.into_iter().chain(batch).collect();
        s.order = (0..s.queue.len()).collect();
        s.pos = 0;
        drop(s);
        self.emit();
        Ok(n)
    }

    fn maybe_prefetch_wave(self: &Arc<Self>) {
        let need = {
            let s = self.lock();
            s.source == QueueSource::Wave && !s.wave_fetching && s.order.len().saturating_sub(s.pos + 1) < WAVE_PREFETCH_LEFT
        };
        if need {
            self.extend_wave(false);
        }
    }

    fn extend_wave(self: &Arc<Self>, then_advance: bool) {
        let exclude: HashSet<u64> = {
            let mut s = self.lock();
            if s.wave_fetching {
                return;
            }
            s.wave_fetching = true;
            s.queue.iter().map(|t| t.id).collect()
        };
        let this = self.clone();
        tauri::async_runtime::spawn(async move {
            let result = {
                let state = this.app.state::<AppState>();
                wave::generate(&state, WAVE_BATCH, &exclude).await
            };
            this.lock().wave_fetching = false;
            match result {
                Ok(batch) if !batch.is_empty() => {
                    tracing::info!(n = batch.len(), "wave extended");
                    this.append(batch);
                    if then_advance {
                        this.advance(true);
                    } else {
                        this.emit();
                    }
                }
                Ok(_) => tracing::warn!("wave produced no new tracks"),
                Err(e) => {
                    tracing::warn!(error = %e, "wave extension failed");
                    this.emit_error(&e);
                }
            }
        });
    }

    /// Wave: drop upcoming tracks of an artist the user just disliked.
    pub fn purge_artist(&self, user_id: u64) {
        self.lock().drop_upcoming(|t| t.user_id == user_id);
        self.emit();
        let _ = self.app.emit("player:queue", ());
    }

    // ----------------------------------------------------------- loading

    fn load_current(self: &Arc<Self>) {
        self.reset_eq_comparison();
        self.needs_load.store(false,Ordering::SeqCst);
        // another track is wanted: the play that was going on (if it did not end by itself) is over, where it stood
        self.finalize_listen(false);
        let track = {
            let mut s = self.lock();
            let Some(t) = s.current().cloned() else { return };
            s.loading = true;
            s.playing = false;
            t
        };
        {
            let mut pending=self.pending_resume.lock().unwrap_or_else(|p|p.into_inner());
            if pending.is_some_and(|(id,_)|id!=track.id) {*pending=None;}
        }
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        // a crossfade keeps the playing track going under the new one
        let crossfade = self.crossfade_next.swap(false, Ordering::SeqCst);
        if !crossfade {
            self.out(AudioCmd::Stop);
        }
        self.emit();
        let _ = self.app.emit("player:track", &track);

        let this = self.clone();
        tauri::async_runtime::spawn(async move {
            // a track marked «Не рекомендовать» is never played: straight to the next one (a queue of nothing
            // but such tracks plays on after a run of skips, so it cannot loop forever)
            let state = this.app.state::<AppState>();
            if let Ok(disliked) = state.db.disliked_track_ids().await {
                if disliked.contains(&track.id) && DISLIKE_SKIPS.fetch_add(1, Ordering::SeqCst) < 50 {
                    if this.generation.load(Ordering::SeqCst) == generation {
                        tracing::info!(track = track.id, "disliked track skipped");
                        this.lock().loading = false;
                        this.advance(true);
                    }
                    return;
                }
            }
            DISLIKE_SKIPS.store(0, Ordering::SeqCst);
            // boxed: the download future is large, and debug builds keep it on the worker's stack
            let t0 = std::time::Instant::now();
            // already fetched while the previous track played: start at once
            let ready = {
                let mut slot = this.prefetched.lock().unwrap_or_else(|e| e.into_inner());
                slot.iter().position(|(id, ..)| *id == track.id).map(|i| {
                    let (_, data, stand_in) = slot.remove(i);
                    (data, stand_in)
                })
            };
            let result = match ready {
                Some((data, stand_in)) => {
                    if let Some(shift) = stand_in {
                        *this.stand_in.lock().unwrap_or_else(|e| e.into_inner()) = Some((track.id, shift));
                    }
                    tracing::debug!(track = track.id, "prefetched audio used");
                    Ok(Fetched::Bytes(Arc::try_unwrap(data).unwrap_or_else(|a| (*a).clone())))
                }
                None => Box::pin(this.fetch_audio(track.id)).await,
            };
            tracing::debug!(ms = t0.elapsed().as_millis() as u64, track = track.id, ok = result.is_ok(), "track fetched");
            if this.generation.load(Ordering::SeqCst) != generation {
                return; // user already moved on
            }
            match result {
                Ok(fetched) => {
                    match fetched {
                        Fetched::Bytes(data) => {
                            let mut data = Arc::new(data);
                            let defer_analysis=!this.fx.normalize()&&state.config.get().ui["qualityStart"].as_str()!=Some("wait");
                            let mut sound=if defer_analysis{this.gains.lock().unwrap_or_else(|e|e.into_inner()).get(&track.id).copied().unwrap_or_default()}else{this.gain_for(track.id,&data).await};
                            state.quality.start(this.app.clone(),track.clone(),data.clone(),sound);
                            if state.config.get().ui["qualityStart"].as_str()==Some("wait") {
                                let limit=std::time::Instant::now()+Duration::from_secs(20);
                                while matches!(state.quality.status(track.id).status.as_str(),"queued"|"searching") && std::time::Instant::now()<limit {
                                    if this.generation.load(Ordering::SeqCst)!=generation {return;}
                                    tokio::time::sleep(Duration::from_millis(100)).await;
                                }
                            }
                            let requested=crate::audio_quality::Mode::from_ui(&state.config.get().ui);
                            if let Some(ready)=state.quality.preferred(track.id,requested) {
                                data=ready.data;sound=ready.analysis;state.quality.select(&this.app,track.id,&ready.kind);
                            }
                            let quality=crate::audio_quality::inspect(&data);
                            let _=state.db.audio_quality_set(track.id,quality.clone()).await;
                            let updated={let mut s=this.lock();for t in s.queue.iter_mut().filter(|t|t.id==track.id){t.quality=quality.clone();}s.current().filter(|t|t.id==track.id).cloned()};
                            if let Some(dto)=updated {let _=this.app.emit("catalog:quality",dto);}
                            tracing::debug!(track = track.id, ms = t0.elapsed().as_millis() as u64, "audio prepared");
                            if this.generation.load(Ordering::SeqCst) != generation {
                                return;
                            }
                            let fade = crossfade
                                .then(|| *this.crossfade.lock().unwrap_or_else(|e| e.into_inner()))
                                .filter(|s| *s > 0.0)
                                .map(Duration::from_secs_f32);
                            // a room holds the track at 0:00 until everybody has it
                            let held = this.hold_gen.load(Ordering::SeqCst) == generation;
                            if held {
                                this.out(AudioCmd::Hold(true));
                            }
                            *this.last_audio.lock().unwrap_or_else(|e| e.into_inner()) = Some((track.id, data.clone()));
                            {
                                // «Лайки без интернета»: a liked track is kept from this very audio
                                let (app, track, data) = (this.app.clone(), track.clone(), data.clone());
                                tauri::async_runtime::spawn(async move { crate::downloads::keep_if_liked(&app, &track, &data).await });
                            }
                            // a long track (a mix, a podcast) goes on from where it was left; a room starts everybody at 0:00
                            // together, and the silence is skipped only alone
                            let session_at=this.pending_resume.lock().unwrap_or_else(|p|p.into_inner()).take().filter(|(id,_)|*id==track.id).map(|(_,ms)|ms);
                            let resumed = if held {None} else if session_at.is_some() {session_at} else if track.duration_ms < RESUME_MIN_MS {None} else {resume_at(&this.app.state::<AppState>(), track.id, track.duration_ms).await};
                            if let Some(ms) = resumed {
                                let _ = this.app.emit("player:resumed", serde_json::json!({ "ms": ms }));
                            }
                            let start_ms = if held { 0 } else { resumed.unwrap_or(sound.start_ms) };
                            crate::wave_ear::learn_cached(state.db.clone(),track.id,data.clone(),state.config.get().wave_ai,state.wave_ai.clone());
                            this.out(AudioCmd::Load { data:data.clone(), generation, gain: sound.gain, duration_ms: track.duration_ms, fade, start_ms, end_ms: sound.end_ms });
                            if defer_analysis&&sound.lufs.is_none(){
                                let warm=this.clone();let id=track.id;
                                tauri::async_runtime::spawn(async move{
                                    let permit=tauri::async_runtime::spawn_blocking(crate::background_work::wait).await.ok().flatten();
                                    let Some(_permit)=permit else{return;};
                                    if warm.generation.load(Ordering::SeqCst)!=generation{return;}
                                    let analysis=warm.gain_for(id,&data).await;
                                    warm.app.state::<AppState>().quality.source_analysis(id,analysis);
                                    warm.audio.send(AudioCmd::Analysis{generation,gain:analysis.gain,end_ms:analysis.end_ms});
                                });
                            }
                            if held {
                                this.room_held.store(true, Ordering::SeqCst);
                            }
                            // a stand-in for a Go+ preview may be another edit (longer intro …):
                            // the lyrics must follow the recording that really plays
                            let stand_in = this.stand_in.lock().unwrap_or_else(|e| e.into_inner()).take();
                            if let Some((_, shift)) = stand_in.filter(|(for_id, _)| *for_id == track.id) {
                                let _ = this.app.emit("player:lyrics-shift", serde_json::json!({ "id": track.id, "ms": (shift * 1000.0).round() as i64 }));
                            }
                        }
                        Fetched::Widget(play_id) => {
                            tracing::info!(track = track.id, "DRM-only stream: playing in SoundCloud's widget");
                            this.out(AudioCmd::Stop);
                            this.external.store(true, Ordering::SeqCst);
                            let at=this.pending_resume.lock().unwrap_or_else(|p|p.into_inner()).take().filter(|(id,_)|*id==track.id).map_or(0,|(_,ms)|ms);
                            this.widget.load_at(play_id, generation, at);
                        }
                    }
                    let widget = this.external.load(Ordering::SeqCst);
                    let held = this.room_held.swap(false, Ordering::SeqCst);
                    {
                        let mut s = this.lock();
                        // widget: still "loading" until the sound really starts (AudioEvent::Started)
                        s.loading = widget;
                        s.playing = !held;
                        s.failures = 0;
                    }
                    if held || this.hold_gen.load(Ordering::SeqCst) == generation {
                        // a room waits for this: the track is here (a widget track cannot be held, it plays at once)
                        let _ = this.app.emit("room:loaded", serde_json::json!({ "ok": true }));
                    }
                    this.emit();
                    this.lookahead();
                    let state = this.app.state::<AppState>();
                    if let Err(e) = state.db.record_play(track.id).await {
                        tracing::warn!(error = %e, "record_play");
                    }
                    let wave = this.lock().learns_from_current();
                    this.open_listen(&track, wave);
                }
                Err(e) => {
                    tracing::warn!(track = track.id, error = %e, "track load failed");
                    this.needs_load.store(true,Ordering::SeqCst);
                    if this.hold_gen.load(Ordering::SeqCst) == generation {
                        let _ = this.app.emit("room:loaded", serde_json::json!({ "ok": false }));
                    }
                    this.emit_error(&e);
                    let failures = {
                        let mut s = this.lock();
                        s.loading = false;
                        s.playing = false;
                        s.failures += 1;
                        s.failures
                    };
                    this.emit();
                    // in a room the room decides what plays next: a track that did not load here is reported to it (room:loaded),
                    // and going on by oneself would load the same one again and again (a one-track queue repeats)
                    if e.is_track_specific() && failures < MAX_AUTO_SKIPS && !this.in_room() {
                        this.advance(true);
                    }
                }
            }
        });
    }

    /// A short listen to `track` over the playing one: from a third in, while the user holds the key.
    pub async fn preview(self: &Arc<Self>, track: TrackDto) -> AppResult<()> {
        self.reset_eq_comparison();
        let seq = self.preview_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let data = match self.audio_of(track.id) {
            Some(d) => d,
            None => match Box::pin(self.fetch_audio(track.id)).await? {
                Fetched::Bytes(d) => Arc::new(d),
                Fetched::Widget(_) => return Err(AppError::UnsupportedStream("этот трек играет только виджет SoundCloud".into())),
            },
        };
        // Alt was let go while the track was being fetched: nothing may start now
        if self.preview_seq.load(Ordering::SeqCst) != seq {
            return Ok(());
        }
        let at = Duration::from_millis(track.duration_ms / 3);
        self.out(AudioCmd::Preview { data, at });
        Ok(())
    }

    pub fn preview_stop(&self) {
        self.preview_seq.fetch_add(1, Ordering::SeqCst);
        self.out(AudioCmd::PreviewStop);
    }

    /// Once per track, in the background: what it sounds like, for the wave model.
    fn analyse_sound(&self, track_id: u64, bytes: &[u8]) {
        if crate::audio_feat::get(track_id).is_some() {
            return;
        }
        let (app, bytes) = (self.app.clone(), bytes.to_vec());
        tauri::async_runtime::spawn(async move {
            let feat = tauri::async_runtime::spawn_blocking(move || {let _budget=crate::background_work::wait()?;let _priority=crate::background_work::LowPriority::new();crate::audio_feat::compute(&bytes)}).await.ok().flatten();
            if let Some(f) = feat {
                crate::audio_feat::put(track_id, f);
                let _ = app.state::<AppState>().db.audio_feat_put(track_id, f).await;
            }
        });
    }

    /// The audio of a track. The main account plays it; if that cannot (only a preview, or a stream only the widget
    /// can play) and a second account with a subscription is set, that one is asked, quietly. Nobody is told.
    async fn fetch_audio(&self, track_id: u64) -> AppResult<Fetched> {
        let state = self.app.state::<AppState>();
        // «Мои файлы»: the user's own file, nothing to ask anybody
        if crate::local::is_local(track_id) {
            return crate::local::audio(&self.app, track_id).await.map(Fetched::Bytes).ok_or_else(|| {
                AppError::UnsupportedStream("этого файла нет на этом компьютере: его нет на SoundCloud, он только у того, кто его добавил".into())
            });
        }
        // downloaded: play the file (offline, no quota, no region blocks)
        if let Some(path) = crate::downloads::file_of(&state, track_id).await {
            match tokio::fs::read(&path).await {
                Ok(data) => return Ok(Fetched::Bytes(data)),
                Err(e) => tracing::warn!(error = %e, "downloaded file unreadable, streaming instead"),
            }
        }
        if crate::catalog_core::is_external(track_id) {
            let hint=self.lock().queue.iter().find(|t|t.id==track_id).cloned();
            if let Some(hint)=hint {crate::catalog::restore_hint(&state,&hint).await?;}
            let (dto,bytes)=crate::catalog::audio(&state,track_id,false).await?;
            {
                let mut s=self.lock();
                for t in s.queue.iter_mut().filter(|t|t.id==track_id) {*t=dto.clone();}
            }
            self.analyse_sound(track_id,&bytes);
            let _=self.app.emit("catalog:quality",&dto);
            return Ok(Fetched::Bytes(bytes));
        }
        let Some(second) = state.sc_second() else {
            return Box::pin(self.fetch_audio_with(&state, state.sc()?, track_id, true, true)).await;
        };
        // a track the main account could not play last time goes to the second one at once (no extra round trip)
        let via_second = format!("via_second:{track_id}");
        let known = state.db.kv_get::<bool>(&via_second).await.ok().flatten().is_some();
        if !known {
            // with a second account the "only the widget plays it" memory is not trusted: the subscription may play it
            match Box::pin(self.fetch_audio_with(&state, state.sc()?, track_id, false, false)).await {
                Ok(Fetched::Bytes(data)) => return Ok(Fetched::Bytes(data)),
                first => tracing::debug!(track = track_id, ok = first.is_ok(), "main account could not play it in full, asking the second"),
            }
        }
        if let Ok(Fetched::Bytes(data)) = Box::pin(self.fetch_audio_with(&state, second, track_id, true, false)).await {
            if !known {
                let _ = state.db.kv_put(&via_second, &true).await;
            }
            return Ok(Fetched::Bytes(data));
        }
        if known {
            // the second account no longer plays it: next time the main one is asked first again
            let _ = state.db.kv_delete(&via_second).await;
        }
        // the second did not help either: as it would have been without it
        Box::pin(self.fetch_audio_with(&state, state.sc()?, track_id, true, true)).await
    }

    /// `stand_in_ok`: a 30-second preview may be replaced by someone else's full upload of the same recording;
    /// `trust_drm`: a track known to be DRM-only goes straight to the widget.
    async fn fetch_audio_with(&self, state: &AppState, sc: crate::api::soundcloud::SoundCloud, track_id: u64, stand_in_ok: bool, trust_drm: bool) -> AppResult<Fetched> {
        if trust_drm && self.drm_only.lock().unwrap_or_else(|e| e.into_inner()).contains(&track_id) {
            return Ok(Fetched::Widget(track_id));
        }
        let used = state.db.streams_last_24h().await?;
        if used >= STREAM_QUOTA {
            return Err(AppError::StreamQuota(used));
        }
        // always fresh: track_authorization in cached JSON expires
        let mut full = match sc.track(track_id).await {
            Ok(t) => t,
            // the track itself is gone: say why it may be, and what still plays it
            Err(AppError::NotFound) => {
                let fresh = crate::upload::just_uploaded(track_id);
                return Err(AppError::UnsupportedStream(if fresh {
                    "SoundCloud ещё обрабатывает этот трек, попробуйте через несколько минут. Если не появится, его сняла проверка авторских прав: на soundcloud.com у трека будет кнопка оспорить (Dispute)".into()
                } else {
                    "его больше нет на SoundCloud: удалён автором или снят по жалобе на авторские права. Если вы его сохраняли («Скачать» или «Лайки без интернета»), он играет из файла".into()
                }));
            }
            Err(e) => return Err(e),
        };
        let mut ready: Option<Vec<u8>> = None;
        if full.is_preview() && !stand_in_ok {
            return Err(AppError::UnsupportedStream("в SoundCloud он целиком только для подписчиков Go+".into()));
        }
        if full.is_preview() {
            // 30 s Go+ preview: play someone else's full upload of the very same recording
            let shift;
            (full, ready, shift) = match self.full_upload(&state, &sc, &full).await? {
                Some(found) => found,
                None => {
                    return Err(AppError::UnsupportedStream(
                        "целиком он только для подписчиков Go+, а полной загрузки этой записи на SoundCloud нет. Если подписка есть на другом аккаунте, добавьте его как второй: Настройки → Аккаунт SoundCloud".into(),
                    ))
                }
            };
            *self.stand_in.lock().unwrap_or_else(|e| e.into_inner()) = Some((track_id, shift));
        }
        let downloaded = match ready {
            Some(bytes) => Ok(bytes),
            None => Box::pin(sc.download_audio(&full)).await,
        };
        if let Ok(bytes) = &downloaded {
            self.analyse_sound(track_id, bytes);
        }
        let data = match downloaded {
            Ok(d) => Fetched::Bytes(d),
            // only DRM streams are actually served: SoundCloud's own player can play them
            Err(AppError::NotFound | AppError::UnsupportedStream(_)) if crate::api::soundcloud::has_drm_stream(&full) => {
                // a stand-in for a preview is found again next time, don't cache the preview's id
                if full.id == track_id {
                    self.remember_drm(track_id).await;
                }
                Fetched::Widget(full.id)
            }
            Err(AppError::NotFound) => {
                return Err(AppError::UnsupportedStream("SoundCloud не отдаёт его звук: обычно трек закрыт в вашей стране. Включите «Свой сервер» или прокси в другой стране: Настройки → Сеть".into()))
            }
            Err(e) => return Err(e),
        };
        state.db.log_stream().await?;
        state.db.upsert_tracks(vec![full]).await?;
        Ok(data)
    }

    /// Full upload for a Go+ preview, remembered per track (kv "full_alt:<id>").
    /// Full upload for a Go+ preview, checked by ear once and then remembered
    /// with its shift (kv "full_alt3:<id>"). Returns the audio too when it was
    /// just downloaded for the check.
    async fn full_upload(
        &self,
        state: &AppState,
        sc: &crate::api::soundcloud::SoundCloud,
        preview: &crate::api::soundcloud::ScTrack,
    ) -> AppResult<Option<(crate::api::soundcloud::ScTrack, Option<Vec<u8>>, f32)>> {
        let key = format!("full_alt3:{}", preview.id);
        if let Some(((alt_id, shift), _)) = state.db.kv_get::<(u64, f32)>(&key).await? {
            if let Ok(alt) = sc.track(alt_id).await {
                if alt.is_fully_playable() {
                    return Ok(Some((alt, None, shift)));
                }
            }
        }
        Ok(match Box::pin(crate::home::full_version(sc, preview)).await? {
            Some(v) => {
                tracing::info!(preview = preview.id, full = v.track.id, shift = v.shift_secs, "Go+ preview: playing a verified full upload instead");
                state.db.kv_put(&key, &(v.track.id, v.shift_secs)).await?;
                Some((v.track, Some(v.audio), v.shift_secs))
            }
            None => None,
        })
    }

    async fn remember_drm(&self, track_id: u64) {
        let ids: Vec<u64> = {
            let mut set = self.drm_only.lock().unwrap_or_else(|e| e.into_inner());
            if !set.insert(track_id) {
                return;
            }
            set.iter().copied().collect()
        };
        let _ = self.app.state::<AppState>().db.kv_put(DRM_ONLY_KEY, &ids).await;
    }

    /// While a track plays, get the next one ready so it starts at once:
    /// its audio is downloaded (a Go+ preview's stand-in found and checked by
    /// ear too), or, if only SoundCloud's own player can play it, that player
    /// loads it paused. Only one track ahead: little memory, little traffic.
    fn lookahead(self: &Arc<Self>) {
        let ahead = self.upcoming(PREFETCH_AHEAD);
        let Some(next) = ({
            let have = self.prefetched.lock().unwrap_or_else(|e| e.into_inner());
            ahead.into_iter().find(|t| !have.iter().any(|(id, ..)| *id == t.id))
        }) else {
            return;
        };
        let Some(pending)=PrefetchPending::acquire(self.prefetch_pending.clone(),next.id) else{return;};
        let this = self.clone();
        tauri::async_runtime::spawn(async move {
            let _pending=pending;
            // let the current track settle first
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            if !this.upcoming(PREFETCH_AHEAD).iter().any(|t| t.id == next.id) {
                return;
            }
            // its lyrics too, so that the line is there the moment it starts (the search takes seconds: several
            // sources one after another); a cached answer makes the later request instant
            {
                let warm = this.clone();
                let track = next.clone();
                tauri::async_runtime::spawn(async move {
                    let state = warm.app.state::<AppState>();
                    let _ = crate::commands::lyrics_get(state, track, false).await;
                });
            }
            let quality_mode=crate::audio_quality::Mode::from_ui(&this.app.state::<AppState>().config.get().ui);
            let fetched = Box::pin(this.fetch_audio(next.id)).await;
            if quality_mode!=crate::audio_quality::Mode::from_ui(&this.app.state::<AppState>().config.get().ui) {return;}
            let still_next = this.upcoming(PREFETCH_AHEAD).iter().any(|t| t.id == next.id);
            let is_first = this.upcoming(1).first().map(|t| t.id) == Some(next.id);
            match fetched {
                Ok(Fetched::Bytes(data)) if still_next => {
                    let stand_in = {
                        let mut s = this.stand_in.lock().unwrap_or_else(|e| e.into_inner());
                        match s.take() {
                            Some((id, shift)) if id == next.id => Some(shift),
                            other => {
                                *s = other;
                                None
                            }
                        }
                    };
                    tracing::debug!(track = next.id, bytes = data.len(), "next track prefetched");
                    let data = Arc::new(data);
                    // measured now, so the next start stays instant
                    let analysis=this.gain_for(next.id, &data).await;
                    // Quality alternatives are prepared when selected, not for every
                    // speculative queue item while foreground audio is downloading.
                    let _=analysis;
                    let mut slot=this.prefetched.lock().unwrap_or_else(|e|e.into_inner());
                    if quality_mode!=crate::audio_quality::Mode::from_ui(&this.app.state::<AppState>().config.get().ui) {return;}
                    slot.push((next.id, data, stand_in));drop(slot);
                    // the one after it, while there is time
                    this.lookahead();
                }
                Ok(Fetched::Widget(play_id)) if is_first => this.widget.preload(play_id),
                Ok(_) => {}
                Err(e) => tracing::debug!(track = next.id, error = %e, "prefetch failed"),
            }
        });
    }

    /// A few seconds before the end: the next track (already downloaded) starts
    /// under this one. Only between two native tracks, never into "repeat one"
    /// or past a sleep timer.
    fn start_crossfade(self: &Arc<Self>) {
        let next = self.upcoming(1).into_iter().next();
        let ready = next.as_ref().is_some_and(|n| {
            self.prefetched.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|(id, ..)| *id == n.id)
        });
        let (repeat_one, finished) = {
            let s = self.lock();
            (s.repeat == RepeatMode::One, s.current().cloned().filter(|_| s.learns_from_current()))
        };
        let sleeping = self.sleep.lock().unwrap_or_else(|e| e.into_inner()).end_of_track;
        if !ready || repeat_one || sleeping || self.external.load(Ordering::SeqCst) {
            return;
        }
        self.forget_resume();
        self.finalize_listen(true);
        if let Some(t) = finished {
            self.feedback(t, wave::LISTENED);
        }
        tracing::debug!("crossfade into the next track");
        self.crossfade_next.store(true, Ordering::SeqCst);
        self.advance(true);
    }

    /// The output device changed: its own equalizer, if it has one, takes over.
    fn on_device(self: &Arc<Self>, name: String) {
        self.reset_eq_comparison();
        *self.device.lock().unwrap_or_else(|e| e.into_inner()) = Some(name.clone());
        let _ = self.app.emit("audio:device", &name);
        let state = self.app.state::<AppState>();
        let cfg = state.config.get();
        if !cfg.eq_per_device {
            return;
        }
        if let Some(eq) = cfg.eq_by_device.get(&name) {
            self.eq.set(eq.clone());
            let _ = state.config.update(|c| c.eq = eq.clone());
            let _ = self.app.emit("eq:changed", (&name, eq));
            tracing::info!(device = %name, preset = %eq.preset, "equalizer of this device applied");
        } else {
            let _ = self.app.emit("eq:device", &name);
        }
    }

    /// A room: load this track and hold it paused at 0:00 (the room starts it for everybody at once).
    pub fn room_prepare(self: &Arc<Self>, track: TrackDto) {
        self.play_queue_raw(vec![track], 0, QueueSource::List);
        self.hold_gen.store(self.generation.load(Ordering::SeqCst), Ordering::SeqCst);
    }

    /// Speed trim of a room: 1.0 normal, a little more / less to catch up.
    pub fn room_trim(&self, factor: f32) {
        self.out(AudioCmd::Trim(factor));
    }

    /// Play to this output device; None follows the system's default.
    pub fn set_output_device(&self, name: Option<String>) {
        self.out(AudioCmd::Device(name));
    }

    pub fn current_device(&self) -> Option<String> {
        self.device.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn on_audio_event(self: &Arc<Self>, ev: AudioEvent) {
        let current = self.generation.load(Ordering::SeqCst);
        match ev {
            AudioEvent::NearEnd { generation } if generation == current => self.start_crossfade(),
            AudioEvent::Ended { generation } if generation == current => {
                self.reset_eq_comparison();
                let _ = self.app.emit("player:ended", ());
                if self.sleep_after_track() {
                    {
                        let mut s = self.lock();
                        s.playing = false;
                    }
                    self.emit();
                    tracing::info!("sleep timer: stopped after the track");
                    return;
                }
                let (repeat_one, finished) = {
                    let s = self.lock();
                    (s.repeat == RepeatMode::One, s.current().cloned().filter(|_| s.learns_from_current()))
                };
                self.forget_resume();
                let again = self.lock().current().cloned();
                self.finalize_listen(true);
                if let Some(t) = finished {
                    self.feedback(t, wave::LISTENED);
                }
                if repeat_one {
                    // the same track goes on: it is a new play (and a sign it is loved)
                    if let Some(t) = again {
                        let wave = self.lock().learns_from_current();
                        self.open_listen(&t, wave);
                    }
                    self.out(AudioCmd::Replay { generation });
                } else {
                    self.advance(true);
                }
            }
            AudioEvent::Device { name } => self.on_device(name),
            AudioEvent::Started { generation } if generation == current => {
                self.lock().loading = false;
                self.emit();
                let _ = self.app.emit("player:seek", self.position_ms());
                if let Some(track)=self.current(){self.app.state::<AppState>().quality.auto_upgrade(&self.app,track.id,false);}
            }
            AudioEvent::Error { generation, message } if generation == current => {
                self.reset_eq_comparison();
                self.needs_load.store(true,Ordering::SeqCst);
                let err = AppError::Audio(message);
                self.emit_error(&err);
                {
                    let mut s = self.lock();
                    s.loading = false;
                    s.playing = false;
                    s.failures += 1;
                }
                self.emit();
                // A decoder failure is not the end of a song. Keep the failed item
                // selected so the error and Retry action refer to that recording.
            }
            _ => {}
        }
    }
}

struct PrefetchPending {pending:Arc<Mutex<HashSet<u64>>>,id:u64}
impl PrefetchPending {
    fn acquire(pending:Arc<Mutex<HashSet<u64>>>,id:u64)->Option<Self>{
        if !pending.lock().unwrap_or_else(|e|e.into_inner()).insert(id){return None;}
        Some(Self{pending,id})
    }
}
impl Drop for PrefetchPending {fn drop(&mut self){self.pending.lock().unwrap_or_else(|e|e.into_inner()).remove(&self.id);}}

#[cfg(test)]
mod spread_tests {
    use super::spread_order;

    #[test]
    fn one_artist_is_not_twice_in_a_row() {
        // artists by index: 0,0,1,1,2,2 (each artist has two tracks); the order puts them together
        let artists = [0u64, 0, 1, 1, 2, 2];
        let mut order = vec![0usize, 1, 2, 3, 4, 5];
        spread_order(&mut order, |i| artists[i]);
        for w in order.windows(2) {
            assert_ne!(artists[w[0]], artists[w[1]], "{order:?}");
        }
        let mut sorted = order.clone();
        sorted.sort();
        assert_eq!(sorted, vec![0, 1, 2, 3, 4, 5], "nothing lost or doubled");
        assert_eq!(order[0], 0, "the first track stays");
    }

    #[test]
    fn one_artist_only_stays_as_it_is() {
        let mut order = vec![0usize, 1, 2];
        spread_order(&mut order, |_| 7);
        assert_eq!(order, vec![0, 1, 2]);
    }
}
