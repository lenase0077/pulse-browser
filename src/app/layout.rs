use pulse_browser::preferences::{LayoutMode, MAX_DRAWER_WIDTH, MIN_DRAWER_WIDTH};
use wry::{
    Rect,
    dpi::{LogicalPosition, LogicalSize},
};

use super::types::{DrawerPanel, PanelMode};

/// Height of the trusted chrome webview in top mode: tab strip (38px) + toolbar (48px).
pub(super) const TOOLBAR_HEIGHT: u32 = 86;
/// Height of the always-visible Bookmarks Bar when pinned in top mode.
pub(super) const BOOKMARKS_BAR_HEIGHT: u32 = 34;
/// Extra height of the compact Find-in-Page / Bookmarks bar. Native-owned.
/// request closed/compact/open but never an arbitrary size.
pub(super) const COMPACT_PANEL_HEIGHT: u32 = 52;
/// Extra height of the expandable panels. Native-owned; the trusted chrome can
/// request closed/compact/open/menu but never an arbitrary size.
pub(super) const PANEL_HEIGHT: u32 = 220;
/// Extra height of dropdown menus anchored below the bookmarks bar.
pub(super) const MENU_PANEL_HEIGHT: u32 = 340;
/// Height of the full-width custom titlebar shown in vertical sidebar mode.
pub(super) const SIDEBAR_TITLEBAR_HEIGHT: u32 = 34;
/// Width of the vertical sidebar when no panel is open.
pub(super) const SIDEBAR_WIDTH: u32 = 240;
/// Width of the vertical sidebar when a panel is open.
pub(super) const SIDEBAR_PANEL_WIDTH: u32 = 340;
/// Page webviews keep at least this many logical pixels of width in sidebar mode when room permits.
pub(super) const MIN_PAGE_WIDTH: u32 = 300;
/// Page webviews are never squeezed below this many logical pixels.
pub(super) const MIN_PAGE_HEIGHT: u32 = 120;
/// Window minimum width.
pub(super) const MIN_WIDTH: u32 = 560;
/// Window minimum height: toolbar + panel + a usable page.
pub(super) const MIN_INNER_HEIGHT: u32 = TOOLBAR_HEIGHT + PANEL_HEIGHT + MIN_PAGE_HEIGHT;

/// Height of the trusted chrome webview in top layout. When the persistent
/// bookmarks bar or a panel is open, native-clamped height is added under the
/// toolbar so chrome never overlaps pages.
pub(super) fn chrome_height(height: u32, show_bookmarks_bar: bool, panel_mode: PanelMode) -> u32 {
    let base = TOOLBAR_HEIGHT
        + if show_bookmarks_bar {
            BOOKMARKS_BAR_HEIGHT
        } else {
            0
        };
    let desired = match panel_mode {
        PanelMode::Closed => 0,
        PanelMode::Compact => COMPACT_PANEL_HEIGHT,
        PanelMode::Open => PANEL_HEIGHT,
        PanelMode::Menu => MENU_PANEL_HEIGHT,
    };
    let panel_extra = desired.min(height.saturating_sub(base + MIN_PAGE_HEIGHT));
    base + panel_extra
}

/// Height of each page webview below the chrome; never negative, at least 1.
pub(super) fn page_height(height: u32, show_bookmarks_bar: bool, panel_mode: PanelMode) -> u32 {
    height
        .saturating_sub(chrome_height(height, show_bookmarks_bar, panel_mode))
        .max(1)
}

/// Width of the vertical sidebar chrome webview in sidebar layout.
pub(super) fn sidebar_width(width: u32, panel_mode: PanelMode) -> u32 {
    let desired = match panel_mode {
        PanelMode::Closed => SIDEBAR_WIDTH,
        PanelMode::Compact | PanelMode::Open | PanelMode::Menu => SIDEBAR_PANEL_WIDTH,
    };
    let max_allowed = width.saturating_sub(MIN_PAGE_WIDTH);
    if max_allowed >= 120 {
        desired.min(max_allowed)
    } else {
        desired.min((width / 2).max(1)).max(1)
    }
}

pub(super) fn titlebar_bounds(width: u32) -> Rect {
    Rect {
        position: LogicalPosition::new(0, 0).into(),
        size: LogicalSize::new(width.max(1), SIDEBAR_TITLEBAR_HEIGHT).into(),
    }
}

pub(super) fn chrome_bounds(
    width: u32,
    height: u32,
    layout: LayoutMode,
    show_bookmarks_bar: bool,
    panel_mode: PanelMode,
) -> Rect {
    match layout {
        LayoutMode::Top => Rect {
            position: LogicalPosition::new(0, 0).into(),
            size: LogicalSize::new(
                width.max(1),
                chrome_height(height, show_bookmarks_bar, panel_mode),
            )
            .into(),
        },
        LayoutMode::Sidebar => Rect {
            position: LogicalPosition::new(0, SIDEBAR_TITLEBAR_HEIGHT).into(),
            size: LogicalSize::new(
                sidebar_width(width, panel_mode),
                height.saturating_sub(SIDEBAR_TITLEBAR_HEIGHT).max(1),
            )
            .into(),
        },
    }
}

/// Logical width of the right-side drawer in Top layout mode, clamped to
/// `[MIN_DRAWER_WIDTH, MAX_DRAWER_WIDTH]` while preserving `MIN_PAGE_WIDTH`
/// whenever the window has room.
pub(super) fn effective_drawer_width(
    window_width: u32,
    layout: LayoutMode,
    drawer_panel: DrawerPanel,
    requested_width: u32,
) -> u32 {
    if layout != LayoutMode::Top || drawer_panel == DrawerPanel::None {
        return 0;
    }
    let clamped = requested_width.clamp(MIN_DRAWER_WIDTH, MAX_DRAWER_WIDTH);
    let max_allowed = window_width.saturating_sub(MIN_PAGE_WIDTH);
    if max_allowed >= MIN_DRAWER_WIDTH {
        clamped.min(max_allowed)
    } else {
        clamped.min((window_width / 2).max(1)).max(1)
    }
}

pub(super) fn page_bounds(
    width: u32,
    height: u32,
    layout: LayoutMode,
    show_bookmarks_bar: bool,
    panel_mode: PanelMode,
    drawer_w: u32,
) -> Rect {
    match layout {
        LayoutMode::Top => {
            let y = chrome_height(height, show_bookmarks_bar, panel_mode);
            Rect {
                position: LogicalPosition::new(0, y).into(),
                size: LogicalSize::new(
                    width.saturating_sub(drawer_w).max(1),
                    page_height(height, show_bookmarks_bar, panel_mode),
                )
                .into(),
            }
        }
        LayoutMode::Sidebar => {
            let x = sidebar_width(width, panel_mode);
            Rect {
                position: LogicalPosition::new(x, SIDEBAR_TITLEBAR_HEIGHT).into(),
                size: LogicalSize::new(
                    width.saturating_sub(x).max(1),
                    height.saturating_sub(SIDEBAR_TITLEBAR_HEIGHT).max(1),
                )
                .into(),
            }
        }
    }
}

pub(super) fn drawer_bounds(
    width: u32,
    height: u32,
    show_bookmarks_bar: bool,
    panel_mode: PanelMode,
    drawer_w: u32,
) -> Rect {
    let y = chrome_height(height, show_bookmarks_bar, panel_mode);
    let w = drawer_w.max(1).min(width.max(1));
    let x = width.saturating_sub(w);
    Rect {
        position: LogicalPosition::new(x, y).into(),
        size: LogicalSize::new(w, page_height(height, show_bookmarks_bar, panel_mode)).into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_closed_matches_toolbar() {
        assert_eq!(
            chrome_height(1000, false, PanelMode::Closed),
            TOOLBAR_HEIGHT
        );
        assert_eq!(
            page_height(1000, false, PanelMode::Closed),
            1000 - TOOLBAR_HEIGHT
        );
        assert_eq!(
            chrome_height(1000, true, PanelMode::Closed),
            TOOLBAR_HEIGHT + BOOKMARKS_BAR_HEIGHT
        );
        assert_eq!(
            page_height(1000, true, PanelMode::Closed),
            1000 - TOOLBAR_HEIGHT - BOOKMARKS_BAR_HEIGHT
        );
        // Closed panel keeps page webviews directly below the toolbar.
        assert_eq!(page_height(TOOLBAR_HEIGHT + 1, false, PanelMode::Closed), 1);
    }

    #[test]
    fn bounds_compact_panel_uses_compact_height_and_clamps() {
        assert_eq!(
            chrome_height(1000, false, PanelMode::Compact),
            TOOLBAR_HEIGHT + COMPACT_PANEL_HEIGHT
        );
        assert_eq!(
            page_height(1000, false, PanelMode::Compact),
            1000 - TOOLBAR_HEIGHT - COMPACT_PANEL_HEIGHT
        );
        let tight = TOOLBAR_HEIGHT + MIN_PAGE_HEIGHT + 20;
        assert_eq!(
            chrome_height(tight, false, PanelMode::Compact),
            TOOLBAR_HEIGHT + 20
        );
        assert_eq!(
            page_height(tight, false, PanelMode::Compact),
            MIN_PAGE_HEIGHT
        );
    }

    #[test]
    fn bounds_panel_open_expands_chrome_and_moves_pages() {
        assert_eq!(
            chrome_height(1000, false, PanelMode::Open),
            TOOLBAR_HEIGHT + PANEL_HEIGHT
        );
        assert_eq!(
            page_height(1000, false, PanelMode::Open),
            1000 - TOOLBAR_HEIGHT - PANEL_HEIGHT
        );
        // Page top == chrome height: no clipping, no overlap.
        let chrome = chrome_bounds(1000, 1000, LayoutMode::Top, false, PanelMode::Open);
        let page = page_bounds(1000, 1000, LayoutMode::Top, false, PanelMode::Open, 0);
        assert_eq!(
            page_height(1000, false, PanelMode::Open),
            page.size.to_logical::<u32>(1.0).height
        );
        assert_eq!(page.size.to_logical::<u32>(1.0).width, 1000);
        assert_eq!(chrome.size.to_logical::<u32>(1.0).width, 1000);
    }

    #[test]
    fn bounds_panel_height_is_clamped_for_small_viewport() {
        // Minimum window keeps a usable page even with the panel open.
        assert_eq!(
            chrome_height(MIN_INNER_HEIGHT, false, PanelMode::Open),
            TOOLBAR_HEIGHT + PANEL_HEIGHT
        );
        assert_eq!(
            page_height(MIN_INNER_HEIGHT, false, PanelMode::Open),
            MIN_PAGE_HEIGHT
        );
        // Too small for any panel: no extra chrome, never negative.
        let tight = TOOLBAR_HEIGHT + MIN_PAGE_HEIGHT;
        assert_eq!(chrome_height(tight, false, PanelMode::Open), TOOLBAR_HEIGHT);
        assert_eq!(page_height(tight, false, PanelMode::Open), MIN_PAGE_HEIGHT);
        assert_eq!(chrome_height(0, false, PanelMode::Open), TOOLBAR_HEIGHT);
        assert_eq!(page_height(0, false, PanelMode::Open), 1);
    }

    #[test]
    fn bounds_sidebar_sizes_and_clamps_without_overlap() {
        let tb = titlebar_bounds(1200);
        assert_eq!(tb.position.to_logical::<u32>(1.0).x, 0);
        assert_eq!(tb.position.to_logical::<u32>(1.0).y, 0);
        assert_eq!(tb.size.to_logical::<u32>(1.0).width, 1200);
        assert_eq!(
            tb.size.to_logical::<u32>(1.0).height,
            SIDEBAR_TITLEBAR_HEIGHT
        );

        let chrome_closed = chrome_bounds(1200, 800, LayoutMode::Sidebar, false, PanelMode::Closed);
        let page_closed = page_bounds(1200, 800, LayoutMode::Sidebar, false, PanelMode::Closed, 0);
        assert_eq!(
            chrome_closed.position.to_logical::<u32>(1.0).y,
            SIDEBAR_TITLEBAR_HEIGHT
        );
        assert_eq!(
            chrome_closed.size.to_logical::<u32>(1.0).width,
            SIDEBAR_WIDTH
        );
        assert_eq!(
            chrome_closed.size.to_logical::<u32>(1.0).height,
            800 - SIDEBAR_TITLEBAR_HEIGHT
        );
        assert_eq!(page_closed.position.to_logical::<u32>(1.0).x, SIDEBAR_WIDTH);
        assert_eq!(
            page_closed.position.to_logical::<u32>(1.0).y,
            SIDEBAR_TITLEBAR_HEIGHT
        );
        assert_eq!(
            page_closed.size.to_logical::<u32>(1.0).width,
            1200 - SIDEBAR_WIDTH
        );
        assert_eq!(
            page_closed.size.to_logical::<u32>(1.0).height,
            800 - SIDEBAR_TITLEBAR_HEIGHT
        );

        let chrome_open = chrome_bounds(1200, 800, LayoutMode::Sidebar, false, PanelMode::Open);
        let page_open = page_bounds(1200, 800, LayoutMode::Sidebar, false, PanelMode::Open, 0);
        assert_eq!(
            chrome_open.size.to_logical::<u32>(1.0).width,
            SIDEBAR_PANEL_WIDTH
        );
        assert_eq!(
            page_open.position.to_logical::<u32>(1.0).x,
            SIDEBAR_PANEL_WIDTH
        );
        assert_eq!(
            page_open.size.to_logical::<u32>(1.0).width,
            1200 - SIDEBAR_PANEL_WIDTH
        );

        // At minimum width (560px), open sidebar clamps so page keeps MIN_PAGE_WIDTH (300px).
        let chrome_min = chrome_bounds(MIN_WIDTH, 800, LayoutMode::Sidebar, false, PanelMode::Open);
        let page_min = page_bounds(
            MIN_WIDTH,
            800,
            LayoutMode::Sidebar,
            false,
            PanelMode::Open,
            0,
        );
        assert_eq!(
            chrome_min.size.to_logical::<u32>(1.0).width,
            MIN_WIDTH - MIN_PAGE_WIDTH
        );
        assert_eq!(page_min.size.to_logical::<u32>(1.0).width, MIN_PAGE_WIDTH);
        assert_eq!(
            chrome_bounds(0, 800, LayoutMode::Sidebar, false, PanelMode::Closed)
                .size
                .to_logical::<u32>(1.0)
                .width,
            1
        );
        assert_eq!(
            chrome_bounds(1200, 0, LayoutMode::Sidebar, false, PanelMode::Closed)
                .size
                .to_logical::<u32>(1.0)
                .height,
            1
        );
        assert_eq!(
            page_bounds(1200, 0, LayoutMode::Sidebar, false, PanelMode::Closed, 0)
                .size
                .to_logical::<u32>(1.0)
                .height,
            1
        );
    }

    #[test]
    fn bounds_right_drawer_clamps_and_never_overlaps() {
        assert_eq!(
            effective_drawer_width(1200, LayoutMode::Top, DrawerPanel::None, 360),
            0
        );
        assert_eq!(
            effective_drawer_width(1200, LayoutMode::Sidebar, DrawerPanel::History, 360),
            0
        );
        assert_eq!(
            effective_drawer_width(1200, LayoutMode::Top, DrawerPanel::History, 100),
            MIN_DRAWER_WIDTH
        );
        assert_eq!(
            effective_drawer_width(1200, LayoutMode::Top, DrawerPanel::History, 900),
            MAX_DRAWER_WIDTH
        );
        // At 560px minimum width, drawer leaves MIN_PAGE_WIDTH (300px) for the page.
        assert_eq!(
            effective_drawer_width(MIN_WIDTH, LayoutMode::Top, DrawerPanel::History, 400),
            MIN_WIDTH - MIN_PAGE_WIDTH
        );

        for (w, h, bar, mode) in [
            (1200, 800, false, PanelMode::Closed),
            (1200, 800, true, PanelMode::Closed),
            (1200, 800, false, PanelMode::Compact),
            (MIN_WIDTH, 800, false, PanelMode::Closed),
        ] {
            let dw = effective_drawer_width(w, LayoutMode::Top, DrawerPanel::History, 380);
            let c = chrome_bounds(w, h, LayoutMode::Top, bar, mode);
            let p = page_bounds(w, h, LayoutMode::Top, bar, mode, dw);
            let d = drawer_bounds(w, h, bar, mode, dw);
            assert_eq!(
                p.size.to_logical::<u32>(1.0).width + d.size.to_logical::<u32>(1.0).width,
                w
            );
            assert_eq!(
                d.position.to_logical::<u32>(1.0).x,
                p.size.to_logical::<u32>(1.0).width
            );
            assert_eq!(
                p.position.to_logical::<u32>(1.0).y,
                c.size.to_logical::<u32>(1.0).height
            );
            assert_eq!(
                d.position.to_logical::<u32>(1.0).y,
                c.size.to_logical::<u32>(1.0).height
            );
            assert_eq!(
                c.size.to_logical::<u32>(1.0).height + d.size.to_logical::<u32>(1.0).height,
                h
            );
        }
    }

    #[test]
    fn bounds_never_overlap_and_width_is_positive() {
        for height in [
            0,
            1,
            50,
            TOOLBAR_HEIGHT,
            TOOLBAR_HEIGHT + 1,
            MIN_INNER_HEIGHT,
            4000,
        ] {
            for bar in [false, true] {
                for mode in [
                    PanelMode::Closed,
                    PanelMode::Compact,
                    PanelMode::Open,
                    PanelMode::Menu,
                ] {
                    let c = chrome_height(height, bar, mode);
                    let p = page_height(height, bar, mode);
                    assert!(c + p >= height, "no gap: {height} {bar} {mode:?}");
                    assert!(p >= 1);
                }
            }
        }
        assert_eq!(
            chrome_bounds(0, 1000, LayoutMode::Top, false, PanelMode::Closed)
                .size
                .to_logical::<u32>(1.0)
                .width,
            1
        );
        assert_eq!(
            page_bounds(0, 1000, LayoutMode::Top, false, PanelMode::Closed, 0)
                .size
                .to_logical::<u32>(1.0)
                .width,
            1
        );
    }

    #[test]
    fn bounds_menu_panel_uses_menu_height_and_clamps() {
        assert_eq!(
            chrome_height(1000, true, PanelMode::Menu),
            TOOLBAR_HEIGHT + BOOKMARKS_BAR_HEIGHT + MENU_PANEL_HEIGHT
        );
        assert_eq!(
            page_height(1000, true, PanelMode::Menu),
            1000 - TOOLBAR_HEIGHT - BOOKMARKS_BAR_HEIGHT - MENU_PANEL_HEIGHT
        );
        let tight = TOOLBAR_HEIGHT + BOOKMARKS_BAR_HEIGHT + MIN_PAGE_HEIGHT + 40;
        assert_eq!(
            chrome_height(tight, true, PanelMode::Menu),
            TOOLBAR_HEIGHT + BOOKMARKS_BAR_HEIGHT + 40
        );
        assert_eq!(page_height(tight, true, PanelMode::Menu), MIN_PAGE_HEIGHT);
    }
}
