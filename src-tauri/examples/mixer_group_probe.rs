//! Own parent/child silent audio sessions only. Never touches other applications.
#[cfg(not(windows))]fn main(){println!("Windows only");}
#[cfg(windows)]fn main(){if let Err(e)=unsafe{probe::run()}{eprintln!("Mixer probe failed: {e}");std::process::exit(1);}}
#[cfg(windows)]mod probe {
    use std::{process::{Child,Command,Stdio},time::{Duration,Instant},os::windows::process::CommandExt};
    use windows::{core::{GUID,Interface},Win32::{System::Com::{CoCreateInstance,CoInitializeEx,CoUninitialize,COINIT_MULTITHREADED,CLSCTX_ALL},Media::Audio::{IMMDeviceEnumerator,MMDeviceEnumerator,IAudioSessionControl2,IAudioSessionManager2,ISimpleAudioVolume,eRender,DEVICE_STATE_ACTIVE,AudioSessionStateExpired}}};
    struct Com;impl Drop for Com{fn drop(&mut self){unsafe{CoUninitialize()}}}
    struct Children(Vec<Child>);impl Drop for Children{fn drop(&mut self){for child in &mut self.0{let _=child.kill();let _=child.wait();}}}
    struct Session {pid:u32,volume:ISimpleAudioVolume,group:GUID}
    unsafe fn sessions(pids:&[u32])->windows::core::Result<Vec<Session>> {
        let enumerator:IMMDeviceEnumerator=CoCreateInstance(&MMDeviceEnumerator,None,CLSCTX_ALL)?;
        let endpoints=enumerator.EnumAudioEndpoints(eRender,DEVICE_STATE_ACTIVE)?;let mut out=Vec::new();
        for i in 0..endpoints.GetCount()? {let device=endpoints.Item(i)?;let Ok(manager)=device.Activate::<IAudioSessionManager2>(CLSCTX_ALL,None)else{continue;};let list=manager.GetSessionEnumerator()?;
            for j in 0..list.GetCount()? {let control=list.GetSession(j)?.cast::<IAudioSessionControl2>()?;let pid=control.GetProcessId()?;
                if !pids.contains(&pid)||control.GetState()?==AudioSessionStateExpired{continue;}
                out.push(Session{pid,volume:control.cast()?,group:control.GetGroupingParam()?});
            }
        }Ok(out)
    }
    unsafe fn wait(pids:&[u32],check:impl Fn(&[Session])->bool)->Result<Vec<Session>,Box<dyn std::error::Error>> {
        let until=Instant::now()+Duration::from_secs(8);
        while Instant::now()<until {let found=sessions(pids)?;if check(&found){return Ok(found);}std::thread::sleep(Duration::from_millis(50));}
        Err("audio session transition timed out".into())
    }
    unsafe fn level(session:&Session,gain:f32,muted:bool)->bool {
        session.volume.GetMasterVolume().is_ok_and(|v|(v-gain).abs()<0.001)&&session.volume.GetMute().is_ok_and(|v|v.as_bool()==muted)
    }
    unsafe fn set(session:&Session,gain:f32,muted:bool)->windows::core::Result<()> {
        session.volume.SetMasterVolume(gain,std::ptr::null())?;session.volume.SetMute(muted,std::ptr::null())
    }
    fn child(children:&mut Children)->Result<u32,Box<dyn std::error::Error>> {
        let child=Command::new(std::env::current_exe()?).arg("--child").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(0x08000000).spawn()?;
        let id=child.id();children.0.push(child);Ok(id)
    }
    pub unsafe fn run()->Result<(),Box<dyn std::error::Error>> {
        CoInitializeEx(None,COINIT_MULTITHREADED).ok()?;let _com=Com;
        let (_stream,handle)=rodio::OutputStream::try_default()?;let sink=rodio::Sink::try_new(&handle)?;
        sink.set_volume(0.0);sink.append(rodio::source::Zero::<f32>::new(2,48000));sink.play();
        if std::env::args().any(|a|a=="--child") {std::thread::sleep(Duration::from_secs(60));return Ok(());}
        let parent=std::process::id();let mut children=Children(Vec::new());
        let initial=wait(&[parent],|s|!s.is_empty())?;
        let original_gain=initial[0].volume.GetMasterVolume()?;let original_mute=initial[0].volume.GetMute()?.as_bool();
        set(&initial[0],0.37,true)?;
        let first=child(&mut children)?;
        let ready=wait(&[parent,first],|s|s.iter().any(|s|s.pid==parent)&&s.iter().any(|s|s.pid==first))?;
        set(ready.iter().find(|s|s.pid==first).unwrap(),0.91,false)?;
        let group=sc_desk::audio_session_group::start(format!("SCDesk-silent-mixer-probe-{parent}"),"SC Desk mixer check".into());
        wait(&[parent,first],|s|s.len()>=2&&s.iter().all(|s|level(s,0.37,true))&&s.iter().all(|x|x.group==s[0].group)&&s[0].group!=GUID::zeroed())?;
        println!("PASS: separate parent/child sessions share a group and inherit the existing native level and mute");
        let current=sessions(&[parent,first])?;set(current.iter().find(|s|s.pid==first).unwrap(),0.61,false)?;
        wait(&[parent,first],|s|s.len()>=2&&s.iter().all(|s|level(s,0.61,false)))?;
        println!("PASS: changing the child session changes native volume and mute");
        let current=sessions(&[parent,first])?;set(current.iter().find(|s|s.pid==parent).unwrap(),0.23,true)?;
        wait(&[parent,first],|s|s.len()>=2&&s.iter().all(|s|level(s,0.23,true)))?;
        let mut old=children.0.remove(0);let _=old.kill();let _=old.wait();let second=child(&mut children)?;
        wait(&[parent,second],|s|s.iter().any(|s|s.pid==second)&&s.iter().all(|s|level(s,0.23,true)))?;
        println!("PASS: restarting an engine preserves the common system mixer level");
        for session in sessions(&[parent,second])? {set(&session,original_gain,original_mute)?;}
        std::thread::sleep(Duration::from_millis(400));drop(group);drop(children);drop(sink);
        Ok(())
    }
}
