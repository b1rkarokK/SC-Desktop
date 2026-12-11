use serde_json::Value;
use crate::{catalog_core::{Track,SourceRef,valid_item},net::{HttpClient,Profile},error::{AppResult,AppError}};
pub async fn item(http:&HttpClient,id:&str)->AppResult<Vec<Track>> {
    if !valid_item(id){return Err(AppError::Config("Некорректный идентификатор Archive".into()));}
    let value:Value=http.get_json(&format!("https://archive.org/metadata/{id}"),Profile::Json,None).await?;
    Ok(crate::archive_metadata::tracks(id,&value))
}
pub async fn search(http:&HttpClient,query:&str,offset:u32)->AppResult<(Vec<Track>,bool)> {
    let term=query.trim().replace('\\',"\\\\").replace('"',"\\\"");
    if term.is_empty(){return Ok((vec![],false));}
    let licenses="licenseurl:(\"http://creativecommons.org/publicdomain/zero/1.0/\" OR \"https://creativecommons.org/publicdomain/zero/1.0/\" OR \"http://creativecommons.org/licenses/by/4.0/\" OR \"https://creativecommons.org/licenses/by/4.0/\")";
    let q=format!("mediatype:audio AND {licenses} AND (title:\"{term}\" OR creator:\"{term}\" OR subject:\"{term}\")");
    let page=offset/50+1;let mut url=url::Url::parse("https://archive.org/advancedsearch.php")?;
    url.query_pairs_mut().append_pair("q",&q).append_pair("fl[]","identifier").append_pair("rows","3").append_pair("page",&page.to_string()).append_pair("output","json");
    let value:Value=http.get_json(url.as_str(),Profile::Json,None).await?;
    let ids:Vec<_>=value["response"]["docs"].as_array().into_iter().flatten().filter_map(|v|v["identifier"].as_str()).filter(|id|valid_item(id)).take(3).collect();
    let mut out=Vec::new();for result in futures::future::join_all(ids.into_iter().map(|id|item(http,id))).await {if let Ok(tracks)=result {out.extend(tracks);}}
    Ok((out,value["response"]["numFound"].as_u64().unwrap_or(0)>u64::from(page)*3))
}
pub async fn resolve(http:&HttpClient,source:&SourceRef)->AppResult<(Track,String)> {
    let (id,file)=source.archive_parts().ok_or_else(||AppError::Config("Некорректный источник Archive".into()))?;
    let track=item(http,id).await?.into_iter().find(|t|t.source==*source).ok_or_else(||AppError::UnsupportedStream("Этот файл больше не доступен для свободного прослушивания".into()))?;
    let mut url=url::Url::parse("https://archive.org/download/")?;
    {let mut path=url.path_segments_mut().map_err(|_|AppError::Config("Некорректный адрес Archive".into()))?;path.pop_if_empty().push(id);for part in file.split('/') {path.push(part);}}
    Ok((track,url.into()))
}
