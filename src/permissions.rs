//! WebView2 permission gate. No remote page may load until this completes.
use std::cell::RefCell;
use std::rc::Rc;

use webview2_com::{
    CoTaskMemPWSTR, GetNonDefaultPermissionSettingsCompletedHandler,
    Microsoft::Web::WebView2::Win32::*, SetPermissionStateCompletedHandler, take_pwstr,
};
use windows::core::{Interface, PWSTR};
use wry::{WebView, WebViewExtWindows};

type Done = Box<dyn FnOnce(Result<(), String>)>;
type Grant = (COREWEBVIEW2_PERMISSION_KIND, String);

fn revoke_next(profile: ICoreWebView2Profile4, mut grants: Vec<Grant>, done: Done) {
    let Some((kind, origin)) = grants.pop() else {
        done(Ok(()));
        return;
    };
    let next_profile = profile.clone();
    let done = Rc::new(RefCell::new(Some(done)));
    let callback_done = done.clone();
    let handler = SetPermissionStateCompletedHandler::create(Box::new(move |result| {
        if let Some(done) = callback_done.borrow_mut().take() {
            match result {
                Ok(()) => revoke_next(next_profile, grants, done),
                Err(error) => done(Err(format!("Could not revoke saved permission: {error}"))),
            }
        }
        Ok(())
    }));
    let origin = CoTaskMemPWSTR::from(origin.as_str());
    let result = unsafe {
        profile.SetPermissionState(
            kind,
            *origin.as_ref().as_pcwstr(),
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

pub fn start(webview: &WebView, done: Done) -> Result<(), String> {
    let core: ICoreWebView2_13 = webview
        .webview()
        .cast()
        .map_err(|e| format!("WebView2 profile API unavailable: {e}"))?;
    let profile: ICoreWebView2Profile4 = unsafe { core.Profile() }
        .and_then(|profile| profile.cast())
        .map_err(|e| format!("WebView2 permission API unavailable: {e}"))?;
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
                    grants.push((kind, take_pwstr(origin)));
                }
                Ok(grants)
            };
            match read() {
                Ok(grants) => revoke_next(next_profile, grants, done),
                Err(error) => done(Err(error)),
            }
            Ok(())
        },
    ));
    unsafe { profile.GetNonDefaultPermissionSettings(&handler) }
        .map_err(|e| format!("Could not start permission check: {e}"))
}
