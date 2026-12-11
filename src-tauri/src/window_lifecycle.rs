//! Native recovery when the web UI cannot answer a system close request.
use std::sync::atomic::{AtomicBool,Ordering};
use tauri::{AppHandle,Manager,Emitter};
use tauri_plugin_dialog::{DialogExt,MessageDialogButtons,MessageDialogResult};
static GUARD:std::sync::LazyLock<crate::close_guard::CloseGuard>=std::sync::LazyLock::new(Default::default);
static NATIVE_DIALOG:AtomicBool=AtomicBool::new(false);
#[tauri::command]
pub fn main_close_ack()->bool {GUARD.acknowledge();!NATIVE_DIALOG.load(Ordering::SeqCst)}
pub fn request(app:&AppHandle) {
    let ticket=GUARD.begin();let _=app.emit_to("main","window:close-requested",());
    let app=app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        if !GUARD.pending(ticket)||app.get_webview_window("main").is_none(){return;}
        if NATIVE_DIALOG.swap(true,Ordering::SeqCst){return;}
        if !GUARD.pending(ticket){NATIVE_DIALOG.store(false,Ordering::SeqCst);return;}
        let action=app.state::<crate::state::AppState>().config.get().ui["closeAction"].as_str().unwrap_or("ask").to_owned();
        tracing::warn!("main window did not acknowledge close, using native fallback");
        match action.as_str(){
            "quit"=>{NATIVE_DIALOG.store(false,Ordering::SeqCst);app.exit(0);},
            "tray"=>{NATIVE_DIALOG.store(false,Ordering::SeqCst);crate::tray::hide_main(&app);},
            _=>{
                let callback_app=app.clone();
                app.dialog().message("Интерфейс не ответил на закрытие. Можно выйти из SC Desk или свернуть программу в трей.")
                    .title("Закрыть SC Desk?").buttons(MessageDialogButtons::YesNoCancelCustom("Выйти".into(),"В трей".into(),"Отмена".into()))
                    .show_with_result(move|result|{NATIVE_DIALOG.store(false,Ordering::SeqCst);match result {
                        MessageDialogResult::Yes=>callback_app.exit(0),MessageDialogResult::No=>crate::tray::hide_main(&callback_app),
                        MessageDialogResult::Custom(s) if s=="Выйти"=>callback_app.exit(0),
                        MessageDialogResult::Custom(s) if s=="В трей"=>crate::tray::hide_main(&callback_app),_=>{}}});
            }
        }
    });
}
