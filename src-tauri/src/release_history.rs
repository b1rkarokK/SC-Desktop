//! Read-only release notes, independent of the installer/update state machine.
use serde::{Deserialize,Serialize};
use tauri::State;
use crate::{state::AppState,error::{AppResult,AppError},db::cache::now};
const CACHE:&str="releases:history:v1";
#[derive(Clone,Deserialize,Serialize)]
pub struct Release {pub version:String,pub title:String,pub published_at:String,pub notes:String,pub prerelease:bool}
#[derive(Serialize)]
pub struct History {releases:Vec<Release>,current_version:&'static str,updated_at:i64,stale:bool}
pub(crate) fn parse(value:&serde_json::Value)->Option<Release> {
    if value["draft"].as_bool()==Some(true){return None;}
    let tag=value["tag_name"].as_str()?;let version=tag.strip_prefix('v').unwrap_or(tag);
    let core=version.split(['-','+']).next()?;let parts:Vec<_>=core.split('.').collect();
    if parts.len()!=3||parts.iter().any(|p|p.is_empty()||!p.bytes().all(|c|c.is_ascii_digit())){return None;}
    Some(Release{version:version.into(),title:value["name"].as_str().filter(|s|!s.trim().is_empty()).unwrap_or(tag).into(),
        published_at:value["published_at"].as_str()?.into(),notes:value["body"].as_str().unwrap_or("").into(),prerelease:value["prerelease"].as_bool().unwrap_or(false)})
}
async fn fetch(state:&AppState)->AppResult<Vec<Release>> {
    let mut releases=Vec::new();let mut seen=std::collections::HashSet::new();
    for page in 1..=20 {
        let rows:Vec<serde_json::Value>=state.http().get_json_with(&format!("https://api.github.com/repos/b1rkarokK/SC-Desktop/releases?per_page=100&page={page}"),&[("accept","application/vnd.github+json")]).await?;
        for r in rows.iter().filter_map(parse) {if seen.insert(r.version.clone()){releases.push(r);}}
        if rows.len()<100 {releases.sort_by(|a,b|b.published_at.cmp(&a.published_at));return Ok(releases);}
    }
    Err(AppError::Other("История слишком велика для одного запроса".into()))
}
#[tauri::command]
pub async fn release_history(state:State<'_,AppState>,force:bool)->AppResult<History> {
    let cached=state.db.kv_get::<Vec<Release>>(CACHE).await?.or_else(||{
        serde_json::from_str::<Vec<Release>>(include_str!("release_history_seed.json")).ok().map(|releases|(releases,0))
    });
    if !force {if let Some((releases,at))=&cached {if now()-at<3600{return Ok(History{releases:releases.clone(),current_version:env!("CARGO_PKG_VERSION"),updated_at:*at,stale:false});}}}
    match tokio::time::timeout(std::time::Duration::from_secs(45),fetch(&state)).await {
        Ok(Ok(releases))=>{state.db.kv_put(CACHE,&releases).await?;Ok(History{releases,current_version:env!("CARGO_PKG_VERSION"),updated_at:now(),stale:false})},
        result=>match cached {Some((releases,at))=>Ok(History{releases,current_version:env!("CARGO_PKG_VERSION"),updated_at:at,stale:true}),None=>Err(match result {Ok(Err(e))=>e,_=>AppError::Network("GitHub не ответил при загрузке истории обновлений".into())})}
    }
}
#[cfg(test)]mod tests {
    use super::*;
    #[test]fn history_contains_app_releases_only_and_does_not_expose_install_assets(){
        let mut v=serde_json::json!({"tag_name":"v1.5.4","name":"1.5.4","published_at":"2026-12-01T10:00:00Z","body":"Исправления","assets":[{"browser_download_url":"ignored"}]});
        let r=parse(&v).unwrap();assert_eq!(r.version,"1.5.4");assert!(!serde_json::to_string(&r).unwrap().contains("download"));
        v["tag_name"]="wave-models-v1".into();assert!(parse(&v).is_none());
        v["tag_name"]="v1.6.0-beta.1".into();v["prerelease"]=true.into();assert!(parse(&v).unwrap().prerelease);
        v["draft"]=true.into();assert!(parse(&v).is_none());
    }
}
