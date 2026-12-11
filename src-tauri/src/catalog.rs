//! Public provider boundary. Source IDs never reach SoundCloud write/stream APIs.
use crate::{state::AppState,error::{AppError,AppResult},models::TrackDto};
pub async fn search(state:&AppState,query:&str,offset:u32)->AppResult<(Vec<TrackDto>,bool)> {
    search_for(state,query,offset,"all").await
}
pub async fn search_for(state:&AppState,query:&str,offset:u32,provider:&str)->AppResult<(Vec<TrackDto>,bool)> {
    let http=state.http();
    let a=async {if provider=="archive" {return Ok((vec![],false));}tokio::time::timeout(std::time::Duration::from_secs(8),crate::audius_catalog::search(&http,query,offset)).await.map_err(|_|AppError::Network("Audius не ответил за 8 секунд".into()))?};
    let b=async {if provider=="audius" {return Ok((vec![],false));}tokio::time::timeout(std::time::Duration::from_secs(8),crate::archive_catalog::search(&http,query,offset)).await.map_err(|_|AppError::Network("Internet Archive не ответил за 8 секунд".into()))?};
    let (a,b)=futures::join!(a,b);
    let (mut tracks,more)=match provider {"audius"=>a?,"archive"=>b?,_=>{
        if a.is_err()&&b.is_err(){return Err(a.unwrap_err());}
        let (mut a,ma)=a.unwrap_or_default();let (b,mb)=b.unwrap_or_default();
        for (i,t) in b.into_iter().enumerate(){a.insert(((i+1)*3).min(a.len()),t);} (a,ma||mb)
    }};
    state.db.catalog_put(tracks.clone()).await?;
    let mut out=Vec::new();
    for track in tracks.drain(..) {out.push(state.db.track_dto(track.id).await?.unwrap_or_else(||TrackDto::from(&track)));}
    Ok((out,more))
}
pub async fn resolve(state:&AppState,id:u64)->AppResult<(crate::catalog_core::Track,String)> {
    let saved=state.db.catalog_track(id).await?.ok_or_else(||AppError::NotFound)?;
    let (track,url)=resolve_source(state,&saved.source).await?;
    state.db.catalog_put(vec![track.clone()]).await?;
    Ok((track,url))
}
pub async fn audio(state:&AppState,id:u64,download:bool)->AppResult<(TrackDto,Vec<u8>)> {
    audio_progress(state,id,download,None).await
}
pub async fn audio_progress(state:&AppState,id:u64,download:bool,progress:Option<&tokio::sync::watch::Sender<crate::download_parts::Progress>>)->AppResult<(TrackDto,Vec<u8>)> {
    let (track,stream)=resolve(state,id).await?;
    if download && !track.capabilities.download_original {return Err(AppError::UnsupportedStream("Автор разрешил только прослушивание этого трека; скачивание недоступно".into()));}
    let best=download || state.config.get().ui["audioQuality"].as_str()==Some("best");
    let original=best && track.capabilities.download_original;
    let http=state.http();
    let original_url=match track.source.provider {crate::catalog_core::Provider::Audius=>format!("https://api.audius.co/v1/tracks/{}/download?app_name=SCDesk",track.source.id),crate::catalog_core::Provider::Archive=>stream.clone()};
    let mut bytes=if original {
        match http.get_bytes_progress(&original_url,crate::net::Profile::Media,None,|bytes,total|{
            if let Some(tx)=progress {let _=tx.send(crate::download_parts::Progress{completed:bytes as usize,total:total.unwrap_or(0) as usize,bytes});}
        }).await {
            Ok(bytes)=>bytes,
            Err(e) if !download =>{tracing::debug!(kind=e.kind(),track=id,"original unavailable, using public stream");http.get_bytes(&stream,crate::net::Profile::Media,None).await?},
            Err(e)=>return Err(e),
        }
    } else {http.get_bytes(&stream,crate::net::Profile::Media,None).await?};
    if original {
        let shared=std::sync::Arc::new(bytes);let probe=shared.clone();
        let supported=tauri::async_runtime::spawn_blocking(move||crate::player::decode::open(probe).is_ok()).await.unwrap_or(false);
        bytes=std::sync::Arc::try_unwrap(shared).unwrap_or_else(|s|(*s).clone());
        if !supported {
            if download {return Err(AppError::UnsupportedStream("Формат оригинала не поддерживается плеером".into()));}
            bytes=http.get_bytes(&stream,crate::net::Profile::Media,None).await?;
        }
    }
    let mut dto=TrackDto::from(&track);
    dto.quality=crate::audio_quality::inspect(&bytes);
    state.db.audio_quality_set(id,dto.quality.clone()).await?;
    Ok((dto,bytes))
}

pub async fn restore_hint(state:&AppState,track:&TrackDto)->AppResult<()> {
    if state.db.catalog_track(track.id).await?.is_some(){return Ok(());}
    let origin=track.origin.as_ref().ok_or(AppError::NotFound)?;
    if origin.reference.track_id()!=track.id {return Err(AppError::Config("Идентификатор трека не совпадает с источником".into()));}
    let (full,_)=resolve_source(state,&origin.reference).await?;
    state.db.catalog_put(vec![full]).await
}
async fn resolve_source(state:&AppState,source:&crate::catalog_core::SourceRef)->AppResult<(crate::catalog_core::Track,String)> {
    match source.provider {crate::catalog_core::Provider::Audius=>crate::audius_catalog::resolve(&state.http(),source).await,
        crate::catalog_core::Provider::Archive=>crate::archive_catalog::resolve(&state.http(),source).await}
}
