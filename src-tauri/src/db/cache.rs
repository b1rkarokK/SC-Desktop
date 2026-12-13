//! SQLite cache: tracks, likes, related lists, lyrics, dislikes, play history,
//! stream quota log and cover LRU index.
//!
//! rusqlite is blocking, so every call hops onto the blocking pool and the
//! UI / async runtime never waits on disk.

use serde_json::{json, Value};
use std::{
    collections::HashSet,
    path::Path,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row};

use crate::{
    api::soundcloud::ScTrack,
    error::{AppError, AppResult},
    models::{DislikedArtist, LyricsDto, TrackDto},
};

const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA temp_store = MEMORY;

CREATE TABLE IF NOT EXISTS tracks (
    id            INTEGER PRIMARY KEY,
    user_id       INTEGER NOT NULL,
    title         TEXT    NOT NULL,
    artist        TEXT    NOT NULL,
    genre         TEXT,
    duration_ms   INTEGER NOT NULL,
    artwork_url   TEXT,
    permalink_url TEXT,
    json          TEXT    NOT NULL,
    updated_at    INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS likes (
    track_id INTEGER PRIMARY KEY,
    position INTEGER NOT NULL,
    liked_at TEXT    NOT NULL
);
CREATE INDEX IF NOT EXISTS likes_position ON likes(position);

CREATE TABLE IF NOT EXISTS related_cache (
    seed_id    INTEGER PRIMARY KEY,
    ids        TEXT    NOT NULL,
    fetched_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS lyrics2 (
    track_id   INTEGER PRIMARY KEY,
    json       TEXT    NOT NULL,
    found      INTEGER NOT NULL,
    fetched_at INTEGER NOT NULL
);
DROP TABLE IF EXISTS lyrics;

-- the text of found lyrics, plain and lower-cased, so liked tracks can be searched by a line
CREATE TABLE IF NOT EXISTS lyrics_text (
    track_id INTEGER PRIMARY KEY,
    text     TEXT NOT NULL,
    norm     TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS kv (
    key        TEXT    PRIMARY KEY,
    json       TEXT    NOT NULL,
    fetched_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS disliked_artists (
    user_id INTEGER PRIMARY KEY,
    name    TEXT    NOT NULL,
    at      INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS disliked_tracks (
    track_id INTEGER PRIMARY KEY,
    at       INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS plays (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    track_id INTEGER NOT NULL,
    at       INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS plays_at ON plays(at);

CREATE TABLE IF NOT EXISTS playlist_plays (
    playlist_id INTEGER PRIMARY KEY,
    json        TEXT    NOT NULL,
    at          INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS playlist_plays_at ON playlist_plays(at);

CREATE TABLE IF NOT EXISTS wave_signals (
    track_id INTEGER PRIMARY KEY,
    signal   INTEGER NOT NULL,
    at       INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS wave_signals_at ON wave_signals(at);

-- every play of every track: how far it got (listening.rs). The taste model learns from it.
CREATE TABLE IF NOT EXISTS listens (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    track_id    INTEGER NOT NULL,
    at          INTEGER NOT NULL,
    listened_ms INTEGER NOT NULL,
    duration_ms INTEGER NOT NULL,
    ended       INTEGER NOT NULL,
    wave        INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS listens_track ON listens(track_id);

CREATE TABLE IF NOT EXISTS audio_feat (
    track_id INTEGER PRIMARY KEY,
    v        BLOB    NOT NULL
);

CREATE TABLE IF NOT EXISTS wave_embeddings (
    model TEXT NOT NULL,
    track_id INTEGER NOT NULL,
    embedding BLOB NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (model, track_id)
);

CREATE TABLE IF NOT EXISTS stream_log (at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS stream_log_at ON stream_log(at);

CREATE TABLE IF NOT EXISTS covers (
    key         TEXT    PRIMARY KEY,
    size        INTEGER NOT NULL,
    last_access INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS covers_access ON covers(last_access);
"#;

const TRACK_COLS: &str = "t.id, t.title, t.artist, t.user_id, t.duration_ms, t.artwork_url, t.permalink_url, t.genre, t.origin_json, t.quality_json";

/// The words of a found lyrics, one line per row.
fn lyrics_plain(l: &LyricsDto) -> String {
    l.lines.iter().map(|x| x.text.trim()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n")
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn row_to_dto(r: &Row<'_>) -> rusqlite::Result<TrackDto> {
    Ok(TrackDto {
        id: r.get::<_, i64>(0)? as u64,
        title: r.get(1)?,
        artist: r.get(2)?,
        user_id: r.get::<_, i64>(3)? as u64,
        duration_ms: r.get::<_, i64>(4)? as u64,
        artwork_url: r.get(5)?,
        permalink_url: r.get(6)?,
        genre: r.get(7)?,
        origin: r.get::<_,Option<String>>(8)?.and_then(|j|serde_json::from_str(&j).ok()),
        quality: r.get::<_,Option<String>>(9)?.and_then(|j|serde_json::from_str(&j).ok()),
    })
}

#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
}

impl Db {
    pub async fn refresh_categories(&self,day:i64)->AppResult<()> {
        self.run(move|c|c.execute("UPDATE kv SET fetched_at=0 WHERE key LIKE 'cover3:%' OR key LIKE 'category2:%' OR key=?1 OR key=?2",params![format!("yachart:russia:{day}"),format!("yachart:world:{day}")]).map(|_|())).await
    }
    pub async fn chart_snapshots(&self)->AppResult<Vec<(String,String,i64)>> {
        self.run(|c|{let mut stmt=c.prepare("SELECT key,json,fetched_at FROM kv WHERE key LIKE 'yachart:%'")?;
            let rows=stmt.query_map([],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;Ok(rows)}).await
    }
    pub async fn catalog_put(&self,tracks:Vec<crate::catalog_core::Track>)->AppResult<()> {
        self.run(move|c|crate::catalog_store::put(c,&tracks,now())).await
    }
    pub async fn catalog_track(&self,id:u64)->AppResult<Option<crate::catalog_core::Track>> {
        self.run(move|c|crate::catalog_store::get(c,id)).await
    }
    pub async fn catalog_tracks(&self)->AppResult<Vec<crate::catalog_core::Track>> {
        self.run(|c| {let json:Vec<String>=c.prepare("SELECT json FROM catalog_sources ORDER BY rowid DESC LIMIT 3000")?.query_map([],|r|r.get(0))?.collect::<Result<_,_>>()?;
            Ok(json.iter().filter_map(|j|serde_json::from_str(j).ok()).collect())}).await
    }
    pub async fn track_dto(&self,id:u64)->AppResult<Option<TrackDto>> {
        self.run(move|c|c.query_row(&format!("SELECT {TRACK_COLS} FROM tracks t WHERE t.id=?1"),[id as i64],row_to_dto).optional()).await
    }
    pub async fn audio_quality_set(&self,id:u64,quality:Option<crate::audio_quality::Quality>)->AppResult<()> {
        let json=quality.as_ref().map(serde_json::to_string).transpose()?;
        self.run(move|c|c.execute("UPDATE tracks SET quality_json=?2 WHERE id=?1",params![id as i64,json]).map(|_|())).await
    }
    pub fn open(path: &Path) -> AppResult<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch(SCHEMA)?;
        crate::catalog_store::migrate(&conn)?;
        conn.execute_batch("CREATE INDEX IF NOT EXISTS catalog_artwork ON tracks(artwork_url) WHERE origin_json IS NOT NULL;")?;
        // "lyrics not found" is retried once per launch: sources and matching improve
        conn.execute("DELETE FROM lyrics2 WHERE found = 0", [])?;
        // rows without a key (a damaged file salvaged row by row) break the readers
        conn.execute_batch(
            "DELETE FROM covers WHERE key IS NULL;
             DELETE FROM kv WHERE key IS NULL OR json IS NULL;
             DELETE FROM tracks WHERE json IS NULL OR title IS NULL;
             DELETE FROM plays WHERE track_id IS NULL;",
        )?;
        Ok(Self { conn: Arc::new(Mutex::new(conn)) })
    }

    async fn run<R, F>(&self, f: F) -> AppResult<R>
    where
        R: Send + 'static,
        F: FnOnce(&mut Connection) -> rusqlite::Result<R> + Send + 'static,
    {
        let conn = self.conn.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let mut guard = conn.lock().unwrap_or_else(|p| p.into_inner());
            f(&mut guard)
        })
        .await
        .map_err(|e| AppError::Db(format!("worker: {e}")))?
        .map_err(AppError::from)
    }

    // ------------------------------------------------------------ tracks

    pub async fn upsert_tracks(&self, tracks: Vec<ScTrack>) -> AppResult<()> {
        if tracks.iter().any(|t|crate::catalog_core::is_external(t.id)) {return Err(AppError::Db("Источник трека не совпадает с пространством SoundCloud".into()));}
        if tracks.is_empty() {
            return Ok(());
        }
        let rows: Vec<(TrackDto, String)> = tracks
            .iter()
            .map(|t| Ok((TrackDto::from(t), serde_json::to_string(&slim(t))?)))
            .collect::<Result<_, serde_json::Error>>()?;
        self.run(move |c| {
            let tx = c.transaction()?;
            {
                let mut st = tx.prepare_cached(
                    "INSERT INTO tracks (id, user_id, title, artist, genre, duration_ms, artwork_url, permalink_url, json, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                     ON CONFLICT(id) DO UPDATE SET user_id=excluded.user_id, title=excluded.title, artist=excluded.artist,
                       genre=excluded.genre, duration_ms=excluded.duration_ms, artwork_url=excluded.artwork_url,
                       permalink_url=excluded.permalink_url, json=excluded.json, updated_at=excluded.updated_at",
                )?;
                let ts = now();
                for (d, json) in &rows {
                    st.execute(params![
                        d.id as i64,
                        d.user_id as i64,
                        d.title,
                        d.artist,
                        d.genre,
                        d.duration_ms as i64,
                        d.artwork_url,
                        d.permalink_url,
                        json,
                        ts
                    ])?;
                }
            }
            tx.commit()
        })
        .await
    }

    /// Full tracks in the order of `ids` (missing ids are skipped).
    /// Older rows kept the stream links and the one-time key: rewritten without them, then the file shrinks.
    /// Once (kv "db:slim1").
    pub async fn compact_tracks(&self) -> AppResult<()> {
        if self.kv_get::<bool>("db:slim1").await?.is_some() {
            return Ok(());
        }
        self.run(|c| {
            let rows: Vec<(i64, String)> = c.prepare("SELECT id, json FROM tracks")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            let tx = c.transaction()?;
            {
                let mut st = tx.prepare("UPDATE tracks SET json = ?2 WHERE id = ?1")?;
                for (id, json) in rows {
                    if let Ok(t) = serde_json::from_str::<ScTrack>(&json) {
                        if let Ok(s) = serde_json::to_string(&slim(&t)) {
                            st.execute(rusqlite::params![id, s])?;
                        }
                    }
                }
            }
            tx.commit()?;
            c.execute_batch("VACUUM;")?;
            Ok(())
        })
        .await?;
        self.kv_put("db:slim1", &true).await?;
        tracing::info!("library cache compacted");
        Ok(())
    }

    /// Tracks that were only seen (the wave, search, recommendations) and nothing holds: older than a week go,
    /// and at most 3000 of the newest stay. Liked, played, disliked, with lyrics or wave signals stay always.
    /// The file shrinks when much went. Returns how many went.
    pub async fn prune_tracks(&self) -> AppResult<usize> {
        let gone = self
            .run(|c| {
                let refs: Vec<String> = c
                    .prepare("SELECT m.name FROM sqlite_master m WHERE m.type = 'table' AND m.name NOT IN ('tracks','catalog_sources') AND EXISTS (SELECT 1 FROM pragma_table_info(m.name) WHERE name = 'track_id')")?
                    .query_map([], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                let free = refs.iter().map(|t| format!("id NOT IN (SELECT track_id FROM \"{t}\")")).collect::<Vec<_>>().join(" AND ");
                let free = if free.is_empty() { "1".to_owned() } else { free };
                let week_ago = now() - 7 * 86_400;
                let mut n = c.execute(&format!("DELETE FROM tracks WHERE {free} AND updated_at < ?1"), [week_ago])?;
                n += c.execute(&format!("DELETE FROM tracks WHERE {free} AND id NOT IN (SELECT id FROM tracks WHERE {free} ORDER BY updated_at DESC LIMIT 3000)"), [])?;
                c.execute("DELETE FROM catalog_sources WHERE track_id NOT IN (SELECT id FROM tracks)",[])?;
                if n > 1000 {
                    c.execute_batch("VACUUM;")?;
                }
                Ok(n)
            })
            .await?;
        if gone > 0 {
            tracing::info!(gone, "seen-only tracks dropped from the cache");
        }
        Ok(gone)
    }

    pub async fn tracks_by_ids(&self, ids: Vec<u64>) -> AppResult<Vec<ScTrack>> {
        let ids:Vec<_>=ids.into_iter().filter(|id|!crate::catalog_core::is_external(*id)).collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let jsons = self
            .run(move |c| {
                let mut out = Vec::with_capacity(ids.len());
                let mut st = c.prepare_cached("SELECT json FROM tracks WHERE id = ?1")?;
                for id in ids {
                    if let Some(j) = st.query_row([id as i64], |r| r.get::<_, String>(0)).optional()? {
                        out.push(j);
                    }
                }
                Ok(out)
            })
            .await?;
        Ok(jsons.iter().filter_map(|j| serde_json::from_str(j).ok()).collect())
    }

    // ------------------------------------------------------------- likes

    /// Replaces the like list (newest first) atomically.
    pub async fn replace_likes(&self, likes: Vec<(u64, String)>) -> AppResult<()> {
        self.run(move |c| {
            let tx = c.transaction()?;
            tx.execute("DELETE FROM likes WHERE track_id NOT IN (SELECT track_id FROM catalog_sources)", [])?;
            {
                let mut st = tx.prepare_cached("INSERT OR IGNORE INTO likes (track_id, position, liked_at) VALUES (?1, ?2, ?3)")?;
                for (pos, (id, at)) in likes.iter().enumerate() {
                    st.execute(params![*id as i64, pos as i64, at])?;
                }
            }
            tx.commit()
        })
        .await
    }

    /// A track of «Мои файлы» as a row of the library (so a like of it shows in «Лайки»).
    pub async fn local_track_put(&self, t: TrackDto) -> AppResult<()> {
        let json = serde_json::json!({ "id": t.id, "title": t.title, "duration": t.duration_ms }).to_string();
        self.run(move |c| {
            c.execute(
                "INSERT INTO tracks (id, user_id, title, artist, genre, duration_ms, artwork_url, permalink_url, json, updated_at)
                 VALUES (?1, 0, ?2, ?3, NULL, ?4, NULL, NULL, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET title=excluded.title, artist=excluded.artist, duration_ms=excluded.duration_ms",
                params![t.id as i64, t.title, t.artist, t.duration_ms as i64, json, now()],
            )
            .map(|_| ())
        })
        .await
    }

    /// The liked tracks in the order they are shown.
    pub async fn likes_order(&self) -> AppResult<Vec<u64>> {
        self.run(|c| c.prepare("SELECT track_id FROM likes ORDER BY position")?.query_map([], |r| r.get::<_, i64>(0).map(|v| v as u64))?.collect())
            .await
    }

    /// A liked track dragged from place `from` to place `to` (the user's own order, kept in the app only).
    pub async fn likes_move(&self, from: usize, to: usize) -> AppResult<()> {
        self.run(move |c| {
            let mut ids: Vec<i64> = c.prepare("SELECT track_id FROM likes ORDER BY position")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            if from >= ids.len() || to >= ids.len() {
                return Ok(());
            }
            let id = ids.remove(from);
            ids.insert(to, id);
            let tx = c.transaction()?;
            {
                let mut st = tx.prepare_cached("UPDATE likes SET position = ?2 WHERE track_id = ?1")?;
                for (pos, id) in ids.iter().enumerate() {
                    st.execute(params![id, pos as i64])?;
                }
            }
            tx.commit()
        })
        .await
    }

    pub async fn likes_ids(&self) -> AppResult<HashSet<u64>> {
        self.ids("SELECT track_id FROM likes").await
    }

    /// New like goes to the top (smallest position), like on soundcloud.com.
    pub async fn like_add(&self, track_id: u64) -> AppResult<()> {
        self.run(move |c| {
            c.execute(
                "INSERT OR IGNORE INTO likes (track_id, position, liked_at)
                 VALUES (?1, (SELECT COALESCE(MIN(position), 0) - 1 FROM likes), datetime('now'))",
                [track_id as i64],
            )
            .map(|_| ())
        })
        .await
    }

    pub async fn like_remove(&self, track_id: u64) -> AppResult<()> {
        self.run(move |c| c.execute("DELETE FROM likes WHERE track_id = ?1", [track_id as i64]).map(|_| ()))
            .await
    }

    pub async fn likes_count(&self) -> AppResult<u64> {
        self.run(|c| c.query_row("SELECT COUNT(*) FROM likes", [], |r| r.get::<_, i64>(0)))
            .await
            .map(|n| n as u64)
    }

    pub async fn track_dates(&self,ids:Vec<u64>)->AppResult<Vec<serde_json::Value>>{
        if ids.is_empty(){return Ok(vec![]);}
        self.run(move|c|{let placeholders=vec!["?";ids.len()].join(",");let mut stmt=c.prepare(&format!("SELECT t.id,COALESCE(json_extract(c.json,'$.published_at'),json_extract(t.json,'$.created_at')), (SELECT liked_at FROM likes WHERE track_id=t.id) FROM tracks t LEFT JOIN catalog_sources c ON c.track_id=t.id WHERE t.id IN ({placeholders})"))?;
            let rows=stmt.query_map(rusqlite::params_from_iter(ids.iter().map(|id|*id as i64)),|r|Ok(serde_json::json!({"id":r.get::<_,i64>(0)? as u64,"published_at":r.get::<_,Option<String>>(1)?,"liked_at":r.get::<_,Option<String>>(2)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;Ok(rows)}).await
    }
    pub async fn quality_next_like(&self,prefix:String)->AppResult<Option<TrackDto>>{
        self.run(move|c|c.query_row(&format!("SELECT {TRACK_COLS} FROM likes l JOIN tracks t ON t.id=l.track_id WHERE NOT EXISTS(SELECT 1 FROM kv WHERE key=?1 || t.id) AND NOT EXISTS(SELECT 1 FROM kv WHERE key=?2 || t.id AND fetched_at>?3) ORDER BY l.position LIMIT 1"),params![prefix,format!("retry:{prefix}"),now()-3600],row_to_dto).optional()).await
    }
    pub async fn quality_scan_count(&self,prefix:String)->AppResult<(u64,u64)>{
        self.run(move|c|c.query_row("SELECT COUNT(*), COALESCE(SUM(EXISTS(SELECT 1 FROM kv WHERE key=?1 || l.track_id)),0) FROM likes l",[prefix],|r|Ok((r.get(0)?,r.get(1)?)))).await
    }
    pub async fn likes_page(&self, offset: u32, limit: u32) -> AppResult<Vec<TrackDto>> {
        self.run(move |c| {
            let mut st = c.prepare_cached(&format!(
                "SELECT {TRACK_COLS} FROM likes l JOIN tracks t ON t.id = l.track_id ORDER BY l.position LIMIT ?1 OFFSET ?2"
            ))?;
            let rows = st.query_map(params![limit as i64, offset as i64], row_to_dto)?;
            rows.collect()
        })
        .await
    }

    /// Likes not played in the app since `since` (unix s), oldest likes first.
    pub async fn forgotten_likes(&self, since: i64, limit: u32) -> AppResult<Vec<TrackDto>> {
        self.run(move |c| {
            let mut st = c.prepare_cached(&format!(
                "SELECT {TRACK_COLS} FROM likes l JOIN tracks t ON t.id = l.track_id
                 WHERE NOT EXISTS (SELECT 1 FROM plays p WHERE p.track_id = l.track_id AND p.at > ?1)
                 ORDER BY l.position DESC LIMIT ?2"
            ))?;
            let rows = st.query_map(params![since, limit as i64], row_to_dto)?;
            rows.collect()
        })
        .await
    }

    /// Likes whose date (ISO, compared as text) falls in `[from, to)`, e.g. "2025-09-20".."2025-10-30".
    pub async fn likes_between(&self, from: String, to: String) -> AppResult<Vec<TrackDto>> {
        self.run(move |c| {
            let mut st = c.prepare_cached(&format!(
                "SELECT {TRACK_COLS} FROM likes l JOIN tracks t ON t.id = l.track_id
                 WHERE l.liked_at >= ?1 AND l.liked_at < ?2 ORDER BY l.liked_at"
            ))?;
            let rows = st.query_map(params![from, to], row_to_dto)?;
            rows.collect()
        })
        .await
    }

    /// Most played since `since` (2+ plays), most played first.
    pub async fn on_repeat(&self, since: i64, limit: u32) -> AppResult<Vec<TrackDto>> {
        self.run(move |c| {
            let mut st = c.prepare_cached(&format!(
                "SELECT {TRACK_COLS}, COUNT(*) AS n FROM plays p JOIN tracks t ON t.id = p.track_id
                 WHERE p.at > ?1 GROUP BY p.track_id HAVING n >= 2 ORDER BY n DESC, MAX(p.at) DESC LIMIT ?2"
            ))?;
            let rows = st.query_map(params![since, limit as i64], row_to_dto)?;
            rows.collect()
        })
        .await
    }

    pub async fn likes_all(&self) -> AppResult<Vec<TrackDto>> {
        self.likes_page(0, u32::MAX >> 1).await
    }

    /// Liked tracks with full metadata (genre/tags), newest first — the wave profile.
    pub async fn liked_full(&self, limit: u32) -> AppResult<Vec<ScTrack>> {
        let jsons = self
            .run(move |c| {
                let mut st = c.prepare_cached(
                    "SELECT t.json FROM likes l JOIN tracks t ON t.id = l.track_id WHERE t.origin_json IS NULL ORDER BY l.position LIMIT ?1",
                )?;
                let rows = st.query_map([limit as i64], |r| r.get::<_, String>(0))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .await?;
        Ok(jsons.iter().filter_map(|j| serde_json::from_str(j).ok()).collect())
    }

    // ------------------------------------------------------ wave signals

    /// How a wave track went: +1 listened to the end, -1 skipped early. The
    /// latest signal per track wins; the table keeps the newest 3000.
    pub async fn wave_signal_put(&self, track_id: u64, signal: i8) -> AppResult<()> {
        self.run(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO wave_signals (track_id, signal, at) VALUES (?1, ?2, ?3)",
                params![track_id as i64, signal as i64, now()],
            )?;
            c.execute(
                "DELETE FROM wave_signals WHERE track_id NOT IN (SELECT track_id FROM wave_signals ORDER BY at DESC LIMIT 3000)",
                [],
            )?;
            Ok(())
        })
        .await
    }

    /// One finished play: how far it got. Kept bounded (the latest 30 000).
    pub async fn listen_put(&self, track_id: u64, at: i64, listened_ms: u64, duration_ms: u64, ended: bool, wave: bool) -> AppResult<()> {
        self.run(move |c| {
            c.execute(
                "INSERT INTO listens (track_id, at, listened_ms, duration_ms, ended, wave) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![track_id as i64, at, listened_ms as i64, duration_ms as i64, ended as i64, wave as i64],
            )?;
            c.execute("DELETE FROM listens WHERE id <= (SELECT MAX(id) FROM listens) - 30000", [])?;
            Ok(())
        })
        .await
    }

    /// The latest `limit` plays grouped by track (a track's plays newest first).
    pub async fn listens_by_track(&self, limit: u32) -> AppResult<Vec<(u64, Vec<crate::listening::Listen>)>> {
        let rows = self
            .run(move |c| {
                let mut st = c.prepare_cached("SELECT track_id, listened_ms, duration_ms, ended FROM listens ORDER BY id DESC LIMIT ?1")?;
                let rows = st.query_map([limit as i64], |r| {
                    Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64, r.get::<_, i64>(2)? as u64, r.get::<_, i64>(3)? != 0))
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .await?;
        let mut by: std::collections::HashMap<u64, Vec<crate::listening::Listen>> = std::collections::HashMap::new();
        for (id, listened_ms, duration_ms, ended) in rows {
            by.entry(id).or_default().push(crate::listening::Listen { listened_ms, duration_ms, ended });
        }
        Ok(by.into_iter().collect())
    }

    /// Liked / played / disliked tracks whose metadata is missing (a damaged
    /// cache restored without them): fetched again in the background.
    pub async fn orphan_track_ids(&self) -> AppResult<Vec<u64>> {
        let ids = self
            .ids(
                "SELECT track_id FROM likes WHERE track_id NOT IN (SELECT id FROM tracks)
                 UNION SELECT track_id FROM plays WHERE track_id NOT IN (SELECT id FROM tracks)
                 UNION SELECT track_id FROM disliked_tracks WHERE track_id NOT IN (SELECT id FROM tracks)",
            )
            .await?;
        Ok(ids.into_iter().collect())
    }

    /// «Итоги»: listening from `since` up to `until` (unix seconds), all from local history.
    pub async fn stats(&self, since: i64, until: i64) -> AppResult<Stats> {
        self.run(move |c| {
            let (plays, ms, tracks, artists): (i64, i64, i64, i64) = c.query_row(
                "SELECT COUNT(*), COALESCE(SUM(t.duration_ms), 0), COUNT(DISTINCT p.track_id), COUNT(DISTINCT t.user_id)
                 FROM plays p JOIN tracks t ON t.id = p.track_id WHERE p.at >= ?1 AND p.at < ?2",
                [since, until],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            let mut st = c.prepare_cached(&format!(
                "SELECT {TRACK_COLS}, COUNT(*) AS n FROM plays p JOIN tracks t ON t.id = p.track_id
                 WHERE p.at >= ?1 AND p.at < ?2 GROUP BY p.track_id ORDER BY n DESC, MAX(p.at) DESC LIMIT 10"
            ))?;
            let top_tracks = st
                .query_map([since, until], |r| Ok(StatTrack { track: row_to_dto(r)?, plays: r.get::<_, i64>(10)? as u64 }))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            // the artist's most played track gives the picture
            let mut st = c.prepare_cached(
                "WITH track_plays AS (
                    SELECT t.user_id, t.artist, t.artwork_url, p.track_id,
                           COUNT(*) AS n, SUM(t.duration_ms) AS ms
                    FROM plays p JOIN tracks t ON t.id = p.track_id
                    WHERE p.at >= ?1 AND p.at < ?2
                    GROUP BY p.track_id
                 ), artist_totals AS (
                    SELECT user_id, MAX(artist) AS artist, SUM(n) AS n, SUM(ms) AS ms
                    FROM track_plays GROUP BY user_id ORDER BY n DESC LIMIT 10
                 )
                 SELECT a.user_id, a.artist, a.n, a.ms,
                        (SELECT t.artwork_url FROM track_plays t WHERE t.user_id = a.user_id
                         ORDER BY t.n DESC, t.track_id LIMIT 1)
                 FROM artist_totals a ORDER BY a.n DESC",
            )?;
            let top_artists = st
                .query_map([since, until], |r| {
                    Ok(StatArtist {
                        user_id: r.get::<_, i64>(0)? as u64,
                        name: r.get(1)?,
                        plays: r.get::<_, i64>(2)? as u64,
                        ms: r.get::<_, i64>(3)? as u64,
                        artwork_url: r.get(4)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            // minutes of music per hour of the day (a track counts in the hour it began), local time
            let mut hours = [0u32; 24];
            let mut st = c.prepare_cached(
                "SELECT CAST(strftime('%H', p.at, 'unixepoch', 'localtime') AS INTEGER), CAST(SUM(t.duration_ms) / 60000.0 + 0.5 AS INTEGER)
                 FROM plays p JOIN tracks t ON t.id = p.track_id WHERE p.at >= ?1 AND p.at < ?2 GROUP BY 1",
            )?;
            for row in st.query_map([since, until], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))? {
                let (h, n) = row?;
                if let Some(slot) = hours.get_mut(h as usize) {
                    *slot = n as u32;
                }
            }
            // a single day: what played and when
            let mut timeline = Vec::new();
            if until < i64::MAX {
                let mut st = c.prepare_cached(&format!(
                    "SELECT {TRACK_COLS}, p.at FROM plays p JOIN tracks t ON t.id = p.track_id
                     WHERE p.at >= ?1 AND p.at < ?2 ORDER BY p.at DESC LIMIT 300"
                ))?;
                timeline = st
                    .query_map([since, until], |r| Ok(StatPlay { track: row_to_dto(r)?, at: r.get(10)? }))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
            }
            // genres: each played track counts under its genre and its tags (folded: "Hip-hop & Rap" = "Hip Hop/rap")
            let mut st = c.prepare_cached(
                "SELECT t.json, COUNT(*) FROM plays p JOIN tracks t ON t.id = p.track_id
                 WHERE p.at >= ?1 AND p.at < ?2 GROUP BY p.track_id",
            )?;
            let mut by_genre: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
            for row in st.query_map([since, until], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64)))? {
                let (json, n) = row?;
                let Ok(t) = serde_json::from_str::<ScTrack>(&json) else { continue };
                for g in crate::genres::labels(t.genre.as_deref(), t.tag_list.as_deref().unwrap_or("")) {
                    *by_genre.entry(g).or_default() += n;
                }
            }
            let mut genres: Vec<(String, u64)> = by_genre.into_iter().collect();
            genres.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            genres.truncate(30);
            // days with music, newest first, for the streak
            let mut st = c.prepare_cached("SELECT DISTINCT date(at, 'unixepoch', 'localtime') FROM plays ORDER BY 1 DESC LIMIT 400")?;
            let days = st.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(Stats {
                plays: plays as u64,
                ms: ms as u64,
                tracks: tracks as u64,
                artists: artists as u64,
                top_tracks,
                top_artists,
                hours,
                timeline,
                genres,
                streak: streak(&days),
            })
        })
        .await
    }

    /// Unix-second bounds of the local day `offset` days back from today (0 = today).
    pub async fn day_bounds(&self, offset: i64) -> AppResult<(i64, i64)> {
        self.run(move |c| {
            let m = format!("-{} days", offset.max(0));
            let start: i64 = c.query_row(
                "SELECT CAST(strftime('%s', 'now', 'localtime', 'start of day', ?1, 'utc') AS INTEGER)",
                [&m],
                |r| r.get(0),
            )?;
            Ok((start, start + 86_400))
        })
        .await
    }

    /// How many liked tracks this uploader has.
    pub async fn liked_by_artist(&self, user_id: u64) -> AppResult<u64> {
        self.run(move |c| {
            c.query_row(
                "SELECT COUNT(*) FROM likes l JOIN tracks t ON t.id = l.track_id WHERE t.user_id = ?1",
                [user_id as i64],
                |r| r.get::<_, i64>(0),
            )
        })
        .await
        .map(|n| n as u64)
    }

    /// Random cached tracks that are not liked: weak negatives for the wave's taste model.
    pub async fn sample_unliked(&self, limit: u32) -> AppResult<Vec<ScTrack>> {
        let rows = self
            .run(move |c| {
                let mut st = c.prepare_cached(
                    "SELECT json FROM tracks WHERE id NOT IN (SELECT track_id FROM likes) ORDER BY RANDOM() LIMIT ?1",
                )?;
                let rows = st.query_map([limit as i64], |r| r.get::<_, String>(0))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .await?;
        Ok(rows.into_iter().filter_map(|j| serde_json::from_str(&j).ok()).collect())
    }

    /// Played tracks with the local hour and weekday (0 = Sunday) of each play, newest first.
    pub async fn plays_timed(&self, limit: u32) -> AppResult<Vec<(ScTrack, u32, u32)>> {
        let rows = self
            .run(move |c| {
                let mut st = c.prepare_cached(
                    "SELECT t.json, CAST(strftime('%H', p.at, 'unixepoch', 'localtime') AS INTEGER),
                            CAST(strftime('%w', p.at, 'unixepoch', 'localtime') AS INTEGER)
                     FROM plays p JOIN tracks t ON t.id = p.track_id ORDER BY p.id DESC LIMIT ?1",
                )?;
                let rows = st.query_map([limit as i64], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .await?;
        Ok(rows.into_iter().filter_map(|(j, h, w)| serde_json::from_str(&j).ok().map(|t| (t, h as u32, w as u32))).collect())
    }

    /// Local hour and weekday right now (0 = Sunday).
    pub async fn local_now(&self) -> AppResult<(u32, u32)> {
        self.run(|c| {
            c.query_row(
                "SELECT CAST(strftime('%H', 'now', 'localtime') AS INTEGER), CAST(strftime('%w', 'now', 'localtime') AS INTEGER)",
                [],
                |r| Ok((r.get::<_, i64>(0)? as u32, r.get::<_, i64>(1)? as u32)),
            )
        })
        .await
    }

    /// Wave signals with full track metadata, newest first.
    pub async fn wave_signals(&self, limit: u32) -> AppResult<Vec<(ScTrack, i8)>> {
        let rows = self
            .run(move |c| {
                let mut st = c.prepare_cached(
                    "SELECT t.json, w.signal FROM wave_signals w JOIN tracks t ON t.id = w.track_id ORDER BY w.at DESC LIMIT ?1",
                )?;
                let rows = st.query_map([limit as i64], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .await?;
        Ok(rows.into_iter().filter_map(|(j, s)| serde_json::from_str(&j).ok().map(|t| (t, s.signum() as i8))).collect())
    }

    // ----------------------------------------------------------- related

    pub async fn related_get(&self, seed: u64, max_age_secs: i64) -> AppResult<Option<Vec<u64>>> {
        let row = self
            .run(move |c| {
                c.query_row(
                    "SELECT ids FROM related_cache WHERE seed_id = ?1 AND fetched_at > ?2",
                    params![seed as i64, now() - max_age_secs],
                    |r| r.get::<_, String>(0),
                )
                .optional()
            })
            .await?;
        Ok(row.and_then(|j| serde_json::from_str(&j).ok()))
    }

    pub async fn related_put(&self, seed: u64, ids: Vec<u64>) -> AppResult<()> {
        let json = serde_json::to_string(&ids)?;
        self.run(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO related_cache (seed_id, ids, fetched_at) VALUES (?1, ?2, ?3)",
                params![seed as i64, json, now()],
            )
            .map(|_| ())
        })
        .await
    }

    // ------------------------------------------------------------ lyrics

    pub async fn lyrics_get(&self, track_id: u64) -> AppResult<Option<(LyricsDto, i64)>> {
        // read as bytes: a row cut in the middle of a letter (a damaged cache) is a miss, not an error
        let row = self
            .run(move |c| {
                let row = c
                    .query_row(
                        "SELECT CAST(json AS BLOB), fetched_at FROM lyrics2 WHERE track_id = ?1",
                        [track_id as i64],
                        // the time is read as whatever it is: a row left by an old version of the table has text there
                        |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, rusqlite::types::Value>(1)?)),
                    )
                    .optional()?;
                Ok(row.and_then(|(bytes, at)| match (String::from_utf8(bytes), at) {
                    (Ok(json), rusqlite::types::Value::Integer(at)) => Some((json, at)),
                    _ => {
                        let _ = c.execute("DELETE FROM lyrics2 WHERE track_id = ?1", [track_id as i64]);
                        None
                    }
                }))
            })
            .await?;
        Ok(row.and_then(|(json, at)| {
            serde_json::from_str::<LyricsDto>(&json).ok().map(|mut l| {
                l.cached = true;
                (l, at)
            })
        }))
    }

    pub async fn lyrics_put(&self, l: LyricsDto) -> AppResult<()> {
        let json = serde_json::to_string(&l)?;
        let text = if l.found { lyrics_plain(&l) } else { String::new() };
        self.run(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO lyrics2 (track_id, json, found, fetched_at) VALUES (?1, ?2, ?3, ?4)",
                params![l.track_id as i64, json, l.found as i64, now()],
            )?;
            if text.is_empty() {
                c.execute("DELETE FROM lyrics_text WHERE track_id = ?1", [l.track_id as i64])?;
            } else {
                c.execute(
                    "INSERT OR REPLACE INTO lyrics_text (track_id, text, norm) VALUES (?1, ?2, ?3)",
                    params![l.track_id as i64, text, text.to_lowercase()],
                )?;
            }
            Ok(())
        })
        .await
    }

    /// Lyrics cached before the search table existed: fill it once.
    pub async fn lyrics_text_backfill(&self) -> AppResult<usize> {
        self.run(|c| {
            let rows: Vec<(i64, Vec<u8>)> = {
                let mut st = c.prepare(
                    "SELECT track_id, CAST(json AS BLOB) FROM lyrics2 WHERE found = 1 AND track_id NOT IN (SELECT track_id FROM lyrics_text)",
                )?;
                let r = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
                r.collect::<rusqlite::Result<Vec<_>>>()?
            };
            let n = rows.len();
            for (id, bytes) in rows {
                let parsed = String::from_utf8(bytes).ok().and_then(|j| serde_json::from_str::<LyricsDto>(&j).ok());
                match parsed {
                    Some(l) => {
                        let text = lyrics_plain(&l);
                        if !text.is_empty() {
                            c.execute(
                                "INSERT OR REPLACE INTO lyrics_text (track_id, text, norm) VALUES (?1, ?2, ?3)",
                                params![id, text, text.to_lowercase()],
                            )?;
                        }
                    }
                    // damaged row (cut in the middle of a letter): dropped, the lyrics are looked up again
                    None => {
                        c.execute("DELETE FROM lyrics2 WHERE track_id = ?1", [id])?;
                    }
                }
            }
            Ok(n)
        })
        .await
    }

    /// Liked tracks whose lyrics contain `query` (already lower-cased): the track and the line.
    pub async fn likes_by_lyrics(&self, query: String, limit: u32) -> AppResult<Vec<(TrackDto, String)>> {
        let rows = self
            .run(move |c| {
                let mut st = c.prepare_cached(&format!(
                    "SELECT {TRACK_COLS}, x.text FROM lyrics_text x
                     JOIN likes l ON l.track_id = x.track_id
                     JOIN tracks t ON t.id = x.track_id
                     WHERE instr(x.norm, ?1) > 0 ORDER BY l.position LIMIT ?2"
                ))?;
                let r = st.query_map(params![query, limit as i64], |r| Ok((row_to_dto(r)?, r.get::<_, String>(10)?)))?;
                r.collect::<rusqlite::Result<Vec<_>>>()
            })
            .await?;
        Ok(rows)
    }

    /// How many liked tracks have been looked up for lyrics (found or not) and how many are liked.
    pub async fn lyrics_index_status(&self) -> AppResult<(u64, u64)> {
        self.run(|c| {
            let total: i64 = c.query_row("SELECT COUNT(*) FROM likes", [], |r| r.get(0))?;
            let done: i64 = c.query_row(
                "SELECT COUNT(*) FROM likes l WHERE EXISTS (SELECT 1 FROM lyrics2 y WHERE y.track_id = l.track_id)",
                [],
                |r| r.get(0),
            )?;
            Ok((done as u64, total as u64))
        })
        .await
    }

    /// Liked tracks nobody looked lyrics up for yet, newest first.
    pub async fn likes_without_lyrics(&self, limit: u32) -> AppResult<Vec<TrackDto>> {
        self.run(move |c| {
            let mut st = c.prepare_cached(&format!(
                "SELECT {TRACK_COLS} FROM likes l JOIN tracks t ON t.id = l.track_id
                 WHERE NOT EXISTS (SELECT 1 FROM lyrics2 y WHERE y.track_id = l.track_id)
                 ORDER BY l.position LIMIT ?1"
            ))?;
            let r = st.query_map([limit as i64], row_to_dto)?;
            r.collect::<rusqlite::Result<Vec<_>>>()
        })
        .await
    }

    // ------------------------------------------------------------ backup

    /// Everything a backup keeps from the database: likes, dislikes, history, wave signals and
    /// the metadata of the tracks they point to.
    pub async fn backup_dump(&self) -> AppResult<Value> {
        self.run(|c| {
            let table3 = |sql: &str| -> rusqlite::Result<Vec<Value>> {
                let mut st = c.prepare(sql)?;
                let r = st.query_map([], |r| Ok(json!([r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?])))?;
                r.collect()
            };
            let likes = {
                let mut st = c.prepare("SELECT track_id, position, liked_at FROM likes")?;
                let r = st.query_map([], |r| Ok(json!([r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?])))?;
                r.collect::<rusqlite::Result<Vec<_>>>()?
            };
            let disliked_artists = {
                let mut st = c.prepare("SELECT user_id, name, at FROM disliked_artists")?;
                let r = st.query_map([], |r| Ok(json!([r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?])))?;
                r.collect::<rusqlite::Result<Vec<_>>>()?
            };
            let disliked_tracks = {
                let mut st = c.prepare("SELECT track_id, at FROM disliked_tracks")?;
                let r = st.query_map([], |r| Ok(json!([r.get::<_, i64>(0)?, r.get::<_, i64>(1)?])))?;
                r.collect::<rusqlite::Result<Vec<_>>>()?
            };
            let plays = {
                let mut st = c.prepare("SELECT track_id, at FROM plays ORDER BY id DESC LIMIT 200000")?;
                let r = st.query_map([], |r| Ok(json!([r.get::<_, i64>(0)?, r.get::<_, i64>(1)?])))?;
                r.collect::<rusqlite::Result<Vec<_>>>()?
            };
            let signals = table3("SELECT track_id, signal, at FROM wave_signals")?;
            let listens = {
                let mut st = c.prepare("SELECT track_id, at, listened_ms, duration_ms, ended, wave FROM listens ORDER BY id DESC LIMIT 30000")?;
                let r = st.query_map([], |r| {
                    Ok(json!([r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get::<_, i64>(4)?, r.get::<_, i64>(5)?]))
                })?;
                r.collect::<rusqlite::Result<Vec<_>>>()?
            };
            let tracks = {
                let mut st = c.prepare(
                    "SELECT json FROM tracks WHERE id IN (
                       SELECT track_id FROM likes UNION SELECT track_id FROM plays
                       UNION SELECT track_id FROM wave_signals UNION SELECT track_id FROM disliked_tracks)",
                )?;
                let r = st.query_map([], |r| r.get::<_, String>(0))?;
                r.collect::<rusqlite::Result<Vec<_>>>()?
                    .into_iter()
                    .filter_map(|j| serde_json::from_str::<Value>(&j).ok())
                    .collect::<Vec<_>>()
            };
            Ok(json!({
                "likes": likes, "disliked_artists": disliked_artists, "disliked_tracks": disliked_tracks,
                "plays": plays, "wave_signals": signals, "listens": listens, "tracks": tracks,
            }))
        })
        .await
    }

    /// Adds what a backup holds to the database; nothing that is already there is changed or removed.
    pub async fn backup_restore(&self, dump: &Value) -> AppResult<()> {
        let tracks: Vec<ScTrack> = dump["tracks"].as_array().into_iter().flatten().filter_map(|t| serde_json::from_value(t.clone()).ok()).collect();
        self.upsert_tracks(tracks).await?;
        let dump = dump.clone();
        self.run(move |c| {
            let tx = c.transaction()?;
            let arr = |k: &str| dump[k].as_array().cloned().unwrap_or_default();
            for l in arr("likes") {
                if let (Some(id), Some(pos), Some(at)) = (l[0].as_i64(), l[1].as_i64(), l[2].as_str()) {
                    tx.execute("INSERT OR IGNORE INTO likes (track_id, position, liked_at) VALUES (?1, ?2, ?3)", params![id, pos, at])?;
                }
            }
            for a in arr("disliked_artists") {
                if let (Some(id), Some(name), Some(at)) = (a[0].as_i64(), a[1].as_str(), a[2].as_i64()) {
                    tx.execute("INSERT OR IGNORE INTO disliked_artists (user_id, name, at) VALUES (?1, ?2, ?3)", params![id, name, at])?;
                }
            }
            for t in arr("disliked_tracks") {
                if let (Some(id), Some(at)) = (t[0].as_i64(), t[1].as_i64()) {
                    tx.execute("INSERT OR IGNORE INTO disliked_tracks (track_id, at) VALUES (?1, ?2)", params![id, at])?;
                }
            }
            for p in arr("plays") {
                if let (Some(id), Some(at)) = (p[0].as_i64(), p[1].as_i64()) {
                    tx.execute(
                        "INSERT INTO plays (track_id, at) SELECT ?1, ?2 WHERE NOT EXISTS (SELECT 1 FROM plays WHERE track_id = ?1 AND at = ?2)",
                        params![id, at],
                    )?;
                }
            }
            for s in arr("wave_signals") {
                if let (Some(id), Some(sig), Some(at)) = (s[0].as_i64(), s[1].as_i64(), s[2].as_i64()) {
                    tx.execute("INSERT OR IGNORE INTO wave_signals (track_id, signal, at) VALUES (?1, ?2, ?3)", params![id, sig, at])?;
                }
            }
            for l in arr("listens") {
                if let (Some(id), Some(at), Some(ms), Some(dur), Some(end), Some(wave)) =
                    (l[0].as_i64(), l[1].as_i64(), l[2].as_i64(), l[3].as_i64(), l[4].as_i64(), l[5].as_i64())
                {
                    tx.execute(
                        "INSERT INTO listens (track_id, at, listened_ms, duration_ms, ended, wave)
                         SELECT ?1, ?2, ?3, ?4, ?5, ?6 WHERE NOT EXISTS (SELECT 1 FROM listens WHERE track_id = ?1 AND at = ?2)",
                        params![id, at, ms, dur, end, wave],
                    )?;
                }
            }
            tx.commit()
        })
        .await
    }

    // ------------------------------------------------------ audio features

    pub async fn audio_feat_put(&self, id: u64, v: crate::audio_feat::Feat) -> AppResult<()> {
        self.run(move |c| c.execute("INSERT OR REPLACE INTO audio_feat (track_id, v) VALUES (?1, ?2)", params![id as i64, v.to_vec()]).map(|_| ())).await
    }

    pub async fn audio_feat_all(&self) -> AppResult<std::collections::HashMap<u64, crate::audio_feat::Feat>> {
        self.run(|c| {
            let mut st = c.prepare("SELECT track_id, v FROM audio_feat")?;
            let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
            let mut out = std::collections::HashMap::new();
            for row in rows {
                let (id, v) = row?;
                if let Ok(f) = <crate::audio_feat::Feat>::try_from(v.as_slice()) {
                    out.insert(id as u64, f);
                }
            }
            Ok(out)
        })
        .await
    }

    // --------------------------------------------------------------- kv

    pub async fn wave_embeddings(&self, model: String) -> AppResult<std::collections::HashMap<u64, Vec<f32>>> {
        self.run(move |c| crate::wave_cache::get(c, &model)).await
    }
    pub async fn wave_embedding_put(&self, model: String, id: u64, v: Vec<f32>) -> AppResult<()> {
        self.run(move |c| crate::wave_cache::put(c, &model, id, &v)).await
    }
    pub async fn wave_embedding_has(&self, model: String, id: u64) -> AppResult<bool> {
        self.run(move |c| c.query_row("SELECT EXISTS(SELECT 1 FROM wave_embeddings WHERE model=?1 AND track_id=?2 AND LENGTH(embedding)=2048)", params![model,id as i64], |r|r.get(0))).await
    }
    pub async fn wave_memory_stats(&self) -> AppResult<(u64, u64)> {
        self.run(|c| crate::wave_cache::stats(c)).await
    }
    pub async fn wave_memory_clear(&self) -> AppResult<()> {
        self.run(|c| crate::wave_cache::clear(c)).await
    }

    pub async fn kv_prefix<T:serde::de::DeserializeOwned+Send+'static>(&self,prefix:&str)->AppResult<Vec<T>>{
        let prefix=format!("{prefix}%");self.run(move|c|{let mut stmt=c.prepare("SELECT json FROM kv WHERE key LIKE ?1")?;let rows=stmt.query_map([prefix],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;Ok(rows.iter().filter_map(|s|serde_json::from_str(s).ok()).collect())}).await
    }
    pub async fn kv_get<T: serde::de::DeserializeOwned + Send + 'static>(&self, key: &str) -> AppResult<Option<(T, i64)>> {
        let key = key.to_owned();
        let row = self
            .run(move |c| {
                c.query_row("SELECT json, fetched_at FROM kv WHERE key = ?1", [key], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
                })
                .optional()
            })
            .await?;
        Ok(row.and_then(|(j, at)| serde_json::from_str(&j).ok().map(|v| (v, at))))
    }

    pub async fn kv_put<T: serde::Serialize>(&self, key: &str, value: &T) -> AppResult<()> {
        let (key, json) = (key.to_owned(), serde_json::to_string(value)?);
        self.run(move |c| {
            c.execute("INSERT OR REPLACE INTO kv (key, json, fetched_at) VALUES (?1, ?2, ?3)", params![key, json, now()])
                .map(|_| ())
        })
        .await
    }

    pub async fn kv_delete(&self, key: &str) -> AppResult<()> {
        let key = key.to_owned();
        self.run(move |c| c.execute("DELETE FROM kv WHERE key = ?1", params![key]).map(|_| ())).await
    }

    pub async fn disliked_tracks_count(&self) -> AppResult<u64> {
        self.run(|c| c.query_row("SELECT COUNT(*) FROM disliked_tracks", [], |r| r.get::<_, i64>(0)))
            .await
            .map(|n| n as u64)
    }

    // ---------------------------------------------------------- dislikes

    pub async fn dislike_artist(&self, user_id: u64, name: String) -> AppResult<()> {
        self.run(move |c| super::artist_bans::set(c, user_id, Some(name), true)).await
    }

    pub async fn undislike_artist(&self, user_id: u64) -> AppResult<()> {
        self.run(move |c| super::artist_bans::set(c, user_id, None, false)).await
    }

    pub async fn dislike_track(&self, track_id: u64) -> AppResult<()> {
        self.run(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO disliked_tracks (track_id, at) VALUES (?1, ?2)",
                params![track_id as i64, now()],
            )
            .map(|_| ())
        })
        .await
    }

    pub async fn undislike_track(&self, track_id: u64) -> AppResult<()> {
        self.run(move |c| c.execute("DELETE FROM disliked_tracks WHERE track_id = ?1", [track_id as i64]).map(|_| ()))
            .await
    }

    pub async fn clear_dislikes(&self) -> AppResult<()> {
        self.run(super::artist_bans::clear).await
    }

    pub async fn artist_bans_snapshot(&self) -> AppResult<Vec<crate::artist_bans::Record>> {
        self.run(super::artist_bans::snapshot).await
    }

    pub async fn artist_bans_merge(&self, records: Vec<crate::artist_bans::Record>) -> AppResult<Vec<crate::artist_bans::Record>> {
        self.run(move |c| super::artist_bans::merge(c, &records)).await
    }

    pub async fn disliked_artists(&self) -> AppResult<Vec<DislikedArtist>> {
        self.run(|c| {
            let mut st = c.prepare_cached("SELECT user_id, name FROM disliked_artists ORDER BY at DESC")?;
            let rows = st.query_map([], |r| {
                Ok(DislikedArtist { user_id: r.get::<_, i64>(0)? as u64, name: r.get(1)? })
            })?;
            rows.collect()
        })
        .await
    }

    /// Disliked tracks with metadata, newest first (for per-track "Вернуть").
    pub async fn disliked_tracks(&self) -> AppResult<Vec<TrackDto>> {
        self.run(|c| {
            let mut st = c.prepare_cached(&format!(
                "SELECT {TRACK_COLS} FROM disliked_tracks d JOIN tracks t ON t.id = d.track_id ORDER BY d.at DESC"
            ))?;
            let rows = st.query_map([], row_to_dto)?;
            rows.collect()
        })
        .await
    }

    pub async fn disliked_track_ids(&self) -> AppResult<HashSet<u64>> {
        self.ids("SELECT track_id FROM disliked_tracks").await
    }

    // ------------------------------------------------------------- plays

    pub async fn record_play(&self, track_id: u64) -> AppResult<()> {
        self.run(move |c| {
            c.execute("INSERT INTO plays (track_id, at) VALUES (?1, ?2)", params![track_id as i64, now()])?;
            // keep history bounded
            // a year and more of listening for «Итоги» (a few MB)
            c.execute("DELETE FROM plays WHERE id <= (SELECT MAX(id) FROM plays) - 50000", [])?;
            Ok(())
        })
        .await
    }

    /// Listening history, newest first; a track repeated back-to-back counts once.
    pub async fn history(&self, offset: u32, limit: u32) -> AppResult<Vec<(TrackDto, i64)>> {
        let rows = self
            .run(move |c| {
                let mut st = c.prepare_cached(&format!(
                    "SELECT {TRACK_COLS}, p.at FROM plays p JOIN tracks t ON t.id = p.track_id
                     ORDER BY p.id DESC LIMIT ?1 OFFSET ?2"
                ))?;
                let rows = st.query_map(params![limit as i64, offset as i64], |r| Ok((row_to_dto(r)?, r.get::<_, i64>(10)?)))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .await?;
        let mut out: Vec<(TrackDto, i64)> = Vec::with_capacity(rows.len());
        for (t, at) in rows {
            if out.last().is_some_and(|(prev, _)| prev.id == t.id) {
                continue;
            }
            out.push((t, at));
        }
        Ok(out)
    }

    pub async fn history_clear(&self) -> AppResult<()> {
        self.run(|c| c.execute_batch("DELETE FROM plays; DELETE FROM playlist_plays;")).await
    }

    /// Playlist/album was started: keep only its latest play.
    pub async fn playlist_played(&self, playlist_id: u64, json: String) -> AppResult<()> {
        self.run(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO playlist_plays (playlist_id, json, at) VALUES (?1, ?2, ?3)",
                params![playlist_id as i64, json, now()],
            )?;
            c.execute("DELETE FROM playlist_plays WHERE playlist_id NOT IN (SELECT playlist_id FROM playlist_plays ORDER BY at DESC LIMIT 300)", [])?;
            Ok(())
        })
        .await
    }

    pub async fn playlist_history(&self, limit: u32) -> AppResult<Vec<(String, i64)>> {
        self.run(move |c| {
            let mut st = c.prepare_cached("SELECT json, at FROM playlist_plays ORDER BY at DESC LIMIT ?1")?;
            let rows = st.query_map([limit as i64], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
            rows.collect()
        })
        .await
    }

    pub async fn recent_plays(&self, n: u32) -> AppResult<HashSet<u64>> {
        self.ids(&format!("SELECT track_id FROM plays ORDER BY id DESC LIMIT {n}")).await
    }

    async fn ids(&self, sql: &str) -> AppResult<HashSet<u64>> {
        let sql = sql.to_owned();
        self.run(move |c| {
            let mut st = c.prepare_cached(&sql)?;
            let rows = st.query_map([], |r| r.get::<_, i64>(0).map(|v| v as u64))?;
            rows.collect()
        })
        .await
    }

    // ------------------------------------------------------ stream quota

    pub async fn log_stream(&self) -> AppResult<()> {
        self.run(|c| {
            let ts = now();
            c.execute("INSERT INTO stream_log (at) VALUES (?1)", [ts])?;
            c.execute("DELETE FROM stream_log WHERE at < ?1", [ts - 2 * 86_400])?;
            Ok(())
        })
        .await
    }

    pub async fn streams_last_24h(&self) -> AppResult<u32> {
        self.run(|c| {
            c.query_row("SELECT COUNT(*) FROM stream_log WHERE at > ?1", [now() - 86_400], |r| r.get::<_, i64>(0))
        })
        .await
        .map(|n| n as u32)
    }

    // ------------------------------------------------------- cover index

    pub async fn catalog_cover_known(&self, url:String)->AppResult<bool> {
        self.run(move|c|c.query_row("SELECT EXISTS(SELECT 1 FROM tracks WHERE artwork_url=?1 AND origin_json IS NOT NULL)",[url],|r|r.get(0))).await
    }

    pub async fn cover_touch(&self, key: String) -> AppResult<()> {
        self.run(move |c| {
            c.execute("UPDATE covers SET last_access = ?1 WHERE key = ?2", params![now(), key]).map(|_| ())
        })
        .await
    }

    pub async fn cover_insert(&self, key: String, size: u64) -> AppResult<()> {
        self.run(move |c| {
            c.execute(
                "INSERT OR REPLACE INTO covers (key, size, last_access) VALUES (?1, ?2, ?3)",
                params![key, size as i64, now()],
            )
            .map(|_| ())
        })
        .await
    }

    pub async fn cover_total_size(&self) -> AppResult<u64> {
        self.run(|c| c.query_row("SELECT COALESCE(SUM(size), 0) FROM covers", [], |r| r.get::<_, i64>(0)))
            .await
            .map(|n| n as u64)
    }

    /// Least recently used covers, oldest first.
    pub async fn cover_lru(&self, limit: u32) -> AppResult<Vec<(String, u64)>> {
        self.run(move |c| {
            let mut st = c.prepare_cached("SELECT key, size FROM covers ORDER BY last_access ASC LIMIT ?1")?;
            let rows = st.query_map([limit as i64], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64)))?;
            rows.collect()
        })
        .await
    }

    pub async fn cover_delete(&self, keys: Vec<String>) -> AppResult<()> {
        if keys.is_empty() {
            return Ok(());
        }
        self.run(move |c| {
            let placeholders = vec!["?"; keys.len()].join(",");
            c.execute(&format!("DELETE FROM covers WHERE key IN ({placeholders})"), params_from_iter(keys.iter()))
                .map(|_| ())
        })
        .await
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct StatTrack {
    pub track: TrackDto,
    pub plays: u64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct StatPlay {
    pub track: TrackDto,
    pub at: i64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct StatArtist {
    pub user_id: u64,
    pub name: String,
    pub plays: u64,
    pub ms: u64,
    pub artwork_url: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Stats {
    pub plays: u64,
    /// listening time, from the tracks' lengths
    pub ms: u64,
    pub tracks: u64,
    pub artists: u64,
    pub top_tracks: Vec<StatTrack>,
    pub top_artists: Vec<StatArtist>,
    /// minutes of music per hour of the day, local time
    pub hours: [u32; 24],
    /// the plays of a single day, newest first (empty for longer periods)
    pub timeline: Vec<StatPlay>,
    /// lower-case genre or tag with the plays of the tracks that carry it (a track counts under several)
    pub genres: Vec<(String, u64)>,
    /// days in a row with music, ending today or yesterday
    pub streak: u32,
}

/// `days`: distinct "YYYY-MM-DD", newest first.
fn streak(days: &[String]) -> u32 {
    let parse = |s: &str| chrono_days(s);
    let Some(today) = chrono_days(&today_local()) else { return 0 };
    let mut n = 0u32;
    let mut expect = None;
    for d in days.iter().filter_map(|d| parse(d)) {
        match expect {
            None if d == today || d + 1 == today => {
                n = 1;
                expect = Some(d - 1);
            }
            None => return 0,
            Some(e) if d == e => {
                n += 1;
                expect = Some(d - 1);
            }
            Some(_) => break,
        }
    }
    n
}

/// Days since 1970-01-01 for "YYYY-MM-DD" (civil calendar).
fn chrono_days(s: &str) -> Option<i64> {
    let mut it = s.split('-').map(|x| x.parse::<i64>());
    let (y, m, d) = (it.next()?.ok()?, it.next()?.ok()?, it.next()?.ok()?);
    // Howard Hinnant's days_from_civil
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

fn today_local() -> String {
    // SQLite already knows the local date; avoid a time-zone crate for one value
    let c = Connection::open_in_memory();
    c.ok()
        .and_then(|c| c.query_row("SELECT date('now', 'localtime')", [], |r| r.get::<_, String>(0)).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod stats_tests {
    use super::*;

    #[tokio::test]
    async fn only_exact_catalog_artwork_is_registered_for_external_cache() {
        let db=Db::open(Path::new(":memory:")).unwrap();
        let mut track=crate::audius_metadata::parse_track(&serde_json::json!({"id":"coverTest","title":"Track","duration":30,"permalink":"/artist/song","user":{"id":"artist","name":"Artist"},"is_streamable":true,"is_available":true,"access":{"stream":true}})).unwrap();
        let url="https://node.example.org/track-large.jpg";
        track.artwork_url=Some(url.into());
        assert!(!db.catalog_cover_known(url.into()).await.unwrap());
        db.catalog_put(vec![track]).await.unwrap();
        assert!(db.catalog_cover_known(url.into()).await.unwrap());
        assert!(!db.catalog_cover_known("https://node.example.org/other.jpg".into()).await.unwrap());
    }

    #[tokio::test]
    async fn quality_scan_resumes_and_retries_without_restarting_the_library(){
        let path=std::env::temp_dir().join(format!("scdesk-quality-scan-{:016x}.sqlite",rand::random::<u64>()));
        let prefix="quality:scan:test-v1:".to_owned();
        {
            let db=Db::open(&path).unwrap();
            let tracks=(1..=3).map(|id|serde_json::from_value(serde_json::json!({"id":id,"title":format!("Track {id}"),"duration":180000})).unwrap()).collect();
            db.upsert_tracks(tracks).await.unwrap();db.replace_likes((1..=3).map(|id|(id,"2026-12-12".into())).collect()).await.unwrap();
            assert_eq!(db.quality_next_like(prefix.clone()).await.unwrap().unwrap().id,1);
            db.kv_put("quality:scan:test-v1:1",&true).await.unwrap();
            assert_eq!(db.quality_scan_count(prefix.clone()).await.unwrap(),(3,1));
            db.kv_put("retry:quality:scan:test-v1:2",&true).await.unwrap();
            assert_eq!(db.quality_next_like(prefix.clone()).await.unwrap().unwrap().id,3);
        }
        {
            let db=Db::open(&path).unwrap();assert_eq!(db.quality_next_like(prefix.clone()).await.unwrap().unwrap().id,3);
            db.kv_put("quality:scan:test-v1:3",&true).await.unwrap();assert!(db.quality_next_like(prefix).await.unwrap().is_none());
            assert_eq!(db.quality_next_like("quality:scan:test-v2:".into()).await.unwrap().unwrap().id,1);
            db.kv_put("quality:verified:1",&serde_json::json!({"codec":"FLAC"})).await.unwrap();
            let matches:Vec<serde_json::Value>=db.kv_prefix("quality:verified:").await.unwrap();assert_eq!(matches.len(),1);assert_eq!(matches[0]["codec"],"FLAC");
        }
        let _=std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn publication_and_like_dates_remain_separate_and_missing_dates_stay_unknown(){
        let db=Db::open(Path::new(":memory:")).unwrap();
        let tracks=vec![serde_json::from_value(serde_json::json!({"id":1,"title":"Track","created_at":"2020-02-03T00:00:00Z"})).unwrap(),serde_json::from_value(serde_json::json!({"id":2,"title":"Unknown date"})).unwrap()];
        db.upsert_tracks(tracks).await.unwrap();db.replace_likes(vec![(1,"2026-12-12T00:00:00Z".into())]).await.unwrap();
        let rows=db.track_dates(vec![1,2]).await.unwrap();let first=rows.iter().find(|r|r["id"]==1).unwrap();assert_eq!(first["published_at"],"2020-02-03T00:00:00Z");assert_eq!(first["liked_at"],"2026-12-12T00:00:00Z");
        let unknown=rows.iter().find(|r|r["id"]==2).unwrap();assert!(unknown["published_at"].is_null());assert!(unknown["liked_at"].is_null());
        let external=crate::audius_metadata::parse_track(&serde_json::json!({"id":"dated","title":"Public track","duration":90,"created_at":"2024-04-05T00:00:00Z","permalink":"/artist/song","user":{"id":"artist","name":"Artist"},"is_streamable":true,"is_available":true,"access":{"stream":true}})).unwrap();
        let id=external.id;assert_eq!(external.published_at.as_deref(),Some("2024-04-05T00:00:00Z"));db.catalog_put(vec![external.clone()]).await.unwrap();assert_eq!(db.track_dates(vec![id]).await.unwrap()[0]["published_at"],"2024-04-05T00:00:00Z");
    }

    #[test]
    fn civil_days() {
        assert_eq!(chrono_days("1970-01-01"), Some(0));
        assert_eq!(chrono_days("2026-10-10").unwrap() - chrono_days("2026-10-09").unwrap(), 1);
        assert_eq!(chrono_days("2024-03-01").unwrap() - chrono_days("2024-02-28").unwrap(), 2);
    }
}

/// A track as it is kept: without the stream links and the one-time key (they expire, playing always asks
/// SoundCloud afresh), the formats stay for what is playable. A third of the size.
fn slim(t: &ScTrack) -> ScTrack {
    let mut t = t.clone();
    t.track_authorization = None;
    if let Some(m) = t.media.as_mut() {
        for tc in &mut m.transcodings {
            tc.url.clear();
        }
    }
    t
}
