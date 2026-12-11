use std::sync::Arc;
use tauri::{AppHandle,State,Emitter,Manager};
use crate::{state::AppState,player::Player,error::AppResult};
#[tauri::command]
pub fn player_retry(player:State<'_,Arc<Player>>){player.resume();}
#[tauri::command]
pub fn sound_preset_set(app:AppHandle,state:State<'_,AppState>,player:State<'_,Arc<Player>>,depth:u8,space:u8)->AppResult<()> {
    let eq=crate::sound_preset::depth(depth);let mut fx=state.config.get().fx;fx.reverb=f32::from(space.min(20))/100.0;
    let device=player.current_device();
    state.config.update(|c|{c.eq=eq.clone();c.fx=fx.clone();if c.eq_per_device {if let Some(d)=&device {c.eq_by_device.insert(d.clone(),eq.clone());}}})?;
    player.set_eq(eq.clone());player.set_fx(&fx);
    if let Some(d)=app.try_state::<Arc<crate::devices::Devices>>(){d.tell_eq(&eq);}
    let _=app.emit("eq:changed",(device.unwrap_or_default(),eq));let _=app.emit("fx:changed",fx);
    Ok(())
}
