//! Transactional source identities. Hash collisions fail closed.
use rusqlite::{params,Connection,OptionalExtension};
use crate::catalog_core::{Track,Origin};
pub fn migrate(c:&Connection)->rusqlite::Result<()> {
    let columns:Vec<String>=c.prepare("PRAGMA table_info(tracks)")?.query_map([],|r|r.get(1))?.collect::<Result<_,_>>()?;
    for name in ["origin_json","quality_json"] {
        if !columns.iter().any(|n|n==name) {c.execute(&format!("ALTER TABLE tracks ADD COLUMN {name} TEXT"),[])?;}
    }
    c.execute_batch("CREATE TABLE IF NOT EXISTS catalog_sources(track_id INTEGER PRIMARY KEY,provider TEXT NOT NULL,source_id TEXT NOT NULL,json TEXT NOT NULL,UNIQUE(provider,source_id));")
}
pub fn put(c:&mut Connection,tracks:&[Track],now:i64)->rusqlite::Result<()> {
    let tx=c.transaction()?;
    for t in tracks {
        if t.id!=t.source.track_id() || t.user_id!=t.artist_source.artist_id(){return Err(rusqlite::Error::InvalidQuery);}
        let identity:Option<(String,String)>=tx.query_row("SELECT provider,source_id FROM catalog_sources WHERE track_id=?1",[t.id as i64],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        if identity.as_ref().is_some_and(|(p,id)|p!=t.source.provider.key()||id!=&t.source.id){return Err(rusqlite::Error::InvalidQuery);}
        if identity.is_none() && tx.query_row("SELECT EXISTS(SELECT 1 FROM tracks WHERE id=?1)",[t.id as i64],|r|r.get::<_,bool>(0))? {return Err(rusqlite::Error::InvalidQuery);}
        let origin=serde_json::to_string(&Origin{reference:t.source.clone(),capabilities:t.capabilities.clone(),license_url:t.license_url.clone()}).map_err(|_|rusqlite::Error::InvalidQuery)?;
        let json=serde_json::to_string(t).map_err(|_|rusqlite::Error::InvalidQuery)?;
        tx.execute("INSERT INTO catalog_sources(track_id,provider,source_id,json) VALUES(?1,?2,?3,?4) ON CONFLICT(track_id) DO UPDATE SET json=excluded.json",params![t.id as i64,t.source.provider.key(),t.source.id,json])?;
        tx.execute("INSERT INTO tracks(id,user_id,title,artist,genre,duration_ms,artwork_url,permalink_url,json,updated_at,origin_json) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,'{}',?9,?10) ON CONFLICT(id) DO UPDATE SET user_id=excluded.user_id,title=excluded.title,artist=excluded.artist,genre=excluded.genre,duration_ms=excluded.duration_ms,artwork_url=excluded.artwork_url,permalink_url=excluded.permalink_url,updated_at=excluded.updated_at,origin_json=excluded.origin_json",params![t.id as i64,t.user_id as i64,t.title,t.artist,t.genre,t.duration_ms as i64,t.artwork_url,t.permalink_url,now,origin])?;
    }
    tx.commit()
}
pub fn get(c:&Connection,id:u64)->rusqlite::Result<Option<Track>> {
    let json:Option<String>=c.query_row("SELECT json FROM catalog_sources WHERE track_id=?1",[id as i64],|r|r.get(0)).optional()?;
    json.map(|j|serde_json::from_str(&j).map_err(|e|rusqlite::Error::FromSqlConversionFailure(0,rusqlite::types::Type::Text,Box::new(e)))).transpose()
}
#[cfg(test)]mod tests{
    use super::*;
    fn db()->Connection {let c=Connection::open_in_memory().unwrap();c.execute_batch("CREATE TABLE tracks(id INTEGER PRIMARY KEY,user_id INTEGER,title TEXT,artist TEXT,genre TEXT,duration_ms INTEGER,artwork_url TEXT,permalink_url TEXT,json TEXT,updated_at INTEGER);").unwrap();migrate(&c).unwrap();migrate(&c).unwrap();c}
    fn track(id:&str)->Track {crate::audius_metadata::parse_track(&serde_json::json!({"id":id,"title":"Test","duration":60,"permalink":"/test/song","user":{"id":"artist","name":"Test"},"is_streamable":true,"is_available":true,"access":{"stream":true}})).unwrap()}
    #[test]fn persists_identity_and_refuses_collision_without_partial_batch(){
        let mut c=db();let t=track("first");put(&mut c,&[t.clone()],1).unwrap();assert_eq!(get(&c,t.id).unwrap().unwrap().source,t.source);
        c.execute("UPDATE catalog_sources SET source_id='different'",[]).unwrap();
        let newer=track("new");assert!(put(&mut c,&[newer.clone(),t.clone()],2).is_err());assert!(get(&c,newer.id).unwrap().is_none());
    }
    #[test]fn never_overwrites_an_existing_non_catalog_track(){
        let mut c=db();let t=track("first");c.execute("INSERT INTO tracks(id,title) VALUES(?1,'existing')",[t.id as i64]).unwrap();
        assert!(put(&mut c,&[t.clone()],1).is_err());assert!(get(&c,t.id).unwrap().is_none());
    }
}
