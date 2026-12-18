#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod audio_feat;
mod autostart;
mod bridge;
mod charts;
mod commands;
mod config;
mod deeplink;
mod devices;
mod db;
mod dedupe;
mod discord;
mod downloads;
mod download_parts;
mod download_jobs;
mod download_queue;
mod artist_bans;
mod equalizer_config;
mod eq_presets;
mod release_history;
mod catalog_core;
mod catalog_store;
mod audio_quality;
mod cover_policy;
mod quality_match;
mod quality_upgrade;
mod lyrics_word_align;
mod sound_preset;
mod audio_commands;
mod mixer_group;
mod audio_session_group;
mod chart_history;
#[path="player/decode.rs"]
pub mod audio_decode;
mod close_guard;
mod window_lifecycle;
mod audius_metadata;
mod audius_catalog;
mod archive_metadata;
mod archive_catalog;
mod catalog;
mod yandex_catalog;
mod catalog_wave;
mod search_commands;
mod error;
mod external_link;
mod fingerprint;
mod geniusweb;
mod genres;
mod home;
mod housekeeping;
mod autopause;
mod backup;
mod hotkeys;
mod inactive_wheel;
mod viz;
mod rooms;
mod sync;
mod shared_playlist;
mod logging;
mod login;
mod models;
mod picks;
mod net;
mod network_policy;
mod player;
mod playback_session;
mod tls_fragment;
mod wave_preferences;
mod output_limiter;
mod loudness;
mod volume;
mod portable;
mod secrets;
mod state;
mod stats;
mod tray;
mod appearance;
mod updater;
mod import;
mod lang;
mod listening;
mod hear;
mod local;
mod lyrics_align;
mod mini;
mod nowplaying;
mod overlay;
mod report;
mod smtc;
mod news;
mod upload;
mod wave;
mod wave_ai;
mod wave_core;
mod wave_sound;
mod wave_cache;
mod wave_download;
mod clap_audio;
mod wave_vibe;
mod wave_ear;
mod wave_model;
mod wave_social;

use tauri::{Emitter, Manager, WindowEvent};
use tauri_plugin_autostart::MacosLauncher;

// Shared audio regression tests also run in the independently testable library.
#[cfg(test)]
use player::{eq, fx};

/// Passed by the OS autostart entry: start hidden in the tray.
const MINIMIZED_FLAG: &str = "--minimized";

fn main() {
    // the installer's shortcuts carry this id: with it Windows names the app
    // "SC Desk" (with its icon) in the media panel and in notifications
    #[cfg(windows)]
    // SAFETY: a static wide string, called once before any window exists
    unsafe {
        let _ = windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(windows::core::w!("dev.scdesk.app"));
    }
    let mut builder = tauri::Builder::default();
    if secrets::profile().is_none() {
        // second launch (e.g. from the Start menu while running in the tray) → show the window
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // a link (scdesk://…) goes to the running program; a plain second launch shows the window
            match deeplink::from_args(args) {
                Some(url) => deeplink::handle(app, url),
                None => tray::show_main(app),
            }
        }));
    }
    let app = builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, Some(vec![MINIMIZED_FLAG])))
        .plugin(hotkeys::plugin())
        .register_asynchronous_uri_scheme_protocol("cover", db::covers::protocol_handler)
        .setup(|app| {
            let handle = app.handle().clone();
            deeplink::register();
            let initial_link=deeplink::from_args(std::env::args());
            app.manage(sync::service::Rooms::default());
            app.manage(sync::shared::SharedPlaylists::default());
            app.manage(sync::friends::Friends::default());
            portable::prepare(&handle);
            let guard = logging::init(&portable::log(&handle)?)?;
            app.manage(logging::LogGuard(guard));
            tracing::info!(version = env!("CARGO_PKG_VERSION"), "starting");

            let state = state::AppState::init(&handle)?;
            let reopen=state.config.get().appearance_reopen;
            if reopen {if let Err(error)=state.config.update(|c|c.appearance_reopen=false){tracing::warn!(%error,"appearance reopen flag not cleared");}}
            let start_hidden = !reopen && state.config.get().start_minimized && std::env::args().any(|a| a == MINIMIZED_FLAG);
            app.manage(state);
            app.manage(audio_session_group::start(format!("{}:{}",app.config().identifier,secrets::profile().unwrap_or_default()),app.config().product_name.clone().unwrap_or_else(||"SC Desk".into())));
            // the browser's cache asked to be cleared: now, before any window holds it
            tauri::async_runtime::block_on(commands::clear_web_cache_if_asked(&handle));
            // old installers of updates and the browser cache kept to a size, a little after the start and then every few hours
            housekeeping::start(&handle);
            stats::start(&handle);
            {
                // the library cache without what older versions kept needlessly, once
                let app = handle.clone();
                tauri::async_runtime::spawn(async move {
                    let db = &app.state::<state::AppState>().db;
                    if let Err(e) = db.prune_tracks().await {
                        tracing::warn!(error = %e, "library cache pruning failed");
                    }
                    if let Err(e) = db.compact_tracks().await {
                        tracing::warn!(error = %e, "library cache compaction failed");
                    }
                    // covers over the new limit go too
                    let _ = app.state::<state::AppState>().covers.trim().await;
                });
            }
            app.manage(player::Player::start(handle.clone())?);
            // the output device picked last time (it follows the system's if it is gone)
            if let Some(name) = app.state::<state::AppState>().config.get().output_device {
                app.state::<std::sync::Arc<player::Player>>().set_output_device(Some(name));
            }
            tray::build(&handle)?;
            hotkeys::register(&handle);
            updater::start(&handle);
            autostart::sync(&handle);
            commands::start_likes_watch(&handle);
            library_quality::start(&handle);
            downloads::start_offline_likes(&handle);
            download_queue::start(&handle);
            commands::vpn_resume(&handle);
            {
                // «Мои файлы»: whatever was put into the folder by hand goes away
                let app = handle.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = local::sweep(&app, &app.state::<state::AppState>()).await;
                });
            }
            {
                // with a proxy the connection pool may have been opened while the proxy program (a VPN client that
                // starts later than this one) was not there yet: a fresh client a few seconds after the start, twice
                let app = handle.clone();
                tauri::async_runtime::spawn(async move {
                    if app.state::<state::AppState>().config.get().active_proxy().is_none() {
                        return;
                    }
                    for wait in [4u64, 20, 60] {
                        tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                        match app.state::<state::AppState>().rebuild_http() {
                            Ok(()) => tracing::info!(after_s = wait, "http client rebuilt (proxy in use)"),
                            Err(e) => tracing::warn!(error = %e, "http client rebuild failed"),
                        }
                    }
                });
            }
            news::start(&handle);
            sync::watch::start(&handle);
            geniusweb::init(&handle);
            {
                let app = handle.clone();
                api::soundcloud::set_token_source(Box::new(move || {
                    let app = app.clone();
                    Box::pin(async move { bridge::session_token(&app).await })
                }));
            }
            charts::start_daily(&handle);
            autopause::start(handle.clone());
            // the phone: pairing by QR, one device playing for another (devices.rs)
            {
                let app = handle.clone();
                tauri::async_runtime::spawn(async move { devices::Devices::start(&app).await });
            }
            {
                // «Для стрима»: the OBS page, if it is on
                let app = handle.clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = overlay::apply(&app).await {
                        tracing::warn!(error = %e, "stream overlay not started");
                    }
                });
            }
            {
                // the shared playlists we are in: reopened once the sign-in is known
                let app = handle.clone();
                tauri::async_runtime::spawn(async move {
                    // the sign-in is not known right at the start (or there is no network yet): try again for a while
                    for _ in 0..40 {
                        tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                        if app.state::<state::AppState>().me().is_some() {
                            sync::start_account_services(&app).await;
                            break;
                        }
                    }
                });
            }
            {
                // lyrics cached before the search table existed
                let app = handle.clone();
                tauri::async_runtime::spawn(async move {
                    match app.state::<state::AppState>().db.lyrics_text_backfill().await {
                        Ok(n) => tracing::info!(rows = n, "lyrics search table filled"),
                        Err(e) => tracing::warn!(error = %e, "lyrics search table backfill failed"),
                    }
                });
            }
            // the window is created hidden (tauri.conf.json) to avoid a flash on autostart
            tray::ready(&handle);
            if !start_hidden {
                tray::show_main(&handle);
            }
            if let Some(url)=initial_link{deeplink::handle(&handle,url);}
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    api.prevent_close();
                    window_lifecycle::request(window.app_handle());
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            appearance::appearance_change,
            commands::auth_status,
            commands::auth_verify,
            commands::auth_save,
            commands::stream_token_state,
            commands::stream_token_save,
            commands::stream_token_clear,
            commands::auth_login,
            commands::auth_clear,
            commands::likes_sync,
            commands::likes_count,
            commands::likes_page,
            commands::track_dates,
            commands::likes_ids,
            commands::like_set,
            commands::playlist_delete,
            commands::likes_many,
            commands::likes_many_stop,
            commands::likes_pending,
            commands::likes_pending_flush,
            commands::follows_pending,
            commands::downloads_list,
            commands::downloads_queue,
            commands::download_queue_action,
            commands::download_track,
            commands::download_many,
            commands::download_many_cancel,
            commands::download_remove,
            commands::downloads_open,
            commands::downloads_dir,
            commands::downloads_pick_dir,
            commands::library_playlists,
            commands::library_artists,
            commands::library_counts,
            commands::follow_set,
            commands::history_page,
            commands::history_clear,
            commands::history_playlist_add,
            commands::history_playlists,
            search_commands::search_tracks,
            search_commands::search_all,
            yandex_catalog::yandex_status,
            yandex_catalog::yandex_remember,
            yandex_catalog::yandex_auth_begin,
            yandex_catalog::yandex_auth_poll,
            yandex_catalog::yandex_auth_cancel,
            yandex_catalog::yandex_logout,
            yandex_catalog::yandex_verify,
            yandex_catalog::yandex_quality_offers,
            yandex_catalog::quality_offers_saved,
            library_quality::quality_library_get,
            library_quality::quality_library_status,
            commands::search_users,
            commands::search_playlists,
            commands::track_page,
            commands::artist_get,
            commands::artist_section,
            commands::playlist_page,
            commands::home_sections,
            commands::mix_page,
            commands::category_tracks,
            commands::category_covers,
            commands::chart_history_status,
            commands::picks,
            commands::chart_page,
            commands::chart_years,
            #[cfg(debug_assertions)]
            commands::debug_fp_compare,
            #[cfg(debug_assertions)]
            commands::debug_news_check,
            commands::feed_page,
            commands::player_play_likes,
            commands::player_play_tracks,
            commands::player_enqueue,
            commands::player_toggle,
            commands::player_next,
            commands::player_prev,
            commands::player_seek,
            commands::player_set_volume,
            commands::player_set_shuffle,
            commands::player_set_repeat,
            commands::player_snapshot,
            commands::player_position,
            commands::player_upcoming,
            commands::wave_start,
            wave_ai::wave_settings_get,
            wave_ai::wave_settings_set,
            wave_ai::wave_model_select,
            wave_ai::wave_model_cancel,
            wave_ai::wave_model_delete,
            wave_ai::wave_memory_clear,
            commands::wave_start_from,
            commands::wave_start_playlist,
            commands::playlist_add_track,
            commands::playlist_remove_track,
            commands::playlist_create,
            commands::captcha_waiting,
            commands::fx_set,
            commands::speed_preset,
            commands::sleep_set,
            commands::sleep_get,
            commands::queue_get,
            commands::news_set,
            commands::rooms_notify_set,
            commands::stats_get,
            commands::mini_open,
            commands::mini_close,
            commands::mini_resize,
            commands::mini_interact,
            commands::np_show,
            commands::overlay_apply,
            commands::report_save,
            commands::mini_is_pinned,
            commands::mini_set_pinned,
            commands::import_preview,
            commands::import_run,
            commands::queue_move,
            commands::queue_remove,
            commands::queue_clear,
            commands::queue_undo,
            commands::queue_play,
            commands::playlist_set_tracks,
            commands::upload_pick,
            commands::upload_track,
            commands::upload_delete,
            commands::my_tracks,
            commands::player_set_smart_shuffle,
            commands::wave_set_mood,
            commands::wave_set_vibe,
            commands::wave_info,
            commands::wave_set_no_liked,
            commands::dislike_set,
            commands::disliked_ids,
            commands::disliked_tracks,
            commands::wave_dislike_artist,
            commands::wave_disliked_artists,
            commands::wave_undislike_artist,
            commands::wave_clear_dislikes,
            commands::lyrics_get,
            commands::open_external,
            commands::config_get,
            commands::config_set_network,
            commands::net_check,
            commands::zapret_sync,
            commands::config_set_ui,
            commands::main_window_close,
            commands::hotkeys_apply,
            commands::sp_list,
            commands::sp_create,
            commands::sp_join,
            commands::sp_leave,
            commands::sp_get,
            commands::sp_add,
            commands::sp_remove,
            commands::sp_move,
            commands::sp_access,
            commands::sp_title,
            commands::sp_cover,
            commands::sp_invite,
            commands::sp_remove_member,
            commands::sp_play,
            commands::sync_url_get,
            commands::sync_url_set,
            commands::room_create,
            commands::room_join,
            commands::room_leave,
            commands::deeplink_take,
            commands::discord_section,
            commands::rooms_mine,
            commands::room_enter,
            commands::room_forget,
            commands::room_view,
            commands::room_cmd,
            commands::rooms_live,
            commands::lyrics_align,
            commands::lyrics_hear,
            commands::lyrics_timing,
            commands::preview_start,
            commands::vpn_get,
            commands::local_list,
            commands::local_add,
            commands::local_remove,
            commands::local_open,
            commands::local_keep,
            commands::local_like,
            commands::storage_info,
            quality_upgrade::quality_get,
            quality_upgrade::quality_retry,
            quality_upgrade::recording_sources_link,
            quality_upgrade::recording_sources_get,
            quality_upgrade::quality_select,
            commands::likes_move,
            commands::storage_clear_cache,
            commands::storage_delete_model,
            commands::local_clear,
            commands::vpn_set_url,
            commands::vpn_select,
            commands::preview_stop,
            #[cfg(debug_assertions)]
            commands::lyrics_align_probe,
            commands::theme_bg_get,
            commands::theme_bg_set,
            commands::theme_bg_delete,
            commands::friends_list,
            commands::devices_pair_start,
            commands::devices_pair_answer,
            commands::devices_account_answer,
            commands::devices_vpn_answer,
            commands::devices_pair_cancel,
            commands::devices_view,
            commands::devices_unlink,
            commands::devices_command,
            commands::devices_transfer,
            commands::friend_ids,
            commands::friend_request,
            commands::friend_accept,
            commands::friend_decline,
            commands::friend_cancel,
            commands::friend_remove,
            commands::friend_invite,
            commands::friend_invite_dismiss,
            commands::friends_listening,
            commands::friends_share_set,
            commands::stats_set,
            commands::window_corners,
            commands::autopause_get,
            commands::autopause_set,
            commands::backup_export,
            commands::backup_import,
            commands::log_tail,
            commands::likes_search_lyrics,
            commands::likes_duplicates,
            commands::lyrics_translate,
            commands::lyrics_search_global,
            commands::lyrics_index_status,
            commands::lyrics_index_run,
            commands::viz_set,
            commands::eq_set,
            audio_commands::sound_preset_set,
            audio_commands::eq_preset_apply,
            release_history::release_history,
            audio_commands::player_retry,
            window_lifecycle::main_close_ack,
            commands::eq_comparison_get,
            commands::eq_comparison_prepare,
            commands::eq_comparison_select,
            commands::eq_comparison_stop,
            commands::audio_devices,
            commands::audio_device_set,
            commands::eq_device_get,
            commands::eq_per_device_set,
            commands::discord_set,
            commands::system_get,
            commands::system_set,
            updater::update_check,
            updater::update_pending,
            updater::update_dismiss,
            updater::update_install,
            updater::app_version,
        ])
        .build(tauri::generate_context!());

    match app {
        // the main window is destroyed in tray mode: keep running until "Выход" (app.exit)
        Ok(app) => app.run(|app, event| match event {
            tauri::RunEvent::Exit => net::vpn::stop(),
            tauri::RunEvent::ExitRequested {api,code:None,..} => api.prevent_exit(),
            tauri::RunEvent::ExitRequested {api,code:Some(code),..} => {
                static FLUSHING:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);
                if !FLUSHING.swap(true,std::sync::atomic::Ordering::SeqCst) {
                    api.prevent_exit();
                    let player=app.try_state::<std::sync::Arc<player::Player>>().map(|p|p.inner().clone());
                    let app=app.clone();
                    tauri::async_runtime::spawn(async move {
                        if let Some(player)=player {let _=tokio::time::timeout(std::time::Duration::from_millis(1500),player.shutdown_checkpoint()).await;}
                        app.exit(code);
                    });
                }
            }
            _ => {}
        }),
        Err(e) => {
            eprintln!("fatal: {e}");
            tracing::error!(error = %e, "fatal startup error");
            std::process::exit(1);
        }
    }
}

#[cfg(windows)]
mod protected_login;

mod background_work;

mod library_quality;
