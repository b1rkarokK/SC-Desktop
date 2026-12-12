//! Read-only Audius transport; persistent records never contain signed CDN URLs.
use serde::Deserialize;
use serde_json::Value;
use crate::{catalog_core::{SourceRef,Track},error::{AppError,AppResult},net::{HttpClient,Profile}};
use crate::audius_metadata::parse_track;
const BASES:[&str;3]=["https://api.audius.co/v1","https://discoveryprovider.audius.co/v1","https://discoveryprovider2.audius.co/v1"];
static GOOD:std::sync::Mutex<usize>=std::sync::Mutex::new(0);
#[derive(Deserialize)]
struct Envelope<T>{data:T}

fn order()->Vec<usize>{let first=*GOOD.lock().unwrap_or_else(|e|e.into_inner());std::iter::once(first).chain((0..BASES.len()).filter(move|i|*i!=first)).collect()}
fn source_error(error:AppError)->AppError {match error {AppError::Forbidden=>AppError::SourceHttp{provider:"Audius",status:403},AppError::AuthExpired=>AppError::SourceHttp{provider:"Audius",status:401},AppError::RateLimited=>AppError::SourceHttp{provider:"Audius",status:429},other=>other}}
async fn request<T:serde::de::DeserializeOwned>(http:&HttpClient,path:&str,query:&[(&str,String)])->AppResult<(T,usize)> {
    let mut last=AppError::NotFound;
    for index in order(){
        let mut url=url::Url::parse(&format!("{}{path}",BASES[index]))?;
        for (key,value) in query {url.query_pairs_mut().append_pair(key,value);}
        url.query_pairs_mut().append_pair("app_name","SCDesk");
        match tokio::time::timeout(std::time::Duration::from_secs(4),http.get_json(url.as_str(),Profile::Json,None)).await {
            Ok(Ok(value))=>{*GOOD.lock().unwrap_or_else(|e|e.into_inner())=index;return Ok((value,index));},
            Ok(Err(error))=>last=error,
            Err(_)=>last=AppError::Network("Узел Audius не ответил за 4 секунды".into()),
        }
        tracing::debug!(node=index,kind=last.kind(),"Audius node unavailable, trying another");
    }
    Err(source_error(last))
}
pub fn original_url(stream:&str)->AppResult<String>{
    let mut url=url::Url::parse(stream)?;
    if !BASES.iter().any(|base|stream.starts_with(&format!("{base}/tracks/"))) || !url.path().ends_with("/stream"){return Err(AppError::Config("Некорректный адрес Audius".into()));}
    let path=url.path().trim_end_matches("/stream").to_owned()+"/download";url.set_path(&path);Ok(url.into())
}

pub async fn search(http:&HttpClient,query:&str,offset:u32)->AppResult<(Vec<Track>,bool)>{
    let query=query.trim();if query.is_empty(){return Ok((Vec::new(),false));}
    let (result,_):(Envelope<Vec<Value>>,usize)=request(http,"/tracks/search",&[("query",query.into()),("limit","50".into()),("offset",offset.to_string())]).await?;
    Ok((result.data.iter().filter_map(parse_track).collect(),result.data.len()==50))
}

pub async fn resolve(http:&HttpClient,source:&SourceRef)->AppResult<(Track,String)>{
    let id=SourceRef::audius(&source.id).ok_or_else(||AppError::Config("Некорректный идентификатор Audius".into()))?;
    let (result,node):(Envelope<Value>,usize)=request(http,&format!("/tracks/{}",id.id),&[]).await?;
    let track=parse_track(&result.data).filter(|t|t.source==*source)
        .ok_or_else(||AppError::UnsupportedStream("Audius не предоставляет свободный поток для этого трека".into()))?;
    Ok((track,format!("{}/tracks/{}/stream?app_name=SCDesk",BASES[node],id.id)))
}

