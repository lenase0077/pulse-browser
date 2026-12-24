//! Debug-only live-reload helper for `src/chrome.html` and `src/start.html`.
//!
//! Activated only when `PULSE_DEV_UI=1` is set in a debug build. Release builds
//! never compile this module and always serve the embedded `include_bytes!`
//! assets.

use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime};

/// Environment variable that opts into live-reloading UI assets in debug builds.
pub const DEV_UI_ENV: &str = "PULSE_DEV_UI";
/// Polling interval used to detect edits to the local UI HTML files.
pub const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Which embedded UI surface changed on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevUiReload {
    Chrome,
    StartPage,
}

/// On-disk paths for the live-reloaded UI HTML files.
#[derive(Debug, Clone)]
pub struct DevUiPaths {
    pub chrome: PathBuf,
    pub start: PathBuf,
}

impl DevUiPaths {
    /// Resolves asset paths from `CARGO_MANIFEST_DIR`, never from the process CWD.
    pub fn from_manifest_dir() -> Self {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        Self {
            chrome: src.join("chrome.html"),
            start: src.join("start.html"),
        }
    }
}

/// Returns `true` when `PULSE_DEV_UI=1` is set in the environment.
pub fn is_enabled() -> bool {
    std::env::var(DEV_UI_ENV).ok().as_deref() == Some("1")
}

/// Reads a UI asset from disk, falling back to the embedded bytes if the file
/// cannot be read or is transiently empty (e.g. during an editor atomic save).
pub fn read_asset_bytes(path: &Path, fallback: &'static [u8]) -> Vec<u8> {
    match std::fs::read(path) {
        Ok(bytes) if !bytes.is_empty() => bytes,
        _ => fallback.to_vec(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() == 0 {
        return None;
    }
    Some(FileStamp {
        len: meta.len(),
        modified: meta.modified().ok(),
    })
}

fn stamp_changed(previous: &mut Option<FileStamp>, current: Option<FileStamp>) -> bool {
    let Some(current) = current else {
        // Ignore transient missing/empty states mid-save and keep the last stamp.
        return false;
    };
    if *previous == Some(current) {
        return false;
    }
    *previous = Some(current);
    true
}

/// Spawns a background polling thread that invokes `on_change` whenever
/// `chrome.html` or `start.html` changes size or modification time.
pub fn spawn_watcher(paths: DevUiPaths, on_change: impl Fn(DevUiReload) + Send + 'static) {
    let mut chrome_stamp = file_stamp(&paths.chrome);
    let mut start_stamp = file_stamp(&paths.start);
    thread::spawn(move || {
        loop {
            thread::sleep(POLL_INTERVAL);
            if stamp_changed(&mut chrome_stamp, file_stamp(&paths.chrome)) {
                on_change(DevUiReload::Chrome);
            }
            if stamp_changed(&mut start_stamp, file_stamp(&paths.start)) {
                on_change(DevUiReload::StartPage);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_temp_path(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "pulse-dev-ui-{label}-{}-{nanos}.html",
            std::process::id()
        ))
    }

    #[test]
    fn stamp_changed_ignores_none_and_preserves_previous() {
        let initial = FileStamp {
            len: 42,
            modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(10)),
        };
        let mut previous = Some(initial);
        assert!(!stamp_changed(&mut previous, None));
        assert_eq!(previous, Some(initial));
    }

    #[test]
    fn stamp_changed_detects_len_or_mtime_change_only() {
        let t1 = SystemTime::UNIX_EPOCH + Duration::from_secs(10);
        let t2 = SystemTime::UNIX_EPOCH + Duration::from_secs(20);
        let s1 = FileStamp {
            len: 100,
            modified: Some(t1),
        };
        let mut previous = Some(s1);
        assert!(!stamp_changed(&mut previous, Some(s1)));
        let s2 = FileStamp {
            len: 101,
            modified: Some(t1),
        };
        assert!(stamp_changed(&mut previous, Some(s2)));
        assert_eq!(previous, Some(s2));
        let s3 = FileStamp {
            len: 101,
            modified: Some(t2),
        };
        assert!(stamp_changed(&mut previous, Some(s3)));
        assert_eq!(previous, Some(s3));
    }

    #[test]
    fn read_asset_bytes_uses_disk_or_fallback() {
        const FALLBACK: &[u8] = b"<p>fallback</p>";

        let missing = unique_temp_path("missing");
        assert_eq!(read_asset_bytes(&missing, FALLBACK), FALLBACK);

        let empty = unique_temp_path("empty");
        std::fs::write(&empty, b"").expect("create empty temp file");
        assert_eq!(read_asset_bytes(&empty, FALLBACK), FALLBACK);
        let _ = std::fs::remove_file(&empty);

        let populated = unique_temp_path("populated");
        std::fs::write(&populated, b"<p>live</p>").expect("create populated temp file");
        assert_eq!(read_asset_bytes(&populated, FALLBACK), b"<p>live</p>");
        let _ = std::fs::remove_file(&populated);
    }
}
