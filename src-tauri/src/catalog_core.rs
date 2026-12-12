//! Provider identity and explicit access capabilities, independent of SoundCloud models.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all="snake_case")]
pub enum Provider { Audius, Archive, Yandex }
impl Provider {pub fn key(&self)->&'static str {match self {Self::Audius=>"audius",Self::Archive=>"archive",Self::Yandex=>"yandex"}}}

pub const EXTERNAL_BASE: u64 = 1 << 48;
pub fn is_external(id:u64)->bool { (EXTERNAL_BASE..(EXTERNAL_BASE*2)).contains(&id) }
pub fn is_external_artist(id:u64)->bool { ((2<<48)..(3<<48)).contains(&id) }

#[derive(Debug,Clone,Serialize,Deserialize,PartialEq,Eq)]
pub struct Origin { pub reference:SourceRef, pub capabilities:Capabilities, #[serde(default)] pub license_url:Option<String> }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceRef { pub provider: Provider, pub id: String }
impl SourceRef {
    pub fn yandex(id:&str)->Option<Self>{
        (!id.is_empty()&&id.len()<=24&&id.bytes().all(|b|b.is_ascii_digit())).then(||Self{provider:Provider::Yandex,id:id.into()})
    }
    pub fn audius(id: &str) -> Option<Self> {
        (!id.is_empty() && id.len()<=64 && id.bytes().all(|b|b.is_ascii_alphanumeric()))
            .then(||Self {provider:Provider::Audius,id:id.into()})
    }
    pub fn archive(item:&str,file:&str)->Option<Self> {
        (valid_item(item)&&!file.is_empty()&&file.len()<=512&&!file.contains(['\\','\0','\r','\n'])
            &&file.split('/').all(|p|!p.is_empty()&&p!="."&&p!=".."))
            .then(||Self{provider:Provider::Archive,id:format!("{item}/{file}")})
    }
    pub fn archive_parts(&self)->Option<(&str,&str)> {
        if self.provider!=Provider::Archive{return None;}
        let (item,file)=self.id.split_once('/')?;
        Self::archive(item,file).filter(|s|s==self).map(|_|(item,file))
    }
    /// Reserved namespaces below the existing local-file range (2^52).
    /// The repository must reject a conflicting source identity, never silently alias it.
    pub fn track_id(&self) -> u64 { identity(1,&format!("{}/{}",self.provider.key(),self.id)) }
    pub fn artist_id(&self) -> u64 { identity(2,&format!("{}/{}",self.provider.key(),self.id)) }
}
pub fn valid_item(item:&str)->bool {!item.is_empty()&&item.len()<=200&&item!="."&&item!=".."&&item.bytes().all(|b|b.is_ascii_alphanumeric()||b"_-.".contains(&b))}
fn identity(namespace:u64,id:&str)->u64 {
    let hash=Sha256::digest(id.as_bytes());
    let suffix=hash[..6].iter().fold(0u64,|n,b|(n<<8)|u64::from(*b));
    (namespace<<48)|suffix
}

#[derive(Debug,Clone,Serialize,Deserialize,PartialEq,Eq)]
pub struct Capabilities {
    pub stream: bool,
    pub download_original: bool,
    /// Favorites remain in SC Desk; no account mutation is implied by public read access.
    pub local_favorite: bool,
}

#[derive(Debug,Clone,Serialize,Deserialize)]
pub struct Track {
    pub id:u64,
    pub source:SourceRef,
    pub artist_source:SourceRef,
    pub user_id:u64,
    pub title:String,
    pub artist:String,
    pub duration_ms:u64,
    pub artwork_url:Option<String>,
    pub permalink_url:String,
    pub genre:Option<String>,
    #[serde(default)]
    pub published_at:Option<String>,
    pub capabilities:Capabilities,
    /// A filename is not proof of codec, bitrate or lossless provenance.
    pub original_filename:Option<String>,
    #[serde(default)]
    pub license_url:Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identities_are_stable_exact_in_javascript_and_separate_from_local_files() {
        let a=SourceRef::audius("YZv07").unwrap();
        assert_eq!(a.track_id(),SourceRef::audius("YZv07").unwrap().track_id());
        assert_ne!(a.track_id(),a.artist_id());
        assert!(a.track_id()>=1<<48&&a.track_id()<1<<49);
        assert!(a.artist_id()<1<<52);assert_eq!(a.track_id() as f64 as u64,a.track_id());
        for invalid in ["","../x","id?token=secret","https://host/track"] {assert!(SourceRef::audius(invalid).is_none());}
    }
}
