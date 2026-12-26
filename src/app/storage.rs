use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

use pulse_browser::bookmarks::{BookmarkError, Bookmarks};
use pulse_browser::history::{History, HistoryError};
use pulse_browser::preferences::{Preferences, PreferencesError};
use pulse_browser::session::{self, Session};
use pulse_browser::shield::ShieldEngine;
use pulse_browser::site_permissions::{SitePermissions, SitePermissionsError};
use winit::event_loop::EventLoopProxy;

use crate::start_page;

use super::App;
use super::types::BrowserEvent;

pub(super) fn load_startup_site_permissions(
    path: &Path,
) -> (SitePermissions, bool, Option<String>) {
    match SitePermissions::load(path) {
        Ok(perms) => (perms, true, None),
        Err(SitePermissionsError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            (SitePermissions::new(), true, None)
        }
        Err(error) => {
            eprintln!("Could not load site permissions; disabling changes: {error}");
            (
                SitePermissions::new(),
                false,
                Some(format!("Site permissions disabled: {error}")),
            )
        }
    }
}

pub(super) fn load_startup_preferences(path: &Path) -> (Preferences, bool, Option<String>) {
    match Preferences::load(path) {
        Ok(prefs) => (prefs, true, None),
        Err(PreferencesError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            (Preferences::default(), true, None)
        }
        Err(error) => {
            eprintln!("Could not load preferences; disabling preference changes: {error}");
            (
                Preferences::default(),
                false,
                Some(format!("Preferences disabled: {error}")),
            )
        }
    }
}

pub(super) fn load_startup_bookmarks(path: &Path) -> (Bookmarks, bool, Option<String>) {
    match Bookmarks::load(path) {
        Ok(bookmarks) => (bookmarks, true, None),
        Err(BookmarkError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            (Bookmarks::new(), true, None)
        }
        Err(error) => {
            eprintln!("Could not load bookmarks; disabling bookmark changes: {error}");
            (
                Bookmarks::new(),
                false,
                Some(format!("Bookmarks disabled: {error}")),
            )
        }
    }
}

pub(super) const MAX_HOST_FAVICONS: usize = 1024;
pub(super) const MAX_FAVICONS_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Loads the non-critical persistent favicon cache (`favicons.json`).
/// Invalid, oversized, or non-PNG entries are silently dropped.
pub(super) fn load_host_favicons(path: &Path) -> HashMap<String, String> {
    let Ok(meta) = std::fs::metadata(path) else {
        return HashMap::new();
    };
    if !meta.is_file() || meta.len() > MAX_FAVICONS_FILE_BYTES {
        return HashMap::new();
    }
    let Ok(bytes) = std::fs::read(path) else {
        return HashMap::new();
    };
    let Ok(raw) = serde_json::from_slice::<HashMap<String, String>>(&bytes) else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    for (host, uri) in raw {
        if out.len() >= MAX_HOST_FAVICONS {
            break;
        }
        let key = host.trim().to_ascii_lowercase();
        if !key.is_empty()
            && key.is_ascii()
            && !key.chars().any(char::is_whitespace)
            && start_page::is_safe_png_data_uri(&uri)
        {
            out.insert(key, uri);
        }
    }
    out
}

/// Atomically writes the bounded favicon cache (`favicons.json`).
pub(super) fn save_host_favicons(path: &Path, map: &HashMap<String, String>) {
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(json) = serde_json::to_vec(map) else {
        return;
    };
    if (json.len() as u64) > MAX_FAVICONS_FILE_BYTES {
        return;
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, &json).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// Builds the tab model from persisted URLs.
pub(super) fn load_startup_history(path: &Path) -> (History, bool, Option<String>) {
    match History::load(path) {
        Ok(history) => (history, true, None),
        Err(HistoryError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            (History::new(), true, None)
        }
        Err(error) => {
            eprintln!("Could not load history; disabling history changes: {error}");
            (
                History::new(),
                false,
                Some(format!("History disabled: {error}")),
            )
        }
    }
}

pub(super) fn now_unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Loads an optional custom start-page wallpaper from disk if it is within
/// size limits and passes image magic-byte validation.
pub(super) fn load_initial_wallpaper(path: &Path) -> Option<Vec<u8>> {
    std::fs::metadata(path)
        .ok()
        .filter(|m| m.is_file() && m.len() <= crate::start_page::MAX_WALLPAPER_BYTES as u64)
        .and_then(|_| std::fs::read(path).ok())
        .filter(|b| crate::start_page::detect_safe_image_mime(b).is_some())
}

/// Spawns a hidden PowerShell `FolderBrowserDialog` without flashing a console
/// window and delivers the selected folder path via `BrowserEvent`.
pub(super) fn spawn_folder_picker(
    proxy: EventLoopProxy<BrowserEvent>,
    description: &'static str,
    build_event: fn(Option<PathBuf>) -> BrowserEvent,
) {
    thread::spawn(move || {
        let ps_script = format!(
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
             Add-Type -AssemblyName System.Windows.Forms; \
             $dlg = New-Object System.Windows.Forms.FolderBrowserDialog; \
             $dlg.Description = '{description}'; \
             $dlg.ShowNewFolderButton = $false; \
             if ($dlg.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{ \
               Write-Output $dlg.SelectedPath \
             }}"
        );
        let mut cmd = std::process::Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-STA",
            "-WindowStyle",
            "Hidden",
            "-Command",
            &ps_script,
        ]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let picked = cmd.output().ok().and_then(|out| {
            if !out.status.success() {
                return None;
            }
            let text = String::from_utf8(out.stdout).ok()?;
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
        });
        let _ = proxy.send_event(build_event(picked));
    });
}

/// Spawns a hidden PowerShell `OpenFileDialog` without flashing a console
/// window and delivers the selected path via `BrowserEvent`.
pub(super) fn spawn_file_picker(
    proxy: EventLoopProxy<BrowserEvent>,
    title: &'static str,
    filter: &'static str,
    build_event: fn(Option<PathBuf>) -> BrowserEvent,
) {
    thread::spawn(move || {
        let ps_script = format!(
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8;             Add-Type -AssemblyName System.Windows.Forms;             $dlg = New-Object System.Windows.Forms.OpenFileDialog;             $dlg.Title = '{title}';             $dlg.Filter = '{filter}';             if ($dlg.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{               Write-Output $dlg.FileName             }}"
        );
        let mut cmd = std::process::Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-STA",
            "-WindowStyle",
            "Hidden",
            "-Command",
            &ps_script,
        ]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let picked = cmd.output().ok().and_then(|out| {
            if !out.status.success() {
                return None;
            }
            let text = String::from_utf8(out.stdout).ok()?;
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
        });
        let _ = proxy.send_event(build_event(picked));
    });
}

impl App {
    pub(super) fn spawn_shield_list_update(&mut self, silent: bool, delay: Duration) {
        if self
            .shield_updating
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            if !silent {
                self.set_status("Shield list update already in progress");
            }
            return;
        }
        let data_dir = self.data_directory.clone();
        let filters_path = self.filters_path.clone();
        let engine_ref = Arc::clone(&self.shield_engine);
        let updating_flag = Arc::clone(&self.shield_updating);
        let proxy = self.proxy.clone();
        if !silent {
            self.set_status("Updating uBlock Origin + EasyList rules...");
        }
        thread::spawn(move || {
            if !delay.is_zero() {
                thread::sleep(delay);
            }
            let tmp_dir = data_dir.join("shield-tmp");
            let _ = std::fs::remove_dir_all(&tmp_dir);
            let _ = std::fs::create_dir_all(&tmp_dir);

            let urls_ps = pulse_browser::shield::OFFICIAL_UBLOCK_LISTS
                .iter()
                .map(|(_name, url)| format!("'{url}'"))
                .collect::<Vec<_>>()
                .join(",");
            let tmp_dir_escaped = tmp_dir.to_string_lossy().replace('\'', "''");
            let ps_script = format!(
                "Add-Type -AssemblyName System.Net.Http; \
                 $dir = '{tmp_dir_escaped}'; \
                 $urls = @({urls_ps}); \
                 $client = [System.Net.Http.HttpClient]::new(); \
                 $client.Timeout = [TimeSpan]::FromSeconds(15); \
                 $null = $client.DefaultRequestHeaders.TryAddWithoutValidation('User-Agent', 'PulseBrowser/0.1'); \
                 $tasks = @(); \
                 foreach ($u in $urls) {{ $tasks += $client.GetByteArrayAsync($u) }} \
                 try {{ [System.Threading.Tasks.Task]::WhenAll([System.Threading.Tasks.Task[]]$tasks).Wait(25000) | Out-Null }} catch {{}} \
                 for ($i = 0; $i -lt $tasks.Count; $i++) {{ \
                   if ($tasks[$i].Status -eq [System.Threading.Tasks.TaskStatus]::RanToCompletion) {{ \
                     $bytes = $tasks[$i].Result; \
                     if ($bytes -and $bytes.Length -gt 0 -and $bytes.Length -le 33554432) {{ \
                       [System.IO.File]::WriteAllBytes((Join-Path $dir \"$i.txt\"), $bytes) \
                     }} \
                   }} \
                 }} \
                 $client.Dispose()"
            );

            let mut cmd = std::process::Command::new("powershell");
            cmd.args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &ps_script,
            ]);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            let _ = cmd.output();

            let mut downloaded: Vec<String> = Vec::new();
            for i in 0..pulse_browser::shield::OFFICIAL_UBLOCK_LISTS.len() {
                let p = tmp_dir.join(format!("{i}.txt"));
                if let Ok(bytes) = std::fs::read(&p)
                    && !bytes.is_empty()
                    && (bytes.len() as u64) <= pulse_browser::shield::MAX_CUSTOM_FILTERS_BYTES
                    && let Ok(text) = String::from_utf8(bytes)
                {
                    downloaded.push(text);
                }
            }
            let _ = std::fs::remove_dir_all(&tmp_dir);

            let result = if downloaded.is_empty() {
                Err("Could not download filter lists".to_string())
            } else {
                ShieldEngine::compile_and_save_lists(&data_dir, &downloaded, &filters_path).map(
                    |next_engine| {
                        let count = next_engine.rule_count();
                        if let Ok(mut guard) = engine_ref.write() {
                            *guard = next_engine;
                        }
                        count
                    },
                )
            };
            updating_flag.store(false, Ordering::Release);
            let _ = proxy.send_event(BrowserEvent::ShieldListsUpdated { result, silent });
        });
    }

    pub(super) fn build_session_snapshot(&self) -> Option<(PathBuf, Session)> {
        let path = self.session_path.as_ref()?;
        let mut persisted_tabs = Vec::new();
        let mut persisted_workspaces = Vec::new();
        let mut active_index = 0usize;
        let active_id = self.tabs.active_id();
        for tab in self.tabs.iter() {
            if self.private_tabs.contains(&tab.id()) {
                continue;
            }
            if tab.id() == active_id {
                active_index = persisted_tabs.len();
            }
            persisted_tabs.push(tab.url().to_string());
            persisted_workspaces.push(self.tab_workspace(tab.id()).id().to_string());
        }
        if persisted_tabs.is_empty() {
            return None;
        }
        Some((
            path.clone(),
            Session {
                tabs: persisted_tabs,
                active_index,
                tab_workspaces: persisted_workspaces,
                active_workspace: Some(self.active_workspace.id().to_string()),
            },
        ))
    }

    pub(super) fn save_session(&self) {
        let Some(payload) = self.build_session_snapshot() else {
            return;
        };
        if let Some(tx) = &self.session_tx {
            let _ = tx.send(payload);
        } else if let Err(error) = session::save_session(&payload.0, &payload.1) {
            eprintln!("Could not save session: {error}");
            self.set_status("Session could not be saved");
        }
    }

    pub(super) fn flush_session_on_exit(&mut self) {
        self.session_tx.take();
        if let Some(worker) = self.session_worker.take() {
            let _ = worker.join();
        }
        if let Some((path, snapshot)) = self.build_session_snapshot()
            && let Err(error) = session::save_session(&path, &snapshot)
        {
            eprintln!("Could not flush session on exit: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use pulse_browser::preferences::{Density, ThemePreset};

    use super::*;

    #[test]
    fn load_startup_bookmarks_notfound_is_empty_and_writable() {
        let path = std::env::temp_dir().join(format!("pulse-bm-missing-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let (bookmarks, writable, error) = load_startup_bookmarks(&path);
        assert!(bookmarks.is_empty());
        assert!(writable);
        assert!(error.is_none());
    }

    #[test]
    fn load_startup_bookmarks_failure_disables_writes_and_preserves_file() {
        let path = std::env::temp_dir().join(format!("pulse-bm-bad-{}", std::process::id()));
        let original = "{ not valid json";
        std::fs::write(&path, original).expect("write");
        let (bookmarks, writable, error) = load_startup_bookmarks(&path);
        assert!(bookmarks.is_empty());
        assert!(!writable, "writes disabled on load failure");
        assert!(error.is_some(), "visible error");
        // Original file preserved, not rewritten.
        assert_eq!(std::fs::read_to_string(&path).expect("read"), original);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn load_startup_bookmarks_valid_loads_writable() {
        let path = std::env::temp_dir().join(format!("pulse-bm-ok-{}", std::process::id()));
        std::fs::write(
            &path,
            r#"[{"url":"https://example.com/","title":"Example"}]"#,
        )
        .expect("write");
        let (bookmarks, writable, error) = load_startup_bookmarks(&path);
        assert_eq!(bookmarks.len(), 1);
        assert!(writable);
        assert!(error.is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn load_startup_preferences_notfound_is_default_and_writable() {
        let path = std::env::temp_dir().join(format!("pulse-prefs-missing-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let (prefs, writable, error) = load_startup_preferences(&path);
        assert_eq!(prefs, Preferences::default());
        assert!(writable);
        assert!(error.is_none());
    }

    #[test]
    fn load_startup_preferences_failure_disables_writes_and_preserves_file() {
        let path = std::env::temp_dir().join(format!("pulse-prefs-bad-{}", std::process::id()));
        let original = "{ not valid json";
        std::fs::write(&path, original).expect("write");
        let (prefs, writable, error) = load_startup_preferences(&path);
        assert_eq!(prefs, Preferences::default());
        assert!(!writable, "writes disabled on load failure");
        assert!(error.is_some(), "visible error");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), original);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn load_startup_preferences_valid_loads_writable() {
        let path = std::env::temp_dir().join(format!("pulse-prefs-ok-{}", std::process::id()));
        std::fs::write(
            &path,
            r##"{"preset":"cyber-cyan","accent_override":"#22d3ee","density":"compact","glow":false,"sleep_after_secs":300}"##,
        )
        .expect("write");
        let (prefs, writable, error) = load_startup_preferences(&path);
        assert_eq!(prefs.preset, ThemePreset::CyberCyan);
        assert_eq!(prefs.accent_override.as_deref(), Some("#22d3ee"));
        assert_eq!(prefs.density, Density::Compact);
        assert!(!prefs.glow);
        assert_eq!(prefs.sleep_after_secs, 300);
        assert!(writable);
        assert!(error.is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn host_favicons_round_trip_and_filter_unsafe_entries() {
        let dir = std::env::temp_dir().join(format!("pulse-favicons-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("favicons.json");
        let safe_png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let mut map = HashMap::new();
        map.insert("YouTube.com".to_string(), safe_png.to_string());
        map.insert(
            "bad-svg.example".to_string(),
            "data:image/svg+xml;base64,PHN2Zz4=".to_string(),
        );
        map.insert(
            "bad-http.example".to_string(),
            "https://evil.example/favicon.png".to_string(),
        );
        save_host_favicons(&path, &map);
        let loaded = load_host_favicons(&path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(
            loaded.get("youtube.com").map(String::as_str),
            Some(safe_png)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
