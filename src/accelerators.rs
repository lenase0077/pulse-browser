//! Windows-only WebView2 `AcceleratorKeyPressed` adapter so browser shortcuts
//! keep working even when keyboard focus is inside a loaded web page.

#![cfg(windows)]

use std::panic::{AssertUnwindSafe, catch_unwind};
use webview2_com::{AcceleratorKeyPressedEventHandler, Microsoft::Web::WebView2::Win32::*};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use wry::{WebView, WebViewExtWindows};

/// Browser actions triggered by global in-window keyboard shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcceleratorAction {
    NewTab,
    NewWindow,
    ReopenClosed,
    NewPrivateTab,
    CloseActive,
    FocusAddress,
    Reload,
    Back,
    Forward,
    Home,
    CycleTab(isize),
    SelectTabIndex(usize),
    SelectWorkspace(&'static str),
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ToggleFullscreen,
    OpenDevTools,
    ToggleBookmarksBar,
    TogglePanel(&'static str),
}

/// Pure chord classifier, unit-testable without a WebView2 instance.
pub fn classify_accelerator(
    vk: u32,
    ctrl: bool,
    alt: bool,
    shift: bool,
    logo: bool,
) -> Option<AcceleratorAction> {
    if logo {
        return None;
    }

    if ctrl && !alt && shift {
        return match vk {
            0x54 => Some(AcceleratorAction::ReopenClosed),  // T
            0x4E => Some(AcceleratorAction::NewPrivateTab), // N
            0x52 => Some(AcceleratorAction::Reload),        // R
            0x49 => Some(AcceleratorAction::OpenDevTools),  // I
            0x42 => Some(AcceleratorAction::ToggleBookmarksBar), // B
            0x09 => Some(AcceleratorAction::CycleTab(-1)),  // Tab
            _ => None,
        };
    }

    if ctrl && !alt && !shift {
        return match vk {
            0x54 => Some(AcceleratorAction::NewTab),                 // T
            0x4E => Some(AcceleratorAction::NewWindow),              // N
            0x57 | 0x73 => Some(AcceleratorAction::CloseActive),     // W / F4
            0x4C => Some(AcceleratorAction::FocusAddress),           // L
            0x4B => Some(AcceleratorAction::TogglePanel("command")), // K
            0x46 => Some(AcceleratorAction::TogglePanel("find")),    // F
            0x44 => Some(AcceleratorAction::TogglePanel("bookmarks")), // D
            0x48 => Some(AcceleratorAction::TogglePanel("history")), // H
            0x4A => Some(AcceleratorAction::TogglePanel("downloads")), // J
            0xBC => Some(AcceleratorAction::TogglePanel("customize")), // ,
            0x52 => Some(AcceleratorAction::Reload),                 // R
            0x09 | 0x22 => Some(AcceleratorAction::CycleTab(1)),     // Tab / PageDown
            0x21 => Some(AcceleratorAction::CycleTab(-1)),           // PageUp
            0x31..=0x39 => Some(AcceleratorAction::SelectTabIndex((vk - 0x31) as usize)),
            0xBB | 0x6B => Some(AcceleratorAction::ZoomIn), // + / =
            0xBD | 0x6D => Some(AcceleratorAction::ZoomOut), // -
            0x30 | 0x60 => Some(AcceleratorAction::ZoomReset), // 0
            _ => None,
        };
    }

    if ctrl && alt && !shift {
        return match vk {
            0x31 => Some(AcceleratorAction::SelectWorkspace("general")),
            0x32 => Some(AcceleratorAction::SelectWorkspace("gaming")),
            0x33 => Some(AcceleratorAction::SelectWorkspace("work")),
            0x34 => Some(AcceleratorAction::SelectWorkspace("study")),
            _ => None,
        };
    }

    if alt && !ctrl && !shift {
        return match vk {
            0x25 => Some(AcceleratorAction::Back),    // Left
            0x27 => Some(AcceleratorAction::Forward), // Right
            0x24 => Some(AcceleratorAction::Home),    // Home
            _ => None,
        };
    }

    if !ctrl && !alt && !shift {
        return match vk {
            0x74 => Some(AcceleratorAction::Reload),           // F5
            0x7A => Some(AcceleratorAction::ToggleFullscreen), // F11
            0x7B => Some(AcceleratorAction::OpenDevTools),     // F12
            _ => None,
        };
    }

    None
}

fn key_down(vk: i32) -> bool {
    // Use GetAsyncKeyState because focus sits inside the out-of-process
    // msedgewebview2.exe thread; GetKeyState only reflects the host queue.
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

/// RAII subscription holding the WebView2 accelerator token.
/// Drop BEFORE dropping the associated `WebView`.
pub struct AcceleratorSubscription {
    controller: ICoreWebView2Controller,
    token: i64,
}

impl Drop for AcceleratorSubscription {
    fn drop(&mut self) {
        unsafe {
            let _ = self.controller.remove_AcceleratorKeyPressed(self.token);
        }
    }
}

/// Registers an `AcceleratorKeyPressed` handler on `webview`.
pub fn attach(
    webview: &WebView,
    on_action: impl Fn(AcceleratorAction) + Send + Sync + 'static,
) -> Result<AcceleratorSubscription, String> {
    let controller = webview.controller();
    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_controller, args| {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let Some(args) = args else {
                return;
            };
            let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
            if unsafe { args.KeyEventKind(&mut kind) }.is_err() {
                return;
            }
            if !matches!(
                kind,
                COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN | COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
            ) {
                return;
            }
            let mut vk = 0u32;
            if unsafe { args.VirtualKey(&mut vk) }.is_err() {
                return;
            }
            let mut lparam = 0i32;
            let has_lparam = unsafe { args.KeyEventLParam(&mut lparam) }.is_ok();
            let mut key_status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
            let is_repeat = if unsafe { args.PhysicalKeyStatus(&mut key_status) }.is_ok() {
                key_status.WasKeyDown.as_bool()
            } else {
                has_lparam && (lparam & (1 << 30)) != 0
            };
            let alt = key_down(VK_MENU.0 as i32) || (has_lparam && (lparam & (1 << 29)) != 0);
            let ctrl = key_down(VK_CONTROL.0 as i32);
            let shift = key_down(VK_SHIFT.0 as i32);
            let logo = key_down(VK_LWIN.0 as i32) || key_down(VK_RWIN.0 as i32);

            let Some(action) = classify_accelerator(vk, ctrl, alt, shift, logo) else {
                return;
            };
            if unsafe { args.SetHandled(true) }.is_ok() && !is_repeat {
                on_action(action);
            }
        }));
        Ok(())
    }));

    let mut token = 0i64;
    unsafe { controller.add_AcceleratorKeyPressed(&handler, &mut token) }
        .map_err(|e| format!("add_AcceleratorKeyPressed failed: {e}"))?;
    Ok(AcceleratorSubscription { controller, token })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_core_global_shortcuts_and_ignores_logo_chords() {
        assert_eq!(
            classify_accelerator(b'T' as u32, true, false, false, false),
            Some(AcceleratorAction::NewTab)
        );
        assert_eq!(
            classify_accelerator(b'T' as u32, true, false, true, false),
            Some(AcceleratorAction::ReopenClosed)
        );
        assert_eq!(
            classify_accelerator(b'N' as u32, true, false, false, false),
            Some(AcceleratorAction::NewWindow)
        );
        assert_eq!(
            classify_accelerator(b'N' as u32, true, false, true, false),
            Some(AcceleratorAction::NewPrivateTab)
        );
        assert_eq!(
            classify_accelerator(b'F' as u32, true, false, false, false),
            Some(AcceleratorAction::TogglePanel("find"))
        );
        assert_eq!(
            classify_accelerator(b'J' as u32, true, false, false, false),
            Some(AcceleratorAction::TogglePanel("downloads"))
        );
        assert_eq!(
            classify_accelerator(b'1' as u32, true, false, false, false),
            Some(AcceleratorAction::SelectTabIndex(0))
        );
        assert_eq!(
            classify_accelerator(b'T' as u32, true, false, false, true),
            None
        );
        assert_eq!(
            classify_accelerator(b'W' as u32, true, false, false, false),
            Some(AcceleratorAction::CloseActive)
        );
        assert_eq!(
            classify_accelerator(0x73, true, false, false, false),
            Some(AcceleratorAction::CloseActive)
        );
        assert_eq!(
            classify_accelerator(0x09, true, false, false, false),
            Some(AcceleratorAction::CycleTab(1))
        );
        assert_eq!(
            classify_accelerator(0x09, true, false, true, false),
            Some(AcceleratorAction::CycleTab(-1))
        );
        assert_eq!(
            classify_accelerator(0x21, true, false, false, false),
            Some(AcceleratorAction::CycleTab(-1))
        );
        assert_eq!(
            classify_accelerator(0x22, true, false, false, false),
            Some(AcceleratorAction::CycleTab(1))
        );
        assert_eq!(
            classify_accelerator(b'R' as u32, true, false, true, false),
            Some(AcceleratorAction::Reload)
        );
        assert_eq!(
            classify_accelerator(0x7A, false, false, false, false),
            Some(AcceleratorAction::ToggleFullscreen)
        );
        assert_eq!(
            classify_accelerator(0x7B, false, false, false, false),
            Some(AcceleratorAction::OpenDevTools)
        );
        assert_eq!(
            classify_accelerator(b'I' as u32, true, false, true, false),
            Some(AcceleratorAction::OpenDevTools)
        );
        assert_eq!(
            classify_accelerator(b'B' as u32, true, false, true, false),
            Some(AcceleratorAction::ToggleBookmarksBar)
        );
        assert_eq!(
            classify_accelerator(b'1' as u32, true, true, false, false),
            Some(AcceleratorAction::SelectWorkspace("general"))
        );
        assert_eq!(
            classify_accelerator(b'2' as u32, true, true, false, false),
            Some(AcceleratorAction::SelectWorkspace("gaming"))
        );
        assert_eq!(
            classify_accelerator(b'3' as u32, true, true, false, false),
            Some(AcceleratorAction::SelectWorkspace("work"))
        );
        assert_eq!(
            classify_accelerator(b'4' as u32, true, true, false, false),
            Some(AcceleratorAction::SelectWorkspace("study"))
        );
    }
}
