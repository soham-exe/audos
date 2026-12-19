use crate::db::DbState;
use rusqlite::Connection;
use std::fs;
use std::path::{Component, Path, PathBuf};
use tauri::Manager;
use tauri_plugin_dialog::DialogExt;

const IMAGES: &[&str] = &["png", "jpg", "jpeg", "gif", "webp"];
const BACKGROUNDS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "mp4", "webm", "mov", "m4v", "ogv",
];

// Require an existing local path and reject links in *every* component.
// Windows directory junctions are reparse points even when is_symlink is false.
pub fn checked(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return Err("Invalid media path".into());
    }
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(Component::Prefix(p))
        if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
    {
        return Err("Expected a local drive".into());
    }
    let mut current = PathBuf::new();
    for part in path.components() {
        current.push(part.as_os_str());
        if matches!(part, Component::Prefix(_)) {
            continue;
        }
        let meta = fs::symlink_metadata(&current).map_err(|e| e.to_string())?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err("Reparse points are not supported".into());
            }
        }
        if meta.is_symlink() {
            return Err("Linked media paths are not supported".into());
        }
    }
    path.canonicalize().map_err(|e| e.to_string())
}

fn extensions(kind: &str) -> Result<&'static [&'static str], String> {
    match kind {
        "picture" => Ok(IMAGES),
        "background" => Ok(BACKGROUNDS),
        _ => Err("Unknown asset type".into()),
    }
}

fn validate(path: &Path, kind: &str) -> Result<PathBuf, String> {
    let resolved = checked(path)?;
    if kind == "music" {
        if path.parent().is_none() || !resolved.is_dir() {
            return Err("Choose a music folder".into());
        }
    } else {
        let ext = path.extension().and_then(|s| s.to_str()).unwrap_or_default();
        if !resolved.is_file() || !extensions(kind)?.iter().any(|e| e.eq_ignore_ascii_case(ext)) {
            return Err("Unsupported artwork".into());
        }
    }
    Ok(resolved)
}

fn remember(conn: &Connection, path: &str, kind: &str) -> Result<(), String> {
    let target = validate(Path::new(path), kind)?;
    if kind != "music" {
        conn.execute("DELETE FROM MediaGrants WHERE kind = ?1", [kind])
            .map_err(|e| e.to_string())?;
    }
    conn.execute(
        "INSERT OR REPLACE INTO MediaGrants(path, kind, target) VALUES (?1, ?2, ?3)",
        (path, kind, target.to_str().ok_or("Invalid path encoding")?),
    ).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn music_root(conn: &Connection, path: &str) -> Result<PathBuf, String> {
    // Look up the exact picker result before touching a caller-supplied path.
    let target: String = conn.query_row(
        "SELECT target FROM MediaGrants WHERE kind = 'music' AND path = ?1",
        [path], |row| row.get(0),
    ).map_err(|_| "Select the music folder again to authorize it")?;
    let resolved = validate(Path::new(path), "music")?;
    if resolved != Path::new(&target) {
        return Err("The selected folder has changed".into());
    }
    Ok(resolved)
}

pub fn contains(root: &Path, path: &Path) -> bool {
    checked(path).is_ok_and(|p| p.starts_with(root))
}

// Drop persistent grants on removal. Exact files already playing can finish
// during this session. Tauri rebuilds the file scope at the next launch.
#[tauri::command]
pub fn forget_media(state: tauri::State<'_, DbState>, folder: Option<String>) -> Result<(), String> {
    let conn = state.conn.lock().unwrap();
    match folder {
        Some(path) => conn.execute("DELETE FROM MediaGrants WHERE kind = 'music' AND path = ?1", [path]),
        None => conn.execute("DELETE FROM MediaGrants WHERE kind != 'music'", []),
    }.map(|_| ()).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn pick_media(app: tauri::AppHandle, kind: String) -> Result<Option<String>, String> {
    let dialog = app.dialog().file();
    let selection = if kind == "music" {
        dialog.set_title("Select music folder").blocking_pick_folder()
    } else {
        let title = if kind == "picture" { "Profile picture" } else { "Background" };
        dialog.set_title(title).add_filter(title, extensions(&kind)?).blocking_pick_file()
    };
    let Some(selection) = selection else { return Ok(None) };
    let path = selection.into_path().map_err(|e| e.to_string())?;
    let name = path.to_str().ok_or("Invalid path encoding")?;
    let db = app.state::<DbState>();
    remember(&db.conn.lock().unwrap(), name, &kind)?;
    if kind != "music" {
        app.asset_protocol_scope().allow_file(&path).map_err(|e| e.to_string())?;
    }
    Ok(Some(name.to_owned()))
}

pub fn restore(app: &tauri::AppHandle, conn: &Connection) -> rusqlite::Result<()> {
    let scope = app.asset_protocol_scope();
    let mut grants = conn.prepare("SELECT path, kind, target FROM MediaGrants WHERE kind != 'music'")?;
    let rows = grants.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
    })?;
    for row in rows {
        let (path, kind, target) = row?;
        if validate(Path::new(&path), &kind).is_ok_and(|p| p == Path::new(&target)) {
            let _ = scope.allow_file(path);
        }
    }

    // Database track rows are metadata, never grants. Recheck every download.
    let managed = crate::download::default_path().ok();
    let mut downloads = conn.prepare(
        "SELECT file_path_or_url FROM Tracks WHERE source_type = 'downloaded_native'"
    )?;
    for row in downloads.query_map([], |r| r.get::<_, String>(0))? {
        let path = PathBuf::from(row?);
        let Some(parent) = path.parent() else { continue };
        if path.extension().and_then(|e| e.to_str()) != Some("webm") {
            continue;
        }
        let authorized = managed.as_deref() == Some(parent)
            || parent.to_str().is_some_and(|p| music_root(conn, p).is_ok());
        if authorized && checked(&path).is_ok_and(|p| p.is_file()) {
            let _ = scope.allow_file(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_are_exact_and_traversal_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::init_db(tmp.path()).unwrap();
        let music = tmp.path().join("music");
        let other = tmp.path().join("music-backup");
        fs::create_dir(&music).unwrap();
        fs::create_dir(&other).unwrap();
        let name = music.to_str().unwrap();
        assert!(music_root(&db, name).is_err());
        remember(&db, name, "music").unwrap();
        let root = music_root(&db, name).unwrap();
        fs::write(music.join("sample.mp3"), b"fixture").unwrap();
        assert!(contains(&root, &root.join("sample.mp3")));
        assert!(!contains(&root, &music.join("../music-backup")));
        assert!(music_root(&db, other.to_str().unwrap()).is_err());
        assert!(!contains(&root, &other));
        assert!(validate(&music.join("sample.mp3"), "picture").is_err());
        fs::write(music.join("cover.png"), b"fixture").unwrap();
        assert!(validate(&music.join("cover.png"), "picture").is_ok());
        assert!(checked(Path::new("relative")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn linked_descendants_and_replaced_roots_are_rejected() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::init_db(tmp.path()).unwrap();
        let music = tmp.path().join("music");
        let other = tmp.path().join("other");
        fs::create_dir(&music).unwrap();
        fs::create_dir(&other).unwrap();
        let name = music.to_str().unwrap();
        remember(&db, name, "music").unwrap();
        symlink(&other, music.join("link")).unwrap();
        assert!(!contains(&music, &music.join("link")));
        fs::rename(&music, tmp.path().join("old")).unwrap();
        symlink(other, &music).unwrap();
        assert!(music_root(&db, name).is_err());
    }
}
