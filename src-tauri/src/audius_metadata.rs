use serde_json::Value;
use crate::catalog_core::{Capabilities,SourceRef,Track};

fn string(v:&Value)->Option<String>{v.as_str().filter(|s|!s.trim().is_empty()).map(str::to_owned)}
pub fn parse_track(v:&Value)->Option<Track>{
    let source=SourceRef::audius(v["id"].as_str()?)?;
    let artist_source=SourceRef::audius(v["user"]["id"].as_str()?)?;
    let yes=|key:&str|v[key].as_bool()==Some(true);
    let restricted=v["allowed_api_keys"].as_array().is_some_and(|keys|!keys.is_empty());
    let stream=yes("is_streamable") && yes("is_available") && !yes("is_stream_gated")
        && !yes("is_delete") && !yes("is_unlisted") && !restricted && v["access"]["stream"].as_bool()==Some(true);
    if !stream{return None;}
    let download_original=yes("is_downloadable")&&yes("is_original_available")&&!yes("is_download_gated")
        &&v["access"]["download"].as_bool()==Some(true);
    let duration=v["duration"].as_u64()?.checked_mul(1000)?;
    let title=string(&v["title"])?;let artist=string(&v["user"]["name"]).or_else(||string(&v["user"]["handle"]))?;
    let permalink=v["permalink"].as_str().filter(|s|s.starts_with('/')&&!s.starts_with("//"))
        .map(|p|format!("https://audius.co{p}"))?;
    let artwork_url=[&v["artwork"],&v["user"]["profile_picture"]].into_iter()
        .flat_map(|images|["480x480","1000x1000","150x150"].map(|size|&images[size]))
        .filter_map(string).find(|s|crate::cover_policy::public_image_url(s));
    Some(Track{id:source.track_id(),user_id:artist_source.artist_id(),source,artist_source,title,artist,duration_ms:duration,
        artwork_url,permalink_url:permalink,genre:string(&v["genre"]),original_filename:string(&v["orig_filename"]),
        published_at:string(&v["created_at"]),capabilities:Capabilities{stream:true,download_original,local_favorite:true},license_url:None})
}

#[cfg(test)]
mod tests{
    use super::*;
    fn sample()->Value{serde_json::json!({"id":"YZv07","title":"Lofi","duration":45,"permalink":"/test/lofi",
        "user":{"id":"DBXOQ","name":"Test"},"is_streamable":true,"is_available":true,"access":{"stream":true,"download":true},
        "is_original_available":false,"is_downloadable":false,"orig_filename":"claimed.flac"})}
    #[test]
    fn access_download_alone_does_not_grant_original_download_or_prove_lossless(){
        let track=parse_track(&sample()).unwrap();assert!(!track.capabilities.download_original);
        assert_eq!(track.original_filename.as_deref(),Some("claimed.flac"));
    }
    #[test]
    fn restricted_hidden_or_gated_music_is_not_in_the_public_catalog(){
        for key in ["is_stream_gated","is_delete","is_unlisted"]{let mut v=sample();v[key]=Value::Bool(true);assert!(parse_track(&v).is_none());}
        let mut v=sample();v["allowed_api_keys"]=serde_json::json!(["other-app"]);assert!(parse_track(&v).is_none());
        v=sample();v["access"]["stream"]=Value::Bool(false);assert!(parse_track(&v).is_none());
    }
    #[test]
    fn original_download_requires_every_availability_flag(){
        let mut v=sample();v["is_downloadable"]=Value::Bool(true);v["is_original_available"]=Value::Bool(true);
        assert!(parse_track(&v).unwrap().capabilities.download_original);
        v["is_download_gated"]=Value::Bool(true);assert!(!parse_track(&v).unwrap().capabilities.download_original);
    }
    #[test]fn artwork_tries_other_sizes_then_artist_avatar(){
        let mut v=sample();v["artwork"]=serde_json::json!({"480x480":"http://localhost/bad","150x150":"https://node.example.org/track.jpg"});
        v["user"]["profile_picture"]=serde_json::json!({"480x480":"https://node.example.org/artist.jpg"});
        assert_eq!(parse_track(&v).unwrap().artwork_url.as_deref(),Some("https://node.example.org/track.jpg"));
        v["artwork"]=Value::Null;
        assert_eq!(parse_track(&v).unwrap().artwork_url.as_deref(),Some("https://node.example.org/artist.jpg"));
    }
}
