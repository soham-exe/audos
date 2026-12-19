mod assets;
mod db;
mod download;
mod proxy;
mod scanner;
mod yt_bridge;
mod yt_setup;
mod home_feed;
mod radio;
mod lyrics;
mod settings;

use std::sync::Mutex;
use tauri::Manager;

pub struct ProxyState {
    pub port: Mutex<Option<u16>>,
}

pub struct SetupState {
    pub yt_dlp_ready: Mutex<bool>,
}

#[tauri::command]
fn get_proxy_port(state: tauri::State<'_, ProxyState>) -> Result<u16, String> {
    state
        .port
        .lock()
        .unwrap()
        .ok_or_else(|| "Proxy not ready yet".into())
}

#[tauri::command]
fn is_yt_dlp_ready(state: tauri::State<'_, SetupState>) -> bool {
    *state.yt_dlp_ready.lock().unwrap()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .setup(|app| {
            #[cfg(target_os = "windows")]
            {
                use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
                let app_id = app.config().identifier.clone();
                let wide: Vec<u16> = app_id.encode_utf16().chain(std::iter::once(0)).collect();
                unsafe {
                    SetCurrentProcessExplicitAppUserModelID(wide.as_ptr());
                }
            }

            // ── Cleanup legacy sign_helper.exe ──
            // If the user installed an older version where Tauri bundled the helper,
            // we delete it on startup so it doesn't sit in their install dir.
            if let Ok(exe_path) = std::env::current_exe() {
                if let Some(exe_dir) = exe_path.parent() {
                    #[cfg(target_os = "windows")]
                    let helper_name = "sign_helper.exe";
                    #[cfg(not(target_os = "windows"))]
                    let helper_name = "sign_helper";

                    let helper_path = exe_dir.join(helper_name);
                    if helper_path.exists() {
                        let _ = std::fs::remove_file(&helper_path);
                        println!("[setup] Removed legacy sign_helper from install dir.");
                    }
                }
            }

            let app_dir = app.path().app_data_dir().expect("no app data dir");
            let conn = db::init_db(&app_dir).expect("db init failed");

            assets::restore(app.handle(), &conn)?;
            app.manage(db::DbState { conn: Mutex::new(conn) });
            app.manage(ProxyState { port: Mutex::new(None) });
            app.manage(SetupState { yt_dlp_ready: Mutex::new(false) });

            let handle = app.handle().clone();
            let dir = app_dir.clone();

            tauri::async_runtime::spawn(async move {
                // Start proxy
                if let Ok(port) = proxy::start_proxy().await {
                    let state = handle.state::<ProxyState>();
                    *state.port.lock().unwrap() = Some(port);
                    println!("[proxy] listening on {}", port);
                }

                // Download/verify yt-dlp
                match yt_setup::download_yt_dlp(&dir).await {
                    Ok(path) => {
                        if let Ok(ver) = yt_setup::verify_yt_dlp(&path) {
                            yt_bridge::set_yt_dlp_path(path.to_string_lossy().to_string());
                            println!("[yt-dlp] ready (v{})", ver);

                            // Mark yt-dlp as ready
                            let setup = handle.state::<SetupState>();
                            *setup.yt_dlp_ready.lock().unwrap() = true;
                        }
                    }
                    Err(e) => eprintln!("[yt-dlp] setup failed: {}", e),
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            settings::get_settings,
            settings::update_settings,
            settings::fetch_dev_messages,
            db::get_tracks,
            db::insert_track_cmd,
            db::delete_track_cmd,
            db::cleanup_deleted_files_cmd,
            db::get_downloaded_path,
            assets::pick_media,
            assets::forget_media,
            scanner::scan_directory,
            yt_bridge::search_youtube,
            download::download_yt_track,
            home_feed::fetch_home_feed,
            home_feed::total_categories,
            home_feed::set_user_region,
            radio::fetch_related_tracks,
            lyrics::fetch_lyrics,
            lyrics::report_missing_lyrics,
            lyrics::report_lyrics_issue,
            yt_bridge::find_alternative,
            get_proxy_port,
            is_yt_dlp_ready,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}