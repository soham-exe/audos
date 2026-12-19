use crate::db::{cleanup_deleted_files, insert_track, DbState};
use id3::TagLike;
use rusqlite::Connection;
use std::path::Path;
use tauri::Manager;
use walkdir::WalkDir;
use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};

const AUDIO_EXTS: &[&str] = &["mp3", "flac", "m4a", "wav", "ogg", "opus", "aac", "wma"];

fn scan_dir(app: &tauri::AppHandle, dir_path: &Path, root: &Path, conn: &Connection) {
    let scope = app.asset_protocol_scope();
    let entries = WalkDir::new(dir_path)
        .follow_root_links(false)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| crate::assets::contains(root, entry.path()));
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if !entry.file_type().is_file() {
            continue;
        }

        let ext = match path.extension().and_then(|e| e.to_str()) {
            Some(e) => e.to_lowercase(),
            None => continue,
        };

        if !AUDIO_EXTS.contains(&ext.as_str()) {
            continue;
        }

        let Some(path_str) = path.to_str() else { continue };
        if scope.allow_file(path).is_err() {
            continue;
        }
        let filename = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();

        // Defaults from filename
        let mut title = filename.clone();
        let mut artist: Option<String> = None;
        let mut album: Option<String> = None;
        let mut thumbnail: Option<String> = None;

        // MP3 ID3 only for now. Everything else falls back to filename.
        if ext == "mp3" {
            if let Ok(tag) = id3::Tag::read_from_path(path) {
                if let Some(t) = tag.title() { title = t.to_string(); }
                if let Some(a) = tag.artist() { artist = Some(a.to_string()); }
                if let Some(al) = tag.album() { album = Some(al.to_string()); }

                if let Some(pic) = tag.pictures().next() {
                    let b64 = BASE64_STANDARD.encode(&pic.data);
                    thumbnail = Some(format!("data:{};base64,{}", pic.mime_type, b64));
                }
            }
        }

        // TODO Phase 4: probe duration via symphonia/lofty

        let _ = insert_track(
            conn,
            "local_file",
            path_str,
            Some(&title),
            artist.as_deref(),
            album.as_deref(),
            None, // duration
            thumbnail.as_deref(),
            None, // yt_id — local files don't have one
        );
    }
}

#[tauri::command]
pub fn scan_directory(app: tauri::AppHandle, path: String, state: tauri::State<'_, DbState>) -> Result<(), String> {
    let conn = state.conn.lock().unwrap();
    let root = crate::assets::music_root(&conn, &path)?;
    let _ = cleanup_deleted_files(&conn);
    scan_dir(&app, Path::new(&path), &root, &conn);
    Ok(())
}