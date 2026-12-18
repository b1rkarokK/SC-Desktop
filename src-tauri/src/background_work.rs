//! One memory-heavy analysis at a time; playback never waits for this permit.
use std::sync::atomic::{AtomicBool,Ordering};
static BUSY:AtomicBool=AtomicBool::new(false);
static COMPUTING:AtomicBool=AtomicBool::new(false);
pub struct ComputePermit;
impl Drop for ComputePermit{fn drop(&mut self){COMPUTING.store(false,Ordering::Release);}}
pub struct Permit;
impl Drop for Permit{fn drop(&mut self){BUSY.store(false,Ordering::Release);}}
pub fn acquire()->Option<Permit>{BUSY.compare_exchange(false,true,Ordering::AcqRel,Ordering::Acquire).ok().map(|_|Permit)}
pub fn wait()->Option<ComputePermit>{let deadline=std::time::Instant::now()+std::time::Duration::from_secs(30);loop{if COMPUTING.compare_exchange(false,true,Ordering::AcqRel,Ordering::Acquire).is_ok(){return Some(ComputePermit);}if std::time::Instant::now()>=deadline{return None;}std::thread::sleep(std::time::Duration::from_millis(100));}}
pub fn active()->bool{BUSY.load(Ordering::Acquire)}
pub fn available()->bool{
    #[cfg(windows)] unsafe{
        use windows_sys::Win32::System::{SystemInformation::{GlobalMemoryStatusEx,MEMORYSTATUSEX},Threading::GetSystemTimes};
        use windows_sys::Win32::Foundation::FILETIME;
        static PREVIOUS:std::sync::Mutex<Option<(u64,u64)>>=std::sync::Mutex::new(None);
        let mut memory:MEMORYSTATUSEX=std::mem::zeroed();memory.dwLength=std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut memory)==0||memory.ullAvailPhys<1536*1024*1024||memory.ullAvailPageFile<1536*1024*1024{return false;}
        let mut idle:FILETIME=std::mem::zeroed();let mut kernel=idle;let mut user=idle;
        if GetSystemTimes(&mut idle,&mut kernel,&mut user)==0{return false;}
        let value=|v:FILETIME|(u64::from(v.dwHighDateTime)<<32)|u64::from(v.dwLowDateTime);
        let current=(value(idle),value(kernel)+value(user));let mut previous=PREVIOUS.lock().unwrap_or_else(|e|e.into_inner());
        // Background analysis should only run when the machine is truly idle.
        // 85% idle caps this work to quiet periods instead of competing with
        // foreground apps on mid-range PCs.
        let allowed=previous.map_or(false,|old|{let total=current.1.saturating_sub(old.1);total>0&&current.0.saturating_sub(old.0) as f64/total as f64>0.85});
        *previous=Some(current);allowed
    }
    #[cfg(not(windows))] {true}
}
pub struct LowPriority(#[cfg(windows)] i32);
impl LowPriority{
    pub fn new()->Self{
        #[cfg(windows)] unsafe{use windows_sys::Win32::System::Threading::*;let old=GetThreadPriority(GetCurrentThread());SetThreadPriority(GetCurrentThread(),THREAD_PRIORITY_LOWEST);Self(old)}
        #[cfg(not(windows))] {Self()}
    }
}
impl Drop for LowPriority{fn drop(&mut self){#[cfg(windows)] unsafe{use windows_sys::Win32::System::Threading::*;SetThreadPriority(GetCurrentThread(),self.0);}}}
#[cfg(test)]mod tests{
    #[test]fn a_heavy_job_releases_its_budget_on_drop(){let first=super::acquire().unwrap();assert!(super::active());assert!(super::acquire().is_none());let compute=super::wait().unwrap();drop(compute);drop(first);assert!(super::acquire().is_some());}
}
