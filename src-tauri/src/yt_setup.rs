use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::NamedTempFile;

const VERSION: &str = "2026.12.12";
const SHA256: &str = "4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6";
const MAX_BYTES: u64 = 64 * 1024 * 1024;

pub fn verified_file(path: &Path) -> io::Result<File> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::other("Expected a regular helper file"));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        options.share_mode(FILE_SHARE_READ);
    }
    let mut file = options.open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = [0; 32768];
    let mut total = 0;
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > MAX_BYTES {
            return Err(io::Error::other("Helper exceeds size limit"));
        }
        digest.update(&buffer[..n]);
    }
    if format!("{:x}", digest.finalize()) != SHA256 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Unverified yt-dlp"));
    }
    Ok(file)
}

fn install(mut staged: NamedTempFile, destination: &Path) -> io::Result<()> {
    staged.flush()?;
    staged.as_file().sync_all()?;
    let staged = staged.into_temp_path();
    verified_file(&staged)?;
    staged.persist(destination).map_err(|e| e.error)?;
    Ok(())
}

pub async fn download_yt_dlp(app_dir: &Path) -> Result<PathBuf, String> {
    let destination = app_dir.join(format!("yt-dlp-{VERSION}.exe"));
    if verified_file(&destination).is_ok() {
        return Ok(destination);
    }

    let client = reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())?;
    let url = format!("https://github.com/yt-dlp/yt-dlp/releases/download/{VERSION}/yt-dlp.exe");
    let mut response = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| e.without_url().to_string())?;
    let mut staged = NamedTempFile::new_in(app_dir).map_err(|e| e.to_string())?;
    let mut total = 0;
    while let Some(chunk) = response.chunk().await.map_err(|e| e.without_url().to_string())? {
        total += chunk.len() as u64;
        if total > MAX_BYTES {
            return Err("Helper exceeds download limit".into());
        }
        staged.write_all(&chunk).map_err(|e| e.to_string())?;
    }
    install(staged, &destination).map_err(|e| e.to_string())?;
    verified_file(&destination).map_err(|e| e.to_string())?;
    Ok(destination)
}
