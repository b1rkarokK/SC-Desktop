//! Resumable library verification, one low-priority job while playback is stable.
use std::{sync::Arc,time::Duration};
use serde::{Serialize,Deserialize};
use tauri::{Manager,Emitter};
use crate::{state::AppState,error::AppResult,audio_quality::Quality};
const PREFIX:&str="quality:verified:";
static PHASE:std::sync::atomic::AtomicU8=std::sync::atomic::AtomicU8::new(0);
#[derive(Clone,Serialize)]pub struct ScanStatus{pub total:u64,pub checked:u64,pub phase:u8}
fn scan_prefix(state:&AppState)->String{format!("quality:scan:{}:6:{}:",env!("CARGO_PKG_VERSION"),if state.yandex.connected(){"yandex"}else{"public"})}
async fn scan_status(state:&AppState)->AppResult<ScanStatus>{let(total,checked)=state.db.quality_scan_count(scan_prefix(state)).await?;Ok(ScanStatus{total,checked,phase:PHASE.load(std::sync::atomic::Ordering::Relaxed)})}
async fn progress(app:&tauri::AppHandle,state:&AppState,phase:u8){PHASE.store(phase,std::sync::atomic::Ordering::Relaxed);if let Ok(status)=scan_status(state).await{let _=app.emit("quality:scan-progress",status);}}
#[tauri::command]
pub async fn quality_library_status(state:tauri::State<'_,AppState>)->AppResult<ScanStatus>{scan_status(&state).await}
#[derive(Clone,Serialize,Deserialize)]
pub struct Verified{pub track_id:u64,pub candidate_id:u64,pub quality:Quality,pub provider:String}
pub async fn save(app:&tauri::AppHandle,state:&AppState,entry:Verified)->AppResult<()> {
    if entry.track_id!=entry.candidate_id{if let (Some(a),Some(b))=(state.db.track_dto(entry.track_id).await?,state.db.track_dto(entry.candidate_id).await?){crate::quality_upgrade::remember_verified_pair(state,a.id,b.id).await?;let _=app.emit("recording:sources",vec![vec![a,b]]);}}
    let key=format!("{PREFIX}{}",entry.track_id);
    if let Some((old,_))=state.db.kv_get::<Verified>(&key).await? {if !crate::quality_match::better(&entry.quality,Some(&old.quality)){return Ok(());}}
    state.db.kv_put(&key,&entry).await?;let _=app.emit("quality:verified",&entry);Ok(())
}
pub async fn get(state:&AppState,id:u64)->Option<Verified>{state.db.kv_get::<Verified>(&format!("{PREFIX}{id}")).await.ok().flatten().map(|(v,_)|v)}
#[tauri::command]
pub async fn quality_library_get(state:tauri::State<'_,AppState>)->AppResult<Vec<Verified>>{
    state.db.kv_prefix(PREFIX).await
}
pub fn can_scan(app:&tauri::AppHandle)->bool{
    let p=app.state::<Arc<crate::player::Player>>();let s=p.snapshot();!s.loading&&!crate::autopause::busy()
}
pub fn start(app:&tauri::AppHandle){
    let app=app.clone();tauri::async_runtime::spawn(async move{
        tokio::time::sleep(Duration::from_secs(10)).await;
        loop{
            tokio::time::sleep(Duration::from_secs(5)).await;
            let state=app.state::<AppState>();
            if state.credentials().is_none(){continue;}
            if state.likes_syncing.load(std::sync::atomic::Ordering::Acquire)||!can_scan(&app){progress(&app,&state,3).await;continue;}
            // A successful post-update sync is required; failed attempts are retried next time.
            let sync_key=format!("quality:sync:{}:2",env!("CARGO_PKG_VERSION"));
            if state.db.kv_get::<bool>(&sync_key).await.ok().flatten().is_none(){
                if state.likes_syncing.swap(true,std::sync::atomic::Ordering::AcqRel){continue;}
                progress(&app,&state,1).await;
                let result=crate::commands::sync_likes(&app,&state).await;
                state.likes_syncing.store(false,std::sync::atomic::Ordering::Release);
                if let Ok(n)=result{let _=state.db.kv_put(&sync_key,&true).await;let _=app.emit("likes:changed",n);}else{continue;}
            }
            if !crate::background_work::available()||crate::background_work::active(){progress(&app,&state,3).await;continue;}
            let prefix=scan_prefix(&state);
            let Ok(next)=state.db.quality_next_like(prefix.clone()).await else{continue;};
            let Some(track)=next else{progress(&app,&state,4).await;tokio::time::sleep(Duration::from_secs(30)).await;continue;};
            let key=format!("{prefix}{}",track.id);
            if !can_scan(&app){continue;}
            let id=track.id;
            progress(&app,&state,2).await;
            tracing::debug!(track=id,"library quality check started");
            let result=crate::quality_upgrade::check_liked(&app,&state,track).await;
            tracing::debug!(track=id,ok=result.is_ok(),"library quality check finished");
            if result.is_ok(){let _=state.db.kv_put(&key,&true).await;}else{let _=state.db.kv_put(&format!("retry:{key}"),&true).await;}
            progress(&app,&state,0).await;
            // No parallel downloads or inference. Recheck the load before each item.
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    });
}
