use std::collections::{HashMap,HashSet};
use crate::{models::TrackDto,state::AppState,error::{AppResult,AppError}};
pub const SEED:&str="wave:catalog-seed";
pub async fn generate(state:&AppState,batch:usize,exclude:&HashSet<u64>,familiar:bool)->AppResult<Vec<TrackDto>> {
    if batch==0{return Ok(vec![]);}
    let excluded=crate::wave_preferences::excluded_tracks(&state.config.get().ui);
    let likes:Vec<_>=state.db.likes_page(0,300).await?.into_iter().filter(|t|!excluded.contains(&t.id)).collect();
    let seed=state.db.kv_get::<u64>(SEED).await?.and_then(|(id,_)|(id!=0).then_some(id));
    let seed_track=match seed {Some(id)=>state.db.track_dto(id).await?,None=>None};
    let references:Vec<_>=seed_track.iter().chain(likes.iter()).collect();
    if references.is_empty(){return Ok(vec![]);}
    let mut genres:HashMap<String,usize>=HashMap::new();
    for t in &references {if let Some(g)=t.genre.as_ref().filter(|g|!g.trim().is_empty()){*genres.entry(g.to_lowercase()).or_default()+=1;}}
    let mut genres:Vec<_>=genres.into_iter().collect();genres.sort_by_key(|(_,n)|std::cmp::Reverse(*n));
    let queries:Vec<String>=if let Some(t)=&seed_track {vec![t.genre.clone().unwrap_or_else(||t.artist.clone())]}
        else if genres.is_empty(){references.iter().take(2).map(|t|t.artist.clone()).collect()}
        else{genres.iter().take(2).map(|(g,_)|g.clone()).collect()};
    let mut candidates:HashMap<u64,TrackDto>=state.db.catalog_tracks().await?.iter().map(|t|(t.id,TrackDto::from(t))).collect();
    let fetches=queries.iter().map(|q|async {tokio::time::timeout(std::time::Duration::from_secs(8),crate::catalog::search(state,q,0)).await});
    for result in futures::future::join_all(fetches).await {if let Ok(Ok((tracks,_)))=result {for t in tracks {candidates.insert(t.id,t);}}}
    let bans:HashSet<_>=state.db.disliked_artists().await?.into_iter().map(|a|a.user_id).collect();
    let dislikes=state.db.disliked_track_ids().await?;
    let settings=state.config.get().wave_ai;
    let recent=state.db.recent_plays(settings.recent_tracks).await?;
    let liked:HashSet<_>=likes.iter().map(|t|t.id).collect();
    let artists:HashSet<_>=references.iter().map(|t|t.user_id).collect();
    let positives:Vec<_>=liked.iter().copied().collect();
    let embeddings=if settings.model!="basic"&&state.wave_ai.ready(&settings.model) {
        let current=state.db.wave_embeddings(crate::wave_ai::cache_key(&settings.model)).await.unwrap_or_default();
        crate::wave_sound::coherent(&state.db,&settings.model,&positives,current).await
    }else{HashMap::new()};
    let sound=crate::wave_ai::SoundTaste::new(embeddings,positives,dislikes.iter().copied().collect(),settings.sound_weight);
    let no_heard=state.config.get().ui["waveNoHeard"].as_bool().unwrap_or(false);
    let heard=if no_heard {state.db.recent_plays(1_000_000).await?}else{HashSet::new()};
    let mut scored=Vec::new();
    for t in candidates.into_values() {
        if exclude.contains(&t.id)||excluded.contains(&t.id)||dislikes.contains(&t.id)||bans.contains(&t.user_id)||recent.contains(&t.id)||heard.contains(&t.id)
            ||((state.wave.no_liked()||!familiar)&&liked.contains(&t.id))||!(30000..=900000).contains(&t.duration_ms)||state.wave.session_skips(t.user_id)>=2{continue;}
        let ru=format!("{} {}",t.title,t.artist).chars().any(|c|('\u{400}'..='\u{4ff}').contains(&c));
        match state.config.get().ui["waveLang"].as_str(){Some("ru") if !ru=>continue,Some("foreign") if ru=>continue,_=>{}}
        let genre=t.genre.as_ref().map(|g|g.to_lowercase());
        let affinity=genres.iter().find(|(g,_)|Some(g)==genre.as_ref()).map_or(0.0,|(_,n)|*n as f64);
        let artist=artists.contains(&t.user_id);
        if affinity==0.0&&!artist&&!liked.contains(&t.id){continue;}
        let mood=state.wave.mood();
        let novelty=match mood.as_str(){"fresh" if liked.contains(&t.id)=>0.2,"familiar" if liked.contains(&t.id)=>2.0,_=>1.0};
        let score=(1.0+affinity*2.0+if artist {2.0}else{0.0})*sound.factor(t.id)*state.wave.artist_recency(t.user_id)*novelty
            *crate::wave_vibe::factor_metadata(&state.wave.vibe(),&t.title,t.genre.as_deref().unwrap_or(""))
            *crate::wave_vibe::audio_factor(&state.wave.vibe(),crate::audio_feat::get(t.id));
        scored.push((score,t));
    }
    use rand::Rng;
    let mut rng=rand::thread_rng();
    scored.sort_by_cached_key(|(score,_)|std::cmp::Reverse((score.max(0.01)*rng.gen_range(0.5..1.5)*1000.0) as u64));
    let mut counts=HashMap::new();let mut out=Vec::new();
    for (_,t) in scored {let count=counts.entry(t.user_id).or_insert(0);if *count>=settings.max_per_artist {continue;}*count+=1;out.push(t);if out.len()>=batch {break;}}
    if out.is_empty()&&seed.is_some(){return Err(AppError::Other("Не нашлось новых доступных треков для этой волны".into()));}
    Ok(out)
}
