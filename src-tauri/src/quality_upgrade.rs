//! Prepared variants of the same recording. Searching never replaces playing audio.
use std::{collections::{HashSet,VecDeque},sync::{Arc,Mutex,atomic::{AtomicU64,Ordering}}};
use serde::Serialize;
use tauri::{Emitter,Manager as _};
use crate::{audio_quality::{Mode,Quality},models::TrackDto,player::fx,state::AppState};

const MAX_FILE:usize=128*1024*1024;
const MAX_CACHE:usize=192*1024*1024;
static SEARCH:tokio::sync::Semaphore=tokio::sync::Semaphore::const_new(1);
async fn wait_quality_idle(app:&tauri::AppHandle,state:&AppState,id:u64,generation:u64)->crate::error::AppResult<()> {
    loop {
        if app.state::<Arc<crate::player::Player>>().current().map(|t|t.id)!=Some(id)||!state.quality.is_search(id,generation){
            return Err(crate::error::AppError::NotFound);
        }
        if crate::background_work::available(){return Ok(());}
        // Keep the search queued for as long as the PC is busy. This is async,
        // so it consumes no worker thread while waiting for an idle interval.
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
}
#[derive(Clone)]
pub struct Ready {pub kind:String,pub quality:Option<Quality>,pub provider:String,pub data:Arc<Vec<u8>>,pub analysis:fx::Analysis}
#[derive(Clone,Serialize)]
pub struct Variant {pub kind:String,pub quality:Option<Quality>,pub provider:String}
#[derive(Clone,Serialize)]
pub struct Status {pub track_id:u64,pub version:u64,pub status:String,pub selected:String,pub variants:Vec<Variant>,pub checked:usize}
struct Entry {track_id:u64,generation:u64,status:String,selected:String,manual:bool,variants:Vec<Ready>,checked:usize}
#[derive(Default)]
pub struct Manager {entries:Mutex<VecDeque<Entry>>,selection:Mutex<()>,next_generation:AtomicU64,next_status:AtomicU64}
impl Manager {
    pub fn status(&self,id:u64)->Status {
        let entries=self.entries.lock().unwrap_or_else(|e|e.into_inner());
        // Allocate while holding the same lock as the snapshot: delivery may be
        // reordered between an IPC response and an event from another thread.
        let version=self.next_status.fetch_add(1,Ordering::Relaxed)+1;
        entries.iter().find(|e|e.track_id==id).map(|e|Status{
            track_id:id,version,status:e.status.clone(),selected:e.selected.clone(),checked:e.checked,
            variants:e.variants.iter().map(|r|Variant{kind:r.kind.clone(),quality:r.quality.clone(),provider:r.provider.clone()}).collect(),
        }).unwrap_or(Status{track_id:id,version,status:"unavailable".into(),selected:"source".into(),variants:vec![],checked:0})
    }
    fn emit(&self,app:&tauri::AppHandle,id:u64){let _=app.emit("player:quality",self.status(id));}
    pub fn ready(&self,id:u64,kind:&str)->Option<Ready> {
        self.entries.lock().unwrap_or_else(|e|e.into_inner()).iter().find(|e|e.track_id==id)?.variants.iter().find(|v|v.kind==kind).cloned()
    }
    pub fn select(&self,app:&tauri::AppHandle,id:u64,kind:&str) {
        if let Some(e)=self.entries.lock().unwrap_or_else(|e|e.into_inner()).iter_mut().find(|e|e.track_id==id){e.selected=kind.into();}
        self.emit(app,id);
    }
    pub fn source_analysis(&self,id:u64,analysis:fx::Analysis){
        if let Some(source)=self.entries.lock().unwrap_or_else(|e|e.into_inner()).iter_mut().find(|e|e.track_id==id).and_then(|e|e.variants.iter_mut().find(|v|v.kind=="source")){source.analysis=analysis;}
    }
    fn auto_ready(&self,id:u64)->Option<Ready>{
        let entries=self.entries.lock().unwrap_or_else(|e|e.into_inner());
        let entry=entries.iter().find(|e|e.track_id==id&&!e.manual)?;
        let selected=entry.variants.iter().find(|v|v.kind==entry.selected)?;
        entry.variants.iter().filter(|v|v.quality.as_ref().is_some_and(|q|crate::quality_match::better(q,selected.quality.as_ref())))
            .max_by_key(|v|v.quality.as_ref().map(crate::quality_match::rank)).cloned()
    }
    pub fn auto_upgrade(&self,app:&tauri::AppHandle,id:u64,rearm:bool){
        let _selection=self.selection.lock().unwrap_or_else(|e|e.into_inner());
        if app.state::<AppState>().config.get().ui["qualityAutoUpgrade"]!=true{return;}
        if rearm{if let Some(e)=self.entries.lock().unwrap_or_else(|e|e.into_inner()).iter_mut().find(|e|e.track_id==id){e.manual=false;}}
        let Some(ready)=self.auto_ready(id) else{return;};
        if let Some(player)=app.try_state::<Arc<crate::player::Player>>(){
            if let Err(error)=player.switch_quality(id,ready){tracing::debug!(track=id,%error,"automatic quality switch deferred");}
        }
    }
    pub fn preferred(&self,id:u64,mode:Mode)->Option<Ready> {
        let entries=self.entries.lock().unwrap_or_else(|e|e.into_inner());let e=entries.iter().find(|e|e.track_id==id)?;
        if e.selected!="source" {return e.variants.iter().find(|v|v.kind==e.selected).cloned();}
        if mode==Mode::Stream{return None;}
        e.variants.iter().filter(|v|v.quality.as_ref().is_some_and(|q|mode.satisfied(Some(q))))
            .max_by_key(|v|v.quality.as_ref().map(crate::quality_match::rank)).cloned()
    }
    pub fn start(&self,app:tauri::AppHandle,track:TrackDto,data:Arc<Vec<u8>>,analysis:fx::Analysis) {
        self.start_search(app,track,data,analysis,false);
    }
    fn begin(&self,track:&TrackDto,data:Arc<Vec<u8>>,analysis:fx::Analysis,retry:bool)->Option<u64> {
            let mut entries=self.entries.lock().unwrap_or_else(|e|e.into_inner());
            if let Some(index)=entries.iter().position(|e|e.track_id==track.id){
                let old=&entries[index];
                if old.status!="error"&&!(retry&&old.status=="none"){return None;}
                entries.remove(index);
            }
            // Huge mixes are playable, but are not duplicated by this cache.
            if data.len()>MAX_FILE {return None;}
            while entries.len()>=3 || entries.iter().flat_map(|e|&e.variants).map(|r|r.data.len()).sum::<usize>()+data.len()>MAX_CACHE {entries.pop_front();}
            let generation=self.next_generation.fetch_add(1,Ordering::Relaxed)+1;
            entries.push_back(Entry{track_id:track.id,generation,status:"queued".into(),selected:"source".into(),manual:false,checked:0,
                variants:vec![Ready{kind:"source".into(),quality:crate::audio_quality::inspect(&data),provider:track.origin.as_ref().map(|o|o.reference.provider.key()).unwrap_or("soundcloud").into(),data:data.clone(),analysis}]});
            Some(generation)
    }
    fn is_search(&self,id:u64,generation:u64)->bool{self.entries.lock().unwrap_or_else(|e|e.into_inner()).iter().any(|e|e.track_id==id&&e.generation==generation)}
    fn start_search(&self,app:tauri::AppHandle,track:TrackDto,data:Arc<Vec<u8>>,analysis:fx::Analysis,retry:bool) {
        if app.state::<AppState>().config.get().ui["qualitySearchEnabled"]==false{return;}
        let generation=self.begin(&track,data,analysis,retry);
        self.emit(&app,track.id);
        let Some(generation)=generation else{return;};
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(350)).await;
            let state=app.state::<AppState>();
            let work=async {
                let _permit=SEARCH.acquire().await.map_err(|_|crate::error::AppError::Other("Поиск отменён".into()))?;
                if !state.quality.is_search(track.id,generation){return Err(crate::error::AppError::NotFound);}
                let source=state.quality.ready(track.id,"source").ok_or(crate::error::AppError::NotFound)?;
                state.quality.set_status(&app,track.id,generation,"searching");
                search(&app,&state,&track,source.data,false,generation).await
            };
            // The deadline includes waiting for the search slot. Old songs must
            // not occupy the slot after the user has selected another recording.
            let monitor=async {loop{tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                if app.state::<Arc<crate::player::Player>>().current().map(|t|t.id)!=Some(track.id)||!state.quality.is_search(track.id,generation){break;}
            }};
            let result:crate::error::AppResult<()> = tokio::select!{
                result=work=>result,
                _=monitor=>Err(crate::error::AppError::Other("Поиск отменён".into()))
            };
            let status=state.quality.status(track.id);
            let final_status=if status.variants.len()>1 {"ready"}else{match result {Ok(())=>"none",_=>"error"}};
            state.quality.set_status(&app,track.id,generation,final_status);
        });
    }
    fn update_status(&self,id:u64,generation:u64,status:&str)->bool{
        let mut entries=self.entries.lock().unwrap_or_else(|e|e.into_inner());
        if let Some(e)=entries.iter_mut().find(|e|e.track_id==id&&e.generation==generation){e.status=status.into();true}else{false}
    }
    fn set_status(&self,app:&tauri::AppHandle,id:u64,generation:u64,status:&str){
        if self.update_status(id,generation,status){self.emit(app,id);}
    }
    fn add(&self,app:&tauri::AppHandle,id:u64,generation:u64,ready:Ready){
        let mut entries=self.entries.lock().unwrap_or_else(|e|e.into_inner());
        if !entries.iter().any(|e|e.track_id==id&&e.generation==generation){return;}
        let used=entries.iter().flat_map(|e|&e.variants).map(|r|r.data.len()).sum::<usize>();
        let replaced=entries.iter().find(|e|e.track_id==id).and_then(|e|e.variants.iter().find(|v|v.kind==ready.kind)).map_or(0,|v|v.data.len());
        if used.saturating_sub(replaced)+ready.data.len()>MAX_CACHE{return;}
        if let Some(e)=entries.iter_mut().find(|e|e.track_id==id){
            if e.variants.iter().any(|old|old.provider==ready.provider&&old.quality==ready.quality){return;}
            if let Some(old)=e.variants.iter().find(|r|r.kind==ready.kind){if !ready.quality.as_ref().is_some_and(|q|crate::quality_match::better(q,old.quality.as_ref())){return;}}
            e.variants.retain(|v|v.kind!=ready.kind);e.variants.push(ready);
        }
        drop(entries);self.emit(app,id);self.auto_upgrade(app,id,false);
    }
}
fn metadata_matches(want:&TrackDto,t:&TrackDto)->bool {
    {
        let strip=|title:&str|{for sep in [" - "," — "," – "]{if let Some((left,right))=title.split_once(sep){let artists=[want.artist.as_str(),t.artist.as_str()];let matches=|part:&str|artists.iter().any(|a|crate::api::genius::normalize(a)==crate::api::genius::normalize(part));if matches(left){return right.to_owned();}if matches(right){return left.to_owned();}}}title.to_owned()};
        want.duration_ms.abs_diff(t.duration_ms)<=6000&&crate::dedupe::same_song_strict(&crate::dedupe::key_parts(&strip(&want.title),&want.artist,&want.artist),&crate::dedupe::key_parts(&strip(&t.title),&t.artist,&t.artist))
    }
}
fn candidate_matches(want:&TrackDto,t:&crate::catalog_core::Track)->bool{metadata_matches(want,&TrackDto::from(t))}
fn source_metadata_matches(a:&TrackDto,b:&TrackDto)->bool{
    let norm=crate::api::genius::normalize;
    let credit=|track:&TrackDto,artist:&str|!artist.trim().is_empty()&&[" - "," — "," – "].iter().any(|sep|track.title.split_once(*sep).is_some_and(|(left,right)|norm(left)==norm(artist)||norm(right)==norm(artist)));
    metadata_matches(a,b)&&(!a.artist.trim().is_empty()&&norm(&a.artist)==norm(&b.artist)||credit(a,&b.artist)||credit(b,&a.artist))
}
async fn verified(bytes:Vec<u8>,reference:&[u16],base:Option<&Quality>,provider:&str)->Option<Ready>{
    if bytes.len()>MAX_FILE{return None;}
    let quality=crate::audio_quality::inspect(&bytes)?;
    if !Mode::High.satisfied(Some(&quality))||!crate::quality_match::better(&quality,base){return None;}
    let fingerprint=reference.to_vec();let data=Arc::new(bytes);let probe=data.clone();
    let analysis=tauri::async_runtime::spawn_blocking(move||{let _budget=crate::background_work::wait()?;let _priority=crate::background_work::LowPriority::new();crate::fingerprint::compute(&probe)
        .filter(|fp|crate::quality_match::timeline_match(&fingerprint,fp)).map(|_|fx::analyse(&probe))}).await.ok()??;
    Some(Ready{kind:if quality.lossless{"lossless"}else{"high"}.into(),quality:Some(quality),provider:provider.into(),data,analysis})
}
async fn candidate_audio(state:&AppState,track:&TrackDto,mode:&str)->crate::error::AppResult<Vec<u8>>{
    if crate::catalog_core::is_external(track.id){
        let saved=state.db.catalog_track(track.id).await?.ok_or(crate::error::AppError::NotFound)?;
        let (fresh,url)=if saved.source.provider==crate::catalog_core::Provider::Yandex{state.yandex.resolve_mode_background(&saved.source,mode).await?}else{crate::catalog::resolve(state,track.id).await?};
        if !metadata_matches(track,&TrackDto::from(&fresh)){return Err(crate::error::AppError::NotFound);}
        let url=if mode=="best"&&fresh.capabilities.download_original&&fresh.source.provider==crate::catalog_core::Provider::Audius{crate::audius_catalog::original_url(&url)?}else{url};
        state.http().get_bytes_limited(&url,crate::net::Profile::PublicMedia,MAX_FILE).await
    }else{
        let sc=state.sc()?;let full=sc.track(track.id).await?;
        if !metadata_matches(track,&TrackDto::from(&full)){return Err(crate::error::AppError::NotFound);}
        if mode=="best"&&full.downloadable&&full.has_downloads_left!=Some(false){return sc.download_original(&full).await;}
        if mode=="stream"{sc.download_audio(&full).await}else{sc.download_best_audio(&full).await}
    }
}
fn provider_of(t:&TrackDto)->&str{t.origin.as_ref().map(|o|o.reference.provider.key()).unwrap_or("soundcloud")}
async fn prepare_candidate(app:&tauri::AppHandle,state:&AppState,want:&TrackDto,reference:&[u16],base:Option<&Quality>,candidate:TrackDto,mode:String,background:bool,generation:u64)->crate::error::AppResult<bool>{
    let bytes=tokio::time::timeout(std::time::Duration::from_secs(45),candidate_audio(state,&candidate,&mode)).await.map_err(|_|crate::error::AppError::Network("Источник не ответил вовремя".into()))??;
    if bytes.len()>MAX_FILE{return Ok(false);}let Some(quality)=crate::audio_quality::inspect(&bytes)else{return Ok(false);};
    if background&&(!Mode::High.satisfied(Some(&quality))||!crate::quality_match::better(&quality,base)){return Ok(false);}
    if !background&&candidate.id==want.id&&base==Some(&quality){return Ok(false);}
    wait_quality_idle(app,state,want.id,generation).await?;
    let fingerprint=reference.to_vec();let data=Arc::new(bytes);let probe=data.clone();
    let checked=tauri::async_runtime::spawn_blocking(move||{let _budget=crate::background_work::wait()?;let _priority=crate::background_work::LowPriority::new();let valid=crate::fingerprint::compute(&probe).is_some_and(|fp|crate::quality_match::timeline_match(&fingerprint,&fp));Some(valid.then(||fx::analyse(&probe)))}).await.ok().flatten()
        .ok_or_else(||crate::error::AppError::Other("Сверка записи отложена из-за нагрузки".into()))?;
    if !background&&!state.quality.is_search(want.id,generation){return Err(crate::error::AppError::NotFound);}
    if let Some(e)=state.quality.entries.lock().unwrap_or_else(|e|e.into_inner()).iter_mut().find(|e|e.track_id==want.id&&e.generation==generation){e.checked+=1;}
    tracing::info!(track=want.id,candidate=candidate.id,provider=provider_of(&candidate),verified=checked.is_some(),codec=%quality.codec,"quality recording verification");
    let Some(analysis)=checked else{return Ok(false);};
    if crate::quality_match::better(&quality,base){crate::library_quality::save(app,state,crate::library_quality::Verified{track_id:want.id,candidate_id:candidate.id,quality:quality.clone(),provider:provider_of(&candidate).into()}).await?;}
    if !background{state.quality.add(app,want.id,generation,Ready{kind:format!("{}:{}:{}",provider_of(&candidate),candidate.id,mode),quality:Some(quality),provider:provider_of(&candidate).into(),data,analysis});}Ok(true)
}
async fn search(app:&tauri::AppHandle,state:&AppState,want:&TrackDto,reference:Arc<Vec<u8>>,background:bool,generation:u64)->crate::error::AppResult<()> {
    if !(35_000..=900_000).contains(&want.duration_ms){return Ok(());}
    let base_quality=crate::audio_quality::inspect(&reference);if background&&base_quality.as_ref().is_some_and(|q|q.lossless){return Ok(());}
    wait_quality_idle(app,state,want.id,generation).await?;
    let ref_audio=reference.clone();let ref_fp=tauri::async_runtime::spawn_blocking(move||{let _budget=crate::background_work::wait()?;let _priority=crate::background_work::LowPriority::new();crate::fingerprint::compute(&ref_audio)}).await.ok().flatten();
    let Some(ref_fp)=ref_fp else{return Err(crate::error::AppError::Other("Анализ записи отложен или недоступен".into()));};
    let mut candidates:Vec<(TrackDto,String)>=Vec::new();let mut seen=HashSet::new();
    macro_rules! add{($track:expr,$mode:expr)=>{{let track:TrackDto=$track;let mode:&str=$mode;if metadata_matches(want,&track)&&seen.insert((track.id,mode.to_owned())){candidates.push((track,mode.into()));}}};}
    let yandex=want.origin.as_ref().is_some_and(|o|o.reference.provider==crate::catalog_core::Provider::Yandex);
    if yandex&&!background{add!(want.clone(),"stream");add!(want.clone(),"high");}
    if let Some((ids,_))=state.db.kv_get::<Vec<u64>>(&format!("recording:candidates:{}",want.id)).await?{for id in ids.into_iter().filter(|id|*id!=want.id).take(8){if let Some(t)=state.db.track_dto(id).await?{let mode=if t.origin.is_none(){"stream"}else{"best"};add!(t,mode);}}}
    if yandex{add!(want.clone(),"best");}
    if let Some(saved)=crate::library_quality::get(state,want.id).await{if let Some(t)=state.db.track_dto(saved.candidate_id).await?{add!(t,"best");}}
    if !crate::catalog_core::is_external(want.id)&&!crate::local::is_local(want.id){add!(want.clone(),"best");}
    let mut failed=false;let mut searched=false;let mut checked=0;
    // Verify each discovery batch before issuing the broader fallback query.
    // A slow second query must not delay an already available exact match.
    for phase in 0..3{
        if phase>0{
            if !background{let status=state.quality.status(want.id);let providers:HashSet<_>=status.variants.iter().map(|v|v.provider.as_str()).collect();if providers.len()>1&&status.variants.iter().any(|v|v.quality.as_ref().is_some_and(|q|q.lossless)){return Ok(());}}
            let query=if phase==1{format!("{} {}",want.artist,want.title)}else{want.title.clone()};
                let sc=state.sc().ok();let sc_available=sc.is_some();let (external,sc_result)=futures::join!(tokio::time::timeout(std::time::Duration::from_secs(18),crate::catalog::search_with_health(state,&query,0)),async{if let Some(sc)=sc{tokio::time::timeout(std::time::Duration::from_secs(8),sc.search_tracks(&query,0)).await.ok().and_then(Result::ok)}else{None}});
                if let Ok(Ok((tracks,_,partial_failure)))=external{searched=true;failed|=partial_failure;for t in tracks.into_iter().take(40){add!(t,"best");}}else{failed=true;}
                if let Some((tracks,_))=sc_result{searched=true;let bounded:Vec<_>=tracks.into_iter().take(25).collect();let _=state.db.upsert_tracks(bounded.clone()).await;for t in bounded{add!(TrackDto::from(&t),"stream");}}else if sc_available{failed=true;}
            candidates=fair_order(candidates,|t|provider_of(&t.0).into());
            let sources:Vec<_>=std::iter::once(want.clone()).chain(candidates.iter().map(|(t,_)|t.clone()).filter(|t|source_metadata_matches(want,t))).collect();
            remember_recordings(state,&sources).await?;
            let _=app.emit("recording:sources",vec![sources]);
        }
        for (candidate,mode) in std::mem::take(&mut candidates){
            checked+=1;
            if background{if !crate::library_quality::can_scan(app){return Err(crate::error::AppError::Other("Проверка отложена".into()));}}else if !state.quality.is_search(want.id,generation){return Ok(());}
            match prepare_candidate(app,state,want,&ref_fp,base_quality.as_ref(),candidate,mode,background,generation).await{Ok(true) if background=>return Ok(()),Err(e)=>failed|=!e.is_track_specific(),_=>{}}
        }
    }
    search_outcome(searched,failed,checked)
}
fn search_outcome(searched:bool,failed:bool,checked:usize)->crate::error::AppResult<()>{
    if failed||!searched&&checked==0{Err(crate::error::AppError::Network("Часть источников пока недоступна".into()))}else{Ok(())}
}

/// Alternate available providers before spending the download budget.
fn fair_order<T>(items:Vec<T>,key:impl Fn(&T)->String)->Vec<T> {
    let mut groups=std::collections::BTreeMap::<String,VecDeque<T>>::new();
    for item in items {groups.entry(key(&item)).or_default().push_back(item);}
    let mut out=Vec::new();
    loop {let before=out.len();for group in groups.values_mut(){if let Some(item)=group.pop_front(){out.push(item);}}if out.len()==before{break;}}
    out
}

#[tauri::command]
pub fn quality_get(state:tauri::State<'_,AppState>,player:tauri::State<'_,Arc<crate::player::Player>>)->Status {
    state.quality.status(player.current().map_or(0,|t|t.id))
}
#[tauri::command]
pub fn quality_retry(app:tauri::AppHandle,state:tauri::State<'_,AppState>,player:tauri::State<'_,Arc<crate::player::Player>>,track_id:u64)->Result<(),crate::error::AppError>{
    let track=player.current().filter(|t|t.id==track_id).ok_or(crate::error::AppError::NotFound)?;
    let source=state.quality.ready(track_id,"source").ok_or_else(||crate::error::AppError::Other("Исходный поток ещё не готов для проверки качества".into()))?;
    state.quality.start_search(app,track,source.data,source.analysis,true);Ok(())
}
#[tauri::command]
pub fn quality_select(state:tauri::State<'_,AppState>,player:tauri::State<'_,Arc<crate::player::Player>>,track_id:u64,kind:String)->Result<(),crate::error::AppError> {
    let _selection=state.quality.selection.lock().unwrap_or_else(|e|e.into_inner());
    let ready=state.quality.ready(track_id,&kind).ok_or_else(||crate::error::AppError::Other("Вариант качества ещё не подготовлен".into()))?;
    player.switch_quality(track_id,ready)?;
    if let Some(e)=state.quality.entries.lock().unwrap_or_else(|e|e.into_inner()).iter_mut().find(|e|e.track_id==track_id){e.manual=true;}
    Ok(())
}

#[cfg(test)]mod tests {
    use super::*;
    #[test]fn unavailable_sources_are_not_cached_as_a_successful_negative_search(){
        assert!(search_outcome(true,false,0).is_ok(),"an empty successful catalog response is a valid negative result");
        assert!(search_outcome(true,true,2).is_err(),"a partial failure must remain retryable");
        assert!(search_outcome(false,false,0).is_err(),"no completed query is not evidence that no variant exists");
    }
    #[test]fn a_failed_search_can_restart_and_its_old_completion_is_ignored(){
        let track:TrackDto=serde_json::from_value(serde_json::json!({"id":7,"title":"Track","artist":"Artist","user_id":1,"duration_ms":180000,"artwork_url":null,"permalink_url":null,"genre":null})).unwrap();
        let manager=Manager::default();let bytes=Arc::new(vec![1]);
        let old=manager.begin(&track,bytes.clone(),fx::Analysis::default(),false).unwrap();
        assert!(manager.begin(&track,bytes.clone(),fx::Analysis::default(),true).is_none(),"a second click must not duplicate a running job");
        assert!(manager.update_status(track.id,old,"error"));let old_snapshot=manager.status(track.id);
        let current=manager.begin(&track,bytes.clone(),fx::Analysis::default(),false).unwrap();
        assert_ne!(old,current);assert!(!manager.update_status(track.id,old,"none"));
        let current_snapshot=manager.status(track.id);assert_eq!(current_snapshot.status,"queued");assert!(current_snapshot.version>old_snapshot.version);
        manager.update_status(track.id,current,"none");
        assert!(manager.begin(&track,bytes.clone(),fx::Analysis::default(),false).is_none(),"a completed negative result should not restart on every play");
        assert!(manager.begin(&track,bytes,fx::Analysis::default(),true).is_some(),"manual retry must refresh a negative result");
    }
    #[test]fn source_labels_require_matching_artist_but_audio_candidates_remain_broad(){
        let make=|title:&str,artist:&str|serde_json::from_value::<TrackDto>(serde_json::json!({"id":1,"title":title,"artist":artist,"user_id":1,"duration_ms":180000,"artwork_url":null,"permalink_url":null,"genre":null})).unwrap();
        let a=make("Intro","Artist A");let b=make("Intro","Artist B");
        assert!(metadata_matches(&a,&b));assert!(!source_metadata_matches(&a,&b));
        assert!(source_metadata_matches(&make("Artist B - Intro","Uploader"),&b));
        assert!(!source_metadata_matches(&make("Artist B - Intro (Slowed)","Uploader"),&b));
    }
    #[test]fn a_busy_provider_cannot_exhaust_the_candidate_budget(){
        let mut input:Vec<_>=(0..40).map(|id|("a",id)).collect();input.extend((0..4).map(|id|("b",id)));
        let out:Vec<_>=fair_order(input,|x|x.0.into()).into_iter().take(MAX_CANDIDATES).collect();
        assert_eq!(out.iter().filter(|x|x.0=="b").count(),4);
        assert_eq!(&out[..4],&[("a",0),("b",0),("a",1),("b",1)]);
    }
    #[test]fn ordinary_start_and_recording_versions_are_preserved(){
        use crate::audio_quality::Mode;assert_eq!(Mode::startup(&serde_json::json!({"audioQuality":"lossless","qualityStart":"instant"})),Mode::Stream);assert_eq!(Mode::startup(&serde_json::json!({"audioQuality":"lossless","qualityStart":"wait"})),Mode::Lossless);
        let make=|id,title:&str,artist:&str|serde_json::from_value::<TrackDto>(serde_json::json!({"id":id,"title":title,"artist":artist,"user_id":1,"duration_ms":180000,"artwork_url":null,"permalink_url":null,"genre":null})).unwrap();
        let sc=make(1,"Лепестками слёз - Dan Balan","Uploader");let yx=make(2,"Лепестками слёз","Dan Balan");assert!(metadata_matches(&sc,&yx));assert!(!metadata_matches(&sc,&make(3,"Лепестками слёз (Slowed)","Dan Balan")));assert!(!metadata_matches(&sc,&make(4,"Лепестками слёз (Cover)","Dan Balan")));
    }
    fn ready(kind:&str,lossless:bool,bitrate:u32)->Ready {Ready{kind:kind.into(),quality:Some(Quality{codec:if lossless{"FLAC"}else{"MP3"}.into(),lossless,bitrate_kbps:(!lossless).then_some(bitrate),sample_rate:44100,bit_depth:lossless.then_some(16)}),provider:"audius".into(),data:Arc::new(vec![1]),analysis:fx::Analysis::default()}}
    #[test]fn prepared_variants_respect_preference_and_keep_source_available(){
        let manager=Manager::default();manager.entries.lock().unwrap().push_back(Entry{track_id:1,generation:0,status:"ready".into(),selected:"source".into(),manual:false,checked:2,variants:vec![ready("source",false,128),ready("high",false,320),ready("lossless",true,0)]});
        assert!(manager.preferred(1,Mode::Stream).is_none());
        assert_eq!(manager.preferred(1,Mode::Best).unwrap().kind,"lossless");
        assert_eq!(manager.preferred(1,Mode::Lossless).unwrap().kind,"lossless");
        assert_eq!(manager.ready(1,"source").unwrap().quality.unwrap().bitrate_kbps,Some(128));
        assert!(manager.ready(2,"lossless").is_none());assert_eq!(manager.status(2).status,"unavailable");
    }
    #[test]fn auto_upgrade_chooses_the_highest_verified_quality_and_never_downgrades(){
        let manager=Manager::default();manager.entries.lock().unwrap().push_back(Entry{track_id:1,generation:0,status:"ready".into(),selected:"source".into(),manual:false,checked:2,variants:vec![ready("source",false,128),ready("high",false,320),ready("lossless",true,0)]});
        assert_eq!(manager.auto_ready(1).unwrap().kind,"lossless");
        manager.entries.lock().unwrap()[0].selected="lossless".into();assert!(manager.auto_ready(1).is_none());
        assert!(manager.auto_ready(2).is_none());
    }
    #[test]fn automatic_arrivals_do_not_override_a_manual_quality_choice(){
        let manager=Manager::default();manager.entries.lock().unwrap().push_back(Entry{track_id:1,generation:0,status:"ready".into(),selected:"source".into(),manual:true,checked:1,variants:vec![ready("source",false,128),ready("lossless",true,0)]});
        assert!(manager.auto_ready(1).is_none());manager.entries.lock().unwrap()[0].manual=false;
        assert_eq!(manager.auto_ready(1).unwrap().kind,"lossless");
    }
}

/// Library discovery reads catalog metadata and offers only. Whole-file fingerprints
/// are checked when the song is played, before an alternative becomes switchable.
pub async fn check_liked(app:&tauri::AppHandle,state:&AppState,track:TrackDto)->crate::error::AppResult<()> {
    if !crate::library_quality::can_scan(app){return Err(crate::error::AppError::Other("Проверка отложена".into()));}
    if !(35_000..=900_000).contains(&track.duration_ms){return Ok(());}
    let work=async {
        let query=if [" - "," — "," – "].iter().any(|sep|track.title.contains(*sep)){track.title.clone()}else{format!("{} {}",track.artist,track.title)};
        let provider=if state.yandex.connected(){"yandex"}else{"all"};
        let (candidates,_)=crate::catalog::search_for(state,&query,0,provider).await?;
        let mut sources=vec![track.clone()];sources.extend(candidates.into_iter().filter(|t|t.id!=track.id&&source_metadata_matches(&track,t)).take(7));
        remember_recordings(state,&sources).await?;
        let ids=sources.iter().filter(|t|provider_of(t)=="yandex").take(3).map(|t|t.id).collect();
        let offers=crate::yandex_catalog::quality_offers(state,ids).await?;
        if !offers.is_empty(){let _=app.emit("quality:offers",offers);}
        if sources.len()>1{let _=app.emit("recording:sources",vec![sources]);}
        Ok(())
    };
    tokio::pin!(work);let deadline=tokio::time::sleep(std::time::Duration::from_secs(45));tokio::pin!(deadline);
    loop{tokio::select!{result=&mut work=>return result,_=&mut deadline=>return Err(crate::error::AppError::Network("Проверка отложена: источник не ответил вовремя".into())),_=tokio::time::sleep(std::time::Duration::from_millis(500))=>{if !crate::library_quality::can_scan(app){return Err(crate::error::AppError::Other("Проверка отложена до завершения загрузки".into()));}}}}
}

#[tauri::command]
pub async fn recording_sources_link(state:tauri::State<'_,AppState>,groups:Vec<Vec<u64>>)->crate::error::AppResult<()>{
    if groups.len()>128||groups.iter().any(|g|g.len()>8){return Err(crate::error::AppError::NotFound);}
    for group in groups{let mut valid=Vec::new();for id in group{if let Some(t)=state.db.track_dto(id).await?{valid.push(t);}}remember_recordings(&state,&valid).await?;}
    Ok(())
}

pub async fn remember_recordings(state:&AppState,tracks:&[TrackDto])->crate::error::AppResult<()> {
    for t in tracks.iter().take(128){
        let matches:Vec<_>=tracks.iter().filter(|other|other.id!=t.id&&provider_of(other)!=provider_of(t)&&source_metadata_matches(t,other)).map(|other|other.id).take(7).collect();
        if matches.is_empty(){continue;}
        let key=format!("recording:candidates:{}",t.id);
        let mut ids=state.db.kv_get::<Vec<u64>>(&key).await?.map(|(ids,_)|ids).unwrap_or_default();
        let before=ids.clone();ids.extend(matches);ids.retain(|id|*id!=t.id);ids.sort_unstable();ids.dedup();ids.truncate(7);ids.insert(0,t.id);
        if ids!=before{state.db.kv_put(&key,&ids).await?;}
    }
    Ok(())
}

pub async fn remember_verified_pair(state:&AppState,a:u64,b:u64)->crate::error::AppResult<()>{
    if a==b{return Ok(());}
    for (id,other) in [(a,b),(b,a)]{
        let key=format!("recording:candidates:{id}");
        let mut ids=state.db.kv_get::<Vec<u64>>(&key).await?.map(|(v,_)|v).unwrap_or_default();
        ids.retain(|v|*v!=id&&*v!=other);ids.truncate(6);ids.insert(0,other);ids.insert(0,id);state.db.kv_put(&key,&ids).await?;
    }
    Ok(())
}

#[tauri::command]
pub async fn recording_sources_get(state:tauri::State<'_,AppState>,ids:Vec<u64>)->crate::error::AppResult<Vec<Vec<TrackDto>>>{
    if ids.len()>64{return Err(crate::error::AppError::NotFound);}
    let mut groups=Vec::new();
    for id in ids{
        let mut linked=state.db.kv_get::<Vec<u64>>(&format!("recording:candidates:{id}")).await?.map(|(ids,_)|ids).unwrap_or_default();
        if let Some(known)=crate::library_quality::get(&state,id).await{linked.push(known.candidate_id);}
        linked.retain(|other|*other!=id);linked.sort_unstable();linked.dedup();linked.insert(0,id);
        let mut tracks=Vec::new();for candidate in linked.into_iter().take(8){if let Some(t)=state.db.track_dto(candidate).await?{tracks.push(t);}}
        if tracks.len()>1{groups.push(tracks);}
    }
    Ok(groups)
}
