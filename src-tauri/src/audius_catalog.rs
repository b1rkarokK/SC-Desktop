//! Read-only Audius transport; persistent records never contain signed CDN URLs.
use serde::Deserialize;
use serde_json::Value;
use crate::{catalog_core::{SourceRef,Track},error::{AppError,AppResult},net::{HttpClient,Profile}};
use crate::audius_metadata::parse_track;
const BASE:&str="https://api.audius.co/v1";
#[derive(Deserialize)]
struct Envelope<T>{data:T}

pub async fn search(http:&HttpClient,query:&str,offset:u32)->AppResult<(Vec<Track>,bool)>{
    let query=query.trim();if query.is_empty(){return Ok((Vec::new(),false));}
    let mut url=url::Url::parse(&format!("{BASE}/tracks/search"))?;
    url.query_pairs_mut().append_pair("query",query).append_pair("limit","50").append_pair("offset",&offset.to_string()).append_pair("app_name","SCDesk");
    let result:Envelope<Vec<Value>>=http.get_json(url.as_str(),Profile::Json,None).await?;
    Ok((result.data.iter().filter_map(parse_track).collect(),result.data.len()==50))
}

pub async fn resolve(http:&HttpClient,source:&SourceRef)->AppResult<(Track,String)>{
    let id=SourceRef::audius(&source.id).ok_or_else(||AppError::Config("Некорректный идентификатор Audius".into()))?;
    let result:Envelope<Value>=http.get_json(&format!("{BASE}/tracks/{}?app_name=SCDesk",id.id),Profile::Json,None).await?;
    let track=parse_track(&result.data).filter(|t|t.source==*source)
        .ok_or_else(||AppError::UnsupportedStream("Audius не предоставляет свободный поток для этого трека".into()))?;
    Ok((track,format!("{BASE}/tracks/{}/stream?app_name=SCDesk",id.id)))
}

