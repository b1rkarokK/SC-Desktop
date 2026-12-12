//! Resumable, once-per-release verification of the synced library, only while idle.
use std::{sync::Arc,time::Duration};
use serde::{Serialize,Deserialize};
use tauri::{Manager,Emitter};
use crate::{state::AppState,error::AppResult,audio_quality::Quality};
const PREFIX:&str="quality:verified:";
#[derive(Clone,Serialize,Deserialize)]
pub struct Verified{pub track_id:u64,pub candidate_id:u64,pub quality:Quality,pub provider:String}
pub async fn save(app:&tauri::AppHandle,state:&AppState,entry:Verified)->AppResult<()> {
    let key=format!("{PREFIX}{}",entry.track_id);
    if let Some((old,_))=state.db.kv_get::<Verified>(&key).await? {if !crate::quality_match::better(&entry.quality,Some(&old.quality)){return Ok(());}}
    state.db.kv_put(&key,&entry).await?;let _=app.emit("quality:verified",&entry);Ok(())
}
pub async fn get(state:&AppState,id:u64)->Option<Verified>{state.db.kv_get::<Verified>(&format!("{PREFIX}{id}")).await.ok().flatten().map(|(v,_)|v)}
#[tauri::command]
pub async fn quality_library_get(state:tauri::State<'_,AppState>)->AppResult<Vec<Verified>>{
    state.db.kv_prefix(PREFIX).await
}
pub fn idle(app:&tauri::AppHandle)->bool{
    let p=app.state::<Arc<crate::player::Player>>();let s=p.snapshot();!s.playing&&!s.loading&&!crate::autopause::busy()
}
pub fn start(app:&tauri::AppHandle){
    let app=app.clone();tauri::async_runtime::spawn(async move{
        tokio::time::sleep(Duration::from_secs(60)).await;
        loop{
            tokio::time::sleep(Duration::from_secs(30)).await;
            let state=app.state::<AppState>();
            if state.credentials().is_none()||state.likes_syncing.load(std::sync::atomic::Ordering::Acquire)||!idle(&app)||!crate::background_work::available()||crate::background_work::active(){continue;}
            // A successful post-update sync is required; failed attempts are retried next time.
            let sync_key=format!("quality:sync:{}:2",env!("CARGO_PKG_VERSION"));
            if state.db.kv_get::<bool>(&sync_key).await.ok().flatten().is_none(){
                if state.likes_syncing.swap(true,std::sync::atomic::Ordering::AcqRel){continue;}
                let result=crate::commands::sync_likes(&app,&state).await;
                state.likes_syncing.store(false,std::sync::atomic::Ordering::Release);
                if let Ok(n)=result{let _=state.db.kv_put(&sync_key,&true).await;let _=app.emit("likes:changed",n);}else{continue;}
            }
            let prefix=format!("quality:scan:{}:4:{}:",env!("CARGO_PKG_VERSION"),if state.yandex.connected(){"yandex"}else{"public"});
            let Ok(next)=state.db.quality_next_like(prefix.clone()).await else{continue;};
            let Some(track)=next else{tokio::time::sleep(Duration::from_secs(300)).await;continue;};
            let key=format!("{prefix}{}",track.id);
            if !idle(&app){continue;}
            let result=crate::quality_upgrade::check_liked(&app,&state,track).await;
            if result.is_ok(){let _=state.db.kv_put(&key,&true).await;}else{let _=state.db.kv_put(&format!("retry:{key}"),&true).await;}
            // At most one track per three minutes, including across failures.
            tokio::time::sleep(Duration::from_secs(180)).await;
        }
    });
}
