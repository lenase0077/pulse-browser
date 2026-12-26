//! Windows-only bookmark favicon resolver.
//!
//! 1. Local cache import: reads PNG favicons directly from installed Chromium
//!    browsers' SQLite `Favicons` DB (Opera GX, Opera, Chrome, Edge, Brave)
//!    via Windows built-in `winsqlite3.dll` (zero external crates). Always
//!    operates on a read-only temp copy so running browsers never lock it.
//! 2. Background network fallback: for hosts still missing an icon, fetches
//!    `https://<host>/favicon.ico` (extracting embedded PNG) or falls back to
//!    Google's favicon endpoint via `WinHTTP`, strictly capped and PNG-verified.

#![cfg(windows)]

use std::collections::{HashMap, HashSet};
use std::ffi::{CString, c_char, c_int, c_void};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use pulse_browser::import::BrowserSource;
use url::Url;
use windows::Win32::Foundation::FreeLibrary;
use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
    WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::core::{HSTRING, PCSTR, PCWSTR};

use crate::favicon_webview::png_bytes_to_data_uri;

const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
const MAX_ICO_BYTES: usize = 64 * 1024;
const MAX_PNG_BYTES: usize = 32 * 1024;
const MAX_NETWORK_HOSTS_PER_SWEEP: usize = 60;
const SQLITE_OPEN_READONLY: c_int = 0x0000_0001;
const SQLITE_OK: c_int = 0;
const SQLITE_ROW: c_int = 100;

static TEMP_DB_SEQ: AtomicU64 = AtomicU64::new(0);

/// Returns a PNG slice if `bytes` is already a PNG or an `.ico` containing an
/// embedded PNG entry (`<= 32 KiB`). Picks the largest valid PNG in the ICO.
pub fn extract_png_from_ico(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() >= PNG_MAGIC.len() && bytes[..PNG_MAGIC.len()] == PNG_MAGIC {
        return (bytes.len() <= MAX_PNG_BYTES).then_some(bytes);
    }
    if bytes.len() < 6 || bytes[0] != 0 || bytes[1] != 0 || bytes[2] != 1 || bytes[3] != 0 {
        return None;
    }
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    let mut best: Option<&[u8]> = None;
    for i in 0..count {
        let entry = 6 + i.checked_mul(16)?;
        if entry + 16 > bytes.len() {
            break;
        }
        let size = u32::from_le_bytes([
            bytes[entry + 8],
            bytes[entry + 9],
            bytes[entry + 10],
            bytes[entry + 11],
        ]) as usize;
        let offset = u32::from_le_bytes([
            bytes[entry + 12],
            bytes[entry + 13],
            bytes[entry + 14],
            bytes[entry + 15],
        ]) as usize;
        if size < PNG_MAGIC.len() || size > MAX_PNG_BYTES {
            continue;
        }
        let Some(end) = offset.checked_add(size) else {
            continue;
        };
        if end > bytes.len() {
            continue;
        }
        let slice = &bytes[offset..end];
        if slice[..PNG_MAGIC.len()] == PNG_MAGIC && best.is_none_or(|prev| slice.len() > prev.len())
        {
            best = Some(slice);
        }
    }
    best
}

fn is_valid_hostname(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.is_ascii()
        && !host
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '/' | '\\' | '@' | '?' | '#' | ':'))
}

fn host_from_url(raw: &str) -> Option<String> {
    let parsed = Url::parse(raw.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.trim().to_ascii_lowercase();
    is_valid_hostname(&host).then_some(host)
}

type SqliteOpenV2 =
    unsafe extern "C" fn(*const c_char, *mut *mut c_void, c_int, *const c_char) -> c_int;
type SqlitePrepareV2 = unsafe extern "C" fn(
    *mut c_void,
    *const c_char,
    c_int,
    *mut *mut c_void,
    *mut *const c_char,
) -> c_int;
type SqliteStep = unsafe extern "C" fn(*mut c_void) -> c_int;
type SqliteColumnText = unsafe extern "C" fn(*mut c_void, c_int) -> *const u8;
type SqliteColumnBlob = unsafe extern "C" fn(*mut c_void, c_int) -> *const c_void;
type SqliteColumnBytes = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type SqliteFinalize = unsafe extern "C" fn(*mut c_void) -> c_int;
type SqliteClose = unsafe extern "C" fn(*mut c_void) -> c_int;

struct WinSqlite {
    module: windows::Win32::Foundation::HMODULE,
    open_v2: SqliteOpenV2,
    prepare_v2: SqlitePrepareV2,
    step: SqliteStep,
    column_text: SqliteColumnText,
    column_blob: SqliteColumnBlob,
    column_bytes: SqliteColumnBytes,
    finalize: SqliteFinalize,
    close: SqliteClose,
}

impl WinSqlite {
    fn load() -> Option<Self> {
        unsafe {
            let dll = HSTRING::from("winsqlite3.dll");
            let module = LoadLibraryW(PCWSTR(dll.as_ptr())).ok()?;
            macro_rules! sym {
                ($name:literal, $ty:ty) => {{
                    let c = CString::new($name).ok()?;
                    let Some(proc_addr) = GetProcAddress(module, PCSTR(c.as_ptr() as *const u8))
                    else {
                        let _ = FreeLibrary(module);
                        return None;
                    };
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(proc_addr)
                }};
            }
            Some(Self {
                module,
                open_v2: sym!("sqlite3_open_v2", SqliteOpenV2),
                prepare_v2: sym!("sqlite3_prepare_v2", SqlitePrepareV2),
                step: sym!("sqlite3_step", SqliteStep),
                column_text: sym!("sqlite3_column_text", SqliteColumnText),
                column_blob: sym!("sqlite3_column_blob", SqliteColumnBlob),
                column_bytes: sym!("sqlite3_column_bytes", SqliteColumnBytes),
                finalize: sym!("sqlite3_finalize", SqliteFinalize),
                close: sym!("sqlite3_close", SqliteClose),
            })
        }
    }
}

impl Drop for WinSqlite {
    fn drop(&mut self) {
        unsafe {
            let _ = FreeLibrary(self.module);
        }
    }
}

fn copy_db_to_temp(db_path: &Path) -> Option<(PathBuf, Vec<PathBuf>)> {
    let seq = TEMP_DB_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let temp_base = std::env::temp_dir().join(format!("pulse-fav-{pid}-{seq}.sqlite"));
    fs::copy(db_path, &temp_base).ok()?;
    let mut created = vec![temp_base.clone()];
    for suffix in ["-wal", "-shm"] {
        let mut src_os = db_path.as_os_str().to_os_string();
        src_os.push(suffix);
        let src = PathBuf::from(src_os);
        if src.is_file() {
            let mut dst_os = temp_base.as_os_str().to_os_string();
            dst_os.push(suffix);
            let dst = PathBuf::from(dst_os);
            if fs::copy(&src, &dst).is_ok() {
                created.push(dst);
            }
        }
    }
    Some((temp_base, created))
}

/// Imports PNG favicons from a Chromium SQLite `Favicons` DB for `wanted_hosts`.
pub fn import_favicons_from_chromium_db(
    db_path: &Path,
    wanted_hosts: &HashSet<String>,
) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if wanted_hosts.is_empty() || !db_path.is_file() {
        return out;
    }
    let Some(sqlite) = WinSqlite::load() else {
        return out;
    };
    let Some((temp_db, cleanup)) = copy_db_to_temp(db_path) else {
        return out;
    };

    let c_path = temp_db.to_str().and_then(|s| CString::new(s).ok());
    let query = CString::new(
        "SELECT m.page_url, b.image_data \
         FROM icon_mapping m \
         JOIN favicon_bitmaps b ON m.icon_id = b.icon_id \
         WHERE b.image_data IS NOT NULL \
           AND length(b.image_data) > 8 \
           AND length(b.image_data) <= 32768 \
         ORDER BY b.width DESC",
    );

    if let (Some(c_path), Ok(query)) = (c_path, query) {
        unsafe {
            let mut db: *mut c_void = std::ptr::null_mut();
            if (sqlite.open_v2)(
                c_path.as_ptr(),
                &mut db,
                SQLITE_OPEN_READONLY,
                std::ptr::null(),
            ) == SQLITE_OK
                && !db.is_null()
            {
                let mut stmt: *mut c_void = std::ptr::null_mut();
                if (sqlite.prepare_v2)(db, query.as_ptr(), -1, &mut stmt, std::ptr::null_mut())
                    == SQLITE_OK
                    && !stmt.is_null()
                {
                    while (sqlite.step)(stmt) == SQLITE_ROW {
                        let url_ptr = (sqlite.column_text)(stmt, 0);
                        if url_ptr.is_null() {
                            continue;
                        }
                        let c_url = std::ffi::CStr::from_ptr(url_ptr as *const c_char);
                        let Ok(url_str) = c_url.to_str() else {
                            continue;
                        };
                        let Some(host) = host_from_url(url_str) else {
                            continue;
                        };
                        if !wanted_hosts.contains(&host) || out.contains_key(&host) {
                            continue;
                        }
                        let blob_ptr = (sqlite.column_blob)(stmt, 1);
                        let blob_len = (sqlite.column_bytes)(stmt, 1);
                        if blob_ptr.is_null() || blob_len <= 8 || blob_len as usize > MAX_ICO_BYTES
                        {
                            continue;
                        }
                        let bytes =
                            std::slice::from_raw_parts(blob_ptr as *const u8, blob_len as usize);
                        if let Some(png) = extract_png_from_ico(bytes)
                            && let Some(uri) = png_bytes_to_data_uri(png)
                        {
                            out.insert(host, uri);
                            if out.len() >= wanted_hosts.len() {
                                break;
                            }
                        }
                    }
                    let _ = (sqlite.finalize)(stmt);
                }
                let _ = (sqlite.close)(db);
            }
        }
    }

    for path in cleanup {
        let _ = fs::remove_file(path);
    }
    out
}

/// Scans installed Chromium browsers' local `Favicons` DBs for `wanted_hosts`.
pub fn import_favicons_from_installed_browsers(
    wanted_hosts: &HashSet<String>,
) -> HashMap<String, String> {
    let mut found = HashMap::new();
    let mut remaining = wanted_hosts.clone();
    for source in BrowserSource::all() {
        if remaining.is_empty() {
            break;
        }
        for bm_path in source.candidate_bookmarks_paths() {
            let Some(parent) = bm_path.parent() else {
                continue;
            };
            let fav_db = parent.join("Favicons");
            if !fav_db.is_file() {
                continue;
            }
            let batch = import_favicons_from_chromium_db(&fav_db, &remaining);
            for (host, uri) in batch {
                remaining.remove(&host);
                found.insert(host, uri);
            }
            if remaining.is_empty() {
                break;
            }
        }
    }
    found
}

fn winhttp_get_bytes(host: &str, path_and_query: &str, max_bytes: usize) -> Option<Vec<u8>> {
    if !is_valid_hostname(host) || !path_and_query.starts_with('/') {
        return None;
    }
    unsafe {
        let ua = HSTRING::from("PulseBrowser/0.1");
        let session = WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return None;
        }
        let _ = WinHttpSetTimeouts(session, 3000, 3000, 3000, 4000);
        let policy = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        let _ = WinHttpSetOption(
            Some(session),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&policy.to_ne_bytes()),
        );

        let w_host = HSTRING::from(host);
        let connect = WinHttpConnect(session, PCWSTR(w_host.as_ptr()), 443, 0);
        if connect.is_null() {
            let _ = WinHttpCloseHandle(session);
            return None;
        }

        let w_get = HSTRING::from("GET");
        let w_path = HSTRING::from(path_and_query);
        let request = WinHttpOpenRequest(
            connect,
            PCWSTR(w_get.as_ptr()),
            PCWSTR(w_path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if request.is_null() {
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return None;
        }

        let mut out = Vec::new();
        let ok = WinHttpSendRequest(request, None, None, 0, 0, 0).is_ok()
            && WinHttpReceiveResponse(request, std::ptr::null_mut()).is_ok();

        if ok {
            let mut buf = [0u8; 4096];
            loop {
                let mut avail = 0u32;
                if WinHttpQueryDataAvailable(request, &mut avail).is_err() || avail == 0 {
                    break;
                }
                let to_read = (avail as usize).min(buf.len());
                let mut read = 0u32;
                if WinHttpReadData(
                    request,
                    buf.as_mut_ptr() as *mut c_void,
                    to_read as u32,
                    &mut read,
                )
                .is_err()
                    || read == 0
                {
                    break;
                }
                if out.len() + read as usize > max_bytes {
                    out.clear();
                    break;
                }
                out.extend_from_slice(&buf[..read as usize]);
            }
        }

        let _ = WinHttpCloseHandle(request);
        let _ = WinHttpCloseHandle(connect);
        let _ = WinHttpCloseHandle(session);
        (!out.is_empty()).then_some(out)
    }
}

/// Fetches a validated PNG favicon for `host` via WinHTTP.
/// Tries `https://<host>/favicon.ico` first, then Google's `s2/favicons` service.
pub fn fetch_favicon_png_winhttp(host: &str) -> Option<String> {
    let host = host.trim().to_ascii_lowercase();
    if !is_valid_hostname(&host) {
        return None;
    }
    if let Some(bytes) = winhttp_get_bytes(&host, "/favicon.ico", MAX_ICO_BYTES)
        && let Some(png) = extract_png_from_ico(&bytes)
        && let Some(uri) = png_bytes_to_data_uri(png)
    {
        return Some(uri);
    }
    let query = format!("/s2/favicons?domain={host}&sz=32");
    let bytes = winhttp_get_bytes("www.google.com", &query, MAX_ICO_BYTES)?;
    let png = extract_png_from_ico(&bytes)?;
    png_bytes_to_data_uri(png)
}

/// Resolves missing bookmark favicons: local Chromium DBs first, then bounded WinHTTP fallback.
pub fn resolve_missing_bookmark_favicons(wanted_hosts: Vec<String>) -> HashMap<String, String> {
    let wanted_set: HashSet<String> = wanted_hosts
        .into_iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| is_valid_hostname(h))
        .collect();
    if wanted_set.is_empty() {
        return HashMap::new();
    }
    let mut found = import_favicons_from_installed_browsers(&wanted_set);
    let missing: Vec<String> = wanted_set
        .into_iter()
        .filter(|h| !found.contains_key(h))
        .take(MAX_NETWORK_HOSTS_PER_SWEEP)
        .collect();
    for host in missing {
        if let Some(uri) = fetch_favicon_png_winhttp(&host) {
            found.insert(host, uri);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_raw_png_and_rejects_oversized() {
        let mut png = PNG_MAGIC.to_vec();
        png.extend_from_slice(&[1, 2, 3, 4]);
        assert_eq!(extract_png_from_ico(&png), Some(png.as_slice()));

        let mut huge = PNG_MAGIC.to_vec();
        huge.resize(MAX_PNG_BYTES + 1, 0);
        assert_eq!(extract_png_from_ico(&huge), None);
        assert_eq!(extract_png_from_ico(b"not-an-icon"), None);
    }

    #[test]
    fn extracts_embedded_png_from_ico() {
        let mut png = PNG_MAGIC.to_vec();
        png.extend_from_slice(&[0xAA, 0xBB, 0xCC]);
        let mut ico = vec![0u8, 0, 1, 0, 1, 0]; // header: 1 entry
        // 16-byte directory entry
        ico.extend_from_slice(&[32, 32, 0, 0, 1, 0, 32, 0]);
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
        ico.extend_from_slice(&22u32.to_le_bytes());
        ico.extend_from_slice(&png);
        assert_eq!(extract_png_from_ico(&ico), Some(png.as_slice()));
    }
}
