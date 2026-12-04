//! Desktop commands for model installation and Wave settings.
pub use crate::wave_core::*;
use crate::{
    error::{AppError, AppResult},
    state::AppState,
};
use serde::Serialize;
use std::{collections::HashMap, sync::atomic::Ordering};
use tauri::State;
const BASE: &str = "https://github.com/b1rkarokK/SC-Desktop/releases/download/wave-models-v1";
#[derive(Serialize)]
pub struct ModelStatus {
    id: String,
    bytes: u64,
    installed: bool,
}
#[derive(Serialize)]
pub struct SettingsStatus {
    settings: WaveSettings,
    models: Vec<ModelStatus>,
    effective_model: String,
    runtime_bytes: u64,
    progress: Option<Progress>,
    error: Option<String>,
    memory_tracks: u64,
    memory_bytes: u64,
}
#[tauri::command]
pub async fn wave_settings_get(state: State<'_, AppState>) -> AppResult<SettingsStatus> {
    let ai = &state.wave_ai;
    let settings = state.config.get().wave_ai;
    let effective_model = if ai.ready(&settings.model) {
        settings.model.clone()
    } else {
        "basic".into()
    };
    let (memory_tracks, memory_bytes) = state.db.wave_memory_stats().await?;
    Ok(SettingsStatus {
        models: MODELS
            .iter()
            .map(|id| ModelStatus {
                id: (*id).into(),
                bytes: package(id).map_or(0, |f| f.bytes),
                installed: ai.ready(id),
            })
            .collect(),
        runtime_bytes: package("runtime").map_or(0, |f| f.bytes),
        settings,
        effective_model,
        progress: ai.progress(),
        error: ai.error.lock().unwrap_or_else(|p| p.into_inner()).clone(),
        memory_tracks,
        memory_bytes,
    })
}

#[tauri::command]
pub async fn wave_settings_set(
    state: State<'_, AppState>,
    settings: WaveSettings,
) -> AppResult<()> {
    let _guard = state
        .wave_ai
        .operation
        .try_lock()
        .map_err(|_| AppError::Other("Дождитесь завершения операции с моделью".into()))?;
    settings.validate()?;
    // Only the install command may change the selected model.
    let mut settings = settings;
    settings.model = state.config.get().wave_ai.model;
    state.config.update(|c| c.wave_ai = settings.clone())?;
    state.wave_ai.generation.fetch_add(1, Ordering::SeqCst);
    if !settings.keep_models {
        state.wave_ai.prune(&settings.model)?;
    }
    Ok(())
}

async fn install(state: &AppState, id: &str) -> AppResult<()> {
    if id == "basic" {
        return Ok(());
    }
    let ai = &state.wave_ai;
    let model =
        package(id).ok_or_else(|| AppError::Config("Пакет этой модели пока недоступен".into()))?;
    let runtime =
        package("runtime").ok_or_else(|| AppError::Config("Среда модели недоступна".into()))?;
    tokio::fs::create_dir_all(&ai.dir).await?;
    for (name,text) in [
        ("CLAP-Apache-2.0.txt", include_str!("../../docs/licenses/CLAP-Apache-2.0.txt")),
        ("ONNXRuntime-MIT.txt", include_str!("../../docs/licenses/ONNXRuntime-MIT.txt")),
        ("ONNXRuntime-ThirdPartyNotices.txt", include_str!("../../docs/licenses/ONNXRuntime-ThirdPartyNotices.txt")),
        ("Wave-Rust-Dependencies.txt", include_str!("../../docs/licenses/Wave-Rust-Dependencies.txt")),
        ("MODEL-SOURCE.txt", "Audio encoder and projection derived from LAION CLAP (Apache-2.0).\nhttps://huggingface.co/laion/clap-htsat-unfused/tree/8fa0f1c6d0433df6e97c127f64b2a1d6c0dcda8a\nChanges: audio-only ONNX export; FP16 or partial INT8 weight conversion.\nONNX Runtime 1.22.1 CPU, Microsoft (MIT); see accompanying notices.\n"),
    ] { tokio::fs::write(ai.dir.join(name),text).await?; }
    let wanted = [runtime, model];
    let total = wanted.iter().map(|f| f.bytes).sum();
    *ai.progress.lock().unwrap_or_else(|p| p.into_inner()) = Some(Progress {
        model: id.into(),
        received: 0,
        total,
        cancelling: false,
    });
    let mut received = 0;
    for f in wanted {
        if ai.cancel.load(Ordering::Relaxed) {
            return Err(AppError::Other("Загрузка отменена".into()));
        }
        let path = ai.dir.join(&f.file);
        if ai.has_file(f) {
            let (p, check) = (path.clone(), f.clone());
            if tokio::task::spawn_blocking(move || verify(&p, &check))
                .await
                .map_err(|e| AppError::Other(e.to_string()))?
                .is_ok()
            {
                received += f.bytes;
                continue;
            }
            // A damaged file is replaced, never marked as installed by length alone.
        }
        let part = path.with_extension("part");
        let url = format!("{BASE}/{}", f.file);
        let http = state.http();
        let cancelled = ai.wake.notified();
        tokio::pin!(cancelled);
        cancelled.as_mut().enable();
        if ai.cancel.load(Ordering::Relaxed) {
            return Err(AppError::Other("Загрузка отменена".into()));
        }
        let download = http.download_file_progress(&url, &part, f.bytes, |n| {
            if let Some(p) = ai
                .progress
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .as_mut()
            {
                p.received = received + n;
            }
        });
        let result = tokio::select! {
            result = download => result,
            _ = cancelled => Err(AppError::Other("Загрузка отменена".into())),
        };
        let sha = match result {
            Ok(sha) => sha,
            Err(e) => {
                let _ = tokio::fs::remove_file(&part).await;
                return Err(e);
            }
        };
        if sha != f.sha256 {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(AppError::Other(
                "Проверка скачанной модели не пройдена. Повторите загрузку.".into(),
            ));
        }
        if path.exists() {
            tokio::fs::remove_file(&path).await?;
        }
        tokio::fs::rename(&part, &path).await?;
        received += f.bytes;
    }
    Ok(())
}

#[tauri::command]
pub async fn wave_model_select(state: State<'_, AppState>, model: String) -> AppResult<()> {
    if !MODELS.contains(&model.as_str()) {
        return Err(AppError::Config("Неизвестная модель Волны".into()));
    }
    let ai = &state.wave_ai;
    let _guard = ai
        .operation
        .try_lock()
        .map_err(|_| AppError::Other("Уже выполняется операция с моделью".into()))?;
    ai.cancel.store(false, Ordering::Relaxed);
    ai.set_error(None);
    let result = install(&state, &model).await;
    *ai.progress.lock().unwrap_or_else(|p| p.into_inner()) = None;
    if let Err(e) = result {
        if !ai.cancel.load(Ordering::Relaxed) {
            ai.set_error(Some(e.to_string()));
        }
        return Err(e);
    }
    if ai.cancel.load(Ordering::Relaxed) {
        return Err(AppError::Other("Загрузка отменена".into()));
    }
    state.config.update(|c| c.wave_ai.model = model.clone())?;
    ai.generation.fetch_add(1, Ordering::SeqCst);
    if !state.config.get().wave_ai.keep_models {
        ai.prune(&model)?;
    }
    Ok(())
}

#[tauri::command]
pub fn wave_model_cancel(state: State<'_, AppState>) {
    state.wave_ai.cancel.store(true, Ordering::Relaxed);
    if let Some(p) = state
        .wave_ai
        .progress
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_mut()
    {
        p.cancelling = true;
    }
    state.wave_ai.wake.notify_waiters();
}

#[tauri::command]
pub async fn wave_model_delete(state: State<'_, AppState>, model: String) -> AppResult<()> {
    if !MODELS.contains(&model.as_str()) || model == "basic" {
        return Err(AppError::Config("Неизвестная модель Волны".into()));
    }
    let ai = &state.wave_ai;
    let _guard = ai
        .operation
        .try_lock()
        .map_err(|_| AppError::Other("Дождитесь завершения операции с моделью".into()))?;
    if state.config.get().wave_ai.model == model {
        return Err(AppError::Config("Сначала выберите другую модель".into()));
    }
    let f = package(&model).ok_or_else(|| AppError::Config("Неизвестная модель".into()))?;
    let p = ai.dir.join(&f.file);
    if p.exists() {
        tokio::fs::remove_file(p).await?;
    }
    Ok(())
}

#[tauri::command]
pub async fn wave_memory_clear(state: State<'_, AppState>) -> AppResult<()> {
    let _guard = state
        .wave_ai
        .operation
        .try_lock()
        .map_err(|_| AppError::Other("Дождитесь завершения операции с моделью".into()))?;
    let _memory = state.wave_ai.memory.lock().await;
    state.wave_ai.generation.fetch_add(1, Ordering::SeqCst);
    state.db.wave_memory_clear().await?;
    crate::audio_feat::load(HashMap::new());
    crate::wave_ear::clear_failures();
    state.wave.clear_session();
    Ok(())
}
