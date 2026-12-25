//! Windows-only WebView2 `ContextMenuRequested` adapter so right-clicking a
//! link offers Pulse's own "Open link in new tab" and "Open link in background
//! tab" actions instead of WebView2's blocked "Open link in new window" item.

#![cfg(windows)]

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use webview2_com::{
    ContextMenuRequestedEventHandler, CustomItemSelectedEventHandler,
    Microsoft::Web::WebView2::Win32::*, take_pwstr,
};
use windows::Win32::System::Com::IStream;
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR};
use wry::{WebView, WebViewExtWindows};

/// Retains the `ContextMenuRequested` registration and removes it on drop.
pub struct ContextMenuSubscription {
    webview: ICoreWebView2_11,
    token: i64,
}

impl Drop for ContextMenuSubscription {
    fn drop(&mut self) {
        let _ = unsafe { self.webview.remove_ContextMenuRequested(self.token) };
    }
}

fn should_strip_builtin_menu_item(name: &str) -> bool {
    name == "openLinkInNewWindow"
}

fn is_http_link(uri: &str) -> bool {
    let lower = uri.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// Attaches a `ContextMenuRequested` handler to a page WebView2.
///
/// `on_open_link(url, background)` is invoked when the user chooses one of
/// Pulse's link menu items. The caller must still validate `url` against the
/// browser's full page URL policy before creating a tab.
pub fn attach<F>(page: &WebView, on_open_link: F) -> Result<ContextMenuSubscription, String>
where
    F: Fn(String, bool) + Send + Sync + 'static,
{
    let webview11: ICoreWebView2_11 = page
        .webview()
        .cast()
        .map_err(|e| format!("ICoreWebView2_11 unavailable: {e}"))?;
    let callback: Arc<dyn Fn(String, bool) + Send + Sync> = Arc::new(on_open_link);

    let handler = ContextMenuRequestedEventHandler::create(Box::new(move |sender, args| {
        let _ = catch_unwind(AssertUnwindSafe(|| -> windows::core::Result<()> {
            let (Some(sender), Some(args)) = (sender, args) else {
                return Ok(());
            };
            let target = unsafe { args.ContextMenuTarget()? };
            let mut has_link = BOOL(0);
            unsafe { target.HasLinkUri(&mut has_link)? };
            if !has_link.as_bool() {
                return Ok(());
            }
            let mut raw_uri = PWSTR::null();
            unsafe { target.LinkUri(&mut raw_uri)? };
            let uri = take_pwstr(raw_uri);
            if !is_http_link(&uri) {
                return Ok(());
            }

            let items = unsafe { args.MenuItems()? };
            let mut count = 0u32;
            unsafe { items.Count(&mut count)? };
            for i in (0..count).rev() {
                let Ok(item) = (unsafe { items.GetValueAtIndex(i) }) else {
                    continue;
                };
                let mut raw_name = PWSTR::null();
                if unsafe { item.Name(&mut raw_name) }.is_ok() {
                    let name = take_pwstr(raw_name);
                    if should_strip_builtin_menu_item(&name) {
                        let _ = unsafe { items.RemoveValueAtIndex(i) };
                    }
                }
            }

            let env9: ICoreWebView2Environment9 =
                unsafe { sender.cast::<ICoreWebView2_2>()?.Environment()?.cast()? };

            let label_fg = HSTRING::from("Open link in new tab");
            let open_fg = unsafe {
                env9.CreateContextMenuItem(
                    PCWSTR(label_fg.as_ptr()),
                    None::<&IStream>,
                    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
                )?
            };
            let cb_fg = Arc::clone(&callback);
            let uri_fg = uri.clone();
            let mut tok_fg = 0i64;
            let fg_handler = CustomItemSelectedEventHandler::create(Box::new(move |_s, _a| {
                let _ = catch_unwind(AssertUnwindSafe(|| {
                    cb_fg(uri_fg.clone(), false);
                }));
                Ok(())
            }));
            unsafe { open_fg.add_CustomItemSelected(&fg_handler, &mut tok_fg)? };

            let label_bg = HSTRING::from("Open link in background tab");
            let open_bg = unsafe {
                env9.CreateContextMenuItem(
                    PCWSTR(label_bg.as_ptr()),
                    None::<&IStream>,
                    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
                )?
            };
            let cb_bg = Arc::clone(&callback);
            let uri_bg = uri;
            let mut tok_bg = 0i64;
            let bg_handler = CustomItemSelectedEventHandler::create(Box::new(move |_s, _a| {
                let _ = catch_unwind(AssertUnwindSafe(|| {
                    cb_bg(uri_bg.clone(), true);
                }));
                Ok(())
            }));
            unsafe { open_bg.add_CustomItemSelected(&bg_handler, &mut tok_bg)? };

            unsafe {
                items.InsertValueAtIndex(0, &open_fg)?;
                items.InsertValueAtIndex(1, &open_bg)?;
            }
            Ok(())
        }));
        Ok(())
    }));

    let mut token = 0i64;
    unsafe { webview11.add_ContextMenuRequested(&handler, &mut token) }
        .map_err(|e| format!("add_ContextMenuRequested failed: {e}"))?;
    Ok(ContextMenuSubscription {
        webview: webview11,
        token,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_only_builtin_open_in_new_window() {
        assert!(should_strip_builtin_menu_item("openLinkInNewWindow"));
        assert!(!should_strip_builtin_menu_item("copyLinkLocation"));
        assert!(!should_strip_builtin_menu_item("inspectElement"));
    }

    #[test]
    fn accepts_only_http_and_https_links() {
        assert!(is_http_link("https://example.com/"));
        assert!(is_http_link("http://localhost:3000/"));
        assert!(!is_http_link("javascript:alert(1)"));
        assert!(!is_http_link("data:text/html,hi"));
    }
}
