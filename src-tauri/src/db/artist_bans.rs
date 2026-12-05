use rusqlite::{params, Connection, OptionalExtension};
use crate::artist_bans::{Bans, Record};
const KEY: &str = "wave:artist-bans:v1";
fn encoded_error(error: impl std::error::Error + Send + Sync + 'static) -> rusqlite::Error { rusqlite::Error::ToSqlConversionFailure(Box::new(error)) }
fn invalid(message: &'static str) -> rusqlite::Error { encoded_error(std::io::Error::new(std::io::ErrorKind::InvalidData, message)) }

fn load(c: &Connection) -> rusqlite::Result<(Bans, bool)> {
    let saved: Option<String> = c.query_row("SELECT json FROM kv WHERE key=?1", [KEY], |r| r.get(0)).optional()?;
    let mut dirty = saved.is_none();
    let mut state = match saved {
        Some(json) => serde_json::from_str::<Bans>(&json).map_err(encoded_error)?,
        None => Bans::new(format!("pc-{}", hex::encode(rand::random::<[u8; 16]>()))),
    };
    let rows = {
        let mut q = c.prepare("SELECT user_id,name FROM disliked_artists")?;
        let rows = q.query_map([], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    // Migrate previous releases and imported backups without erasing existing unban tombstones.
    for (id, name) in rows {
        if !state.records.contains_key(&id) { state.seed(id, name.clone()); dirty = true; }
        if state.records.get(&id).is_some_and(|r| !r.blocked) { c.execute("DELETE FROM disliked_artists WHERE user_id=?1", [id as i64])?; }
    }
    let clock = state.records.values().map(|r| r.revision).max().unwrap_or(0).max(state.clock);
    if clock != state.clock { state.clock = clock; dirty = true; }
    Ok((state, dirty))
}

fn save(c: &Connection, state: &Bans) -> rusqlite::Result<()> {
    c.execute("INSERT OR REPLACE INTO kv(key,json,fetched_at) VALUES (?1,?2,unixepoch())",
        params![KEY, serde_json::to_string(state).map_err(encoded_error)?])?;
    Ok(())
}

fn apply(c: &Connection, records: &[Record]) -> rusqlite::Result<()> {
    for r in records {
        if r.blocked { c.execute("INSERT OR REPLACE INTO disliked_artists(user_id,name,at) VALUES (?1,?2,unixepoch())", params![r.id as i64,r.name])?; }
        else { c.execute("DELETE FROM disliked_artists WHERE user_id=?1", [r.id as i64])?; }
    }
    Ok(())
}

pub fn set(c: &mut Connection, id: u64, name: Option<String>, blocked: bool) -> rusqlite::Result<()> {
    let tx = c.transaction()?;
    let (mut state, _) = load(&tx)?;
    let record = state.set(id, name, blocked).map_err(invalid)?;
    apply(&tx, &[record])?; save(&tx, &state)?; tx.commit()
}

pub fn snapshot(c: &mut Connection) -> rusqlite::Result<Vec<Record>> {
    let tx = c.transaction()?;
    let (state, dirty) = load(&tx)?;
    if dirty { save(&tx, &state)?; }
    let result = state.snapshot(); tx.commit()?; Ok(result)
}

pub fn merge(c: &mut Connection, records: &[Record]) -> rusqlite::Result<Vec<Record>> {
    let tx = c.transaction()?;
    let (mut state, dirty) = load(&tx)?;
    let old_clock = state.clock;
    let changed = state.merge(records).map_err(invalid)?;
    apply(&tx, &changed)?;
    if dirty || !changed.is_empty() || state.clock != old_clock { save(&tx, &state)?; }
    tx.commit()?; Ok(changed)
}

pub fn clear(c: &mut Connection) -> rusqlite::Result<()> {
    let tx = c.transaction()?;
    let (mut state, _) = load(&tx)?;
    let ids: Vec<_> = state.records.values().filter(|r| r.blocked).map(|r| r.id).collect();
    for id in ids { state.set(id, None, false).map_err(invalid)?; }
    tx.execute_batch("DELETE FROM disliked_artists; DELETE FROM disliked_tracks;")?;
    save(&tx, &state)?; tx.commit()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE kv(key TEXT PRIMARY KEY,json TEXT NOT NULL,fetched_at INTEGER NOT NULL);
            CREATE TABLE disliked_artists(user_id INTEGER PRIMARY KEY,name TEXT NOT NULL,at INTEGER NOT NULL);
            CREATE TABLE disliked_tracks(track_id INTEGER PRIMARY KEY,at INTEGER NOT NULL);
            INSERT INTO disliked_artists VALUES(7,'Legacy',1);").unwrap();
        c
    }
    #[test]
    fn migration_and_offline_unban_are_atomic_with_the_existing_artist_table() {
        let mut c = db(); let old = snapshot(&mut c).unwrap();
        assert_eq!(old[0].revision, 0);
        set(&mut c, 7, None, false).unwrap();
        assert!(merge(&mut c, &old).unwrap().is_empty());
        let count: i64 = c.query_row("SELECT count(*) FROM disliked_artists", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 0); assert!(!snapshot(&mut c).unwrap()[0].blocked);
        let mut newer = old[0].clone(); newer.revision = 20;
        merge(&mut c, &[newer]).unwrap();
        set(&mut c, 7, None, false).unwrap();
        assert_eq!(snapshot(&mut c).unwrap()[0].revision, 21);
    }
    #[test]
    fn reset_keeps_tombstones_and_invalid_packets_roll_back() {
        let mut c = db(); let initial = snapshot(&mut c).unwrap();
        let mut invalid = initial[0].clone(); invalid.device = "invalid actor".into();
        let mut valid = initial[0].clone(); valid.id = 8; valid.revision = 1;
        assert!(merge(&mut c, &[valid, invalid]).is_err());
        assert_eq!(snapshot(&mut c).unwrap(), initial);
        clear(&mut c).unwrap();
        let after = snapshot(&mut c).unwrap(); assert_eq!(after.len(), 1); assert!(!after[0].blocked);
        assert!(merge(&mut c, &initial).unwrap().is_empty());
    }
}
