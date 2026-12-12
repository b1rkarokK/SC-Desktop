//! Authenticated Yandex source via the stock Python library, over private stdio.
use std::{io::Write,path::PathBuf,process::{Command,Stdio},sync::Mutex,time::{Duration,Instant}};
use serde::Serialize;
use serde_json::{json,Value};
use tauri::{Manager,State};
use crate::{catalog_core::{SourceRef,Track,Capabilities},error::{AppError,AppResult},state::AppState};
struct Device {code:String,expires:Instant}
pub struct Yandex {root:PathBuf,script:PathBuf,archive:Option<PathBuf>,ready:std::sync::Arc<Mutex<()>>,token:Mutex<Option<String>>,vault:PathBuf,device:Mutex<Option<Device>>,slots:std::sync::Arc<tokio::sync::Semaphore>}
fn entry()->AppResult<keyring::Entry>{let service=crate::secrets::profile().map(|p|format!("dev.scdesk.app.{p}")).unwrap_or_else(||"dev.scdesk.app".into());Ok(keyring::Entry::new(&service,"yandex")?)}
impl Yandex {
    pub fn new(app:&tauri::AppHandle,remember:bool)->Self {
        let resources=app.path().resource_dir().unwrap_or_default();
        let override_root=std::env::var_os("SCDESK_YANDEX_RUNTIME").map(PathBuf::from);
        let manifest=std::fs::read(resources.join("yandex-runtime.json")).ok().and_then(|b|serde_json::from_slice::<Value>(&b).ok());
        let id=manifest.as_ref().and_then(|v|v["id"].as_str()).filter(|s|s.len()==20&&s.bytes().all(|b|b.is_ascii_hexdigit())).unwrap_or("missing");
        let root=override_root.clone().unwrap_or_else(||crate::portable::local(app).unwrap_or_else(|_|resources.clone()).join(format!("yandex-runtime-{id}")));
        let script=override_root.as_ref().map(|p|p.join("bridge.py")).unwrap_or_else(||resources.join("yandex-bridge.py"));
        let archive=override_root.is_none().then(||resources.join("yandex-runtime.zip"));

        let profile=crate::secrets::profile().unwrap_or_default();
        use sha2::{Digest,Sha256};
        let vault=crate::portable::local(app).unwrap_or_else(|_|resources.clone()).join("credentials").join(format!("yandex-{}.dpapi",hex::encode(Sha256::digest(profile.as_bytes()))));
        let token=if remember{load_session(&vault).or_else(||entry().and_then(|e|Ok(e.get_password()?)).ok()).filter(|t|!t.is_empty())}else{None};
        Self{root,script,archive,ready:std::sync::Arc::new(Mutex::new(())),token:Mutex::new(token),vault,device:Mutex::new(None),slots:std::sync::Arc::new(tokio::sync::Semaphore::new(2))}
    }
    pub fn connected(&self)->bool{self.token.lock().unwrap_or_else(|e|e.into_inner()).is_some()}
    pub fn available(&self)->bool{self.script.is_file()&&(self.root.join("python/python.exe").is_file()||self.archive.as_ref().is_some_and(|p|p.is_file()))}
    async fn call(&self,op:&str,params:Value)->AppResult<Value>{
        if !self.available(){return Err(AppError::Config("Компонент Яндекс Музыки не установлен. Переустановите полную сборку SC Desk.".into()));}
        let slot=self.slots.clone().acquire_owned().await.map_err(|_|AppError::Other("Яндекс: запрос отменён".into()))?;
        let token=self.token.lock().unwrap_or_else(|e|e.into_inner()).clone();
        let request=json!({"op":op,"params":params,"token":token});let root=self.root.clone();let script=self.script.clone();let archive=self.archive.clone();let ready=self.ready.clone();
        tauri::async_runtime::spawn_blocking(move||{
            let _slot=slot;
            {let _ready=ready.lock().unwrap_or_else(|e|e.into_inner());if let Some(archive)=archive{prepare_runtime(&root,&archive)?;}}
            let mut command=Command::new(root.join("python/python.exe"));command.args(["-I","-B"]).arg(script).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
            #[cfg(windows)] {use std::os::windows::process::CommandExt;command.creation_flags(0x08000000);}
            let mut child=command.spawn()?;
            if let Some(mut input)=child.stdin.take(){input.write_all(&serde_json::to_vec(&request)?)?;input.write_all(b"\n")?;}
            let output=child.wait_with_output()?;
            if !output.status.success()||output.stdout.len()>4*1024*1024{return Err(AppError::Other("Компонент Яндекса завершился с ошибкой".into()));}
            let result:Value=serde_json::from_slice(&output.stdout)?;
            if result["ok"]!=true {
                return Err(AppError::Other(match result["error"].as_str().unwrap_or("") {
                    "UnauthorizedError"|"InvalidToken"|"PermissionError"=>"Яндекс: войдите в аккаунт в Настройках → Интеграции",
                    "ForbiddenError"=>"Яндекс отказал в доступе к этому треку",
                    "LookupError"=>"Яндекс вернул другую запись или трек недоступен",
                    "NetworkError"|"TimedOutError"=>"Яндекс: сеть недоступна, повторите позже",
                    _=>"Яндекс: запрос не выполнен. Повторите попытку или войдите заново",
                }.into()));
            }
            Ok(result["result"].clone())
        }).await.map_err(|_|AppError::Other("Компонент Яндекса не ответил".into()))?
    }
    pub async fn search(&self,query:&str,offset:u32)->AppResult<(Vec<Track>,bool)>{
        if !self.connected(){return Ok((vec![],false));}
        let result=self.call("search",json!({"query":query,"offset":offset})).await?;
        let tracks=result["tracks"].as_array().into_iter().flatten().filter_map(parse_track).collect();
        Ok((tracks,result["more"].as_bool().unwrap_or(false)))
    }
    pub async fn resolve(&self,source:&SourceRef)->AppResult<(Track,String)>{self.resolve_mode(source,"best").await}
    pub async fn resolve_mode(&self,source:&SourceRef,mode:&str)->AppResult<(Track,String)>{
        if !["stream","high","lossless","best"].contains(&mode){return Err(AppError::NotFound);}
        if source.provider!=crate::catalog_core::Provider::Yandex||SourceRef::yandex(&source.id).is_none(){return Err(AppError::NotFound);}
        let result=self.call("resolve",json!({"id":source.id,"mode":mode})).await?;
        let track=parse_track(&result["track"]).ok_or(AppError::NotFound)?;
        if track.source!=*source{return Err(AppError::NotFound);}
        let raw=result["url"].as_str().ok_or(AppError::NotFound)?;
        if !media_url(raw){return Err(AppError::UnsupportedStream("Яндекс вернул неизвестный сервер аудио".into()));}
        Ok((track,raw.into()))
    }
}
fn prepare_runtime(root:&std::path::Path,archive:&std::path::Path)->AppResult<()> {
    if root.join(".ready").is_file()&&root.join("python/python.exe").is_file(){return Ok(());}
    std::fs::create_dir_all(root)?;
    let mut zip=zip::ZipArchive::new(std::fs::File::open(archive)?).map_err(|_|AppError::Config("Повреждён компонент Яндекса".into()))?;
    let mut total=0u64;
    for i in 0..zip.len(){
        let mut file=zip.by_index(i).map_err(|_|AppError::Config("Повреждён компонент Яндекса".into()))?;
        let relative=file.enclosed_name().ok_or_else(||AppError::Config("Некорректный архив Яндекса".into()))?.to_owned();
        if file.is_symlink()||!relative.starts_with("python"){return Err(AppError::Config("Некорректный архив Яндекса".into()));}
        total=total.saturating_add(file.size());if total>256*1024*1024{return Err(AppError::Config("Компонент Яндекса слишком большой".into()));}
        let target=root.join(relative);
        if file.is_dir(){std::fs::create_dir_all(target)?;}else{if let Some(parent)=target.parent(){std::fs::create_dir_all(parent)?;}let mut out=std::fs::File::create(target)?;std::io::copy(&mut file,&mut out)?;}
    }
    if !root.join("python/python.exe").is_file(){return Err(AppError::Config("Компонент Яндекса неполон".into()));}
    std::fs::write(root.join(".ready"),b"ready")?;Ok(())
}

fn media_url(raw:&str)->bool {
    let Ok(url)=url::Url::parse(raw) else{return false;};
    url.scheme()=="https"&&url.username().is_empty()&&url.password().is_none()&&url.port_or_known_default()==Some(443)
        &&url.host_str().is_some_and(|h|h.ends_with(".yandex.net")||h.ends_with(".yandex.ru"))
}
fn parse_track(v:&Value)->Option<Track>{
    let source=SourceRef::yandex(v["id"].as_str()?)?;
    let artist_source=SourceRef::yandex(v["artist_id"].as_str()?)?;
    let duration_ms=v["duration_ms"].as_u64()?;let title=v["title"].as_str()?.trim();
    if title.is_empty()||duration_ms==0||!v["available"].as_bool().unwrap_or(false){return None;}
    Some(Track{id:source.track_id(),user_id:artist_source.artist_id(),source,artist_source,title:title.into(),artist:v["artist"].as_str()?.into(),duration_ms,
        artwork_url:v["cover"].as_str().filter(|u|crate::cover_policy::public_image_url(u)).map(str::to_owned),
        permalink_url:v["permalink"].as_str()?.into(),genre:v["genre"].as_str().map(str::to_owned),
        published_at:v["published_at"].as_str().map(str::to_owned),capabilities:Capabilities{stream:true,download_original:false,local_favorite:true},original_filename:None,license_url:None})
}
#[tauri::command]
pub async fn yandex_status(state:State<'_,AppState>)->AppResult<Value>{
    let y=&state.yandex;
    if !y.connected(){return Ok(json!({"connected":false,"runtime_available":y.available()}));}
    let mut result=y.call("status",json!({})).await?;result["runtime_available"]=json!(y.available());Ok(result)
}
#[tauri::command]
pub async fn yandex_auth_begin(state:State<'_,AppState>)->AppResult<Value>{
    let result=state.yandex.call("auth_begin",json!({})).await?;
    let url=result["url"].as_str().unwrap_or("");
    if !["https://ya.ru/device","https://oauth.yandex.ru/device","https://oauth.yandex.com/device"].contains(&url){return Err(AppError::Other("Яндекс вернул неизвестную страницу входа".into()));}
    let expires=result["expires_in"].as_u64().unwrap_or(300).min(1800);
    *state.yandex.device.lock().unwrap_or_else(|e|e.into_inner())=Some(Device{code:result["device_code"].as_str().ok_or(AppError::NotFound)?.into(),expires:Instant::now()+Duration::from_secs(expires)});
    Ok(json!({"code":result["code"],"url":url,"expires_in":expires,"interval":result["interval"]}))
}
#[tauri::command]
pub async fn yandex_auth_poll(state:State<'_,AppState>,remember:bool)->AppResult<Value>{
    let code={let device=state.yandex.device.lock().unwrap_or_else(|e|e.into_inner());let d=device.as_ref().ok_or_else(||AppError::Other("Начните вход в Яндекс заново".into()))?;
        if Instant::now()>d.expires{return Err(AppError::Other("Код Яндекса истёк. Начните вход заново".into()));}d.code.clone()};
    let result=state.yandex.call("auth_poll",json!({"device_code":code})).await?;
    if result["pending"]==true{return Ok(json!({"pending":true}));}
    let token=result["token"].as_str().filter(|t|!t.is_empty()).ok_or(AppError::NotFound)?.to_owned();
    let mut device=state.yandex.device.lock().unwrap_or_else(|e|e.into_inner());
    if device.as_ref().map_or(true,|d|d.code!=code){return Err(AppError::Other("Вход в Яндекс отменён".into()));}
    let stored=commit_session(&state.yandex.token,token,remember,|token|save_session(&state.yandex.vault,token));
    let configured=state.config.update(|c|c.ui["yandexRemember"]=json!(stored)).is_ok();
    *device=None;
    Ok(json!({"pending":false,"connected":true,"remembered":stored&&configured,"storage_warning":remember&&(!stored||!configured)}))
}
#[tauri::command]
pub fn yandex_auth_cancel(state:State<'_,AppState>){*state.yandex.device.lock().unwrap_or_else(|e|e.into_inner())=None;}
#[tauri::command]
pub fn yandex_logout(state:State<'_,AppState>)->AppResult<Value>{
    *state.yandex.token.lock().unwrap_or_else(|e|e.into_inner())=None;*state.yandex.device.lock().unwrap_or_else(|e|e.into_inner())=None;
    let disabled=state.config.update(|c|c.ui["yandexRemember"]=json!(false)).is_ok();
    let fallback_deleted=clear_session(&state.yandex.vault);
    let deleted=entry().and_then(|e|{match e.delete_credential(){Ok(())|Err(keyring::Error::NoEntry)=>Ok(()),Err(e)=>Err(e.into())}}).is_ok();
    if !disabled&&(!deleted||!fallback_deleted){return Err(AppError::Other("Вход завершён для текущего запуска. Не удалось отключить восстановление входа после перезапуска.".into()));}
    Ok(json!({"storage_warning":!deleted||!fallback_deleted}))
}
fn commit_session(token:&Mutex<Option<String>>,value:String,remember:bool,save:impl FnOnce(&str)->bool)->bool{
    let stored=remember&&save(&value);*token.lock().unwrap_or_else(|e|e.into_inner())=Some(value);stored
}

#[derive(Serialize)]
pub struct Verify {pub quality:Option<crate::audio_quality::Quality>,pub decoded_ms:u64,pub samples:u64,pub audible:bool}
#[tauri::command]
pub async fn yandex_verify(state:State<'_,AppState>,source_id:String)->AppResult<Verify>{
    let source=SourceRef::yandex(&source_id).ok_or(AppError::NotFound)?;
    let (track,url)=state.yandex.resolve(&source).await?;state.db.catalog_put(vec![track.clone()]).await?;
    let bytes=state.http().get_bytes_limited(&url,crate::net::Profile::PublicMedia,128*1024*1024).await?;
    let verified=tauri::async_runtime::spawn_blocking(move||{
        let quality=crate::audio_quality::inspect(&bytes);let source=crate::audio_decode::open(std::sync::Arc::new(bytes)).map_err(AppError::Audio)?;
        use rodio::Source;let rate=u64::from(source.sample_rate());let channels=u64::from(source.channels());let mut samples=0;let mut audible=false;
        for sample in source {if !sample.is_finite(){return Err(AppError::Audio("Некорректный аудиосемпл".into()));}audible|=sample.abs()>0.00001;samples+=1;}
        let decoded_ms=samples*1000/(rate*channels).max(1);
        if decoded_ms.abs_diff(track.duration_ms)>1500||!audible{return Err(AppError::Audio("Полная запись не подтверждена: длительность или аудио не совпали".into()));}
        tracing::info!(source="yandex",track=track.id,decoded_ms,samples,?quality,"full recording decoded");
        Ok(Verify{quality,decoded_ms,samples,audible})
    }).await.map_err(|_|AppError::Audio("Проверка аудио не завершена".into()))??;
    state.db.audio_quality_set(source.track_id(),verified.quality.clone()).await?;
    Ok(verified)
}
#[cfg(test)]mod tests {
    use super::*;
    #[test]fn temporary_login_never_accesses_the_os_vault(){
        let token=Mutex::new(None);assert!(!commit_session(&token,"test-token".into(),false,|_|panic!("vault called")));assert!(token.lock().unwrap().is_some());
    }
    #[test]fn a_vault_failure_does_not_discard_successful_login(){
        let token=Mutex::new(None);assert!(!commit_session(&token,"test-token".into(),true,|_|false));assert!(token.lock().unwrap().is_some());
    }
    #[test]fn sources_cannot_redirect_audio_to_arbitrary_hosts(){
        assert!(media_url("https://strm-mar-149.strm.yandex.net/audio?key=private"));
        for u in ["http://strm.yandex.net/a","https://yandex.net.attacker.org/a","https://127.0.0.1/a","https://u:p@strm.yandex.net/a"]{assert!(!media_url(u));}
    }
    #[test]fn metadata_keeps_identity_and_does_not_claim_lossless(){
        let v=json!({"id":"123","artist_id":"5","title":"Track","artist":"Artist","duration_ms":120000,"available":true,"permalink":"https://music.yandex.ru/track/123"});
        let t=parse_track(&v).unwrap();assert_eq!(t.source.provider,crate::catalog_core::Provider::Yandex);assert!(!t.capabilities.download_original);assert_ne!(t.id,t.user_id);
    }
}

fn load_session(path:&std::path::Path)->Option<String>{
    #[cfg(windows)] {crate::protected_login::load(path).ok()}
    #[cfg(not(windows))] {let _=path;None}
}
fn save_session(path:&std::path::Path,token:&str)->bool{
    if entry().and_then(|e|Ok(e.set_password(token)?)).is_ok(){return clear_session(path);}
    #[cfg(windows)] {crate::protected_login::save(path,token).is_ok()}
    #[cfg(not(windows))] {let _=(path,token);false}
}
fn clear_session(path:&std::path::Path)->bool{
    #[cfg(windows)] {crate::protected_login::clear(path).is_ok()}
    #[cfg(not(windows))] {let _=path;true}
}

#[derive(Clone,serde::Serialize,serde::Deserialize)]
pub struct Offer {#[serde(default)]pub checked_at:i64,pub track_id:u64,pub codec:String,pub lossless:bool,pub bitrate_kbps:Option<u32>,pub provider:String}
#[tauri::command]
pub async fn yandex_quality_offers(state:State<'_,AppState>,ids:Vec<u64>)->AppResult<Vec<Offer>>{
    if ids.len()>8{return Err(AppError::NotFound);}if !state.yandex.connected(){return Ok(vec![]);}
    let mut out=Vec::new();let mut sources=Vec::new();
    for id in ids{
        let key=format!("quality:offer:{id}");
        if let Some((offer,at))=state.db.kv_get::<Offer>(&key).await?{if crate::db::cache::now()-at<86400{out.push(offer);continue;}}
        if let Some(t)=state.db.catalog_track(id).await?{if t.source.provider==crate::catalog_core::Provider::Yandex{sources.push(t.source);}}
    }
    if !sources.is_empty(){
        if state.yandex.slots.available_permits()<2{return Ok(out);}
        let ids:Vec<_>=sources.iter().map(|s|s.id.clone()).collect();let result=state.yandex.call("offers",json!({"ids":ids})).await?;
        for row in result["offers"].as_array().into_iter().flatten(){
            let Some(source)=row["id"].as_str().and_then(SourceRef::yandex).filter(|s|sources.contains(s))else{continue;};
            let raw=row["codec"].as_str().unwrap_or("");let(codec,lossless)=match raw{"flac"|"flac-mp4"=>("FLAC",true),"mp3"=>("MP3",false),"aac"|"aac-mp4"|"he-aac"|"he-aac-mp4"=>("AAC",false),_=>continue};
            let offer=Offer{checked_at:crate::db::cache::now(),track_id:source.track_id(),codec:codec.into(),lossless,bitrate_kbps:row["bitrate_kbps"].as_u64().filter(|n|*n>0&&*n<10000).map(|n|n as u32),provider:"yandex".into()};
            state.db.kv_put(&format!("quality:offer:{}",offer.track_id),&offer).await?;out.push(offer);
        }
    }Ok(out)
}
#[tauri::command]
pub async fn quality_offers_saved(state:State<'_,AppState>)->AppResult<Vec<Offer>>{state.db.kv_prefix("quality:offer:").await}
