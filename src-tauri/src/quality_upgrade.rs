//! Prepared variants of the same recording. Searching never replaces playing audio.
use std::{collections::{HashSet,VecDeque},sync::{Arc,Mutex}};
use serde::Serialize;
use tauri::{Emitter,Manager as _};
use crate::{audio_quality::{Mode,Quality},models::TrackDto,player::fx,state::AppState};

const MAX_FILE:usize=128*1024*1024;
const MAX_CACHE:usize=192*1024*1024;
const MAX_CANDIDATES:usize=24;
static SEARCH:tokio::sync::Semaphore=tokio::sync::Semaphore::const_new(1);
#[derive(Clone)]
pub struct Ready {pub kind:String,pub quality:Option<Quality>,pub provider:String,pub data:Arc<Vec<u8>>,pub analysis:fx::Analysis}
#[derive(Clone,Serialize)]
pub struct Variant {pub kind:String,pub quality:Option<Quality>,pub provider:String}
#[derive(Clone,Serialize)]
pub struct Status {pub track_id:u64,pub status:String,pub selected:String,pub variants:Vec<Variant>,pub checked:usize}
struct Entry {track_id:u64,status:String,selected:String,variants:Vec<Ready>,checked:usize}
#[derive(Default)]
pub struct Manager {entries:Mutex<VecDeque<Entry>>}
impl Manager {
    pub fn status(&self,id:u64)->Status {
        self.entries.lock().unwrap_or_else(|e|e.into_inner()).iter().find(|e|e.track_id==id).map(|e|Status{
            track_id:id,status:e.status.clone(),selected:e.selected.clone(),checked:e.checked,
            variants:e.variants.iter().map(|r|Variant{kind:r.kind.clone(),quality:r.quality.clone(),provider:r.provider.clone()}).collect(),
        }).unwrap_or(Status{track_id:id,status:"unavailable".into(),selected:"source".into(),variants:vec![],checked:0})
    }
    fn emit(&self,app:&tauri::AppHandle,id:u64){let _=app.emit("player:quality",self.status(id));}
    pub fn ready(&self,id:u64,kind:&str)->Option<Ready> {
        self.entries.lock().unwrap_or_else(|e|e.into_inner()).iter().find(|e|e.track_id==id)?.variants.iter().find(|v|v.kind==kind).cloned()
    }
    pub fn select(&self,app:&tauri::AppHandle,id:u64,kind:&str) {
        if let Some(e)=self.entries.lock().unwrap_or_else(|e|e.into_inner()).iter_mut().find(|e|e.track_id==id){e.selected=kind.into();}
        self.emit(app,id);
    }
    pub fn preferred(&self,id:u64,mode:Mode)->Option<Ready> {
        let entries=self.entries.lock().unwrap_or_else(|e|e.into_inner());let e=entries.iter().find(|e|e.track_id==id)?;
        if e.selected!="source" {return e.variants.iter().find(|v|v.kind==e.selected).cloned();}
        if mode==Mode::Stream{return None;}
        e.variants.iter().filter(|v|v.quality.as_ref().is_some_and(|q|mode.satisfied(Some(q))))
            .max_by_key(|v|v.quality.as_ref().map(crate::quality_match::rank)).cloned()
    }
    pub fn start(&self,app:tauri::AppHandle,track:TrackDto,data:Arc<Vec<u8>>,analysis:fx::Analysis) {
        {
            let mut entries=self.entries.lock().unwrap_or_else(|e|e.into_inner());
            if entries.iter().any(|e|e.track_id==track.id){drop(entries);self.emit(&app,track.id);return;}
            // Huge mixes are playable, but are not duplicated by this cache.
            if data.len()>MAX_FILE {return;}
            while entries.len()>=3 || entries.iter().flat_map(|e|&e.variants).map(|r|r.data.len()).sum::<usize>()+data.len()>MAX_CACHE {entries.pop_front();}
            entries.push_back(Entry{track_id:track.id,status:"queued".into(),selected:"source".into(),checked:0,
                variants:vec![Ready{kind:"source".into(),quality:crate::audio_quality::inspect(&data),provider:track.origin.as_ref().map(|o|o.reference.provider.key()).unwrap_or("soundcloud").into(),data:data.clone(),analysis}]});
        }
        self.emit(&app,track.id);
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(350)).await;
            let Ok(_permit)=SEARCH.acquire().await else{return;};
            let state=app.state::<AppState>();
            let Some(source)=state.quality.ready(track.id,"source") else{return;};
            state.quality.set_status(&app,track.id,"searching");
            let result=tokio::time::timeout(std::time::Duration::from_secs((track.duration_ms/1000).clamp(90,240)),search(&app,&state,&track,source.data,false)).await;
            let status=state.quality.status(track.id);
            let final_status=if status.variants.len()>1 {"ready"}else{match result {Ok(Ok(()))=>"none",_=>"error"}};
            state.quality.set_status(&app,track.id,final_status);
        });
    }
    fn set_status(&self,app:&tauri::AppHandle,id:u64,status:&str){
        if let Some(e)=self.entries.lock().unwrap_or_else(|e|e.into_inner()).iter_mut().find(|e|e.track_id==id){e.status=status.into();}
        self.emit(app,id);
    }
    fn add(&self,app:&tauri::AppHandle,id:u64,ready:Ready){
        let mut entries=self.entries.lock().unwrap_or_else(|e|e.into_inner());
        let used=entries.iter().flat_map(|e|&e.variants).map(|r|r.data.len()).sum::<usize>();
        let replaced=entries.iter().find(|e|e.track_id==id).and_then(|e|e.variants.iter().find(|v|v.kind==ready.kind)).map_or(0,|v|v.data.len());
        if used.saturating_sub(replaced)+ready.data.len()>MAX_CACHE{return;}
        if let Some(e)=entries.iter_mut().find(|e|e.track_id==id){
            if e.variants.iter().any(|old|old.provider==ready.provider&&old.quality==ready.quality){return;}
            if let Some(old)=e.variants.iter().find(|r|r.kind==ready.kind){if !ready.quality.as_ref().is_some_and(|q|crate::quality_match::better(q,old.quality.as_ref())){return;}}
            e.variants.retain(|v|v.kind!=ready.kind);e.variants.push(ready);
        }
        drop(entries);self.emit(app,id);
    }
}
fn metadata_matches(want:&TrackDto,t:&TrackDto)->bool {
    {
        let strip=|title:&str|{for sep in [" - "," — "," – "]{if let Some((left,right))=title.split_once(sep){let artists=[want.artist.as_str(),t.artist.as_str()];let matches=|part:&str|artists.iter().any(|a|crate::api::genius::normalize(a)==crate::api::genius::normalize(part));if matches(left){return right.to_owned();}if matches(right){return left.to_owned();}}}title.to_owned()};
        want.duration_ms.abs_diff(t.duration_ms)<=6000&&crate::dedupe::same_song_strict(&crate::dedupe::key_parts(&strip(&want.title),&want.artist,&want.artist),&crate::dedupe::key_parts(&strip(&t.title),&t.artist,&t.artist))
    }
}
fn candidate_matches(want:&TrackDto,t:&crate::catalog_core::Track)->bool{metadata_matches(want,&TrackDto::from(t))}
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
        let (fresh,url)=if saved.source.provider==crate::catalog_core::Provider::Yandex{state.yandex.resolve_mode(&saved.source,mode).await?}else{crate::catalog::resolve(state,track.id).await?};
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
async fn prepare_candidate(app:&tauri::AppHandle,state:&AppState,want:&TrackDto,reference:&[u16],base:Option<&Quality>,candidate:TrackDto,mode:String,background:bool)->crate::error::AppResult<bool>{
    let bytes=tokio::time::timeout(std::time::Duration::from_secs(45),candidate_audio(state,&candidate,&mode)).await.map_err(|_|crate::error::AppError::Network("Источник не ответил вовремя".into()))??;
    if bytes.len()>MAX_FILE{return Ok(false);}let Some(quality)=crate::audio_quality::inspect(&bytes)else{return Ok(false);};
    if background&&(!Mode::High.satisfied(Some(&quality))||!crate::quality_match::better(&quality,base)){return Ok(false);}
    if !background&&candidate.id==want.id&&base==Some(&quality){return Ok(false);}
    let fingerprint=reference.to_vec();let data=Arc::new(bytes);let probe=data.clone();
    let checked=tauri::async_runtime::spawn_blocking(move||{let _budget=crate::background_work::wait()?;let _priority=crate::background_work::LowPriority::new();let valid=crate::fingerprint::compute(&probe).is_some_and(|fp|crate::quality_match::timeline_match(&fingerprint,&fp));valid.then(||fx::analyse(&probe))}).await.ok().flatten();
    if let Some(e)=state.quality.entries.lock().unwrap_or_else(|e|e.into_inner()).iter_mut().find(|e|e.track_id==want.id){e.checked+=1;}
    tracing::info!(track=want.id,candidate=candidate.id,provider=provider_of(&candidate),verified=checked.is_some(),codec=%quality.codec,"quality recording verification");
    let Some(analysis)=checked else{return Ok(false);};
    if crate::quality_match::better(&quality,base){crate::library_quality::save(app,state,crate::library_quality::Verified{track_id:want.id,candidate_id:candidate.id,quality:quality.clone(),provider:provider_of(&candidate).into()}).await?;}
    if !background{state.quality.add(app,want.id,Ready{kind:format!("{}:{}:{}",provider_of(&candidate),candidate.id,mode),quality:Some(quality),provider:provider_of(&candidate).into(),data,analysis});}Ok(true)
}
async fn search(app:&tauri::AppHandle,state:&AppState,want:&TrackDto,reference:Arc<Vec<u8>>,background:bool)->crate::error::AppResult<()> {
    if !(35_000..=900_000).contains(&want.duration_ms){return Ok(());}
    let base_quality=crate::audio_quality::inspect(&reference);if background&&base_quality.as_ref().is_some_and(|q|q.lossless){return Ok(());}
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
    let mut failed=false;let mut searched=false;let mut checked=0;let budget=if background{4}else{MAX_CANDIDATES};
    for phase in 0..2{
        if phase==1{
            if !background{let status=state.quality.status(want.id);let providers:HashSet<_>=status.variants.iter().map(|v|v.provider.as_str()).collect();if providers.len()>1&&status.variants.iter().any(|v|v.quality.as_ref().is_some_and(|q|q.lossless)){return Ok(());}}
            for query in [format!("{} {}",want.artist,want.title),want.title.clone()]{
                let sc=state.sc().ok();let (external,sc_result)=futures::join!(tokio::time::timeout(std::time::Duration::from_secs(18),crate::catalog::search(state,&query,0)),async{if let Some(sc)=sc{tokio::time::timeout(std::time::Duration::from_secs(8),sc.search_tracks(&query,0)).await.ok().and_then(Result::ok)}else{None}});
                if let Ok(Ok((tracks,_)))=external{searched=true;for t in tracks.into_iter().take(100){add!(t,"best");}}
                if let Some((tracks,_))=sc_result{searched=true;let _=state.db.upsert_tracks(tracks.clone()).await;for t in tracks.iter().take(50){add!(TrackDto::from(t),"stream");}}
            }
            candidates=fair_order(candidates,|t|provider_of(&t.0).into());
        }
        for (candidate,mode) in std::mem::take(&mut candidates){
            if checked>=budget{break;}checked+=1;
            if background{if !crate::library_quality::idle(app){return Err(crate::error::AppError::Other("Проверка отложена".into()));}}else if state.quality.ready(want.id,"source").is_none(){return Ok(());}
            match prepare_candidate(app,state,want,&ref_fp,base_quality.as_ref(),candidate,mode,background).await{Ok(true) if background=>return Ok(()),Err(_)=>failed=true,_=>{}}
        }
        if checked>=budget{break;}
    }
    if background&&(failed||!searched&&checked==0){return Err(crate::error::AppError::Network("Часть источников пока недоступна".into()));}Ok(())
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
pub fn quality_select(state:tauri::State<'_,AppState>,player:tauri::State<'_,Arc<crate::player::Player>>,track_id:u64,kind:String)->Result<(),crate::error::AppError> {
    let ready=state.quality.ready(track_id,&kind).ok_or_else(||crate::error::AppError::Other("Вариант качества ещё не подготовлен".into()))?;
    player.switch_quality(track_id,ready)
}

#[cfg(test)]mod tests {
    use super::*;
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
        let manager=Manager::default();manager.entries.lock().unwrap().push_back(Entry{track_id:1,status:"ready".into(),selected:"source".into(),checked:2,variants:vec![ready("source",false,128),ready("high",false,320),ready("lossless",true,0)]});
        assert!(manager.preferred(1,Mode::Stream).is_none());
        assert_eq!(manager.preferred(1,Mode::Best).unwrap().kind,"lossless");
        assert_eq!(manager.preferred(1,Mode::Lossless).unwrap().kind,"lossless");
        assert_eq!(manager.ready(1,"source").unwrap().quality.unwrap().bitrate_kbps,Some(128));
        assert!(manager.ready(2,"lossless").is_none());assert_eq!(manager.status(2).status,"unavailable");
    }
}

/// The library worker has no player/cache mutation and never competes with foreground searches.
pub async fn check_liked(app:&tauri::AppHandle,state:&AppState,track:TrackDto)->crate::error::AppResult<()> {
    let _search=SEARCH.try_acquire().map_err(|_|crate::error::AppError::Other("Поиск занят".into()))?;

    if !crate::library_quality::idle(app){return Err(crate::error::AppError::Other("Проверка отложена".into()));}
    if !(35_000..=900_000).contains(&track.duration_ms){return Ok(());}
    let work=async {
    let bytes=if crate::catalog_core::is_external(track.id){crate::catalog::audio(state,track.id,false).await?.1}else{
        let sc=state.sc()?;let full=sc.track(track.id).await?;sc.download_best_audio(&full).await?
    };
    if bytes.len()>MAX_FILE{return Ok(());}
    let data=Arc::new(bytes);
    if let Some(q)=crate::audio_quality::inspect(&data){
        state.db.audio_quality_set(track.id,Some(q)).await?;
        if let Some(dto)=state.db.track_dto(track.id).await?{let _=app.emit("catalog:quality",dto);}
    }
    search(app,state,&track,data,true).await
    };
    tokio::pin!(work);let deadline=tokio::time::sleep(std::time::Duration::from_secs(120));tokio::pin!(deadline);
    loop{tokio::select!{result=&mut work=>return result,_=&mut deadline=>return Err(crate::error::AppError::Network("Проверка отложена: источник не ответил вовремя".into())),_=tokio::time::sleep(std::time::Duration::from_millis(500))=>{if !crate::library_quality::idle(app){return Err(crate::error::AppError::Other("Проверка отложена до паузы".into()));}}}}
}

#[tauri::command]
pub async fn recording_sources_link(state:tauri::State<'_,AppState>,groups:Vec<Vec<u64>>)->crate::error::AppResult<()>{
    if groups.len()>128||groups.iter().any(|g|g.len()>8){return Err(crate::error::AppError::NotFound);}
    for group in groups{let mut valid=Vec::new();for id in group{if state.db.track_dto(id).await?.is_some(){valid.push(id);}}for id in &valid{state.db.kv_put(&format!("recording:candidates:{id}"),&valid).await?;}}
    Ok(())
}
