//! Public original audio; quality is verified from bytes, never filenames.
use serde_json::Value;
use crate::catalog_core::{Track,SourceRef,Provider,Capabilities,valid_item};
fn text(v:&Value)->Option<String>{v.as_str().map(str::trim).filter(|s|!s.is_empty()).map(str::to_owned)}
fn first(v:&Value)->Option<String>{text(v).or_else(||v.as_array()?.iter().find_map(text))}
fn flag(v:&Value)->bool{v.as_bool()==Some(true)||matches!(v.as_str(),Some("true"|"1"))}
pub fn license(v:&Value)->Option<String>{
    let values:Vec<_>=match v.as_array(){Some(a)=>a.iter().collect(),None=>vec![v]};
    values.into_iter().filter_map(text).find(|s|url::Url::parse(s).is_ok_and(|u|
        matches!(u.scheme(),"https"|"http")&&u.host_str()==Some("creativecommons.org")&&u.query().is_none()&&u.fragment().is_none()
        &&matches!(u.path().trim_end_matches('/'),"/publicdomain/zero/1.0"|"/publicdomain/mark/1.0"|"/licenses/by/3.0"|"/licenses/by/4.0")))
}
fn seconds(v:&Value)->Option<f64>{
    let n=if let Some(s)=v.as_str(){let mut total=0.0;for part in s.split(':'){total=total*60.0+part.parse::<f64>().ok()?;}total}else{v.as_f64()?};
    (n.is_finite()&&n>0.0&&n<=3600.0).then_some(n)
}
fn rank(name:&str)->u8{let n=name.to_lowercase();if n.ends_with(".flac"){3}else if n.ends_with(".wav"){2}else if n.ends_with(".mp3"){1}else{0}}
pub fn tracks(item:&str,root:&Value)->Vec<Track> {
    let m=&root["metadata"];
    if !valid_item(item)||m["identifier"].as_str()!=Some(item)||m["mediatype"].as_str()!=Some("audio")||flag(&root["is_dark"])||flag(&m["access-restricted-item"]){return vec![];}
    let Some(license)=license(&m["licenseurl"]) else{return vec![];};
    let artist=first(&m["creator"]).unwrap_or_else(||"Internet Archive".into());
    use sha2::{Digest,Sha256};
    let key=if artist=="Internet Archive"{item.to_owned()}else{artist.to_lowercase()};
    let artist_source=SourceRef{provider:Provider::Archive,id:format!("artist-{}",hex::encode(&Sha256::digest(key.as_bytes())[..12]))};
    let subjects=match &m["subject"]{Value::Array(a)=>a.iter().filter_map(text).collect::<Vec<_>>().join(" "),v=>text(v).unwrap_or_default()}.to_lowercase();
    let genre=["ambient","electronic","classical","jazz","rock","hip-hop","techno","house","folk","lofi","pop"]
        .into_iter().find(|g|subjects.contains(g)).map(str::to_owned);
    let mut chosen=std::collections::BTreeMap::<String,(u8,Track)>::new();
    for f in root["files"].as_array().into_iter().flatten().take(3000) {
        if f["source"].as_str()!=Some("original")||flag(&f["private"]){continue;}
        let Some(name)=text(&f["name"])else{continue;};let priority=rank(&name);if priority==0 {continue;}
        let size=f["size"].as_u64().or_else(||f["size"].as_str()?.parse().ok()).unwrap_or(0);
        if size==0||size>512*1024*1024 {continue;}
        let Some(duration)=seconds(&f["length"])else{continue;};
        let Some(source)=SourceRef::archive(item,&name)else{continue;};
        let title=text(&f["title"]).unwrap_or_else(||name.rsplit('/').next().unwrap_or(&name).rsplit_once('.').map_or(name.as_str(),|(s,_)|s).replace('_'," "));
        let key=title.to_lowercase();
        let track=Track{id:source.track_id(),user_id:artist_source.artist_id(),source,artist_source:artist_source.clone(),title,artist:artist.clone(),duration_ms:(duration*1000.0) as u64,
            artwork_url:Some(format!("https://archive.org/services/img/{item}")),permalink_url:format!("https://archive.org/details/{item}"),genre:genre.clone(),
            published_at:first(&m["publicdate"]),capabilities:Capabilities{stream:true,download_original:true,local_favorite:true},original_filename:Some(name),license_url:Some(license.clone())};
        if chosen.get(&key).is_none_or(|(r,_)|*r<priority) {chosen.insert(key,(priority,track));}
    }
    chosen.into_values().map(|(_,t)|t).collect()
}
#[cfg(test)]mod tests{
    use super::*;
    fn sample()->Value{serde_json::json!({"metadata":{"identifier":"test-album","mediatype":"audio","creator":"Test Artist","licenseurl":"https://creativecommons.org/publicdomain/zero/1.0/","subject":"ambient music"},"files":[{"name":"Song.flac","source":"original","size":"4096","length":"03:10"}]})}
    #[test]fn requires_explicit_access_license_original_and_sane_file(){
        let v=sample();let t=tracks("test-album",&v);assert_eq!(t.len(),1);assert_eq!(t[0].duration_ms,190000);assert_eq!(t[0].genre.as_deref(),Some("ambient"));
        let mut bad=v.clone();bad["is_dark"]=Value::Bool(true);assert!(tracks("test-album",&bad).is_empty());
        bad=v.clone();bad["metadata"]["licenseurl"]=Value::String("https://creativecommons.org.evil/licenses/by/4.0/".into());assert!(tracks("test-album",&bad).is_empty());
        bad=v.clone();bad["files"][0]["source"]=Value::String("derivative".into());assert!(tracks("test-album",&bad).is_empty());
        bad=v.clone();bad["files"][0]["name"]=Value::String("../Song.flac".into());assert!(tracks("test-album",&bad).is_empty());
    }
}
