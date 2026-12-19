use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::NamedTempFile;

// yt-dlp.exe from https://github.com/yt-dlp/yt-dlp/releases/tag/2026.12.12
// Before changing this pin, verify SHA2-256SUMS.sig against upstream public.key
// (AC0CBBE6848D6A873464AF4E57CF65933B5A7581) and review the Windows x64 entry.
const VERSION: &str = "2026.12.12";
const SHA256: &str = "4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6";
const MAX_BYTES: u64 = 64 * 1024 * 1024;

fn verify(path: &Path, expected: &str) -> io::Result<File> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::other("Expected a regular helper file"));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Deny writes and deletion while hashing and launching on Windows.
        options.share_mode(1); // FILE_SHARE_READ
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
    if format!("{:x}", digest.finalize()) != expected {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Unverified yt-dlp"));
    }
    Ok(file)
}

pub fn verified_file(path: &Path) -> Result<File, String> {
    verify(path, SHA256).map_err(|e| e.to_string())
}

fn install(mut staged: NamedTempFile, destination: &Path, expected: &str) -> io::Result<()> {
    staged.flush()?;
    staged.as_file().sync_all()?;
    // Close the writable handle before requesting exclusive read sharing.
    let staged = staged.into_temp_path();
    verify(&staged, expected)?;
    staged.persist(destination).map_err(|e| e.error)?;
    Ok(())
}

pub async fn download_yt_dlp(app_dir: &Path) -> Result<PathBuf, String> {
    // Distinct names keep earlier releases intact on update failure. Only
    // the reviewed version may be selected, even when the network is down.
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
    let mut response = client.get(url).send().await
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
    install(staged, &destination, SHA256).map_err(|e| e.to_string())?;
    verified_file(&destination)?;
    Ok(destination)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_verified_bytes_replace_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture");
        let good = b"synthetic helper";
        let expected = format!("{:x}", Sha256::digest(good));
        let stage = |bytes: &[u8]| {
            let mut file = NamedTempFile::new_in(dir.path()).unwrap();
            file.write_all(bytes).unwrap();
            file
        };
        install(stage(good), &path, &expected).unwrap();
        assert!(verify(&path, &expected).is_ok());
        for bad in [b"".as_slice(), b"partial", b"synthetic Helper"] {
            assert!(install(stage(bad), &path, &expected).is_err());
            assert_eq!(fs::read(&path).unwrap(), good);
        }
        fs::write(&path, b"changed after installation").unwrap();
        assert!(verify(&path, &expected).is_err());
        assert!(verified_file(&path).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
