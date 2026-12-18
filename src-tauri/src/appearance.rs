//! One shared UI, with only the selected layout stylesheet loaded at startup.
use std::sync::{Arc,atomic::{AtomicBool,Ordering}};
use tauri::{AppHandle,State};
use crate::{state::AppState,player::Player,error::{AppError,AppResult}};

static CHANGING:AtomicBool=AtomicBool::new(false);
struct ChangeGuard{committed:bool}
impl Drop for ChangeGuard{fn drop(&mut self){if !self.committed{CHANGING.store(false,Ordering::Release);}}}

fn valid(mode:&str)->bool{matches!(mode,"classic"|"canvas")}

#[tauri::command]
pub async fn appearance_change(app:AppHandle,state:State<'_,AppState>,player:State<'_,Arc<Player>>,mode:String)->AppResult<bool>{
    if !valid(&mode){return Err(AppError::Config("Неизвестный режим оформления".into()));}
    if state.config.get().appearance_mode==mode{return Ok(false);}
    if CHANGING.swap(true,Ordering::AcqRel){return Err(AppError::Config("Перезапуск уже подготовлен".into()));}
    let mut guard=ChangeGuard{committed:false};
    tokio::time::timeout(std::time::Duration::from_secs(5),player.inner().shutdown_checkpoint()).await
        .map_err(|_|AppError::Other("Сохранение очереди заняло слишком много времени. Попробуйте ещё раз.".into()))??;
    state.config.update(|c|{c.appearance_mode=mode;c.appearance_reopen=true;})?;
    guard.committed=true;
    // Return the IPC response before requesting the normal checkpointed exit.
    tauri::async_runtime::spawn(async move{
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        app.request_restart();
    });
    Ok(true)
}

#[cfg(test)]mod tests{
    use super::*;
    #[test]fn mode_whitelist_rejects_paths_and_unknown_modes(){
        assert!(valid("classic")&&valid("canvas"));assert!(!valid("../custom.css")&&!valid("other"));
    }
    #[test]fn a_late_ui_save_cannot_revert_the_mode_or_remove_the_playback_preferences(){
        let path=std::env::temp_dir().join(format!("scdesk-appearance-{}.json",rand::random::<u64>()));
        let cfg=crate::config::ConfigStore::load(path.clone());
        assert_eq!(cfg.get().appearance_mode,"classic");
        cfg.update(|c|{c.appearance_mode="canvas".into();c.appearance_reopen=true;}).unwrap();
        cfg.update(|c|c.ui=serde_json::json!({"theme":"oled","qualityAutoUpgrade":true})).unwrap();
        let loaded=crate::config::ConfigStore::load(path.clone());assert_eq!(loaded.get().appearance_mode,"canvas");
        assert!(loaded.get().appearance_reopen);assert_eq!(loaded.get().ui["theme"],"oled");
        loaded.update(|c|c.appearance_reopen=false).unwrap();
        assert_eq!(crate::config::ConfigStore::load(path.clone()).get().appearance_mode,"canvas");
        let _=std::fs::remove_file(path);
    }
}
