//! Windows-only test fixture.
//!
//! Seeds a real persisted `notifications` ALLOW grant for `<origin>` into a
//! WebView2 profile stored under `<data-path>`, using a throwaway hidden
//! webview. The data path is required; the user's real WebView2 profile is
//! never used. The event loop closes only after `SetPermissionState`
//! completes successfully; any failure exits nonzero.
//!
//! Usage: `seed_permission <data-path> <origin>`

#[cfg(windows)]
use std::sync::Arc;
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(windows)]
use std::thread;
#[cfg(windows)]
use std::time::Duration;

#[cfg(windows)]
const USAGE: &str = "Usage: seed_permission <data-path> <origin>";

#[cfg(windows)]
fn fail(message: String) -> ! {
    eprintln!("seed_permission: {message}");
    std::process::exit(1);
}

#[cfg(windows)]
fn validate_origin(raw: &str) -> Result<String, String> {
    let url = url::Url::parse(raw).map_err(|_| format!("origin must be a valid URL\n{USAGE}"))?;
    if url.scheme() != "http" {
        return Err(format!("origin must use http\n{USAGE}"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(format!("origin must not contain userinfo\n{USAGE}"));
    }
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return Err(format!(
            "origin must not contain a path, query, or fragment\n{USAGE}"
        ));
    }
    match url.host_str() {
        Some("localhost") | Some("127.0.0.1") => {}
        _ => return Err(format!("origin must be localhost or 127.0.0.1\n{USAGE}")),
    }
    Ok(url.origin().ascii_serialization())
}

#[cfg(windows)]
fn validate_profile_dir(raw: &std::path::Path) -> Result<std::path::PathBuf, String> {
    if raw.as_os_str().is_empty() {
        return Err(format!("data path must not be empty\n{USAGE}"));
    }
    for component in raw.components() {
        match component {
            std::path::Component::Normal(_)
            | std::path::Component::Prefix(_)
            | std::path::Component::RootDir => {}
            std::path::Component::ParentDir | std::path::Component::CurDir => {
                return Err(format!(
                    "data path contains an invalid path component\n{USAGE}"
                ));
            }
        }
    }
    if raw.exists() {
        return Err(format!("profile directory must not already exist\n{USAGE}"));
    }

    let base = std::env::temp_dir().join("opencode");
    std::fs::create_dir_all(&base).map_err(|error| {
        format!(
            "could not create temporary profile root {}: {error}\n{USAGE}",
            base.display()
        )
    })?;
    let base = base.canonicalize().map_err(|error| {
        format!(
            "could not resolve temporary profile root {}: {error}\n{USAGE}",
            base.display()
        )
    })?;
    let temp_canonical = std::env::temp_dir()
        .canonicalize()
        .map_err(|error| format!("could not resolve temporary directory: {error}\n{USAGE}"))?;
    if !base.starts_with(&temp_canonical) {
        return Err(format!(
            "temporary profile root escapes the temporary directory\n{USAGE}"
        ));
    }

    // Keep the not-yet-created tail separate before canonicalizing the nearest
    // existing ancestor, so the original path is not joined onto its canonical
    // form.
    let mut nearest_original = raw.to_path_buf();
    while !nearest_original.exists() {
        match nearest_original.parent() {
            Some(parent) if parent != nearest_original => nearest_original = parent.to_path_buf(),
            _ => return Err(format!("invalid data path\n{USAGE}")),
        }
    }
    let relative = raw
        .strip_prefix(&nearest_original)
        .unwrap_or_else(|_| std::path::Path::new(""));
    for component in relative.components() {
        match component {
            std::path::Component::Normal(_) => {}
            _ => {
                return Err(format!(
                    "data path contains an invalid path component\n{USAGE}"
                ));
            }
        }
    }

    let nearest_canonical = nearest_original
        .canonicalize()
        .map_err(|error| format!("could not resolve data path: {error}\n{USAGE}"))?;
    if !nearest_canonical.starts_with(&temp_canonical) {
        return Err(format!(
            "data path must stay within the temporary directory\n{USAGE}"
        ));
    }

    let mut candidate = nearest_canonical;
    for component in relative.components() {
        candidate.push(component);
    }

    if candidate == base {
        return Err(format!(
            "data path must name a profile directory, not the profile root\n{USAGE}"
        ));
    }
    if !candidate.starts_with(&base) {
        return Err(format!(
            "data path must be under {}\n{USAGE}",
            base.display()
        ));
    }

    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let real_profile = std::path::PathBuf::from(local).join("Pulse Browser");
        if let Ok(real_profile) = real_profile.canonicalize()
            && candidate.starts_with(&real_profile)
        {
            return Err(format!(
                "data path must not be the real user profile\n{USAGE}"
            ));
        }
    }

    Ok(candidate)
}

#[cfg(windows)]
fn parse_args() -> Result<(std::path::PathBuf, String), String> {
    let mut args = std::env::args_os();
    let _program = args.next();
    let data_path = args
        .next()
        .ok_or_else(|| format!("missing data path\n{USAGE}"))?;
    let origin = args
        .next()
        .ok_or_else(|| format!("missing origin\n{USAGE}"))?;
    if args.next().is_some() {
        return Err(format!("unexpected extra argument\n{USAGE}"));
    }
    let data_path = std::path::PathBuf::from(data_path);
    if data_path.as_os_str().is_empty() {
        return Err(format!("data path must not be empty\n{USAGE}"));
    }
    let origin = origin
        .into_string()
        .map_err(|_| format!("origin must be valid UTF-8\n{USAGE}"))?;
    let origin = origin.trim().to_string();
    if origin.is_empty() {
        return Err(format!("origin must not be empty\n{USAGE}"));
    }
    let origin = validate_origin(&origin)?;
    Ok((data_path, origin))
}

#[cfg(windows)]
enum SeedEvent {
    /// Async completion of `SetPermissionState`.
    Finished(Result<(), String>),
}

#[cfg(windows)]
struct App {
    proxy: winit::event_loop::EventLoopProxy<SeedEvent>,
    web_context: wry::WebContext,
    origin: String,
    completion: Arc<AtomicBool>,
    // Held to keep the native window and webview alive until completion.
    _window: Option<winit::window::Window>,
    _webview: Option<wry::WebView>,
    completed: bool,
}

/// Seeds `COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS` =
/// `COREWEBVIEW2_PERMISSION_STATE_ALLOW` for `origin`, asynchronously.
///
/// The `SetPermissionState` completion handler reports back through `proxy`;
/// nothing is closed here.
#[cfg(windows)]
fn seed_notification_allow(
    webview: &wry::WebView,
    origin: &str,
    proxy: winit::event_loop::EventLoopProxy<SeedEvent>,
) -> Result<(), String> {
    use webview2_com::{
        CoTaskMemPWSTR, Microsoft::Web::WebView2::Win32::*, SetPermissionStateCompletedHandler,
    };
    use windows::core::Interface;
    use wry::WebViewExtWindows;

    let core: ICoreWebView2_13 = webview
        .webview()
        .cast()
        .map_err(|error| format!("ICoreWebView2_13 unavailable: {error}"))?;
    let profile: ICoreWebView2Profile4 = unsafe { core.Profile() }
        .and_then(|profile| profile.cast())
        .map_err(|error| format!("ICoreWebView2Profile4 unavailable: {error}"))?;

    let handler = SetPermissionStateCompletedHandler::create(Box::new(move |result| {
        let outcome = result.map_err(|error| format!("SetPermissionState failed: {error}"));
        let _ = proxy.send_event(SeedEvent::Finished(outcome));
        Ok(())
    }));

    let origin = CoTaskMemPWSTR::from(origin);
    let origin_pcwstr = *origin.as_ref().as_pcwstr();
    unsafe {
        profile.SetPermissionState(
            COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS,
            origin_pcwstr,
            COREWEBVIEW2_PERMISSION_STATE_ALLOW,
            &handler,
        )
    }
    .map_err(|error| format!("could not start SetPermissionState: {error}"))?;

    Ok(())
}

#[cfg(windows)]
impl winit::application::ApplicationHandler<SeedEvent> for App {
    fn resumed(&mut self, event_loop: &winit::event_loop::ActiveEventLoop) {
        let attributes = winit::window::Window::default_attributes()
            .with_title("seed_permission")
            .with_visible(false);
        let window = match event_loop.create_window(attributes) {
            Ok(window) => window,
            Err(error) => fail(format!("could not create window: {error}")),
        };

        let webview = match wry::WebViewBuilder::new_with_web_context(&mut self.web_context)
            .with_url("about:blank")
            .build(&window)
        {
            Ok(webview) => webview,
            Err(error) => fail(format!("could not create WebView2: {error}")),
        };

        self._window = Some(window);
        self._webview = Some(webview);

        let proxy = self.proxy.clone();
        let origin = self.origin.clone();
        let webview = self._webview.as_ref().expect("webview stored");
        if let Err(error) = seed_notification_allow(webview, &origin, proxy) {
            fail(error);
        }
    }

    fn user_event(&mut self, event_loop: &winit::event_loop::ActiveEventLoop, event: SeedEvent) {
        match event {
            SeedEvent::Finished(Ok(())) => {
                self.completion.store(true, Ordering::SeqCst);
                // Close only on successful completion.
                self.completed = true;
                event_loop.exit();
            }
            SeedEvent::Finished(Err(error)) => fail(error),
        }
    }

    fn window_event(
        &mut self,
        _event_loop: &winit::event_loop::ActiveEventLoop,
        _window_id: winit::window::WindowId,
        _event: winit::event::WindowEvent,
    ) {
    }
}

#[cfg(windows)]
fn main() {
    let (raw_data_path, origin) = match parse_args() {
        Ok(value) => value,
        Err(error) => fail(error),
    };

    let data_path = match validate_profile_dir(&raw_data_path) {
        Ok(value) => value,
        Err(error) => fail(error),
    };

    // Required explicit isolated data path: never fall back to a user profile.
    if let Err(error) = std::fs::create_dir_all(&data_path) {
        fail(format!(
            "could not create data path {}: {error}",
            data_path.display()
        ));
    }

    let event_loop = match winit::event_loop::EventLoop::<SeedEvent>::with_user_event().build() {
        Ok(event_loop) => event_loop,
        Err(error) => fail(format!("could not create event loop: {error}")),
    };
    let proxy = event_loop.create_proxy();
    let completion = Arc::new(AtomicBool::new(false));
    let timeout_completion = completion.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(5));
        if !timeout_completion.load(Ordering::SeqCst) {
            fail("SetPermissionState did not complete within 5 seconds".to_string());
        }
    });

    let mut app = App {
        proxy,
        web_context: wry::WebContext::new(Some(data_path)),
        origin,
        completion,
        _window: None,
        _webview: None,
        completed: false,
    };

    if let Err(error) = event_loop.run_app(&mut app) {
        fail(format!("event loop error: {error}"));
    }
    if !app.completed {
        fail("event loop closed before SetPermissionState completed".to_string());
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("seed_permission is a Windows-only test fixture");
    std::process::exit(1);
}

#[cfg(test)]
#[cfg(windows)]
mod tests {
    use super::*;

    #[test]
    fn origin_allows_loopback_http() {
        assert_eq!(
            validate_origin("http://localhost:8080").unwrap(),
            "http://localhost:8080"
        );
        assert_eq!(
            validate_origin("http://127.0.0.1").unwrap(),
            "http://127.0.0.1"
        );
    }

    #[test]
    fn origin_rejects_non_loopback_and_invalid_forms() {
        for origin in [
            "https://localhost",
            "http://example.com",
            "http://localhost/path",
            "http://user@localhost",
            "not a url",
        ] {
            assert!(validate_origin(origin).is_err(), "{origin}");
        }
    }

    #[test]
    fn profile_dir_rejects_existing_base() {
        let base = std::env::temp_dir().join("opencode");
        std::fs::create_dir_all(&base).unwrap();
        assert!(validate_profile_dir(&base).is_err());
    }

    #[test]
    fn profile_dir_rejects_traversal_and_components() {
        let base = std::env::temp_dir().join("opencode");
        let raw = base.join("a").join("..").join("b");
        assert!(validate_profile_dir(&raw).is_err());
    }

    #[test]
    fn profile_dir_rejects_real_profile_location() {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let raw = std::path::PathBuf::from(local)
                .join("Pulse Browser")
                .join("WebView2")
                .join("probe");
            assert!(validate_profile_dir(&raw).is_err());
        }
    }

    #[test]
    fn profile_dir_accepts_new_path_under_temp_opencode() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let raw = std::env::temp_dir()
            .join("opencode")
            .join(format!("pulse-seed-test-{nanos}"));
        let candidate = validate_profile_dir(&raw).unwrap();
        let base = std::env::temp_dir()
            .join("opencode")
            .canonicalize()
            .unwrap();
        assert!(candidate.starts_with(&base));
        assert!(!candidate.exists());
    }
}
