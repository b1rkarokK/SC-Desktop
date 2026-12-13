//! Credentials use user-bound Windows encryption, or the OS keyring.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::AppResult;

const SERVICE: &str = "dev.scdesk.app";

/// A second copy for tests (env `SCDESK_PROFILE`, e.g. a second account) lives apart: own keyring entry.
pub fn profile() -> Option<String> {
    std::env::var("SCDESK_PROFILE").ok().map(|p| p.trim().to_owned()).filter(|p| !p.is_empty())
}
const ACCOUNT: &str = "credentials";
static VAULT:std::sync::OnceLock<std::path::PathBuf>=std::sync::OnceLock::new();
pub fn init_storage(app:&tauri::AppHandle){
    use sha2::{Digest,Sha256};
    if let Ok(local)=crate::portable::local(app){let p=profile().unwrap_or_default();let _=VAULT.set(local.join("credentials").join(format!("soundcloud-{}.dpapi",hex::encode(Sha256::digest(p.as_bytes())))));}
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Credentials {
    pub client_id: String,
    pub oauth_token: String,
    #[serde(default)]
    pub genius_token: Option<String>,
    /// The login token of ANOTHER account, used only to get the audio (e.g. the one that has the Go+ subscription while
    /// the library, likes and friends stay on the main account).
    #[serde(default)]
    pub stream_token: Option<String>,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("client_id", &"<redacted>")
            .field("oauth_token", &"<redacted>")
            .field("genius_token", &self.genius_token.as_ref().map(|_| "<redacted>"))
            .field("stream_token", &self.stream_token.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

fn entry() -> AppResult<keyring::Entry> {
    let service = match profile() {
        Some(p) => format!("{SERVICE}.{p}"),
        None => SERVICE.to_owned(),
    };
    Ok(keyring::Entry::new(&service, ACCOUNT)?)
}

pub fn load() -> AppResult<Option<Credentials>> {
    #[cfg(windows)]
    if let Some(path)=VAULT.get().filter(|p|p.exists()){return Ok(serde_json::from_str(&crate::protected_login::load(path)?)?);}
    match entry()?.get_password() {
        Ok(json) => Ok(Some(serde_json::from_str(&json)?)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn save(creds: &Credentials) -> AppResult<()> {
    #[cfg(windows)]
    if let Some(path)=VAULT.get(){crate::protected_login::save(path,&serde_json::to_string(creds)?)?;return Ok(());}
    entry()?.set_password(&serde_json::to_string(creds)?)?;
    Ok(())
}

pub fn clear() -> AppResult<()> {
    #[cfg(windows)]
    if let Some(path)=VAULT.get(){
        // A tombstone prevents a stale legacy keyring entry restoring a logged-out account.
        crate::protected_login::save(path,"null")?;let _=entry().and_then(|e|Ok(e.delete_credential()?));return Ok(());
    }
    match entry()?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.into()),
    }
}
