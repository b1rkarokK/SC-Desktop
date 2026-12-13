//! Windows user-bound encrypted fallback when Credential Manager cannot accept entries.
use std::{io::{self,Write},path::Path};
use windows_sys::Win32::{Foundation::LocalFree,Security::Cryptography::{CryptProtectData,CryptUnprotectData,CRYPT_INTEGER_BLOB,CRYPTPROTECT_UI_FORBIDDEN}};
const MAX_PLAIN:usize=2*1024*1024;
const MAX_ENCRYPTED:usize=MAX_PLAIN+4096;

fn transform(input:&[u8],scope:&[u8],protect:bool)->io::Result<Vec<u8>> {
    if input.is_empty()||input.len()>if protect{MAX_PLAIN}else{MAX_ENCRYPTED}{return Err(io::Error::other("Invalid protected credential size"));}
    let data=CRYPT_INTEGER_BLOB{cbData:input.len() as u32,pbData:input.as_ptr() as *mut u8};
    let entropy=CRYPT_INTEGER_BLOB{cbData:scope.len() as u32,pbData:scope.as_ptr() as *mut u8};
    let mut out=CRYPT_INTEGER_BLOB{cbData:0,pbData:std::ptr::null_mut()};
    // DPAPI uses the current Windows user; UI and machine-wide protection are disabled.
    let ok=unsafe{if protect{CryptProtectData(&data,std::ptr::null(),&entropy,std::ptr::null(),std::ptr::null(),CRYPTPROTECT_UI_FORBIDDEN,&mut out)}else{CryptUnprotectData(&data,std::ptr::null_mut(),&entropy,std::ptr::null(),std::ptr::null(),CRYPTPROTECT_UI_FORBIDDEN,&mut out)}};
    if ok==0{return Err(io::Error::last_os_error());}
    let bytes=unsafe{std::slice::from_raw_parts(out.pbData,out.cbData as usize).to_vec()};
    unsafe{LocalFree(out.pbData as *mut _);}
    Ok(bytes)
}
fn scope(path:&Path)->Vec<u8>{format!("dev.scdesk.yandex:{}",path.file_name().unwrap_or_default().to_string_lossy()).into_bytes()}
pub fn save(path:&Path,value:&str)->io::Result<()> {
    let encrypted=transform(value.as_bytes(),&scope(path),true)?;
    if let Some(parent)=path.parent(){std::fs::create_dir_all(parent)?;}
    let temporary=path.with_extension(format!("{:016x}.tmp",rand::random::<u64>()));
    let result=(||{let mut f=std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;f.write_all(&encrypted)?;f.sync_all()?;drop(f);std::fs::rename(&temporary,path)})();
    if result.is_err(){let _=std::fs::remove_file(temporary);}result
}
pub fn load(path:&Path)->io::Result<String>{
    let f=std::fs::File::open(path)?;if f.metadata()?.len()>MAX_ENCRYPTED as u64{return Err(io::Error::other("Invalid protected credential size"));}
    let data=std::fs::read(path)?;String::from_utf8(transform(&data,&scope(path),false)?).map_err(|_|io::Error::other("Invalid protected credential"))
}
pub fn clear(path:&Path)->io::Result<()>{match std::fs::remove_file(path){Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(()),r=>r}}
#[cfg(test)]mod tests{
    use super::*;
    #[test]fn a_large_subscription_survives_reload(){
        let p=std::env::temp_dir().join(format!("scdesk-vpn-{:016x}.dpapi",rand::random::<u64>()));
        let value="synthetic-subscription-".repeat(8000);
        save(&p,&value).unwrap();assert_eq!(load(&p).unwrap(),value);clear(&p).unwrap();
    }
    #[test]fn encrypted_login_survives_reload_and_replacement(){
        let p=std::env::temp_dir().join(format!("scdesk-login-{:016x}.dpapi",rand::random::<u64>()));
        save(&p,"synthetic-session-one").unwrap();assert_eq!(load(&p).unwrap(),"synthetic-session-one");
        assert!(!std::fs::read(&p).unwrap().windows(17).any(|s|s==b"synthetic-session"));
        save(&p,"synthetic-session-two").unwrap();assert_eq!(load(&p).unwrap(),"synthetic-session-two");
        let mut bytes=std::fs::read(&p).unwrap();let at=bytes.len()/2;bytes[at]^=1;std::fs::write(&p,bytes).unwrap();assert!(load(&p).is_err());
        clear(&p).unwrap();assert!(!p.exists());
    }
}
