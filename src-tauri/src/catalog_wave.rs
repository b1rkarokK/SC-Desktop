use std::collections::{HashMap,HashSet};
use crate::{models::TrackDto,state::AppState,error::{AppResult,AppError}};
pub const SEED:&str="wave:catalog-seed";
pub async fn generate_with_context(state:&AppState,batch:usize,exclude:&HashSet<u64>,familiar:bool,context:Option<&crate::wave::WaveContext>)->AppResult<Vec<TrackDto>> {
    if batch==0{return Ok(vec![]);}
    let excluded=crate::wave_preferences::excluded_tracks(&state.config.get().ui);
    let likes:Vec<_>=state.db.likes_page(0,300).await?.into_iter().filter(|t|!excluded.contains(&t.id)).collect();
    let seed=state.db.kv_get::<u64>(SEED).await?.and_then(|(id,_)|(id!=0).then_some(id));
    let seed_track=match seed {Some(id)=>state.db.track_dto(id).await?,None=>None};
    let context_tracks:Vec<TrackDto>=context.map(|c|c.tracks.iter().map(TrackDto::from).collect()).unwrap_or_default();
    let references:Vec<_>=if !context_tracks.is_empty(){context_tracks.iter().collect()}else if let Some(t)=seed_track.as_ref(){vec![t]}else{likes.iter().collect()};
    if references.is_empty(){return Ok(vec![]);}
    let mut genres:HashMap<String,usize>=HashMap::new();
    for t in &references {if let Some(g)=t.genre.as_ref().filter(|g|!g.trim().is_empty()){*genres.entry(g.to_lowercase()).or_default()+=1;}}
    let mut genres:Vec<_>=genres.into_iter().collect();genres.sort_by_key(|(_,n)|std::cmp::Reverse(*n));
    // Artist/recording queries retain the listener's context; a broad genre is not a recommendation.
    let mut queries=Vec::new();
    for t in references.iter().take(3){for query in [format!("{} {}",t.artist,t.title),t.artist.clone()]{if !query.trim().is_empty()&&!queries.contains(&query){queries.push(query);}}}
    let mut candidates:HashMap<u64,TrackDto>=state.db.catalog_tracks().await?.iter().map(|t|(t.id,TrackDto::from(t))).collect();
    let fetches=queries.iter().map(|q|async {tokio::time::timeout(std::time::Duration::from_secs(18),crate::catalog::search(state,q,0)).await});
    for result in futures::future::join_all(fetches).await {if let Ok(Ok((tracks,_)))=result {for t in tracks {candidates.insert(t.id,t);}}}
    rank_pool(state,candidates.into_values().collect(),batch,exclude,familiar,context,None).await
}

/// Shared ranking across providers: provider identity never determines a quota.
pub async fn rank_pool(state:&AppState,candidates:Vec<TrackDto>,batch:usize,exclude:&HashSet<u64>,familiar:bool,context:Option<&crate::wave::WaveContext>,mood_override:Option<&str>)->AppResult<Vec<TrackDto>> {
    if batch==0{return Ok(vec![]);}
    let excluded=crate::wave_preferences::excluded_tracks(&state.config.get().ui);
    let likes:Vec<_>=state.db.likes_page(0,300).await?.into_iter().filter(|t|!excluded.contains(&t.id)).collect();
    let seed=state.db.kv_get::<u64>(SEED).await?.and_then(|(id,_)|(id!=0).then_some(id));
    let seed_track=match seed {Some(id)=>state.db.track_dto(id).await?,None=>None};
    let context_tracks:Vec<TrackDto>=context.map(|c|c.tracks.iter().map(TrackDto::from).collect()).unwrap_or_default();
    let references:Vec<_>=if !context_tracks.is_empty(){context_tracks.iter().collect()}else if let Some(t)=seed_track.as_ref(){vec![t]}else{likes.iter().collect()};
    if references.is_empty(){return Ok(vec![]);}
    let mut genres:HashMap<String,usize>=HashMap::new();
    for t in &references {if let Some(g)=t.genre.as_ref().filter(|g|!g.trim().is_empty()){*genres.entry(g.to_lowercase()).or_default()+=1;}}
    let mut genres:Vec<_>=genres.into_iter().collect();genres.sort_by_key(|(_,n)|std::cmp::Reverse(*n));
    let bans:HashSet<_>=state.db.disliked_artists().await?.into_iter().map(|a|a.user_id).collect();
    let dislikes=state.db.disliked_track_ids().await?;
    let settings=state.config.get().wave_ai;
    let recent=state.db.recent_plays(settings.recent_tracks).await?;
    let liked:HashSet<_>=likes.iter().map(|t|t.id).collect();
    let artists:HashSet<_>=references.iter().map(|t|t.user_id).collect();
    let positives:Vec<_>=references.iter().map(|t|t.id).collect();
    let embeddings=if settings.model!="basic"&&state.wave_ai.ready(&settings.model) {
        let current=state.db.wave_embeddings(crate::wave_ai::cache_key(&settings.model)).await.unwrap_or_default();
        crate::wave_sound::coherent(&state.db,&settings.model,&positives,current).await
    }else{HashMap::new()};
    let sound=crate::wave_ai::SoundTaste::new(embeddings,positives,dislikes.iter().copied().collect(),settings.sound_weight);
    let no_heard=state.config.get().ui["waveNoHeard"].as_bool().unwrap_or(false);
    let heard=if no_heard {state.db.recent_plays(1_000_000).await?}else{HashSet::new()};
    let mut scored=Vec::new();
    let mut seen=HashSet::new();
    for t in candidates {
        if !seen.insert(t.id){continue;}
        if exclude.contains(&t.id)||excluded.contains(&t.id)||dislikes.contains(&t.id)||bans.contains(&t.user_id)||recent.contains(&t.id)||heard.contains(&t.id)
            ||(((state.wave.no_liked()&&context.is_none())||!familiar)&&liked.contains(&t.id))||!(30000..=900000).contains(&t.duration_ms)||state.wave.session_skips(t.user_id)>=2{continue;}
        let ru=format!("{} {}",t.title,t.artist).chars().any(|c|('\u{400}'..='\u{4ff}').contains(&c));
        match state.config.get().ui["waveLang"].as_str(){Some("ru") if !ru=>continue,Some("foreign") if ru=>continue,_=>{}}
        let genre=t.genre.as_ref().map(|g|g.to_lowercase());
        let affinity=genres.iter().find(|(g,_)|Some(g)==genre.as_ref()).map_or(0.0,|(_,n)|*n as f64);
        let artist=artists.contains(&t.user_id)||references.iter().any(|r|same_artist(&r.artist,&t.artist));
        let recording=references.iter().any(|r|same_title(&r.title,&t.title));
        let sound_factor=sound.factor(t.id);
        // Unknown cached search results are not evidence of taste. Evaluate CLAP first.
        if crate::catalog_core::is_external(t.id)&&!artist&&!recording&&sound_factor<=1.05 {continue;}
        let mood=mood_override.map(str::to_owned).unwrap_or_else(||state.wave.mood());
        let novelty=match mood.as_str(){"fresh" if liked.contains(&t.id)=>0.2,"familiar" if liked.contains(&t.id)=>2.0,_=>1.0};
        let score=metadata_score(affinity,references.len(),artist)*sound_factor*state.wave.artist_recency(t.user_id)*novelty
            *crate::wave_vibe::factor_metadata(&state.wave.vibe(),&t.title,t.genre.as_deref().unwrap_or(""))
            *crate::wave_vibe::audio_factor(&state.wave.vibe(),crate::audio_feat::get(t.id));
        scored.push((score,t));
    }
    use rand::Rng;
    let mut rng=rand::thread_rng();
    scored.sort_by_cached_key(|(score,_)|std::cmp::Reverse((score.max(0.01)*rng.gen_range(0.95..1.05)*1000.0) as u64));
    let mut counts=HashMap::new();let mut out=Vec::new();
    for (_,t) in scored {let count=counts.entry(t.user_id).or_insert(0);if *count>=settings.max_per_artist.max(1) {continue;}*count+=1;out.push(t);if out.len()>=batch {break;}}
    if out.is_empty()&&seed.is_some(){return Err(AppError::Other("Не нашлось новых доступных треков для этой волны".into()));}
    Ok(out)
}

fn metadata_score(affinity:f64,references:usize,artist:bool)->f64 {
    1.0+0.6*(affinity/references.max(1) as f64).clamp(0.0,1.0).sqrt()+if artist {0.4}else{0.0}
}
#[cfg(test)]mod tests {
    use super::*;
    #[test]fn names_do_not_promote_generic_genre_results(){
        assert!(!same_artist("SQWOZ BAB","Surce"));assert!(!same_title("ОЙ","Electronic EDM Rap Hip Hop Type Beat"));
        assert!(same_artist("SQWOZ BAB","sqwoz bab"));assert!(same_title("SQWOZ BAB - ОЙ","SQWOZ BAB - ОЙ"));
    }
    #[test]fn sound_can_outweigh_missing_genre_and_unfamiliar_artist(){
        let matching_sound=metadata_score(0.0,300,false)*1.8;
        let mismatching_sound=metadata_score(300.0,300,true)*0.3;
        assert!(matching_sound>mismatching_sound);
        assert_eq!(metadata_score(0.0,0,false),1.0);
        assert_eq!(metadata_score(300.0,300,false),metadata_score(3.0,3,false));
    }
}

fn same_artist(a:&str,b:&str)->bool{let a=crate::api::genius::normalize(a);let b=crate::api::genius::normalize(b);a.len()>=3&&a==b}
fn same_title(a:&str,b:&str)->bool{let a=crate::api::genius::normalize(a);let b=crate::api::genius::normalize(b);a.len()>=4&&b.len()>=4&&(a==b||a.contains(&b)||b.contains(&a))}
