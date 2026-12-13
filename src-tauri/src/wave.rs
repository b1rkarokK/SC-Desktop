//! "Моя волна": local, explainable recommendations; a small taste model (wave_model.rs) nudges the score.
//!
//! 1. Taste profile from likes (recency-weighted genres, tags, artists).
//! 2. Seeds: a few liked tracks picked by recency-weighted random, rotating.
//! 3. Candidates: `/tracks/{id}/related` per seed (cached 12 h) plus the
//!    uploads of one favourite artist (`/users/{id}/tracks`).
//! 4. Filter: disliked artists/tracks, recently played, already queued,
//!    preview-only/blocked, too short/long.
//! 5. Score = how many seeds recommended it + genre/tag/artist affinity.
//! 6. Weighted random sample without replacement (Efraimidis–Spirakis),
//!    max 2 tracks per artist, ~15 % familiar liked tracks mixed in,
//!    no artist twice in a row.
//! 7. Novelty: fresh (no liked tracks, unknown artists up), familiar (half
//!    liked, known artists up). Mood ("настроение", wave_vibe.rs): calm, energetic,
//!    sad, happy, aggressive, romantic, party, focus, night, read from the words of a
//!    track's genre, tags and title; more tracks of the mood are searched for.
//!    An artist that played lately is held back, so one artist never fills the wave.
//! 8. Listening feedback: a wave track listened to the end is a soft like
//!    (profile + seed), one skipped in the first seconds lowers its artist and
//!    genre (smoothed ratio, so one skip is not a ban). Within the session an
//!    artist skipped twice disappears from the wave.
//! 9. Context: a wave "по плейлисту / альбому / треку / артисту" takes its
//!    seeds and profile from those tracks instead of the likes; the same
//!    engine fills Smart Shuffle (recommendations between playlist tracks).

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Mutex,
};

use rand::{rngs::StdRng, Rng, SeedableRng};

use crate::{
    api::soundcloud::{ScTrack, SoundCloud},
    dedupe,
    error::{AppError, AppResult},
    models::TrackDto,
    state::AppState,
};

const PROFILE_SIZE: u32 = 1500;
const SEEDS_PER_BATCH: usize = 5;
const RECENT_SEED_MEMORY: usize = 40;
const RELATED_TTL_SECS: i64 = 12 * 3600;
const MIN_DURATION_MS: u64 = 30_000;
const MAX_DURATION_MS: u64 = 15 * 60_000;

/// The last artists the wave played (what was handed out in the latest batches): they sit out for a while.
const RECENT_ARTISTS: usize = 24;
/// of those, the newest this many are held back hard
const RECENT_ARTISTS_HARD: usize = 12;

/// Signals: listened to the end / skipped early.
pub const LISTENED: i8 = 1;
pub const SKIPPED: i8 = -1;
/// This many liked tracks make the user a fan: skips never push the artist out.
pub const FAN_LIKES: u64 = 2;
const SIGNALS_USED: u32 = 1500;
/// Session memory of what was listened to the end (extra seeds).
const SESSION_LISTENED: usize = 20;

/// What a wave is built around when it is not the likes.
pub struct WaveContext {
    /// "playlist" | "album" | "track" | "artist" | "shuffle"
    pub kind: &'static str,
    pub title: String,
    pub tracks: Vec<ScTrack>,
}

impl WaveContext {
    pub fn snapshot(&self) -> serde_json::Value {
        serde_json::json!({"kind":self.kind,"title":self.title,"tracks":self.tracks})
    }
    pub fn restore(value:&serde_json::Value) -> Option<Self> {
        let kind=match value["kind"].as_str()? {"playlist"=>"playlist","album"=>"album","track"=>"track","artist"=>"artist","shuffle"=>"shuffle",_=>return None};
        let tracks:Vec<ScTrack>=serde_json::from_value(value["tracks"].clone()).ok()?;
        if tracks.is_empty() || tracks.len()>crate::playback_session::MAX_QUEUE {return None;}
        Some(Self {kind,title:value["title"].as_str()?.to_owned(),tracks})
    }
    pub fn label(&self) -> String {
        match self.kind {
            "album" => format!("по альбому «{}»", self.title),
            "track" => format!("по треку «{}»", self.title),
            "artist" => format!("по артисту {}", self.title),
            _ => format!("по плейлисту «{}»", self.title),
        }
    }
}

#[derive(Default)]
struct Session {
    skipped_artists: HashMap<u64, u32>,
    listened: VecDeque<u64>,
}

#[derive(Default)]
pub struct WaveState {
    recent_seeds: Mutex<VecDeque<u64>>,
    mood: Mutex<String>,
    /// track id → "похоже на «A», «B»"
    reasons: Mutex<HashMap<u64, String>>,
    /// «Без лайкнутых»: no liked tracks and no re-uploads of them
    no_liked: std::sync::atomic::AtomicBool,
    context: Mutex<Option<std::sync::Arc<WaveContext>>>,
    session: Mutex<Session>,
    /// the chosen mood of the wave, "any" when none (wave_vibe.rs)
    vibe: Mutex<String>,
    /// artists of the latest batches, newest first
    recent_artists: Mutex<VecDeque<u64>>,
}

impl WaveState {
    pub fn clear_session(&self) {
        self.recent_seeds.lock().unwrap_or_else(|p| p.into_inner()).clear();
        self.recent_artists.lock().unwrap_or_else(|p| p.into_inner()).clear();
        self.reasons.lock().unwrap_or_else(|p| p.into_inner()).clear();
        *self.session.lock().unwrap_or_else(|p| p.into_inner()) = Session::default();
    }
    pub fn context(&self) -> Option<std::sync::Arc<WaveContext>> {
        self.context.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn set_context(&self, ctx: Option<WaveContext>) {
        *self.context.lock().unwrap_or_else(|p| p.into_inner()) = ctx.map(std::sync::Arc::new);
        self.recent_seeds.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }

    /// Remembers how a wave track went in this session. Returns how many
    /// times its artist has been skipped in this session.
    pub fn note(&self, track_id: u64, artist_id: u64, signal: i8) -> u32 {
        let mut s = self.session.lock().unwrap_or_else(|p| p.into_inner());
        if signal == LISTENED {
            s.listened.retain(|&id| id != track_id);
            s.listened.push_front(track_id);
            s.listened.truncate(SESSION_LISTENED);
            if let Some(n) = s.skipped_artists.get_mut(&artist_id) {
                *n = n.saturating_sub(1);
            }
            0
        } else {
            let n = s.skipped_artists.entry(artist_id).or_default();
            *n += 1;
            *n
        }
    }

    pub(crate) fn session_skips(&self, artist_id: u64) -> u32 {
        self.session.lock().unwrap_or_else(|p| p.into_inner()).skipped_artists.get(&artist_id).copied().unwrap_or(0)
    }

    fn session_listened(&self) -> Vec<u64> {
        self.session.lock().unwrap_or_else(|p| p.into_inner()).listened.iter().copied().collect()
    }

    pub fn no_liked(&self) -> bool {
        self.no_liked.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_no_liked(&self, on: bool) {
        self.no_liked.store(on, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn mood(&self) -> String {
        let m = self.mood.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if m.is_empty() {
            "normal".into()
        } else {
            m
        }
    }

    pub fn set_mood(&self, mood: &str) {
        *self.mood.lock().unwrap_or_else(|p| p.into_inner()) = mood.to_owned();
        self.recent_seeds.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }

    pub fn vibe(&self) -> String {
        let v = self.vibe.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if v.is_empty() {
            "any".into()
        } else {
            v
        }
    }

    pub fn set_vibe(&self, vibe: &str) {
        *self.vibe.lock().unwrap_or_else(|p| p.into_inner()) = vibe.to_owned();
        self.recent_seeds.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }

    /// Remembers the artists a batch has just handed out (in play order).
    fn note_artists(&self, ids: &[u64]) {
        let mut r = self.recent_artists.lock().unwrap_or_else(|p| p.into_inner());
        for &id in ids.iter().rev() {
            r.retain(|&x| x != id);
            r.push_front(id);
        }
        r.truncate(RECENT_ARTISTS);
    }

    /// 1.0 for an artist not heard lately, much less for one of the last batches.
    pub(crate) fn artist_recency(&self, id: u64) -> f64 {
        let r = self.recent_artists.lock().unwrap_or_else(|p| p.into_inner());
        recency_penalty(r.iter().position(|&x| x == id))
    }

    pub fn reason(&self, track_id: u64) -> Option<String> {
        self.reasons.lock().unwrap_or_else(|p| p.into_inner()).get(&track_id).cloned()
    }
}

/// An older wave could still hold "calm" / "energetic" as its novelty mood: they are moods now (wave_vibe.rs).
fn mood_factor(mood: &str, t: &ScTrack) -> f64 {
    crate::wave_vibe::factor(mood, t)
}

/// Position in the list of the latest artists (None: not there) → how much it is held back.
fn recency_penalty(position: Option<usize>) -> f64 {
    match position {
        None => 1.0,
        Some(i) if i < RECENT_ARTISTS_HARD => 0.12,
        Some(_) => 0.45,
    }
}

/// A listener of mostly Russian songs gets fewer foreign ones and the other way round; a mixed taste is left alone.
fn language_factor(ru_share: f64, russian: bool) -> f64 {
    match (ru_share, russian) {
        (s, true) if s >= 0.65 => 1.15,
        (s, false) if s >= 0.65 => 0.55,
        (s, true) if s <= 0.35 => 0.55,
        (s, false) if s <= 0.35 => 1.1,
        _ => 1.0,
    }
}

/// A track with neither genre nor tags gives nothing to judge by; one almost nobody played is more often unfinished.
fn evidence_factor(t: &ScTrack) -> f64 {
    let known = norm_genre(t).is_some() || !parse_tags(t.tag_list.as_deref().unwrap_or("")).is_empty();
    let base = if known { 1.0 } else { 0.6 };
    let plays = match t.playback_count {
        Some(n) if n < 20 => 0.6,
        Some(n) if n < 200 => 0.85,
        _ => 1.0,
    };
    base * plays
}

/// A genre and tags the taste knows nothing of: probably not for this listener (less so when new music is asked for).
fn taste_fit(profile: &Profile, t: &ScTrack, fresh: bool) -> f64 {
    let known = norm_genre(t).is_some() || !parse_tags(t.tag_list.as_deref().unwrap_or("")).is_empty();
    if !known {
        return 1.0;
    }
    if profile.genre_affinity(t) == 0.0 && profile.tag_affinity(t) == 0.0 {
        // nothing in common with any liked track: it is the wave's «something random», the cause of «why is this here»
        if fresh { 0.55 } else { 0.25 }
    } else {
        1.0
    }
}

/// The share of the likes with Cyrillic in the title or the artist.
fn russian_share(tracks: &[ScTrack]) -> f64 {
    if tracks.is_empty() {
        return 0.5;
    }
    let ru = |t: &ScTrack| format!("{}{}", t.title, t.artist_name()).chars().any(|c| ('\u{400}'..='\u{4ff}').contains(&c));
    tracks.iter().filter(|t| ru(t)).count() as f64 / tracks.len() as f64
}

#[derive(Default)]
struct Profile {
    genres: HashMap<String, f64>,
    tags: HashMap<String, f64>,
    artists: HashMap<u64, f64>,
    max_genre: f64,
    max_tag: f64,
    /// listened-to-the-end / skipped counts from wave feedback
    artist_fb: HashMap<u64, (f64, f64)>,
    genre_fb: HashMap<String, (f64, f64)>,
}

impl Profile {
    /// `weighted`: taste tracks with their weight (likes by recency, context
    /// tracks heavier). `signals`: wave feedback, newest first.
    fn build(weighted: &[(&ScTrack, f64)], signals: &[(ScTrack, i8)]) -> Self {
        let mut p = Profile::default();
        for (t, w) in weighted {
            p.add(t, *w);
        }
        for (i, (t, s)) in signals.iter().enumerate() {
            let w = recency_weight(i);
            let slot = if *s == LISTENED { 0 } else { 1 };
            let a = p.artist_fb.entry(t.artist_id()).or_default();
            if slot == 0 { a.0 += w } else { a.1 += w }
            if let Some(g) = norm_genre(t) {
                let e = p.genre_fb.entry(g).or_default();
                if slot == 0 { e.0 += w } else { e.1 += w }
            }
            if *s == LISTENED {
                // a soft like: counts, but less than a real one
                p.add(t, 0.4 * w);
            }
        }
        p.max_genre = p.genres.values().copied().fold(1e-9, f64::max);
        p.max_tag = p.tags.values().copied().fold(1e-9, f64::max);
        p
    }

    fn add(&mut self, t: &ScTrack, w: f64) {
        if let Some(g) = norm_genre(t) {
            *self.genres.entry(g).or_default() += w;
        }
        for tag in parse_tags(t.tag_list.as_deref().unwrap_or("")) {
            *self.tags.entry(tag).or_default() += w;
        }
        *self.artists.entry(t.artist_id()).or_default() += w.min(1.0);
    }

    /// 1.0 = no opinion; below 1 when skipped more than listened (≥ 0.25),
    /// a bit above when mostly listened (≤ 1.3). Smoothed: one skip ≈ 0.7.
    fn feedback_factor(&self, t: &ScTrack) -> f64 {
        let ratio = |(listened, skipped): (f64, f64)| ((listened + 2.0) / (listened + skipped + 4.0) * 2.0).clamp(0.25, 1.3);
        let mut artist = self.artist_fb.get(&t.artist_id()).copied().map_or(1.0, ratio);
        if self.artists.get(&t.artist_id()).is_some_and(|w| *w >= 1.5) {
            // liked many times: skips only nudge it
            artist = artist.max(0.85);
        }
        let genre = norm_genre(t).and_then(|g| self.genre_fb.get(&g).copied()).map_or(1.0, ratio);
        // genre opinion is broad, so it counts half
        artist * (1.0 + (genre - 1.0) * 0.5)
    }

    fn genre_affinity(&self, t: &ScTrack) -> f64 {
        norm_genre(t).and_then(|g| self.genres.get(&g)).map_or(0.0, |v| v / self.max_genre)
    }

    fn tag_affinity(&self, t: &ScTrack) -> f64 {
        let sum: f64 = parse_tags(t.tag_list.as_deref().unwrap_or(""))
            .iter()
            .filter_map(|tag| self.tags.get(tag))
            .map(|v| v / self.max_tag)
            .sum();
        (sum / 3.0).min(1.0)
    }

    fn artist_affinity(&self, t: &ScTrack) -> f64 {
        self.artists.get(&t.artist_id()).map_or(0.0, |n| (1.0 + n).ln())
    }
}

/// Which less usual scripts a track's title and artist are written in (bits), plus the tags of the scene.
/// Latin and Cyrillic are not counted: only what is far from both.
fn scripts(t: &ScTrack) -> u8 {
    let mut m = 0u8;
    let hay = format!("{} {}", t.title, t.artist_name());
    for c in hay.chars() {
        m |= match c as u32 {
            0x0900..=0x0DFF => 1, // devanagari, bengali, gurmukhi, tamil, telugu, kannada, malayalam, sinhala
            0x0600..=0x077F | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF => 2, // arabic
            0x4E00..=0x9FFF | 0x3040..=0x30FF | 0xAC00..=0xD7AF => 4, // chinese, japanese, korean
            0x0E00..=0x0E7F => 8, // thai
            0x0590..=0x05FF => 16, // hebrew
            _ => 0,
        };
    }
    let tags = format!("{} {}", t.genre.as_deref().unwrap_or(""), t.tag_list.as_deref().unwrap_or("")).to_lowercase();
    if ["bollywood", "punjabi", "bhojpuri", "tamil", "telugu", "hindi", "kollywood", "tollywood"].iter().any(|w| tags.contains(w)) {
        m |= 1;
    }
    m
}

/// Newest likes count most; a like from 400 positions ago still counts ~1/3.
fn recency_weight(position: usize) -> f64 {
    1.0 / (1.0 + position as f64 / 200.0)
}

fn norm_genre(t: &ScTrack) -> Option<String> {
    t.genre
        .as_deref()
        .map(|g| g.trim().to_lowercase())
        .filter(|g| !g.is_empty())
}

/// SoundCloud tag_list: space separated, multi-word tags in double quotes.
pub fn parse_tags(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut flush = |cur: &mut String| {
        let t = cur.trim().to_lowercase();
        if !t.is_empty() {
            out.push(t);
        }
        cur.clear();
    };
    for c in s.chars() {
        match c {
            '"' => {
                if quoted {
                    flush(&mut cur);
                }
                quoted = !quoted;
            }
            c if c.is_whitespace() && !quoted => flush(&mut cur),
            c => cur.push(c),
        }
    }
    flush(&mut cur);
    out
}

/// Efraimidis–Spirakis: key = u^(1/w); top-k keys = weighted sample w/o replacement.
fn weighted_order<T>(items: Vec<(f64, T)>, rng: &mut impl Rng) -> Vec<T> {
    let mut keyed: Vec<(f64, T)> = items
        .into_iter()
        .filter(|(w, _)| *w > 0.0)
        .map(|(w, item)| {
            let u: f64 = rng.gen_range(f64::EPSILON..1.0);
            (u.powf(1.0 / w), item)
        })
        .collect();
    keyed.sort_by(|a, b| b.0.total_cmp(&a.0));
    keyed.into_iter().map(|(_, t)| t).collect()
}

/// What to generate: the wave itself (its context, liked tracks mixed in) or
/// recommendations only around given tracks (Smart Shuffle).
pub struct Gen {
    pub context: Option<std::sync::Arc<WaveContext>>,
    /// mix familiar tracks (likes / context tracks) in
    pub familiar: bool,
    /// None: the wave's mood
    pub mood: Option<&'static str>,
}

impl Gen {
    pub fn wave(state: &AppState) -> Self {
        Gen { context: state.wave.context(), familiar: true, mood: None }
    }
}

pub async fn generate(state: &AppState, batch: usize, exclude: &HashSet<u64>) -> AppResult<Vec<TrackDto>> {
    generate_with(state, batch, exclude, Gen::wave(state)).await
}

pub async fn generate_with(state: &AppState, batch: usize, exclude: &HashSet<u64>, gen: Gen) -> AppResult<Vec<TrackDto>> {
    if batch==0{return Ok(vec![]);}
    let external_seed=state.db.kv_get::<u64>(crate::catalog_wave::SEED).await?.is_some_and(|(id,_)|id!=0);
    if !external_seed&&state.config.get().ui["waveExternal"].as_bool()==Some(false) {
        let out=generate_soundcloud_with(state,batch,exclude,gen).await?;
        state.wave.note_artists(&out.iter().map(|t|t.user_id).collect::<Vec<_>>());
        return Ok(out);
    }
    let familiar=gen.familiar;let context=gen.context.clone();let mood=gen.mood;
    let pool_size=batch.saturating_mul(2);
    let (sc,catalog)=futures::join!(generate_soundcloud_with(state,pool_size,exclude,gen),crate::catalog_wave::generate_with_context(state,pool_size,exclude,familiar,context.as_deref()));
    let mut candidates=catalog.unwrap_or_default();
    match sc {Ok(v)=>candidates.extend(v),Err(_) if !candidates.is_empty()=>{},Err(e)=>return Err(e)};
    crate::quality_upgrade::remember_recordings(state,&candidates).await?;
    let out=crate::catalog_wave::rank_pool(state,candidates,batch,exclude,familiar,context.as_deref(),mood).await?;
    for t in &out {if crate::catalog_core::is_external(t.id){state.wave.reasons.lock().unwrap_or_else(|p|p.into_inner()).insert(t.id,"по вашему вкусу из дополнительного каталога".into());}}
    state.wave.note_artists(&out.iter().map(|t|t.user_id).collect::<Vec<_>>());
    Ok(out)
}

async fn generate_soundcloud_with(state: &AppState, batch: usize, exclude: &HashSet<u64>, gen: Gen) -> AppResult<Vec<TrackDto>> {
    let training_excluded = crate::wave_preferences::excluded_tracks(&state.config.get().ui);
    let mut liked = state.db.liked_full(PROFILE_SIZE).await?;
    let had_likes = !liked.is_empty();
    liked.retain(|t| !training_excluded.contains(&t.id));
    let ctx = gen.context.clone();
    let ctx_tracks: &[ScTrack] = ctx.as_ref().map_or(&[], |c| &c.tracks);
    if liked.is_empty() && ctx_tracks.is_empty() {
        if had_likes {return Err(AppError::Other("Все опорные лайки исключены из обучения. Верните нужный плейлист в настройках Волны или запустите Волну по выбранному треку.".into()));}
        return Err(AppError::Other("Нет лайков в кэше: откройте «Лайки» и нажмите «Синхронизировать».".into()));
    }
    let disliked_artists: HashSet<u64> = state.db.disliked_artists().await?.into_iter().map(|a| a.user_id).collect();
    let disliked_tracks = state.db.disliked_track_ids().await?;
    let settings = state.config.get().wave_ai;
    let recent = state.db.recent_plays(settings.recent_tracks).await?;
    let signals: Vec<_> = state.db.wave_signals(SIGNALS_USED).await?.into_iter().filter(|(t,_)|!training_excluded.contains(&t.id)).collect();
    // how every play went (listening.rs): heard to the end, left at 3 seconds, played again and again
    let listen_agg: HashMap<u64, crate::listening::Agg> =
        state.db.listens_by_track(8000).await?.into_iter().filter(|(id,_)|!training_excluded.contains(id)).map(|(id, ls)| (id, crate::listening::aggregate(&ls))).collect();
    let listen_tracks: Vec<ScTrack> = state.db.tracks_by_ids(listen_agg.keys().copied().collect()).await?;
    let replay = |id: u64| listen_agg.get(&id).map_or(1.0, crate::listening::replay_weight);
    let liked_ids: HashSet<u64> = liked.iter().map(|t| t.id).collect();
    let ctx_ids: HashSet<u64> = ctx_tracks.iter().map(|t| t.id).collect();
    // what the user said no to is a taste of its own: a candidate that looks like those tracks (genre, tags, artist) and not like the
    // likes is held back, not only the very tracks that were disliked
    let disliked_full: Vec<ScTrack> = state.db.tracks_by_ids(disliked_tracks.iter().copied().take(500).collect()).await?;
    let dislike_profile = if disliked_full.len() >= 3 {
        let w: Vec<(&ScTrack, f64)> = disliked_full.iter().map(|t| (t, 1.0)).collect();
        Some(Profile::build(&w, &[]))
    } else {
        None
    };
    let profile = {
        // with a context its tracks lead; the likes only colour it a little
        let like_w = if ctx_tracks.is_empty() { 1.0 } else { 0.06 };
        let mut weighted: Vec<(&ScTrack, f64)> = ctx_tracks.iter().map(|t| (t, 3.0)).collect();
        weighted.extend(liked.iter().enumerate().map(|(i, t)| (t, like_w * recency_weight(i))));
        Profile::build(&weighted, &signals)
    };
    if !crate::audio_feat::loaded() {
        if let Ok(all) = state.db.audio_feat_all().await {
            crate::audio_feat::load(all);
        }
    }
    // how a candidate fits the playlist / album / track itself (not the whole taste)
    let ctx_profile = if ctx_tracks.len() >= 3 {
        let w: Vec<(&ScTrack, f64)> = ctx_tracks.iter().map(|t| (t, 1.0)).collect();
        Some(Profile::build(&w, &[]))
    } else {
        None
    };
    // the taste model: what is kept vs. what is skipped (a few ms, see wave_model.rs)
    let trained_at = std::time::Instant::now();
    let model = {
        use crate::wave_model::{Model, Sample};
        let mut samples: Vec<Sample> = Vec::new();
        // a context wave: the general taste counts less, the context's own tracks are the yes
        let g: f32 = if ctx_tracks.is_empty() { 1.0 } else { 0.25 };
        for t in ctx_tracks {
            samples.push(Sample { track: t.clone(), positive: true, weight: 2.0, ctx: None });
        }
        // likes are the strongest, but carry no time of day
        for (i, t) in liked.iter().enumerate() {
            samples.push(Sample { track: t.clone(), positive: true, weight: g * recency_weight(i) as f32, ctx: None });
        }
        // plain plays: a weak yes, with the hour and weekday they happened at
        for (i, (t, hour, weekday)) in state.db.plays_timed(1500).await?.into_iter().enumerate() {
            if !training_excluded.contains(&t.id) && !liked_ids.contains(&t.id) && !listen_agg.contains_key(&t.id) {
                let ctx = Some(crate::wave_model::context(hour, weekday));
                samples.push(Sample { track: t, positive: true, weight: g * 0.4 * recency_weight(i) as f32, ctx });
            }
        }
        // the listening log: heard to the end is a yes, left in seconds a no, played again and again a strong yes
        for t in &listen_tracks {
            if let Some((positive, w)) = listen_agg.get(&t.id).and_then(crate::listening::training_sample) {
                samples.push(Sample { track: t.clone(), positive, weight: g * 0.8 * w, ctx: None });
            }
        }
        // wave feedback: listened to the end > plain play; an early skip is a no
        for (i, (t, s)) in signals.iter().enumerate() {
            let w = recency_weight(i) as f32;
            samples.push(Sample { track: t.clone(), positive: *s == LISTENED, weight: if *s == LISTENED { 0.6 * w } else { 1.3 * w }, ctx: None });
        }
        for t in &disliked_full {
            samples.push(Sample { track: t.clone(), positive: false, weight: 1.0, ctx: None });
        }
        for t in state.db.sample_unliked(1500).await? {
            if !training_excluded.contains(&t.id) && !liked_ids.contains(&t.id) {
                samples.push(Sample { track: t, positive: false, weight: 0.5, ctx: None });
            }
        }
        let (hour, weekday) = state.db.local_now().await.unwrap_or((12, 3));
        Model::train(&samples, Some(crate::wave_model::context(hour, weekday)))
    };
    let model_ms = trained_at.elapsed().as_millis() as u64;
    let mut embeddings = if settings.model != "basic" && state.wave_ai.ready(&settings.model) {
        state.db.wave_embeddings(crate::wave_ai::cache_key(&settings.model)).await.unwrap_or_default()
    } else { HashMap::new() };
    let current_embeddings: HashSet<u64> = embeddings.keys().copied().collect();
    let positives: Vec<u64> = if ctx_tracks.is_empty() {
        liked.iter().map(|t|t.id).chain(signals.iter().filter(|(_,s)|*s == LISTENED).map(|(t,_)|t.id)).collect()
    } else { ctx_tracks.iter().map(|t|t.id).collect() };
    if settings.model!="basic"&&state.wave_ai.ready(&settings.model) {embeddings=crate::wave_sound::coherent(&state.db,&settings.model,&positives,embeddings).await;}
    // An incidental skip of a liked song is not an explicit dislike of its sound.
    let negatives = disliked_full.iter().map(|t|t.id).chain(signals.iter().filter(|(t,s)|*s == SKIPPED && !liked_ids.contains(&t.id)).map(|(t,_)|t.id)).collect();
    let sound_taste = crate::wave_ai::SoundTaste::new(embeddings, positives, negatives, settings.sound_weight);
    let mut rng = StdRng::from_entropy();
    let mood = gen.mood.map(String::from).unwrap_or_else(|| state.wave.mood());
    // the chosen mood belongs to the wave itself, not to Smart Shuffle (which names its own)
    let vibe = if gen.mood.is_some() { "any".to_owned() } else { state.wave.vibe() };
    let ru_share = russian_share(&liked);
    let mut artist_likes: HashMap<u64, usize> = HashMap::new();
    for t in &liked {
        *artist_likes.entry(t.artist_id()).or_default() += 1;
    }
    // the wave's own filters (Моя волна): only Russian / only foreign songs, nothing ever played before
    let ui = state.config.get().ui;
    let lang = ui["waveLang"].as_str().unwrap_or("all").to_owned();
    let heard: HashSet<u64> = if ui["waveNoHeard"] == serde_json::Value::Bool(true) { state.db.recent_plays(1_000_000).await? } else { HashSet::new() };
    let lang_ok = |t: &ScTrack| {
        let ru = format!("{}{}", t.title, t.artist_name()).chars().any(|c| ('\u{400}'..='\u{4ff}').contains(&c));
        match lang.as_str() {
            "ru" => ru,
            "foreign" => !ru,
            _ => true,
        }
    };

    // scripts the listener has none of (devanagari, Arabic, hieroglyphs …): such tracks do not come up in the wave
    let accepted: u8 = liked.iter().chain(ctx_tracks.iter()).chain(signals.iter().filter(|(_, s)| *s == LISTENED).map(|(t, _)| t)).fold(0, |m, t| m | scripts(t));
    let allowed = |t: &ScTrack| {
        scripts(t) & !accepted == 0
            && !disliked_artists.contains(&t.artist_id())
            && !disliked_tracks.contains(&t.id)
            && !exclude.contains(&t.id)
            && t.is_fully_playable()
            && (MIN_DURATION_MS..=MAX_DURATION_MS).contains(&t.duration)
            && state.wave.session_skips(t.artist_id()) < 2
            && !heard.contains(&t.id)
            && lang_ok(t)
    };

    // ---- seeds: context tracks or likes, plus what was just listened to the end
    let listened_now: Vec<u64> = state.wave.session_listened().into_iter().filter(|id|!training_excluded.contains(id)).collect();
    // a context wave snowballs: what it already played seeds it further, or a
    // wave around a single track runs dry after the first batch
    let played: Vec<ScTrack> = if ctx_tracks.is_empty() {
        Vec::new()
    } else {
        let ids: Vec<u64> = exclude.iter().filter(|id| !ctx_ids.contains(id) && !training_excluded.contains(id)).take(80).copied().collect();
        state.db.tracks_by_ids(ids).await?
    };
    let titles: HashMap<u64, String> = ctx_tracks
        .iter()
        .chain(liked.iter())
        .chain(played.iter())
        .chain(signals.iter().map(|(t, _)| t))
        .map(|t| (t.id, t.title.clone()))
        .collect();
    let seeds: Vec<u64> = {
        let mut recent_seeds = state.wave.recent_seeds.lock().unwrap_or_else(|p| p.into_inner());
        let mut pool: Vec<(f64, u64)> = if ctx_tracks.is_empty() {
            liked
                .iter()
                .enumerate()
                .filter(|(_, t)| !disliked_artists.contains(&t.artist_id()) && !recent_seeds.contains(&t.id))
                .map(|(i, t)| {
                    // many likes of one artist must not make it the seed every time; with a mood, tracks of the mood lead
                    let spread = 1.0 / (*artist_likes.get(&t.artist_id()).unwrap_or(&1) as f64).sqrt();
                    (recency_weight(i) * spread * crate::wave_vibe::factor(&vibe, t).max(0.3) * replay(t.id), t.id)
                })
                .collect()
        } else {
            ctx_tracks.iter().filter(|t| !recent_seeds.contains(&t.id)).map(|t| (1.0, t.id)).collect()
        };
        pool.extend(
            played
                .iter()
                .filter(|t| {
                    !recent_seeds.contains(&t.id)
                        && !disliked_artists.contains(&t.artist_id())
                        && state.wave.session_skips(t.artist_id()) == 0
                })
                .map(|t| (0.4, t.id)),
        );
        if pool.is_empty() && !ctx_tracks.is_empty() {
            // a small playlist: all its tracks were seeds already, go round again
            recent_seeds.clear();
            pool = ctx_tracks.iter().map(|t| (1.0, t.id)).collect();
        }
        // tracks listened to the end in this session steer the next batches
        let session_seeds: Vec<u64> = listened_now
            .iter()
            .filter(|id| !recent_seeds.contains(id) && titles.contains_key(id))
            .take(2)
            .copied()
            .collect();
        pool.retain(|(_, id)| !session_seeds.contains(id));
        let take = SEEDS_PER_BATCH.saturating_sub(session_seeds.len());
        let mut seeds = session_seeds;
        seeds.extend(weighted_order(pool, &mut rng).into_iter().take(take));
        for &s in &seeds {
            recent_seeds.push_back(s);
            if recent_seeds.len() > RECENT_SEED_MEMORY {
                recent_seeds.pop_front();
            }
        }
        seeds
    };

    // one favourite artist (by likes, or by the context's tracks) for "more from this artist"
    let fav_artist = {
        let pool: Vec<(f64, u64)> = if ctx_tracks.is_empty() {
            profile.artists.iter().map(|(id, n)| (n.sqrt(), *id)).collect()
        } else {
            let mut n: HashMap<u64, f64> = HashMap::new();
            for t in ctx_tracks {
                *n.entry(t.artist_id()).or_default() += 1.0;
            }
            n.into_iter().map(|(id, c)| (c, id)).collect()
        };
        let pool = pool.into_iter().filter(|(_, id)| *id != 0 && !disliked_artists.contains(id)).collect();
        weighted_order(pool, &mut rng).into_iter().next()
    };

    // ---- candidates
    let sc = state.sc()?;
    let fetches = seeds.iter().map(|&id| related_cached(state, &sc, id));
    let results = futures::future::join_all(fetches).await;

    // how much a track the model has hardly seen is worth
    let explore = match mood.as_str() {
        "fresh" => 1.0,
        "familiar" => 0.2,
        _ => 0.6,
    };
    let mut hits: HashMap<u64, (ScTrack, u32)> = HashMap::new();
    let mut via: HashMap<u64, Vec<u64>> = HashMap::new();
    let mut failures = 0;
    let mut last_err = None;
    for (seed, r) in seeds.iter().zip(results) {
        match r {
            Ok(tracks) => {
                for t in tracks {
                    via.entry(t.id).or_default().push(*seed);
                    hits.entry(t.id).or_insert_with(|| (t, 0)).1 += 1;
                }
            }
            Err(e) => {
                failures += 1;
                tracing::warn!(error = %e, "related fetch failed");
                last_err = Some(e);
            }
        }
    }
    if failures == seeds.len() && !seeds.is_empty() {
        return Err(last_err.unwrap_or_else(|| AppError::Other("related failed".into())));
    }
    if let Some(artist) = fav_artist {
        match sc.user_tracks(artist).await {
            Ok(tracks) => {
                state.db.upsert_tracks(tracks.clone()).await?;
                for t in tracks {
                    hits.entry(t.id).or_insert_with(|| (t, 0)).1 += 1;
                }
            }
            Err(e) => tracing::debug!(error = %e, "artist tracks fetch failed"),
        }
    }

    // people who keep the seeds keep these too: the neighbours of each seed in playlists (wave_social.rs)
    let mut social_via: HashMap<u64, u64> = HashMap::new();
    {
        let (st, scr) = (state, &sc);
        let lookups = seeds.iter().map(|&id| async move { (id, crate::wave_social::neighbours_cached(st, scr, id).await) });
        // id → (strength over the seeds, how many seeds point to it, the seed it sat nearest to)
        let mut score: HashMap<u64, (f32, u32, u64, f32)> = HashMap::new();
        for (seed, r) in futures::future::join_all(lookups).await {
            match r {
                Ok(list) => {
                    for (id, w) in list {
                        let e = score.entry(id).or_insert((0.0, 0, seed, 0.0));
                        e.0 += w;
                        e.1 += 1;
                        if w > e.3 {
                            e.2 = seed;
                            e.3 = w;
                        }
                    }
                }
                Err(e) => tracing::debug!(error = %e, "playlist neighbours failed"),
            }
        }
        let mut ranked: Vec<(u64, (f32, u32, u64, f32))> = score
            .into_iter()
            .filter(|(id, _)| !liked_ids.contains(id) && !exclude.contains(id) && !disliked_tracks.contains(id) && !ctx_ids.contains(id))
            .collect();
        ranked.sort_by(|a, b| b.1 .0.total_cmp(&a.1 .0).then(a.0.cmp(&b.0)));
        ranked.truncate(40);
        let ids: Vec<u64> = ranked.iter().map(|r| r.0).collect();
        // what the cache has, the rest from SoundCloud in one go
        let mut have: HashMap<u64, ScTrack> = state.db.tracks_by_ids(ids.clone()).await?.into_iter().map(|t| (t.id, t)).collect();
        let missing: Vec<u64> = ids.iter().filter(|i| !have.contains_key(i)).copied().collect();
        if !missing.is_empty() {
            match sc.tracks_by_ids(&missing).await {
                Ok(ts) => {
                    state.db.upsert_tracks(ts.clone()).await?;
                    have.extend(ts.into_iter().map(|t| (t.id, t)));
                }
                Err(e) => tracing::debug!(error = %e, "playlist neighbours: tracks not fetched"),
            }
        }
        for (id, (_, n, seed, _)) in ranked {
            if let Some(t) = have.remove(&id) {
                // pointed to by two seeds counts as two recommendations
                hits.entry(id).or_insert_with(|| (t, 0)).1 += if n >= 2 { 2 } else { 1 };
                social_via.insert(id, seed);
            }
        }
    }

    // a mood: look for more tracks of it (a search by the mood's word and the listener's own genres)
    if vibe != "any" && ctx_tracks.is_empty() {
        let mut genres: Vec<(&String, &f64)> = profile.genres.iter().collect();
        genres.sort_by(|a, b| b.1.total_cmp(a.1));
        if let Some(base) = crate::wave_vibe::query(&vibe, ru_share >= 0.5) {
            let mut queries = vec![base.clone()];
            // the same mood in the other language too, and with the listener's genres: more of the tracks that really carry it
            if let Some(other) = crate::wave_vibe::query(&vibe, ru_share < 0.5) {
                queries.push(other);
            }
            queries.extend(genres.iter().take(3).map(|(g, _)| format!("{base} {g}")));
            let searches = queries.iter().map(|q| sc.search_tracks(q, rng.gen_range(0..3u32) * 20));
            for r in futures::future::join_all(searches).await {
                match r {
                    Ok((tracks, _)) => {
                        state.db.upsert_tracks(tracks.clone()).await?;
                        for t in tracks {
                            hits.entry(t.id).or_insert_with(|| (t, 0)).1 += 1;
                        }
                    }
                    Err(e) => tracing::debug!(error = %e, "mood search failed"),
                }
            }
        }
    }

    // ---- score
    let scored: Vec<(f64, ScTrack)> = hits
        .into_values()
        .filter(|(t, _)| !liked_ids.contains(&t.id) && !ctx_ids.contains(&t.id) && !recent.contains(&t.id) && allowed(t))
        .map(|(t, n)| {
            let known_artist = profile.artists.contains_key(&t.artist_id());
            let (artist_w, novelty) = match mood.as_str() {
                "fresh" => (0.1, if known_artist { 0.6 } else { 1.6 }),
                "familiar" => (1.5, if known_artist { 1.4 } else { 0.7 }),
                _ => (0.5, 1.0),
            };
            // skipped once in this session: less of this artist for now
            let session = if state.wave.session_skips(t.artist_id()) == 1 { 0.5 } else { 1.0 };
            // inside a playlist wave: no common genre or tag with it means a different vibe
            let fit = ctx_profile.as_ref().map_or(1.0, |c| {
                let known = norm_genre(&t).is_some() || !parse_tags(t.tag_list.as_deref().unwrap_or("")).is_empty();
                if !known {
                    return 0.6;
                }
                (0.2 + 1.2 * c.genre_affinity(&t) + 1.4 * c.tag_affinity(&t) + 0.5 * c.artist_affinity(&t)).clamp(0.2, 3.0)
            });
            // outside a context: the listener's language, a genre they know, and an artist that has not just played
            let broad = if ctx_tracks.is_empty() {
                let ru = format!("{}{}", t.title, t.artist_name()).chars().any(|c| ('\u{400}'..='\u{4ff}').contains(&c));
                language_factor(ru_share, ru) * taste_fit(&profile, &t, mood == "fresh") * state.wave.artist_recency(t.artist_id())
            } else {
                1.0
            };
            let w = (1.0
                + 0.6 * (n.saturating_sub(1)) as f64
                + 1.5 * profile.genre_affinity(&t)
                + 1.0 * profile.tag_affinity(&t)
                + artist_w * profile.artist_affinity(&t))
                * novelty
                * mood_factor(&mood, &t)
                * crate::wave_vibe::factor(&vibe, &t)
                * crate::wave_vibe::audio_factor(&vibe, crate::audio_feat::get(t.id))
                * evidence_factor(&t)
                * broad
                * profile.feedback_factor(&t)
                * model.as_ref().map_or(1.0, |m| m.factor(&t, explore))
                * sound_taste.factor(t.id)
                * if known_artist { 1.5 - f64::from(settings.discovery) / 100.0 } else { 0.5 + f64::from(settings.discovery) / 100.0 }
                * session
                * fit
                * dislike_profile.as_ref().map_or(1.0, |d| {
                    let bad = d.genre_affinity(&t) + d.tag_affinity(&t) + 0.5 * d.artist_affinity(&t);
                    let good = profile.genre_affinity(&t) + profile.tag_affinity(&t);
                    1.0 / (1.0 + 1.6 * (bad - 0.5 * good).max(0.0))
                });
            (w, t)
        })
        .collect();

    let no_liked = state.wave.no_liked();
    let familiar_share = match mood.as_str() {
        _ if !gen.familiar => 0.0,
        _ if no_liked && ctx_tracks.is_empty() => 0.0,
        "fresh" => 0.0,
        "familiar" => 0.5,
        _ if !ctx_tracks.is_empty() => 0.25,
        _ => 0.15,
    };
    let familiar_n = ((batch as f64) * familiar_share).round() as usize;
    let fresh_n = batch.saturating_sub(familiar_n);

    // Re-uploads of recently played or disliked songs are excluded from both pools.
    let excluded_keys: Vec<_> = disliked_full
        .iter()
        .chain(listen_tracks.iter().filter(|t| recent.contains(&t.id)))
        .map(dedupe::key)
        .collect();
    // Discovery also excludes copies of songs already in the current context.
    let mut known_keys: Vec<dedupe::TitleKey> = if no_liked { liked.iter().map(dedupe::key).collect() } else { Vec::new() };
    known_keys.extend(ctx_tracks.iter().map(dedupe::key));
    let scored: Vec<(f64, ScTrack)> = scored
        .into_iter()
        .filter(|(_, t)| {
            if known_keys.is_empty() {
                return true;
            }
            let k = dedupe::key(t);
            !known_keys.iter().any(|l| dedupe::same_song(l, &k))
        })
        .collect();

    let mut per_artist: HashMap<u64, usize> = HashMap::new();
    // no two copies of the same song inside one batch either
    let mut chosen_keys: Vec<dedupe::TitleKey> = Vec::new();
    let mut take_capped = |ordered: Vec<ScTrack>, n: usize| -> Vec<ScTrack> {
        let mut out = Vec::with_capacity(n);
        for t in ordered {
            if out.len() >= n {
                break;
            }
            let k = dedupe::key(&t);
            if excluded_keys.iter().chain(&chosen_keys).any(|c| dedupe::same_song(c, &k)) {
                continue;
            }
            let c = per_artist.entry(t.artist_id()).or_default();
            if *c < settings.max_per_artist {
                *c += 1;
                chosen_keys.push(k);
                out.push(t);
            }
        }
        out
    };

    // the best of what is not chosen now: they come up again, and by then their sound is known (wave_ear.rs)
    let mut runners: Vec<(f64, ScTrack)> = scored.iter().filter(|(_, t)| crate::audio_feat::get(t.id).is_none() || !sound_taste.embeddings.contains_key(&t.id)).cloned().collect();
    runners.sort_by(|a, b| b.0.total_cmp(&a.0));
    let fresh = take_capped(weighted_order(scored, &mut rng), fresh_n);
    let familiar_pool: Vec<(f64, ScTrack)> = if ctx_tracks.is_empty() {
        liked
            .iter()
            .enumerate()
            .filter(|(_, t)| !recent.contains(&t.id) && allowed(t))
            .map(|(i, t)| {
                let spread = 1.0 / (*artist_likes.get(&t.artist_id()).unwrap_or(&1) as f64).sqrt();
                let w = recency_weight(i) * spread * mood_factor(&mood, t) * crate::wave_vibe::factor(&vibe, t) * state.wave.artist_recency(t.artist_id()) * replay(t.id);
                (w, t.clone())
            })
            // what is played again and again without a like belongs to the familiar ones too
            .chain(
                listen_tracks
                    .iter()
                    .filter(|t| !liked_ids.contains(&t.id) && listen_agg.get(&t.id).is_some_and(|a| a.full >= 2) && !recent.contains(&t.id) && allowed(t))
                    .map(|t| (0.5 * replay(t.id) * crate::wave_vibe::factor(&vibe, t) * state.wave.artist_recency(t.artist_id()), t.clone())),
            )
            .collect()
    } else {
        ctx_tracks
            .iter()
            .filter(|t| !recent.contains(&t.id) && allowed(t))
            .map(|t| (mood_factor(&mood, t) * crate::wave_vibe::factor(&vibe, t), t.clone()))
            .collect()
    };
    // if discovery came up short, fill with more familiar tracks (unless they are off)
    let familiar_off = !gen.familiar || (no_liked && ctx_tracks.is_empty());
    let familiar_want = if familiar_off { 0 } else { familiar_n + fresh_n.saturating_sub(fresh.len()) };
    let familiar = take_capped(weighted_order(familiar_pool, &mut rng), familiar_want);

    // warm the runners-up in the background (a few clips, low priority, never in the way: see wave_ear.rs)
    {
        let taken: HashSet<u64> = fresh.iter().chain(familiar.iter()).map(|t| t.id).collect();
        let mut pool: Vec<ScTrack> = Vec::new();
        let references: Vec<ScTrack> = if ctx_tracks.is_empty() { liked.iter().take(24).cloned().collect() } else { ctx_tracks.iter().take(24).cloned().collect() };
        let candidates: Vec<ScTrack> = fresh.iter().chain(familiar.iter()).cloned().chain(runners.into_iter().map(|(_,t)|t).filter(|t| !taken.contains(&t.id))).take(24).collect();
        for i in 0..references.len().max(candidates.len()) {
            if let Some(t) = references.get(i) { pool.push(t.clone()); }
            if let Some(t) = candidates.get(i) { pool.push(t.clone()); }
            if let Some(t) = disliked_full.get(i) { pool.push(t.clone()); }
        }
        if let Ok(sc) = state.sc() {
            crate::wave_ear::warm(sc, state.db.clone(), pool, settings.clone(), state.wave_ai.clone(), &current_embeddings);
        }
    }

    // ---- reasons shown in the Wave view
    {
        let mut reasons = state.wave.reasons.lock().unwrap_or_else(|p| p.into_inner());
        if reasons.len() > 2000 {
            reasons.clear();
        }
        for t in &fresh {
            let names: Vec<String> = via
                .get(&t.id)
                .map(|s| s.iter().filter_map(|id| titles.get(id)).take(2).map(|n| format!("«{n}»")).collect())
                .unwrap_or_default();
            let social = social_via.get(&t.id).and_then(|s| titles.get(s));
            let text = if names.is_empty() && social.is_some() {
                format!("в плейлистах рядом с «{}»", social.expect("checked"))
            } else if names.is_empty() {
                format!("больше от {}", t.artist_name())
            } else {
                format!("похоже на {}", names.join(", "))
            };
            reasons.insert(t.id, text);
        }
        for t in &familiar {
            let text = match ctx.as_ref().map(|c| c.kind) {
                Some("album") => "из альбома",
                Some("artist") => "этого артиста",
                Some("track") => "исходный трек",
                Some(_) => "из плейлиста",
                None => "из ваших лайков",
            };
            reasons.insert(t.id, text.into());
        }
    }

    // ---- mix
    let mut mixed: Vec<ScTrack> = fresh;
    for t in familiar {
        let at = rng.gen_range(0..=mixed.len());
        mixed.insert(at, t);
    }
    spread_artists(&mut mixed);
    // the first track has to be downloaded whole before it starts: of the first few
    // take the shortest, so the wave begins sooner (the order stays random otherwise)
    if let Some((i, shortest)) = mixed.iter().take(4).enumerate().min_by_key(|(_, t)| t.duration) {
        if i > 0 && shortest.duration * 10 < mixed[0].duration * 8 {
            mixed.swap(0, i);
        }
    }

    tracing::info!(seeds = seeds.len(), out = mixed.len(), context = ctx.is_some(), model = model.is_some(), model_ms, "wave batch generated");
    if mixed.is_empty() && ctx.is_some() && gen.familiar {
        // the context ran dry: carry on from the likes rather than stop
        tracing::info!("context wave exhausted, falling back to the likes");
        return Box::pin(generate_soundcloud_with(state, batch, exclude, Gen { context: None, familiar: true, mood: gen.mood })).await;
    }
    Ok(mixed.iter().map(TrackDto::from).collect())
}

pub async fn related_cached(state: &AppState, sc: &SoundCloud, seed: u64) -> AppResult<Vec<ScTrack>> {
    if let Some(ids) = state.db.related_get(seed, RELATED_TTL_SECS).await? {
        let tracks = state.db.tracks_by_ids(ids).await?;
        if !tracks.is_empty() {
            return Ok(tracks);
        }
    }
    let tracks = sc.related(seed).await?;
    state.db.upsert_tracks(tracks.clone()).await?;
    state.db.related_put(seed, tracks.iter().map(|t| t.id).collect()).await?;
    Ok(tracks)
}

/// Greedy pass so the same artist never plays twice in a row (when avoidable).
fn spread_artists(list: &mut [ScTrack]) {
    for i in 1..list.len() {
        if list[i].artist_id() == list[i - 1].artist_id() {
            if let Some(j) = (i + 1..list.len()).find(|&j| list[j].artist_id() != list[i - 1].artist_id()) {
                list.swap(i, j);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_the_listener_has_none_of_are_told_apart() {
        let mk = |title: &str, tags: &str| -> ScTrack {
            serde_json::from_value(serde_json::json!({ "id": 1, "title": title, "duration": 180000, "tag_list": tags, "user": { "id": 2, "username": "x" } })).unwrap()
        };
        assert_eq!(scripts(&mk("Ночной драйв", "")), 0);
        assert_eq!(scripts(&mk("Night drive", "phonk")), 0);
        assert_eq!(scripts(&mk("तेरे बिना", "")), 1);
        assert_eq!(scripts(&mk("Tere Bina", "bollywood")), 1);
        assert_eq!(scripts(&mk("夜に駆ける", "")), 4);
    }

    #[test]
    fn an_artist_that_played_lately_is_held_back_and_the_rest_is_free() {
        let w = WaveState::default();
        w.note_artists(&[1, 2, 3]);
        assert_eq!(w.artist_recency(9), 1.0);
        assert!(w.artist_recency(1) < 0.2);
        // older batches push them down the list: after enough newer artists it is only a mild hold
        let many: Vec<u64> = (100..100 + RECENT_ARTISTS_HARD as u64).collect();
        w.note_artists(&many);
        assert!(w.artist_recency(1) > 0.4 && w.artist_recency(1) < 0.5);
        // and out of the list altogether
        let more: Vec<u64> = (200..200 + RECENT_ARTISTS as u64).collect();
        w.note_artists(&more);
        assert_eq!(w.artist_recency(1), 1.0);
    }

    #[test]
    fn the_language_of_the_likes_steers_the_new_songs() {
        assert!(language_factor(0.9, true) > language_factor(0.9, false));
        assert!(language_factor(0.1, false) > language_factor(0.1, true));
        assert_eq!(language_factor(0.5, true), 1.0);
        assert_eq!(language_factor(0.5, false), 1.0);
    }

    #[test]
    fn a_track_nobody_played_and_without_tags_is_worth_less() {
        let mk = |genre: &str, plays: u64| -> ScTrack {
            serde_json::from_value(serde_json::json!({ "id": 1, "title": "t", "duration": 180000, "genre": genre, "playback_count": plays, "user": { "id": 2, "username": "x" } })).unwrap()
        };
        assert_eq!(evidence_factor(&mk("phonk", 5000)), 1.0);
        assert!(evidence_factor(&mk("", 5000)) < 1.0);
        assert!(evidence_factor(&mk("phonk", 5)) < evidence_factor(&mk("phonk", 5000)));
    }

    #[test]
    fn parses_quoted_tags() {
        assert_eq!(
            parse_tags(r#"techno "deep house" Berlin  "lo fi""#),
            vec!["techno", "deep house", "berlin", "lo fi"]
        );
    }

    fn track(id: u64, artist: u64, genre: &str) -> ScTrack {
        serde_json::from_value(serde_json::json!({
            "id": id, "title": format!("t{id}"), "duration": 180000, "genre": genre,
            "user": { "id": artist, "username": format!("a{artist}") }
        }))
        .unwrap()
    }

    #[test]
    fn skips_lower_and_listens_raise_an_artist() {
        let skipped = track(1, 10, "phonk");
        let listened = track(2, 20, "phonk");
        let signals = vec![
            (track(3, 10, "phonk"), SKIPPED),
            (track(4, 10, "phonk"), SKIPPED),
            (track(5, 10, "phonk"), SKIPPED),
            (track(6, 20, "phonk"), LISTENED),
            (track(7, 20, "phonk"), LISTENED),
        ];
        let p = Profile::build(&[], &signals);
        let unknown = track(8, 30, "jazz");
        assert!(p.feedback_factor(&skipped) < 0.6, "{}", p.feedback_factor(&skipped));
        assert!(p.feedback_factor(&listened) > 1.0, "{}", p.feedback_factor(&listened));
        assert_eq!(p.feedback_factor(&unknown), 1.0);
        // one skip alone is no ban
        let p1 = Profile::build(&[], &[(track(9, 40, "rock"), SKIPPED)]);
        assert!(p1.feedback_factor(&track(10, 40, "rock")) > 0.6);
    }

    #[test]
    fn session_skips_twice_and_listen_forgives() {
        let w = WaveState::default();
        assert_eq!(w.note(1, 10, SKIPPED), 1);
        assert_eq!(w.note(2, 10, SKIPPED), 2);
        w.note(3, 10, LISTENED);
        assert_eq!(w.session_skips(10), 1);
        assert_eq!(w.session_listened(), vec![3]);
    }

    #[test]
    fn weighted_order_drops_zero_weights_and_prefers_heavy() {
        let mut rng = StdRng::seed_from_u64(7);
        let mut heavy_first = 0;
        for _ in 0..1000 {
            let order = weighted_order(vec![(0.0, 'z'), (1.0, 'a'), (20.0, 'b')], &mut rng);
            assert!(!order.contains(&'z'));
            if order[0] == 'b' {
                heavy_first += 1;
            }
        }
        assert!(heavy_first > 900);
    }
}
