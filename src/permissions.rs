//! WebView2 permission gate and per-tab permission request observer.
//!
//! - On startup, [`start`] revokes any pre-existing WebView2 profile `ALLOW`
//!   grant that is not tracked in Pulse's `site_permissions.json`, and reapplies
//!   Pulse's own saved `ALLOW` grants so user-approved sites persist across
//!   restarts.
//! - On page WebViews, [`attach_page_permissions`] intercepts
//!   `PermissionRequested` directly so we can inspect the real requesting
//!   origin (`args.Uri()`), avoid locking denied requests into Chromium's
//!   profile forever (`SetSavesInProfile(false)`), and surface an interactive
//!   in-chrome Allow / Allow & Reload / Block prompt.

use std::cell::RefCell;
use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::{Arc, RwLock};

use pulse_browser::site_permissions::{SitePermission, SitePermissions, normalize_origin};
use webview2_com::{
    CoTaskMemPWSTR, GetNonDefaultPermissionSettingsCompletedHandler,
    Microsoft::Web::WebView2::Win32::*, PermissionRequestedEventHandler,
    SetPermissionStateCompletedHandler, take_pwstr,
};
use windows::core::{Interface, PWSTR};
use wry::{WebView, WebViewExtWindows};

type Done = Box<dyn FnOnce(Result<(), String>)>;
type Grant = (COREWEBVIEW2_PERMISSION_KIND, String);

pub fn to_webview2_kind(kind: SitePermission) -> COREWEBVIEW2_PERMISSION_KIND {
    match kind {
        SitePermission::Microphone => COREWEBVIEW2_PERMISSION_KIND_MICROPHONE,
        SitePermission::Camera => COREWEBVIEW2_PERMISSION_KIND_CAMERA,
        SitePermission::Geolocation => COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION,
        SitePermission::Notifications => COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS,
    }
}

pub fn from_webview2_kind(kind: COREWEBVIEW2_PERMISSION_KIND) -> Option<SitePermission> {
    match kind {
        COREWEBVIEW2_PERMISSION_KIND_MICROPHONE => Some(SitePermission::Microphone),
        COREWEBVIEW2_PERMISSION_KIND_CAMERA => Some(SitePermission::Camera),
        COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION => Some(SitePermission::Geolocation),
        COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS => Some(SitePermission::Notifications),
        _ => None,
    }
}

/// Immediately updates WebView2's profile-level permission state for `origin`.
pub fn set_profile_permission(
    webview: &WebView,
    origin: &str,
    kind: SitePermission,
    allowed: bool,
) -> Result<(), String> {
    let core: ICoreWebView2_13 = webview
        .webview()
        .cast()
        .map_err(|e| format!("WebView2 profile API unavailable: {e}"))?;
    let profile: ICoreWebView2Profile4 = unsafe { core.Profile() }
        .and_then(|p| p.cast())
        .map_err(|e| format!("WebView2 permission API unavailable: {e}"))?;
    let state = if allowed {
        COREWEBVIEW2_PERMISSION_STATE_ALLOW
    } else {
        COREWEBVIEW2_PERMISSION_STATE_DENY
    };
    let origin_w = CoTaskMemPWSTR::from(origin);
    let handler = SetPermissionStateCompletedHandler::create(Box::new(|_res| Ok(())));
    unsafe {
        profile.SetPermissionState(
            to_webview2_kind(kind),
            *origin_w.as_ref().as_pcwstr(),
            state,
            &handler,
        )
    }
    .map_err(|e| format!("SetPermissionState failed: {e}"))
}

fn apply_saved_next(
    profile: ICoreWebView2Profile4,
    mut saved: Vec<(String, SitePermission)>,
    done: Done,
) {
    let Some((origin, kind)) = saved.pop() else {
        done(Ok(()));
        return;
    };
    let next_profile = profile.clone();
    let done = Rc::new(RefCell::new(Some(done)));
    let callback_done = done.clone();
    let handler = SetPermissionStateCompletedHandler::create(Box::new(move |result| {
        if let Some(done) = callback_done.borrow_mut().take() {
            match result {
                Ok(()) => apply_saved_next(next_profile, saved, done),
                Err(error) => done(Err(format!("Could not apply saved permission: {error}"))),
            }
        }
        Ok(())
    }));
    let origin_w = CoTaskMemPWSTR::from(origin.as_str());
    let result = unsafe {
        profile.SetPermissionState(
            to_webview2_kind(kind),
            *origin_w.as_ref().as_pcwstr(),
            COREWEBVIEW2_PERMISSION_STATE_ALLOW,
            &handler,
        )
    };
    if let Err(error) = result
        && let Some(done) = done.borrow_mut().take()
    {
        done(Err(format!(
            "Could not start saved permission sync: {error}"
        )));
    }
}

fn revoke_next(
    profile: ICoreWebView2Profile4,
    mut grants: Vec<Grant>,
    saved: Vec<(String, SitePermission)>,
    done: Done,
) {
    let Some((kind, origin)) = grants.pop() else {
        apply_saved_next(profile, saved, done);
        return;
    };
    let next_profile = profile.clone();
    let done = Rc::new(RefCell::new(Some(done)));
    let callback_done = done.clone();
    let handler = SetPermissionStateCompletedHandler::create(Box::new(move |result| {
        if let Some(done) = callback_done.borrow_mut().take() {
            match result {
                Ok(()) => revoke_next(next_profile, grants, saved, done),
                Err(error) => done(Err(format!("Could not revoke saved permission: {error}"))),
            }
        }
        Ok(())
    }));
    let origin_w = CoTaskMemPWSTR::from(origin.as_str());
    let result = unsafe {
        profile.SetPermissionState(
            kind,
            *origin_w.as_ref().as_pcwstr(),
            COREWEBVIEW2_PERMISSION_STATE_DENY,
            &handler,
        )
    };
    if let Err(error) = result
        && let Some(done) = done.borrow_mut().take()
    {
        done(Err(format!(
            "Could not start permission revocation: {error}"
        )));
    }
}

/// Revokes untracked WebView2 profile `ALLOW` grants and reapplies Pulse's own
/// persisted `saved_grants`. No remote page may load until `done` runs.
pub fn start(
    webview: &WebView,
    saved_grants: Vec<(String, SitePermission)>,
    done: Done,
) -> Result<(), String> {
    let core: ICoreWebView2_13 = webview
        .webview()
        .cast()
        .map_err(|e| format!("WebView2 profile API unavailable: {e}"))?;
    let profile: ICoreWebView2Profile4 = unsafe { core.Profile() }
        .and_then(|profile| profile.cast())
        .map_err(|e| format!("WebView2 permission API unavailable: {e}"))?;
    let allowed_set: HashSet<(i32, String)> = saved_grants
        .iter()
        .filter_map(|(origin, kind)| {
            normalize_origin(origin).map(|norm| (to_webview2_kind(*kind).0, norm))
        })
        .collect();
    let next_profile = profile.clone();
    let handler = GetNonDefaultPermissionSettingsCompletedHandler::create(Box::new(
        move |result, collection| {
            let read = || -> Result<Vec<Grant>, String> {
                result.map_err(|e| format!("Could not read permissions: {e}"))?;
                let collection = collection.ok_or("WebView2 returned no permission collection")?;
                let mut count = 0;
                unsafe { collection.Count(&mut count) }.map_err(|e| e.to_string())?;
                let mut grants = Vec::new();
                for index in 0..count {
                    let setting =
                        unsafe { collection.GetValueAtIndex(index) }.map_err(|e| e.to_string())?;
                    let mut state = COREWEBVIEW2_PERMISSION_STATE_DEFAULT;
                    unsafe { setting.PermissionState(&mut state) }.map_err(|e| e.to_string())?;
                    if state != COREWEBVIEW2_PERMISSION_STATE_ALLOW {
                        continue;
                    }
                    let mut kind = COREWEBVIEW2_PERMISSION_KIND_UNKNOWN_PERMISSION;
                    unsafe { setting.PermissionKind(&mut kind) }.map_err(|e| e.to_string())?;
                    let mut origin = PWSTR::null();
                    unsafe { setting.PermissionOrigin(&mut origin) }.map_err(|e| e.to_string())?;
                    let origin_str = take_pwstr(origin);
                    let tracked = normalize_origin(&origin_str)
                        .is_some_and(|norm| allowed_set.contains(&(kind.0, norm)));
                    if !tracked {
                        grants.push((kind, origin_str));
                    }
                }
                Ok(grants)
            };
            match read() {
                Ok(grants) => revoke_next(next_profile, grants, saved_grants, done),
                Err(error) => done(Err(error)),
            }
            Ok(())
        },
    ));
    unsafe { profile.GetNonDefaultPermissionSettings(&handler) }
        .map_err(|e| format!("Could not start permission check: {e}"))
}

/// RAII subscription holding the WebView2 `PermissionRequested` token.
/// Drop BEFORE dropping the associated `WebView`.
pub struct PermissionSubscription {
    webview: ICoreWebView2,
    token: i64,
}

impl Drop for PermissionSubscription {
    fn drop(&mut self) {
        unsafe {
            let _ = self.webview.remove_PermissionRequested(self.token);
        }
    }
}

/// Attaches a fail-closed `PermissionRequested` handler that:
/// - resolves the real requesting origin (`args.Uri()` with `tab_url` fallback),
/// - allows only origins explicitly granted in `site_permissions`,
/// - sets `SetSavesInProfile(false)` on denied prompts so Chromium does not
///   permanently cache `DENY` and the user can approve directly from the prompt.
pub fn attach_page_permissions(
    webview: &WebView,
    site_permissions: Arc<RwLock<SitePermissions>>,
    tab_url: Arc<RwLock<String>>,
    on_denied: impl Fn(String, SitePermission) + Send + Sync + 'static,
) -> Result<PermissionSubscription, String> {
    let core = webview.webview();
    let handler = PermissionRequestedEventHandler::create(Box::new(move |_wv, args| {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let Some(args) = args else {
                return;
            };
            let set_handled = || {
                if let Ok(args2) = args.cast::<ICoreWebView2PermissionRequestedEventArgs2>() {
                    let _ = unsafe { args2.SetHandled(true) };
                }
            };
            let set_no_save = || {
                if let Ok(args3) = args.cast::<ICoreWebView2PermissionRequestedEventArgs3>() {
                    let _ = unsafe { args3.SetSavesInProfile(false) };
                }
            };
            let mut kind = COREWEBVIEW2_PERMISSION_KIND_UNKNOWN_PERMISSION;
            if unsafe { args.PermissionKind(&mut kind) }.is_err() {
                let _ = unsafe { args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY) };
                set_handled();
                return;
            }
            let Some(perm) = from_webview2_kind(kind) else {
                set_no_save();
                let _ = unsafe { args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY) };
                set_handled();
                return;
            };
            let mut raw_uri = PWSTR::null();
            let req_origin = if unsafe { args.Uri(&mut raw_uri) }.is_ok() {
                let uri = take_pwstr(raw_uri);
                normalize_origin(&uri)
            } else {
                None
            };
            let origin = req_origin.or_else(|| {
                tab_url
                    .read()
                    .ok()
                    .and_then(|current| normalize_origin(&current))
            });
            let Some(origin) = origin else {
                set_no_save();
                let _ = unsafe { args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY) };
                set_handled();
                return;
            };
            let allowed = site_permissions
                .read()
                .is_ok_and(|sp| sp.is_allowed(&origin, perm));
            if allowed {
                let _ = unsafe { args.SetState(COREWEBVIEW2_PERMISSION_STATE_ALLOW) };
                set_handled();
            } else {
                set_no_save();
                let _ = unsafe { args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY) };
                set_handled();
                on_denied(origin, perm);
            }
        }));
        Ok(())
    }));
    let mut token = 0_i64;
    unsafe { core.add_PermissionRequested(&handler, &mut token) }
        .map_err(|error| format!("add_PermissionRequested failed: {error}"))?;
    Ok(PermissionSubscription {
        webview: core,
        token,
    })
}
