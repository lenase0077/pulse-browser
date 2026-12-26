#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod accelerators;
mod app;
#[cfg(windows)]
mod audio_webview;
#[cfg(windows)]
mod context_menu_webview;
#[cfg(debug_assertions)]
mod dev_ui;
#[cfg(windows)]
mod extensions_webview;
#[cfg(windows)]
mod favicon_import;
#[cfg(windows)]
mod favicon_webview;
#[cfg(windows)]
mod find_webview;
#[cfg(windows)]
mod fullscreen_webview;
#[cfg(windows)]
mod mods_webview;
#[cfg(windows)]
mod navigation;
#[cfg(windows)]
mod new_window_webview;
#[cfg(windows)]
mod permissions;
#[cfg(windows)]
mod privacy_webview;
#[cfg(windows)]
mod shield_webview;
mod start_page;
#[cfg(windows)]
mod zoom_webview;
/// Stub so `src/navigation.rs` (compiled in the bin crate) can resolve
/// `crate::tabs::TabId` like it does in the lib crate.
mod tabs {
    pub use pulse_browser::tabs::TabId;
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    app::run()
}
