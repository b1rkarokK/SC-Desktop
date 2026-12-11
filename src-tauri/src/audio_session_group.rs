//! Group only this process and its own WebView descendants, per output endpoint.
//! Never changes endpoint master volume or another application's sessions.
use std::sync::{Arc,atomic::{AtomicBool,Ordering}};
pub struct SessionGroup {stop:Arc<AtomicBool>,worker:Option<std::thread::JoinHandle<()>>}
impl Drop for SessionGroup {fn drop(&mut self){self.stop.store(true,Ordering::Relaxed);if let Some(worker)=self.worker.take(){let _=worker.join();}}}
pub fn start(namespace:String,label:String)->SessionGroup {
    let stop=Arc::new(AtomicBool::new(false));let shutdown=stop.clone();
    let worker=std::thread::Builder::new().name("audio-session-group".into()).spawn(move||run(namespace,label,shutdown)).ok();
    SessionGroup{stop,worker}
}
#[cfg(not(windows))]fn run(_:String,_:String,_:Arc<AtomicBool>){}
#[cfg(windows)]fn run(namespace:String,label:String,stop:Arc<AtomicBool>) {
    use std::{collections::HashMap,time::Duration};
    use windows::{core::{GUID,HSTRING,Interface,PWSTR},Win32::{Foundation::{CloseHandle,FILETIME},System::{Com::{CoCreateInstance,CoInitializeEx,CoUninitialize,CoTaskMemFree,COINIT_MULTITHREADED,CLSCTX_ALL},Diagnostics::ToolHelp::{CreateToolhelp32Snapshot,Process32FirstW,Process32NextW,PROCESSENTRY32W,TH32CS_SNAPPROCESS},Threading::{OpenProcess,GetProcessTimes,PROCESS_QUERY_LIMITED_INFORMATION}},Media::Audio::{IMMDeviceEnumerator,MMDeviceEnumerator,IAudioSessionManager2,IAudioSessionControl2,ISimpleAudioVolume,eRender,DEVICE_STATE_ACTIVE,AudioSessionStateExpired,AudioSessionStateActive}}};
    use crate::mixer_group::{Group,Level,Observation,descendant};
    struct Com;impl Drop for Com {fn drop(&mut self){unsafe{CoUninitialize()}}}
    fn owned_parents()->HashMap<u32,u32>{unsafe{
        let Ok(snapshot)=CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS,0)else{return HashMap::new();};
        let mut entry=PROCESSENTRY32W{dwSize:std::mem::size_of::<PROCESSENTRY32W>() as u32,..Default::default()};let mut out=HashMap::new();
        if Process32FirstW(snapshot,&mut entry).is_ok(){loop{out.insert(entry.th32ProcessID,entry.th32ParentProcessID);if Process32NextW(snapshot,&mut entry).is_err(){break;}}}
        let _=CloseHandle(snapshot);out
    }}
    fn created(pid:u32)->Option<u64>{unsafe{
        let h=OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION,false,pid).ok()?;
        let (mut birth,mut exit,mut kernel,mut user)=(FILETIME::default(),FILETIME::default(),FILETIME::default(),FILETIME::default());
        let ok=GetProcessTimes(h,&mut birth,&mut exit,&mut kernel,&mut user).is_ok();let _=CloseHandle(h);
        ok.then_some((u64::from(birth.dwHighDateTime)<<32)|u64::from(birth.dwLowDateTime))
    }}
    fn owned(pid:u32,root:u32,parents:&HashMap<u32,u32>)->bool {
        if !descendant(pid,root,parents){return false;}
        let mut current=pid;
        while current!=root {let Some(parent)=parents.get(&current)else{return false;};
            match (created(current),created(*parent)){(Some(child),Some(parent)) if child>=parent=>{},_=>return false,}
            current=*parent;
        }true
    }
    unsafe fn string(p:PWSTR)->String {let value=p.to_string().unwrap_or_default();CoTaskMemFree(Some(p.0.cast()));value}
    unsafe {
        if CoInitializeEx(None,COINIT_MULTITHREADED).is_err(){tracing::warn!("Windows audio session grouping COM initialization failed");return;}
        let _com=Com;
        use sha2::{Digest,Sha256};let digest=Sha256::digest(namespace.as_bytes());
        let group=GUID::from_u128(u128::from_be_bytes(digest[..16].try_into().unwrap()));
        let event=GUID::from_u128(0x84b9efb2_d090_4a1f_99c3_b592fb8fe009);
        let label=HSTRING::from(label);let icon=HSTRING::from(format!("{},0",std::env::current_exe().unwrap_or_default().display()));
        let root=std::process::id();let mut states:HashMap<String,Group>=HashMap::new();
        while !stop.load(Ordering::Relaxed) {
            let parents=owned_parents();
            let scan=(||->windows::core::Result<()> {
                let enumerator:IMMDeviceEnumerator=CoCreateInstance(&MMDeviceEnumerator,None,CLSCTX_ALL)?;
                let endpoints=enumerator.EnumAudioEndpoints(eRender,DEVICE_STATE_ACTIVE)?;
                for endpoint in 0..endpoints.GetCount()? {
                    let Ok(device)=endpoints.Item(endpoint)else{continue;};let Ok(id)=device.GetId()else{continue;};let key=string(id);
                    let Ok(manager)=device.Activate::<IAudioSessionManager2>(CLSCTX_ALL,None)else{continue;};
                    let Ok(sessions)=manager.GetSessionEnumerator()else{continue;};
                    let mut controls=Vec::new();let mut observations=Vec::new();
                    let Ok(count)=sessions.GetCount()else{continue;};
                    for index in 0..count {
                        let Ok(control)=sessions.GetSession(index).and_then(|c|c.cast::<IAudioSessionControl2>())else{continue;};
                        let Ok(pid)=control.GetProcessId()else{continue;};if !owned(pid,root,&parents){continue;}
                        let Ok(state)=control.GetState()else{continue;};if state==AudioSessionStateExpired {continue;}
                        let Ok(volume)=control.cast::<ISimpleAudioVolume>()else{continue;};
                        let (Ok(gain),Ok(muted),Ok(id))=(volume.GetMasterVolume(),volume.GetMute(),control.GetSessionInstanceIdentifier())else{continue;};
                        let id=string(id);let level=Level{gain,muted:muted.as_bool()};
                        if control.GetGroupingParam().ok()!=Some(group) {
                            let _=control.SetGroupingParam(&group,&event);let _=control.SetDisplayName(&label,&event);let _=control.SetIconPath(&icon,&event);
                        }
                        observations.push(Observation{id:id.clone(),level,native:pid==root,active:state==AudioSessionStateActive});
                        controls.push((id,volume,level));
                    }
                    let state=states.entry(key).or_default();
                    if let Some(target)=state.target(&observations){for(id,volume,before)in controls {
                        let gain=if (before.gain-target.gain).abs()<0.0001||volume.SetMasterVolume(target.gain,&event).is_ok(){target.gain}else{before.gain};
                        let muted=if before.muted==target.muted||volume.SetMute(target.muted,&event).is_ok(){target.muted}else{before.muted};
                        state.applied(id,Level{gain,muted});
                    }}
                }Ok(())
            })();
            if scan.is_err(){/* endpoint changes are transient; retry without opening any render stream */}
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}
