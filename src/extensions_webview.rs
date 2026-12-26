//! Windows-only WebView2 adapter for Chrome MV3 browser extensions via
//! `ICoreWebView2Profile7`.

#![cfg(windows)]

use std::path::Path;

use webview2_com::{
    BrowserExtensionEnableCompletedHandler, BrowserExtensionRemoveCompletedHandler,
    Microsoft::Web::WebView2::Win32::*, ProfileAddBrowserExtensionCompletedHandler,
    ProfileGetBrowserExtensionsCompletedHandler, take_pwstr,
};
use windows::core::{HSTRING, Interface, PWSTR};
use wry::{WebView, WebViewExtWindows};

fn get_profile7(webview: &WebView) -> Result<ICoreWebView2Profile7, String> {
    let core13: ICoreWebView2_13 = webview
        .webview()
        .cast()
        .map_err(|e| format!("WebView2 profile API unavailable: {e}"))?;
    unsafe { core13.Profile() }
        .and_then(|p| p.cast())
        .map_err(|e| format!("WebView2 browser extensions API unavailable: {e}"))
}

/// Loads an unpacked MV3 extension directory into the shared WebView2 profile
/// and returns its runtime extension ID via `on_done`.
pub fn add_extension(
    webview: &WebView,
    folder: &Path,
    on_done: impl FnOnce(Result<String, String>) + 'static,
) -> Result<(), String> {
    let profile7 = get_profile7(webview)?;
    let path_str = folder.to_string_lossy().to_string();
    let path_w = HSTRING::from(path_str);
    let slot = std::rc::Rc::new(std::cell::RefCell::new(Some(on_done)));
    let cb_slot = std::rc::Rc::clone(&slot);
    let handler = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |res, ext| {
        if let Some(cb) = cb_slot.borrow_mut().take() {
            if let Err(err) = res {
                cb(Err(format!("WebView2 rejected extension: {err}")));
            } else if let Some(ext) = ext {
                let mut raw_id = PWSTR::null();
                let id = if unsafe { ext.Id(&mut raw_id) }.is_ok() {
                    take_pwstr(raw_id)
                } else {
                    String::new()
                };
                cb(Ok(id));
            } else {
                cb(Err("WebView2 returned no extension handle".to_string()));
            }
        }
        Ok(())
    }));
    unsafe { profile7.AddBrowserExtension(&path_w, &handler) }
        .map_err(|e| format!("AddBrowserExtension failed: {e}"))
}

/// Enables or disables a loaded extension by its WebView2 runtime ID.
pub fn set_extension_enabled(
    webview: &WebView,
    runtime_id: &str,
    enabled: bool,
) -> Result<(), String> {
    let profile7 = get_profile7(webview)?;
    let target = runtime_id.to_string();
    let handler =
        ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |res, list| {
            let (Ok(()), Some(list)) = (res, list) else {
                return Ok(());
            };
            let mut count = 0u32;
            if unsafe { list.Count(&mut count) }.is_err() {
                return Ok(());
            }
            for i in 0..count {
                let Ok(ext) = (unsafe { list.GetValueAtIndex(i) }) else {
                    continue;
                };
                let mut raw_id = PWSTR::null();
                if unsafe { ext.Id(&mut raw_id) }.is_ok() && take_pwstr(raw_id) == target {
                    let done = BrowserExtensionEnableCompletedHandler::create(Box::new(|_| Ok(())));
                    let _ = unsafe { ext.Enable(enabled, &done) };
                    break;
                }
            }
            Ok(())
        }));
    unsafe { profile7.GetBrowserExtensions(&handler) }
        .map_err(|e| format!("GetBrowserExtensions failed: {e}"))
}

/// Removes a loaded extension from the WebView2 profile by its runtime ID.
pub fn remove_extension(webview: &WebView, runtime_id: &str) -> Result<(), String> {
    let profile7 = get_profile7(webview)?;
    let target = runtime_id.to_string();
    let handler =
        ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |res, list| {
            let (Ok(()), Some(list)) = (res, list) else {
                return Ok(());
            };
            let mut count = 0u32;
            if unsafe { list.Count(&mut count) }.is_err() {
                return Ok(());
            }
            for i in 0..count {
                let Ok(ext) = (unsafe { list.GetValueAtIndex(i) }) else {
                    continue;
                };
                let mut raw_id = PWSTR::null();
                if unsafe { ext.Id(&mut raw_id) }.is_ok() && take_pwstr(raw_id) == target {
                    let done = BrowserExtensionRemoveCompletedHandler::create(Box::new(|_| Ok(())));
                    let _ = unsafe { ext.Remove(&done) };
                    break;
                }
            }
            Ok(())
        }));
    unsafe { profile7.GetBrowserExtensions(&handler) }
        .map_err(|e| format!("GetBrowserExtensions failed: {e}"))
}
