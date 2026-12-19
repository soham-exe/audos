use rusqlite::{Connection, Result};
use std::sync::Mutex;
use tauri::State;

pub struct DbState {
    pub conn: Mutex<Connection>,
}

pub fn init_db(app_dir: &std::path::Path) -> Result<Connection> {
    std::fs::create_dir_all(app_dir).unwrap_or_default();
    let db_path = app_dir.join("audos.db");
    let conn = Connection::open(db_path)?;

    // WAL mode: readers don't block writers, essential for scanning while playing
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "cache_size", -64000)?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.execute(
        "CREATE TABLE IF NOT EXISTS Tracks (
            id                INTEGER PRIMARY KEY AUTOINCREMENT,
            source_type       TEXT NOT NULL,
            file_path_or_url  TEXT NOT NULL UNIQUE,
            title             TEXT,
            artist_name       TEXT,
            album_name        TEXT,
            duration          INTEGER,
            thumbnail         TEXT,
            yt_id             TEXT
        )",
        [],
    )?;

    conn.execute(
        "CREATE TABLE IF NOT EXISTS MediaGrants (
            path TEXT NOT NULL, kind TEXT NOT NULL, target TEXT NOT NULL,
            PRIMARY KEY(path, kind)
        )",
        [],
    )?;

    conn.execute(
        "CREATE UNIQUE INDEX IF NOT EXISTS one_artwork_per_kind ON MediaGrants(kind) WHERE kind != 'music'",
        [],
    )?;

    // Index for fast path lookups (used by cleanup + playlist resolution)
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_tracks_path ON Tracks(file_path_or_url)",
        [],
    )?;
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_tracks_source ON Tracks(source_type)",
        [],
    )?;
    // Migration: add yt_id column if it doesn't exist (older installs)
    let has_yt_id: bool = conn
        .prepare("PRAGMA table_info(Tracks)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .filter_map(|r| r.ok())
        .any(|name| name == "yt_id");
    if !has_yt_id {
        let _ = conn.execute("ALTER TABLE Tracks ADD COLUMN yt_id TEXT", []);
    }

    // Index for fast "is this yt_id already downloaded?" checks
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_tracks_yt_id ON Tracks(yt_id)",
        [],
    );
    Ok(conn)
}

#[derive(serde::Serialize)]
pub struct Track {
    pub id: i64,
    pub source_type: String,
    pub file_path_or_url: String,
    pub title: Option<String>,
    pub artist_name: Option<String>,
    pub album_name: Option<String>,
    pub duration: Option<i64>,
    pub thumbnail: Option<String>,
    pub yt_id: Option<String>,
}

#[tauri::command]
pub fn get_tracks(state: State<'_, DbState>) -> Result<Vec<Track>, String> {
    let conn = state.conn.lock().unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT id, source_type, file_path_or_url, title, artist_name, album_name, duration, thumbnail, yt_id
             FROM Tracks
             ORDER BY title COLLATE NOCASE ASC",
        )
        .map_err(|e| e.to_string())?;

    let rows = stmt
        .query_map([], |row| {
            Ok(Track {
                id: row.get(0)?,
                source_type: row.get(1)?,
                file_path_or_url: row.get(2)?,
                title: row.get(3)?,
                artist_name: row.get(4)?,
                album_name: row.get(5)?,
                duration: row.get(6)?,
                thumbnail: row.get(7)?,
                yt_id: row.get(8)?,
            })
        })
        .map_err(|e| e.to_string())?;

    let mut tracks = Vec::new();
    for r in rows {
        tracks.push(r.map_err(|e| e.to_string())?);
    }
    Ok(tracks)
}


pub fn insert_track(
    conn: &Connection,
    source_type: &str,
    file_path: &str,
    title: Option<&str>,
    artist_name: Option<&str>,
    album_name: Option<&str>,
    duration: Option<i64>,
    thumbnail: Option<&str>,
    yt_id: Option<&str>,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT INTO Tracks
            (source_type, file_path_or_url, title, artist_name, album_name, duration, thumbnail, yt_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(file_path_or_url) DO UPDATE SET
            title = excluded.title,
            artist_name = excluded.artist_name,
            album_name = excluded.album_name,
            duration = excluded.duration,
            thumbnail = excluded.thumbnail,
            yt_id = excluded.yt_id",
        (source_type, file_path, title, artist_name, album_name, duration, thumbnail, yt_id),
    )?;
    Ok(())
}

#[tauri::command]
pub fn insert_track_cmd(
    state: State<'_, DbState>,
    source_type: String,
    file_path_or_url: String,
    title: Option<String>,
    artist_name: Option<String>,
    album_name: Option<String>,
    duration: Option<i64>,
    thumbnail: Option<String>,
    yt_id: Option<String>,
) -> Result<(), String> {
    if source_type != "youtube_stream" {
        return Err("Local tracks require a selected music folder".into());
    }
    let conn = state.conn.lock().unwrap();
    insert_track(
        &conn,
        &source_type,
        &file_path_or_url,
        title.as_deref(),
        artist_name.as_deref(),
        album_name.as_deref(),
        duration,
        thumbnail.as_deref(),
        yt_id.as_deref(),
    )
    .map_err(|e| e.to_string())
}

pub fn delete_track(conn: &Connection, path: &str) -> Result<(), rusqlite::Error> {
    conn.execute("DELETE FROM Tracks WHERE file_path_or_url = ?1", [path])?;
    Ok(())
}

#[tauri::command]
pub fn delete_track_cmd(state: State<'_, DbState>, file_path_or_url: String) -> Result<(), String> {
    let conn = state.conn.lock().unwrap();
    delete_track(&conn, &file_path_or_url).map_err(|e| e.to_string())
}

/// Removes DB rows whose files no longer exist on disk (local files only)
pub fn cleanup_deleted_files(conn: &Connection) -> Result<usize, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT file_path_or_url FROM Tracks WHERE source_type = 'local_file'",
    )?;
    let paths: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .filter_map(|r| r.ok())
        .collect();

    let mut deleted = 0;
    let mut grants = conn.prepare("SELECT path FROM MediaGrants WHERE kind = 'music'")?;
    let roots: Vec<_> = grants.query_map([], |row| row.get::<_, String>(0))?
        .flatten()
        .filter_map(|name| crate::assets::music_root(conn, &name).ok().map(|root| (name, root)))
        .collect();
    for p in paths {
        let path = std::path::Path::new(&p);
        let Some(parent) = path.parent() else { continue };
        if !roots.iter().any(|(name, root)| {
            parent.starts_with(name.as_str()) && crate::assets::contains(root, parent)
        }) {
            continue;
        }
        if std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            deleted += conn.execute("DELETE FROM Tracks WHERE file_path_or_url = ?1", [&p])?;
        }
    }
    Ok(deleted)
}

#[tauri::command]
pub fn cleanup_deleted_files_cmd(state: State<'_, DbState>) -> Result<usize, String> {
    let conn = state.conn.lock().unwrap();
    cleanup_deleted_files(&conn).map_err(|e| e.to_string())
}

/// Returns the local file path for a downloaded track given its yt_id,
/// or None if it hasn't been downloaded.
#[tauri::command]
pub fn get_downloaded_path(
    state: State<'_, DbState>,
    yt_id: String,
) -> Option<String> {
    let conn = state.conn.lock().unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT file_path_or_url FROM Tracks
             WHERE yt_id = ?1 AND source_type = 'downloaded_native'
             LIMIT 1",
        )
        .ok()?;
    stmt.query_row([&yt_id], |r| r.get::<_, String>(0)).ok()
}
