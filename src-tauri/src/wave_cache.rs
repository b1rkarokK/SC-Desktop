//! Persistent derived sound features. Library/taste history have separate lifetimes.
use rusqlite::{params, Connection, Result};
use std::collections::HashMap;

pub fn get(c: &Connection, model: &str) -> Result<HashMap<u64, Vec<f32>>> {
    let mut st=c.prepare("SELECT track_id, embedding FROM wave_embeddings WHERE model = ?1 ORDER BY at DESC LIMIT 12000")?;
    let rows = st.query_map([model], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
    })?;
    let mut out = HashMap::new();
    for row in rows {
        let (id, bytes) = row?;
        if bytes.len() != 512 * 4 {
            continue;
        }
        let v: Vec<f32> = bytes
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        if v.iter().all(|x| x.is_finite()) {
            out.insert(id as u64, v);
        }
    }
    Ok(out)
}
pub fn put(c: &mut Connection, model: &str, id: u64, v: &[f32]) -> Result<()> {
    let tx = c.transaction()?;
    let bytes: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
    tx.execute("INSERT OR REPLACE INTO wave_embeddings (model,track_id,embedding,at) VALUES (?1,?2,?3,unixepoch())",params![model,id as i64,bytes])?;
    tx.execute("DELETE FROM wave_embeddings WHERE rowid IN (SELECT rowid FROM wave_embeddings WHERE model = ?1 ORDER BY at DESC LIMIT -1 OFFSET 12000)",[model])?;
    tx.commit()
}
pub fn stats(c: &Connection) -> Result<(u64, u64)> {
    c.query_row(
        "SELECT COUNT(*), COALESCE(SUM(LENGTH(embedding)),0) FROM wave_embeddings",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
}
pub fn clear(c: &Connection) -> Result<()> {
    c.execute_batch("BEGIN IMMEDIATE; DELETE FROM wave_embeddings; DELETE FROM audio_feat; COMMIT;")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn switching_and_clearing_preserves_history_likes_and_feedback() {
        let mut c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE wave_embeddings(model TEXT,track_id INTEGER,embedding BLOB,at INTEGER,PRIMARY KEY(model,track_id)); CREATE TABLE audio_feat(track_id INTEGER,v BLOB); CREATE TABLE likes(track_id INTEGER); CREATE TABLE plays(track_id INTEGER); CREATE TABLE disliked_tracks(track_id INTEGER); CREATE TABLE wave_signals(track_id INTEGER); INSERT INTO likes VALUES(42); INSERT INTO plays VALUES(42); INSERT INTO disliked_tracks VALUES(99); INSERT INTO wave_signals VALUES(5);").unwrap();
        put(&mut c, "a", 1, &vec![1.; 512]).unwrap();
        put(&mut c, "b", 1, &vec![2.; 512]).unwrap();
        assert_eq!(get(&c, "a").unwrap()[&1][0], 1.);
        assert_eq!(get(&c, "b").unwrap()[&1][0], 2.);
        assert_eq!(stats(&c).unwrap(), (2, 4096));
        clear(&c).unwrap();
        assert_eq!(stats(&c).unwrap(), (0, 0));
        for table in ["likes", "plays", "disliked_tracks", "wave_signals"] {
            let n: u64 = c
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 1);
        }
    }
}
