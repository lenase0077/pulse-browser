//! Chrome Web Store / unpacked MV3 extension loader and WebView2
//! compatibility analyzer.
//!
//! Parses `manifest.json` before loading so Pulse can warn the user whenever
//! an extension relies on Chrome-only UI surfaces or APIs that are partial or
//! unsupported in WebView2.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_CRX_BYTES: u64 = 50 * 1024 * 1024;
const MAX_MANIFEST_BYTES: u64 = 512 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CompatibilityLevel {
    Compatible,
    Partial,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionCompatibility {
    pub level: CompatibilityLevel,
    pub warnings: Vec<String>,
    pub has_popup: bool,
    pub has_options: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledExtension {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub enabled: bool,
    pub folder: String,
    pub compatibility: ExtensionCompatibility,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ExtensionsState {
    #[serde(default)]
    enabled: BTreeMap<String, bool>,
}

fn load_state(state_path: &Path) -> ExtensionsState {
    fs::read(state_path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_state(state_path: &Path, state: &ExtensionsState) -> Result<(), String> {
    if let Some(parent) = state_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Cannot create state dir: {e}"))?;
    }
    let data = serde_json::to_vec_pretty(state).map_err(|e| format!("Serialize error: {e}"))?;
    fs::write(state_path, data).map_err(|e| format!("Could not save extensions state: {e}"))
}

pub fn set_extension_state_enabled(
    state_path: &Path,
    id: &str,
    enabled: bool,
) -> Result<(), String> {
    let mut state = load_state(state_path);
    state.enabled.insert(id.to_string(), enabled);
    save_state(state_path, &state)
}

pub fn is_valid_chrome_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| (b'a'..=b'p').contains(&b))
}

/// Extracts a 32-char Chrome extension ID from a raw ID or Chrome Web Store URL.
pub fn extract_chrome_store_id(input: &str) -> Option<String> {
    let trimmed = input.trim();
    let lower = trimmed.to_ascii_lowercase();
    if is_valid_chrome_id(&lower) {
        return Some(lower);
    }
    let without_query = lower.split(['?', '#']).next().unwrap_or(&lower);
    let clean = without_query.trim_end_matches('/');
    if !(clean.starts_with("https://chromewebstore.google.com/")
        || clean.starts_with("https://chrome.google.com/webstore/"))
    {
        return None;
    }
    let last_seg = clean.rsplit('/').next()?;
    if is_valid_chrome_id(last_seg) {
        Some(last_seg.to_string())
    } else {
        None
    }
}

/// Strips a CRX2 or CRX3 header to expose the embedded ZIP payload.
/// Plain ZIP payloads (`PK\x03\x04`) are returned as-is.
pub fn strip_crx_to_zip(bytes: &[u8]) -> Result<&[u8], String> {
    if bytes.starts_with(b"PK\x03\x04") {
        return Ok(bytes);
    }
    if bytes.len() < 12 || &bytes[..4] != b"Cr24" {
        return Err("File is neither a valid CRX nor a ZIP archive".to_string());
    }
    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let offset = match version {
        2 => {
            if bytes.len() < 16 {
                return Err("Truncated CRX2 header".to_string());
            }
            let pubkey_len =
                u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
            let sig_len = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
            16usize
                .checked_add(pubkey_len)
                .and_then(|v| v.checked_add(sig_len))
                .ok_or_else(|| "Invalid CRX2 header lengths".to_string())?
        }
        3 => {
            let header_len =
                u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
            12usize
                .checked_add(header_len)
                .ok_or_else(|| "Invalid CRX3 header length".to_string())?
        }
        _ => return Err(format!("Unsupported CRX version: {version}")),
    };
    if offset >= bytes.len() {
        return Err("CRX payload is empty".to_string());
    }
    let zip = &bytes[offset..];
    if !zip.starts_with(b"PK\x03\x04") {
        return Err("CRX header did not precede a valid ZIP archive".to_string());
    }
    Ok(zip)
}

fn collect_permissions(val: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for key in ["permissions", "optional_permissions"] {
        if let Some(arr) = val.get(key).and_then(Value::as_array) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    out.push(s.to_string());
                }
            }
        }
    }
    out
}

/// Inspects a Chrome `manifest.json` and classifies WebView2 compatibility.
pub fn analyze_manifest_json(
    raw: &[u8],
) -> Result<(String, String, String, ExtensionCompatibility), String> {
    let val: Value =
        serde_json::from_slice(raw).map_err(|e| format!("Invalid manifest.json: {e}"))?;
    let name = val
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("Unnamed Extension")
        .chars()
        .take(80)
        .collect::<String>();
    let version = val
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("0.0.0")
        .chars()
        .take(24)
        .collect::<String>();
    let description = val
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(200)
        .collect::<String>();

    let mut level = CompatibilityLevel::Compatible;
    let mut warnings = Vec::new();

    let mv = val
        .get("manifest_version")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if mv != 3 {
        level = CompatibilityLevel::Unsupported;
        warnings.push(format!(
            "Uses Manifest V{mv}; modern WebView2 Chromium requires Manifest V3 and this extension may fail to load."
        ));
    }

    let unsupported_ui_keys: Vec<&str> = [
        "side_panel",
        "omnibox",
        "chrome_url_overrides",
        "devtools_page",
    ]
    .into_iter()
    .filter(|k| val.get(*k).is_some())
    .collect();
    if !unsupported_ui_keys.is_empty() {
        level = CompatibilityLevel::Unsupported;
        warnings.push(format!(
            "Uses Chrome-only UI ({}) which is not available in WebView2.",
            unsupported_ui_keys.join(", ")
        ));
    }

    let has_popup = val
        .get("action")
        .and_then(|a| a.get("default_popup"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
        || val
            .get("browser_action")
            .and_then(|a| a.get("default_popup"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
    let has_options = val.get("options_page").and_then(Value::as_str).is_some()
        || val.get("options_ui").is_some();

    if has_popup {
        if level == CompatibilityLevel::Compatible {
            level = CompatibilityLevel::Partial;
        }
        warnings.push(
            "Has a toolbar popup UI; WebView2 does not render native toolbar icons, so only background and page features run automatically."
                .to_string(),
        );
    }

    let perms = collect_permissions(&val);
    let unsupported_perms: Vec<&str> = perms
        .iter()
        .map(String::as_str)
        .filter(|p| {
            matches!(
                *p,
                "nativeMessaging"
                    | "tabGroups"
                    | "windows"
                    | "debugger"
                    | "proxy"
                    | "vpnProvider"
                    | "enterprise.deviceAttributes"
            )
        })
        .collect();
    if !unsupported_perms.is_empty() {
        level = CompatibilityLevel::Unsupported;
        warnings.push(format!(
            "Requests unsupported Chrome APIs ({}); parts or all of this extension may not work in Pulse.",
            unsupported_perms.join(", ")
        ));
    }

    let partial_perms: Vec<&str> = perms
        .iter()
        .map(String::as_str)
        .filter(|p| {
            matches!(
                *p,
                "tabs"
                    | "bookmarks"
                    | "history"
                    | "downloads"
                    | "contextMenus"
                    | "notifications"
                    | "commands"
            )
        })
        .collect();
    if !partial_perms.is_empty() {
        if level == CompatibilityLevel::Compatible {
            level = CompatibilityLevel::Partial;
        }
        warnings.push(format!(
            "Uses browser APIs with partial WebView2 support ({}).",
            partial_perms.join(", ")
        ));
    }

    Ok((
        name,
        version,
        description,
        ExtensionCompatibility {
            level,
            warnings,
            has_popup,
            has_options,
        },
    ))
}

fn load_extension_from_dir(dir: &Path, enabled: bool) -> Result<InstalledExtension, String> {
    let manifest_path = dir.join("manifest.json");
    let meta = fs::metadata(&manifest_path)
        .map_err(|_| "Folder does not contain manifest.json".to_string())?;
    if meta.len() > MAX_MANIFEST_BYTES {
        return Err("manifest.json is too large".to_string());
    }
    let raw = fs::read(&manifest_path).map_err(|e| format!("Cannot read manifest.json: {e}"))?;
    let (name, version, description, compatibility) = analyze_manifest_json(&raw)?;
    let id = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("extension")
        .to_string();
    Ok(InstalledExtension {
        id,
        name,
        version,
        description,
        enabled,
        folder: dir.to_string_lossy().to_string(),
        compatibility,
    })
}

pub fn load_installed_extensions(
    extensions_dir: &Path,
    state_path: &Path,
) -> Vec<InstalledExtension> {
    let state = load_state(state_path);
    let Ok(entries) = fs::read_dir(extensions_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && path.join("manifest.json").is_file() {
            let id = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string();
            let enabled = state.enabled.get(&id).copied().unwrap_or(true);
            if let Ok(ext) = load_extension_from_dir(&path, enabled) {
                out.push(ext);
            }
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

fn copy_dir_recursive(src: &Path, dst: &Path, bytes_copied: &mut u64) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("Could not create directory: {e}"))?;
    for entry in fs::read_dir(src).map_err(|e| format!("Could not read directory: {e}"))? {
        let entry = entry.map_err(|e| format!("Directory entry error: {e}"))?;
        let src_path = entry.path();
        let meta = fs::symlink_metadata(&src_path).map_err(|e| format!("Metadata error: {e}"))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let dst_path = dst.join(entry.file_name());
        if meta.is_dir() {
            copy_dir_recursive(&src_path, &dst_path, bytes_copied)?;
        } else if meta.is_file() {
            *bytes_copied += meta.len();
            if *bytes_copied > 100 * 1024 * 1024 {
                return Err("Extension exceeds 100 MiB size limit".to_string());
            }
            fs::copy(&src_path, &dst_path).map_err(|e| format!("Copy failed: {e}"))?;
        }
    }
    Ok(())
}

fn sanitize_ext_folder_name(raw: &str) -> String {
    let cleaned: String = raw
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "extension".to_string()
    } else {
        trimmed.chars().take(48).collect()
    }
}

pub fn install_unpacked_extension(
    source_dir: &Path,
    extensions_dir: &Path,
    state_path: &Path,
) -> Result<InstalledExtension, String> {
    let preview = load_extension_from_dir(source_dir, true)?;
    let folder_name = sanitize_ext_folder_name(
        source_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&preview.name),
    );
    let target = extensions_dir.join(&folder_name);
    let _ = fs::remove_dir_all(&target);
    let mut copied = 0u64;
    copy_dir_recursive(source_dir, &target, &mut copied)?;
    set_extension_state_enabled(state_path, &folder_name, true)?;
    load_extension_from_dir(&target, true)
}

#[cfg(windows)]
fn extract_zip_safely_windows(zip_path: &Path, out_dir: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let _ = fs::remove_dir_all(out_dir);
    fs::create_dir_all(out_dir).map_err(|e| format!("Could not create extract dir: {e}"))?;
    let zip_escaped = zip_path.to_string_lossy().replace('\'', "''");
    let out_escaped = out_dir.to_string_lossy().replace('\'', "''");
    let script = format!(
        "Add-Type -AssemblyName System.IO.Compression.FileSystem; \
         $zip = [System.IO.Compression.ZipFile]::OpenRead('{zip_escaped}'); \
         $dest = [System.IO.Path]::GetFullPath('{out_escaped}') + [System.IO.Path]::DirectorySeparatorChar; \
         $total = 0L; \
         try {{ \
           foreach ($e in $zip.Entries) {{ \
             if ($e.FullName.EndsWith('/')) {{ continue }} \
             $target = [System.IO.Path]::GetFullPath([System.IO.Path]::Combine($dest, $e.FullName)); \
             if (-not $target.StartsWith($dest, [System.StringComparison]::OrdinalIgnoreCase)) {{ throw 'Zip-Slip path rejected' }} \
             $total += $e.Length; \
             if ($total -gt 104857600) {{ throw 'Extension exceeds 100 MiB' }} \
             $dir = [System.IO.Path]::GetDirectoryName($target); \
             if ($dir -and -not (Test-Path $dir)) {{ New-Item -ItemType Directory -Path $dir -Force | Out-Null }} \
             [System.IO.Compression.ZipFileExtensions]::ExtractToFile($e, $target, $true); \
           }} \
         }} finally {{ $zip.Dispose() }}"
    );
    let output = Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            &script,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Could not extract archive: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("Archive extraction failed: {}", stderr.trim()));
    }
    Ok(())
}

/// Strips a CRX header (if present), extracts safely, validates `manifest.json`,
/// and registers the extension inside `extensions_dir`.
pub fn install_crx_or_zip_bytes(
    id_hint: &str,
    bytes: &[u8],
    extensions_dir: &Path,
    state_path: &Path,
) -> Result<InstalledExtension, String> {
    if bytes.len() as u64 > MAX_CRX_BYTES {
        return Err("Extension package exceeds 50 MiB limit".to_string());
    }
    let zip_bytes = strip_crx_to_zip(bytes)?;
    let folder_name = sanitize_ext_folder_name(id_hint);
    let tmp_zip = extensions_dir.join(format!(".tmp-{folder_name}.zip"));
    let target = extensions_dir.join(&folder_name);
    fs::create_dir_all(extensions_dir)
        .map_err(|e| format!("Could not create extensions dir: {e}"))?;
    fs::write(&tmp_zip, zip_bytes).map_err(|e| format!("Could not write temp zip: {e}"))?;

    #[cfg(windows)]
    let extract_res = extract_zip_safely_windows(&tmp_zip, &target);
    #[cfg(not(windows))]
    let extract_res: Result<(), String> =
        Err("Archive extraction is only supported on Windows".to_string());

    let _ = fs::remove_file(&tmp_zip);
    extract_res?;

    match load_extension_from_dir(&target, true) {
        Ok(ext) => {
            set_extension_state_enabled(state_path, &folder_name, true)?;
            Ok(ext)
        }
        Err(err) => {
            let _ = fs::remove_dir_all(&target);
            Err(err)
        }
    }
}

/// Downloads a Chrome Web Store CRX package silently via `curl.exe`.
#[cfg(windows)]
pub fn download_chrome_store_crx(ext_id: &str, tmp_path: &Path) -> Result<Vec<u8>, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    if !is_valid_chrome_id(ext_id) {
        return Err("Invalid Chrome Web Store extension ID".to_string());
    }
    if let Some(parent) = tmp_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Cannot create temp dir: {e}"))?;
    }
    let url = format!(
        "https://clients2.google.com/service/update2/crx?response=redirect&prodversion=131.0.0.0&acceptformat=crx2,crx3&x=id%3D{ext_id}%26uc"
    );
    let output = Command::new("curl.exe")
        .args([
            "-fsSL",
            "--max-time",
            "30",
            "--max-filesize",
            "52428800",
            "-o",
            &tmp_path.to_string_lossy(),
            &url,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Could not launch curl.exe: {e}"))?;
    if !output.status.success() {
        let _ = fs::remove_file(tmp_path);
        return Err("Could not download extension from Chrome Web Store".to_string());
    }
    let file = fs::File::open(tmp_path).map_err(|e| format!("Downloaded CRX missing: {e}"))?;
    let mut bytes = Vec::new();
    let read_res = file.take(MAX_CRX_BYTES + 1).read_to_end(&mut bytes);
    let _ = fs::remove_file(tmp_path);
    read_res.map_err(|e| format!("Could not read CRX: {e}"))?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_CRX_BYTES {
        return Err("Downloaded CRX was empty or exceeded 50 MiB".to_string());
    }
    Ok(bytes)
}

pub fn remove_installed_extension(
    id: &str,
    extensions_dir: &Path,
    state_path: &Path,
) -> Result<PathBuf, String> {
    let safe = sanitize_ext_folder_name(id);
    let dir = extensions_dir.join(&safe);
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|e| format!("Could not remove extension: {e}"))?;
    }
    let mut state = load_state(state_path);
    state.enabled.remove(&safe);
    let _ = save_state(state_path, &state);
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_chrome_store_ids_from_raw_and_urls() {
        let id = "cjpalhdlnbpafiamejdnhcphjbkeiagm";
        assert_eq!(extract_chrome_store_id(id), Some(id.to_string()));
        assert_eq!(
            extract_chrome_store_id(&format!(
                "https://chromewebstore.google.com/detail/ublock-origin/{id}?hl=en"
            )),
            Some(id.to_string())
        );
        assert_eq!(
            extract_chrome_store_id(&format!(
                "https://chrome.google.com/webstore/detail/ublock/{id}/"
            )),
            Some(id.to_string())
        );
        assert_eq!(
            extract_chrome_store_id("https://example.com/detail/abc"),
            None
        );
        assert_eq!(extract_chrome_store_id("not-an-id"), None);
    }

    #[test]
    fn strips_crx2_crx3_and_passes_zip() {
        let zip = b"PK\x03\x04dummy-zip";
        assert_eq!(strip_crx_to_zip(zip).unwrap(), zip);

        let mut crx3 = Vec::new();
        crx3.extend_from_slice(b"Cr24");
        crx3.extend_from_slice(&3u32.to_le_bytes());
        crx3.extend_from_slice(&4u32.to_le_bytes());
        crx3.extend_from_slice(b"HDR!");
        crx3.extend_from_slice(zip);
        assert_eq!(strip_crx_to_zip(&crx3).unwrap(), zip);

        let mut crx2 = Vec::new();
        crx2.extend_from_slice(b"Cr24");
        crx2.extend_from_slice(&2u32.to_le_bytes());
        crx2.extend_from_slice(&2u32.to_le_bytes());
        crx2.extend_from_slice(&3u32.to_le_bytes());
        crx2.extend_from_slice(b"PKSIG");
        crx2.extend_from_slice(zip);
        assert_eq!(strip_crx_to_zip(&crx2).unwrap(), zip);

        assert!(strip_crx_to_zip(b"INVALID").is_err());
    }

    #[test]
    fn classifies_manifest_compatibility_accurately() {
        let compat = br#"{"manifest_version":3,"name":"Simple Dark","version":"1.0","content_scripts":[{"matches":["*://*/*"],"css":["dark.css"]}]}"#;
        let (_, _, _, c1) = analyze_manifest_json(compat).unwrap();
        assert_eq!(c1.level, CompatibilityLevel::Compatible);
        assert!(c1.warnings.is_empty());

        let partial = br#"{"manifest_version":3,"name":"Pop Tool","version":"2.0","action":{"default_popup":"popup.html"},"permissions":["tabs","storage"]}"#;
        let (_, _, _, c2) = analyze_manifest_json(partial).unwrap();
        assert_eq!(c2.level, CompatibilityLevel::Partial);
        assert!(c2.has_popup);
        assert_eq!(c2.warnings.len(), 2);

        let unsup_mv2 = br#"{"manifest_version":2,"name":"Legacy","version":"1.0"}"#;
        let (_, _, _, c3) = analyze_manifest_json(unsup_mv2).unwrap();
        assert_eq!(c3.level, CompatibilityLevel::Unsupported);

        let unsup_api = br#"{"manifest_version":3,"name":"Panel","version":"1.0","side_panel":{"default_path":"s.html"},"permissions":["nativeMessaging"]}"#;
        let (_, _, _, c4) = analyze_manifest_json(unsup_api).unwrap();
        assert_eq!(c4.level, CompatibilityLevel::Unsupported);
        assert!(c4.warnings.len() >= 2);
    }
}
