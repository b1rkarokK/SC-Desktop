//! Causal last-writer register per artist. Unban tombstones survive offline peers;
//! clocks are logical, so a wrong phone date cannot override all future changes.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const MAX_RECORDS: usize = 10_000;
pub const MAX_CLOCK: u64 = 9_007_199_254_740_991;
pub const CHUNK: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub id: u64,
    pub revision: u64,
    pub device: String,
    pub blocked: bool,
    pub name: String,
}

impl Record {
    fn valid(&self) -> bool {
        self.id > 0 && self.id <= MAX_CLOCK && self.revision <= MAX_CLOCK && !self.device.is_empty()
            && self.device.len() <= 64 && self.device.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            && self.name.len() <= 1024
    }
    fn newer_than(&self, other: &Self) -> bool {
        (self.revision, &self.device, self.blocked, &self.name) > (other.revision, &other.device, other.blocked, &other.name)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Bans {
    pub device: String,
    pub clock: u64,
    pub records: BTreeMap<u64, Record>,
}

impl Bans {
    pub fn new(device: String) -> Self { Self { device, clock: 0, records: BTreeMap::new() } }

    pub fn seed(&mut self, id: u64, name: String) {
        if id > 0 && id <= MAX_CLOCK && !self.records.contains_key(&id) {
            self.records.insert(id, Record { id, revision: 0, device: "legacy".into(), blocked: true, name: name.chars().take(256).collect() });
        }
    }

    pub fn set(&mut self, id: u64, name: Option<String>, blocked: bool) -> Result<Record, &'static str> {
        self.clock = self.clock.max(self.records.values().map(|r| r.revision).max().unwrap_or(0));
        if id == 0 || id > MAX_CLOCK || self.clock >= MAX_CLOCK { return Err("Invalid artist or logical clock"); }
        if !self.records.contains_key(&id) && self.records.len() >= MAX_RECORDS { return Err("Artist preference storage is full"); }
        self.clock += 1;
        let name = name.or_else(|| self.records.get(&id).map(|r| r.name.clone())).unwrap_or_default().chars().take(256).collect();
        let record = Record { id, revision: self.clock, device: self.device.clone(), blocked, name };
        self.records.insert(id, record.clone());
        Ok(record)
    }

    pub fn merge(&mut self, incoming: &[Record]) -> Result<Vec<Record>, &'static str> {
        if incoming.len() > CHUNK || incoming.iter().any(|r| !r.valid()) { return Err("Invalid artist preference packet"); }
        let mut next = self.clone();
        let mut changed = BTreeMap::new();
        for r in incoming {
            next.clock = next.clock.max(r.revision);
            if next.records.get(&r.id).is_none_or(|old| r.newer_than(old)) {
                next.records.insert(r.id, r.clone()); changed.insert(r.id, r.clone());
            }
        }
        if next.records.len() > MAX_RECORDS && next.records.len() > self.records.len() { return Err("Artist preference storage is full"); }
        *self = next;
        Ok(changed.into_values().collect())
    }

    pub fn snapshot(&self) -> Vec<Record> { self.records.values().cloned().collect() }
}

/// Protocol fingerprint: unsigned big-endian id/revision, bool byte, UTF-8 strings
/// with unsigned 32-bit byte lengths. Same encoding in Android ArtistBans.kt.
pub fn digest(records: &[Record]) -> String {
    let sorted: BTreeMap<_, _> = records.iter().map(|r| (r.id, r)).collect();
    let mut hash = Sha256::new();
    for r in sorted.values() {
        hash.update(r.id.to_be_bytes()); hash.update(r.revision.to_be_bytes()); hash.update([u8::from(r.blocked)]);
        for text in [&r.device, &r.name] {
            hash.update((text.len() as u32).to_be_bytes()); hash.update(text.as_bytes());
        }
    }
    hex::encode(hash.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_old_offline_ban_cannot_resurrect_an_unban() {
        let mut pc = Bans::new("pc".into()); pc.seed(1, "Артист 🎵".into());
        let old = pc.snapshot(); let mut phone = Bans::new("phone".into()); phone.merge(&old).unwrap();
        let removed = pc.set(1, None, false).unwrap();
        phone.merge(&[removed.clone()]).unwrap(); phone.merge(&old).unwrap();
        assert!(!phone.records[&1].blocked);
        assert_eq!(digest(&phone.snapshot()), digest(&pc.snapshot()));
        let again = phone.set(1, None, true).unwrap(); assert!(again.revision > removed.revision);
        pc.merge(&[again]).unwrap(); assert!(pc.records[&1].blocked);
    }
    #[test]
    fn concurrent_changes_converge_without_wall_clocks() {
        let mut pc = Bans::new("pc".into()); let mut ph = Bans::new("phone".into());
        let a = pc.set(1, Some("a".into()), true).unwrap();
        let b = ph.set(1, Some("a".into()), false).unwrap();
        pc.merge(&[b.clone()]).unwrap(); ph.merge(&[a.clone()]).unwrap();
        pc.merge(&[a, b]).unwrap(); assert_eq!(pc.snapshot(), ph.snapshot());
        assert!(pc.merge(&ph.snapshot()).unwrap().is_empty());
    }
    #[test]
    fn malformed_packets_are_atomic_and_names_use_unicode_characters() {
        let mut pc = Bans::new("pc".into());
        let a = pc.set(1, Some("🎵".repeat(300)), true).unwrap(); assert_eq!(a.name.len(), 1024);
        let before = pc.snapshot(); let mut bad = a.clone(); bad.device = "bad actor".into();
        assert!(pc.merge(&[Record { id: 2, ..a }, bad]).is_err()); assert_eq!(pc.snapshot(), before);
    }
    #[test]
    fn fingerprint_matches_android_shared_fixture() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!("../../shared-tests/artist-bans.json")).unwrap();
        let records: Vec<Record> = serde_json::from_value(fixture["records"].clone()).unwrap();
        assert_eq!(digest(&records), fixture["digest"].as_str().unwrap());
        let mut reversed = records.clone(); reversed.reverse(); assert_eq!(digest(&records), digest(&reversed));
    }
}
