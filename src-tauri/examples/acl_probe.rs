//! Hidden native WebViews exercise actual IPC permissions, without app state,
//! credentials, account network traffic or audio. A login view must have no IPC.
use std::sync::atomic::{AtomicUsize,Ordering};
use tauri::{WebviewUrl,WebviewWindowBuilder};
static REPORTS:AtomicUsize=AtomicUsize::new(0);
#[tauri::command]
fn qa_report(app:tauri::AppHandle,allowed:bool,expected:bool) {
    if allowed!=expected {eprintln!("FAIL: event IPC access did not match window capability");app.exit(1);return;}
    println!("PASS: event IPC {} for {}",if allowed {"allowed"}else{"denied"},if expected {"main window"}else{"login window"});
    if REPORTS.fetch_add(1,Ordering::SeqCst)+1==2 {app.exit(0);}
}
fn main() {
    tauri::Builder::default().invoke_handler(tauri::generate_handler![qa_report]).setup(|app|{
        let timeout=app.handle().clone();std::thread::spawn(move||{std::thread::sleep(std::time::Duration::from_secs(20));if REPORTS.load(Ordering::SeqCst)<2 {eprintln!("FAIL: hidden IPC probe timed out");timeout.exit(2);}});
        let dir=std::env::temp_dir().join(format!("scdesk-acl-probe-{}",std::process::id()));
        for (label,expected) in [("main",true),("sc-login",false)] {
            let script=format!(r#"window.addEventListener('DOMContentLoaded',async()=>{{const api=window.__TAURI_INTERNALS__;let allowed=false;try{{const handler=api.transformCallback(()=>{{}});const eventId=await api.invoke('plugin:event|listen',{{event:'qa-native-probe',target:{{kind:'Any'}},handler}});await api.invoke('plugin:event|unlisten',{{event:'qa-native-probe',eventId}});allowed=true;}}catch(e){{}}await api.invoke('qa_report',{{allowed,expected:{expected}}});}});"#);
            WebviewWindowBuilder::new(app,label,WebviewUrl::App("index.html".into())).data_directory(dir.clone()).visible(false).initialization_script(&script).build()?;
        }
        Ok(())
    }).build(tauri::generate_context!()).expect("native ACL probe builds").run(|_,_|{});
}
