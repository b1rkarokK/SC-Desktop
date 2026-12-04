//! Versioned queue snapshots. Restoration is always paused; saved play state is
//! only used by the explicit Undo action, never by application startup.
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const SESSION_KEY: &str = "player:session:v1";
pub const CURSOR_KEY: &str = "player:cursor:v1";
pub const MAX_QUEUE: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RepeatMode {
    Off,
    All,
    One,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QueueSource {
    List,
    Likes,
    Wave,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueSession<T> {
    pub queue: Vec<T>,
    pub order: Vec<usize>,
    pub pos: usize,
    pub position_ms: u64,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub source: QueueSource,
    pub smart: bool,
    pub smart_ids: Vec<u64>,
    pub was_playing: bool,
    #[serde(default)]
    pub wave_context: serde_json::Value,
    #[serde(default)]
    pub mood: String,
    #[serde(default)]
    pub vibe: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredPlayback<T> {
    pub version: u32,
    pub revision: u64,
    pub current: QueueSession<T>,
    pub previous: Option<QueueSession<T>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybackCursor {
    pub revision: u64,
    pub track_id: u64,
    pub pos: usize,
    pub position_ms: u64,
}

impl<T> QueueSession<T> {
    pub fn current(&self) -> Option<&T> {
        self.order.get(self.pos).and_then(|&i| self.queue.get(i))
    }

    /// Repair invalid order entries without indexing unchecked data from disk.
    pub fn sanitize(&mut self, duration: impl Fn(&T) -> u64) -> bool {
        if self.queue.is_empty() || self.queue.len() > MAX_QUEUE || self.order.len() > MAX_QUEUE {
            return false;
        }
        let current = self.order.get(self.pos).copied();
        let mut seen = HashSet::new();
        self.order.retain(|&i| i < self.queue.len() && seen.insert(i));
        if self.order.is_empty() {
            return false;
        }
        self.pos = current.and_then(|i| self.order.iter().position(|&n| n == i)).unwrap_or(0);
        let ms = duration(self.current().expect("validated queue"));
        self.position_ms = clamp_position(self.position_ms, ms);
        self.smart_ids.truncate(MAX_QUEUE);
        self.mood = self.mood.chars().take(64).collect();
        self.vibe = self.vibe.chars().take(64).collect();
        true
    }
}

pub fn clamp_position(position: u64, duration: u64) -> u64 {
    if duration > 0 {
        position.min(duration.saturating_sub(1))
    } else {
        position.min(24 * 60 * 60 * 1000)
    }
}

impl<T> StoredPlayback<T> {
    pub fn apply_cursor(&mut self, cursor: &PlaybackCursor, id: impl Fn(&T) -> u64, duration: impl Fn(&T) -> u64) {
        if self.revision != cursor.revision || self.current.pos != cursor.pos {
            return;
        }
        let Some(t) = self.current.current() else { return };
        if id(t) == cursor.track_id {
            self.current.position_ms = clamp_position(cursor.position_ms, duration(t));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn queue() -> QueueSession<u64> {
        QueueSession {
            queue: vec![10, 20, 30],
            order: vec![2, 0, 1],
            pos: 1,
            position_ms: 4300,
            shuffle: true,
            repeat: RepeatMode::All,
            source: QueueSource::Wave,
            smart: true,
            smart_ids: vec![30],
            was_playing: true,
            wave_context: serde_json::Value::Null,
            mood: "fresh".into(),
            vibe: "calm".into(),
        }
    }
    #[test]
    fn exact_shuffle_order_and_position_survive_roundtrip() {
        let saved = StoredPlayback {
            version: 1,
            revision: 7,
            current: queue(),
            previous: Some(queue()),
        };
        let mut restored: StoredPlayback<u64> = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        assert!(restored.current.sanitize(|_| 10000));
        assert_eq!(restored.current.order, vec![2, 0, 1]);
        assert_eq!(restored.current.current(), Some(&10));
        assert_eq!(restored.current.position_ms, 4300);
        assert_eq!(restored.current.repeat, RepeatMode::All);
        assert_eq!(restored.current.source, QueueSource::Wave);
        assert!(restored.previous.is_some());
    }
    #[test]
    fn malformed_indices_cannot_panic_or_duplicate_queue_entries() {
        let mut q = queue();
        q.order = vec![2, usize::MAX, 2, 1];
        q.pos = 3;
        q.position_ms = u64::MAX;
        assert!(q.sanitize(|_| 10000));
        assert_eq!(q.order, vec![2, 1]);
        assert_eq!(q.pos, 1);
        assert_eq!(q.position_ms, 9999);
        q.order = vec![usize::MAX];
        assert!(!q.sanitize(|_| 10000));
    }
    #[test]
    fn a_late_cursor_from_another_queue_or_place_is_ignored() {
        let mut saved = StoredPlayback {
            version: 1,
            revision: 7,
            current: queue(),
            previous: None,
        };
        let mut cursor = PlaybackCursor {
            revision: 6,
            track_id: 10,
            pos: 1,
            position_ms: 8000,
        };
        saved.apply_cursor(&cursor, |t| *t, |_| 10000);
        assert_eq!(saved.current.position_ms, 4300);
        cursor.revision = 7;
        cursor.pos = 2;
        saved.apply_cursor(&cursor, |t| *t, |_| 10000);
        assert_eq!(saved.current.position_ms, 4300);
        cursor.pos = 1;
        saved.apply_cursor(&cursor, |t| *t, |_| 10000);
        assert_eq!(saved.current.position_ms, 8000);
    }
}
