//! Anonymous read-only smoke check; no account or application profile is opened.
use sc_desk::{catalog_core,archive_metadata,audius_metadata,audio_quality,audio_decode};
use std::{sync::Arc,time::Duration};
#[tokio::main]
async fn main()->Result<(),Box<dyn std::error::Error>> {
    let path=std::env::args().nth(1).ok_or("pass an Archive metadata fixture path")?;
    let raw=std::fs::read(path)?;let root:serde_json::Value=serde_json::from_slice(&raw)?;
    let item=root["metadata"]["identifier"].as_str().ok_or("missing item")?;
    let track=archive_metadata::tracks(item,&root).into_iter().find(|t|t.original_filename.as_deref().is_some_and(|s|s.ends_with(".flac"))&&root["files"].as_array().unwrap().iter().any(|f|f["name"].as_str()==t.original_filename.as_deref()&&f["size"].as_str().and_then(|s|s.parse::<u64>().ok()).is_some_and(|s|s<20_000_000))).ok_or("no accepted small original FLAC")?;
    assert!(catalog_core::is_external(track.id));
    let (item,file)=track.source.archive_parts().ok_or("bad source identity")?;
    let mut url=url::Url::parse("https://archive.org/download/")?;
    {let mut p=url.path_segments_mut().map_err(|_|"bad base")?;p.pop_if_empty().push(item);for part in file.split('/') {p.push(part);}}
    let client=reqwest::Client::builder().timeout(Duration::from_secs(60)).build()?;
    let mut response=client.get(url).send().await?.error_for_status()?;let mut data=Vec::new();
    while let Some(chunk)=response.chunk().await? {if data.len()+chunk.len()>20_000_000{return Err("file exceeds probe budget".into());}data.extend_from_slice(&chunk);}
    let quality=audio_quality::inspect(&data).ok_or("unverified format")?;
    assert!(quality.lossless);assert_eq!(quality.codec,"FLAC");
    let decoder=audio_decode::open(Arc::new(data))?;
    let samples:Vec<_>=decoder.take(48000).collect();assert!(!samples.is_empty());assert!(samples.iter().all(|v|v.is_finite()));
    println!("PASS: a public original FLAC is accepted, downloaded, verified ({} Hz / {:?} bits) and decoded without playing sound",quality.sample_rate,quality.bit_depth);
    let response:serde_json::Value=serde_json::from_slice(&client.get("https://api.audius.co/v1/tracks/search").query(&[("query","ambient"),("limit","10"),("app_name","SCDesk")]).send().await?.error_for_status()?.bytes().await?)?;
    let tracks:Vec<_>=response["data"].as_array().ok_or("missing Audius data")?.iter().filter_map(audius_metadata::parse_track).collect();
    assert!(!tracks.is_empty(),"no accepted public Audius tracks");
    let track=&tracks[0];assert!(track.capabilities.stream);assert!(catalog_core::is_external(track.id));
    let mut response=client.get(format!("https://api.audius.co/v1/tracks/{}/stream?app_name=SCDesk",track.source.id)).send().await?.error_for_status()?;
    let mut prefix=Vec::new();while prefix.len()<128_000 {let Some(chunk)=response.chunk().await?else{break;};prefix.extend_from_slice(&chunk);}
    let decoder=audio_decode::open(Arc::new(prefix))?;assert!(decoder.take(4800).count()>0);
    println!("PASS: anonymous Audius search and public stream decode work without a SoundCloud account");
    Ok(())
}
