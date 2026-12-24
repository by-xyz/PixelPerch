//! Pure geometry and layout helpers for the floating glass Start Menu.

use crate::config::StartMenuAlign;
use crate::layout::{RectF, RectI};
use crate::taskbar::geometry::Side;
use crate::ui::painter::mirror_x;

/// Panel dimensions in DIPs (`docs/design/STARTMENU_SPEC.md`).
pub const PANEL_W: f32 = 620.0;
pub const PANEL_H: f32 = 672.0;
pub const PANEL_RADIUS: f32 = 20.0;
pub const DOCK_GAP: f32 = 14.0;
pub const FOOTER_H: f32 = 56.0;
pub const RIM_WIDTH: f32 = 1.0;
pub const RIM_ALPHA: u8 = 0x24;
pub const FOOTER_BORDER_ALPHA: u8 = 0x16;
/// Clicking the Start button this soon after closing means "close", not "reopen" (ms).
pub const REOPEN_MS: u64 = 300;

/// Computed screen placement and spring origin for the Start Menu window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// Physical pixel rectangle clamped inside the monitor's work area.
    pub rect: RectI,
    /// Resulting logical size in DIPs.
    pub size_dip: (f32, f32),
    /// Spring/fade origin in window-local physical pixels.
    pub origin_px: (f32, f32),
}

/// Panel size in physical pixels at `scale`, clamped to fit inside `work_area`.
pub fn panel_size_px(work_area: RectI, scale: f32) -> (i32, i32) {
    let s = scale.max(0.5);
    let w = ((PANEL_W * s).round() as i32).min(work_area.width().max(1)).max(1);
    let h = ((PANEL_H * s).round() as i32).min(work_area.height().max(1)).max(1);
    (w, h)
}

/// Where the menu springs from and shrinks back to (window-local px).
/// Uses the anchor button's center when provided, otherwise the midpoint of
/// the edge facing the dock.
pub fn pop_origin(menu: RectI, anchor: Option<RectI>, side: Side) -> (f32, f32) {
    let w = menu.width() as f32;
    let h = menu.height() as f32;
    if let Some(a) = anchor {
        let cx = (a.left + a.right) as f32 / 2.0 - menu.left as f32;
        let cy = (a.top + a.bottom) as f32 / 2.0 - menu.top as f32;
        return (cx.clamp(0.0, w), cy.clamp(0.0, h));
    }
    match side {
        Side::Bottom => (w / 2.0, h),
        Side::Top => (w / 2.0, 0.0),
        Side::Left => (0.0, h / 2.0),
        Side::Right => (w, h / 2.0),
    }
}

/// Places the Start Menu relative to `dock` and `side` inside `work_area`,
/// honoring `align` (`center` vs `start`), DPI `scale`, and clamping.
pub fn menu_placement(
    work_area: RectI,
    dock: Option<RectI>,
    anchor: Option<RectI>,
    side: Side,
    align: StartMenuAlign,
    scale: f32,
) -> Placement {
    let s = scale.max(0.5);
    let gap = (DOCK_GAP * s).round() as i32;
    let (w, h) = panel_size_px(work_area, s);
    let size_dip = (w as f32 / s, h as f32 / s);

    let (raw_x, raw_y) = match side {
        Side::Bottom | Side::Top => {
            let x = match align {
                StartMenuAlign::Center => work_area.left + (work_area.width() - w) / 2,
                StartMenuAlign::Start => match dock {
                    Some(d) => d.left.max(work_area.left + gap),
                    None => work_area.left + gap,
                },
            };
            let y = match side {
                Side::Bottom => match dock {
                    Some(d) => d.top - gap - h,
                    None => work_area.bottom - gap - h,
                },
                Side::Top => match dock {
                    Some(d) => d.bottom + gap,
                    None => work_area.top + gap,
                },
                _ => unreachable!(),
            };
            (x, y)
        }
        Side::Left | Side::Right => {
            let x = match side {
                Side::Left => match dock {
                    Some(d) => d.right + gap,
                    None => work_area.left + gap,
                },
                Side::Right => match dock {
                    Some(d) => d.left - gap - w,
                    None => work_area.right - gap - w,
                },
                _ => unreachable!(),
            };
            let y = match align {
                StartMenuAlign::Center => work_area.top + (work_area.height() - h) / 2,
                StartMenuAlign::Start => match dock {
                    Some(d) => d.top.max(work_area.top + gap),
                    None => work_area.top + gap,
                },
            };
            (x, y)
        }
    };

    let left = raw_x.min(work_area.right - w).max(work_area.left);
    let top = raw_y.min(work_area.bottom - h).max(work_area.top);
    let rect = RectI { left, top, right: left + w, bottom: top + h };
    let origin_px = pop_origin(rect, anchor, side);
    Placement { rect, size_dip, origin_px }
}

/// Whether opening the Start Menu is allowed given when it last closed.
pub fn should_reopen(last_close_ms: Option<u64>, now_ms: u64) -> bool {
    !matches!(last_close_ms, Some(t) if now_ms.saturating_sub(t) < REOPEN_MS)
}

/// Converts a client point (physical px) into logical DIP coordinates,
/// mirroring horizontally for right-to-left languages.
pub fn client_to_dip(x: i32, y: i32, scale: f32, width_dip: f32, rtl: bool) -> (f32, f32) {
    let s = scale.max(0.5);
    let dx = x as f32 / s;
    (if rtl { width_dip - dx } else { dx }, y as f32 / s)
}

/// Maps a logical DIP rectangle to its drawn position when RTL-mirrored.
pub fn visual_rect(r: RectF, width_dip: f32, rtl: bool) -> RectF {
    if rtl { mirror_x(r, width_dip) } else { r }
}

/// Bottom footer rectangle in DIPs.
pub fn footer_rect(size_dip: (f32, f32)) -> RectF {
    let h = FOOTER_H.min(size_dip.1);
    RectF { x: 0.0, y: (size_dip.1 - h).max(0.0), w: size_dip.0, h }
}

/// Footer bar and Power flyout layout constants (`docs/design/STARTMENU_SPEC.md`).
pub const FOOTER_AVATAR_SIZE: f32 = 30.0;
pub const FOOTER_NAME_GAP: f32 = 10.0;
pub const FOOTER_BTN_SIZE: f32 = 34.0;
pub const FOOTER_BTN_GAP: f32 = 8.0;
pub const POWER_FLYOUT_W: f32 = 182.0;
pub const POWER_FLYOUT_H: f32 = 160.0;
pub const POWER_FLYOUT_RADIUS: f32 = 13.0;
pub const POWER_FLYOUT_GAP: f32 = 8.0;
pub const POWER_FLYOUT_MARGIN: f32 = 8.0;
pub const POWER_FLYOUT_PAD: f32 = 6.0;
pub const POWER_FLYOUT_ROW_H: f32 = 34.0;
pub const POWER_FLYOUT_DIVIDER_H: f32 = 12.0;

/// Computed layout rectangles for the Start Menu footer bar in DIPs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FooterLayout {
    pub bar: RectF,
    pub avatar: RectF,
    pub name: RectF,
    pub folder_btn: RectF,
    pub settings_btn: RectF,
    pub power_btn: RectF,
}

/// Computes the footer user profile and quick-action button rectangles in DIPs.
pub fn footer_layout(size_dip: (f32, f32)) -> FooterLayout {
    let bar = footer_rect(size_dip);
    let btn_y = bar.y + (bar.h - FOOTER_BTN_SIZE) / 2.0;
    let power_x = (bar.x + bar.w - CONTENT_PAD_X - FOOTER_BTN_SIZE).max(bar.x);
    let settings_x = (power_x - FOOTER_BTN_GAP - FOOTER_BTN_SIZE).max(bar.x);
    let folder_x = (settings_x - FOOTER_BTN_GAP - FOOTER_BTN_SIZE).max(bar.x);
    let power_btn = RectF { x: power_x, y: btn_y, w: FOOTER_BTN_SIZE, h: FOOTER_BTN_SIZE };
    let settings_btn = RectF { x: settings_x, y: btn_y, w: FOOTER_BTN_SIZE, h: FOOTER_BTN_SIZE };
    let folder_btn = RectF { x: folder_x, y: btn_y, w: FOOTER_BTN_SIZE, h: FOOTER_BTN_SIZE };

    let avatar = RectF {
        x: bar.x + CONTENT_PAD_X,
        y: bar.y + (bar.h - FOOTER_AVATAR_SIZE) / 2.0,
        w: FOOTER_AVATAR_SIZE,
        h: FOOTER_AVATAR_SIZE,
    };
    let name_x = avatar.x + avatar.w + FOOTER_NAME_GAP;
    let name_w = (folder_x - FOOTER_NAME_GAP - name_x).max(0.0);
    let name = RectF { x: name_x, y: bar.y, w: name_w, h: bar.h };

    FooterLayout { bar, avatar, name, folder_btn, settings_btn, power_btn }
}

/// Computed layout rectangles for the Power flyout overlay in DIPs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PowerFlyoutLayout {
    pub rect: RectF,
    pub rows: [RectF; 4],
    pub divider_y: f32,
}

/// Computes the Power flyout container rectangle anchored above `power_btn`,
/// clamped inside `size_dip`.
pub fn power_flyout_rect(size_dip: (f32, f32), power_btn: RectF) -> RectF {
    let w = POWER_FLYOUT_W.min((size_dip.0 - 2.0 * POWER_FLYOUT_MARGIN).max(80.0));
    let h = POWER_FLYOUT_H.min((size_dip.1 - 2.0 * POWER_FLYOUT_MARGIN).max(80.0));
    let raw_x = power_btn.x + power_btn.w - w;
    let raw_y = footer_rect(size_dip).y - POWER_FLYOUT_GAP - h;
    let max_x = (size_dip.0 - w - POWER_FLYOUT_MARGIN).max(POWER_FLYOUT_MARGIN);
    let max_y = (size_dip.1 - h - POWER_FLYOUT_MARGIN).max(POWER_FLYOUT_MARGIN);
    RectF {
        x: raw_x.clamp(POWER_FLYOUT_MARGIN, max_x),
        y: raw_y.clamp(POWER_FLYOUT_MARGIN, max_y),
        w,
        h,
    }
}

/// Computes the Power flyout container, four action rows (`Lock`, `Sleep`,
/// `Restart`, `Shut down`), and horizontal divider position in DIPs.
pub fn power_flyout_layout(size_dip: (f32, f32), power_btn: RectF) -> PowerFlyoutLayout {
    let rect = power_flyout_rect(size_dip, power_btn);
    let row_x = rect.x + POWER_FLYOUT_PAD;
    let row_w = (rect.w - 2.0 * POWER_FLYOUT_PAD).max(0.0);
    let row_h = if rect.h < POWER_FLYOUT_H {
        ((rect.h - 2.0 * POWER_FLYOUT_PAD - POWER_FLYOUT_DIVIDER_H) / 4.0).max(12.0)
    } else {
        POWER_FLYOUT_ROW_H
    };
    let y0 = rect.y + POWER_FLYOUT_PAD;
    let y1 = y0 + row_h;
    let divider_y = y1 + row_h + (POWER_FLYOUT_DIVIDER_H / 2.0).floor();
    let y2 = y1 + row_h + POWER_FLYOUT_DIVIDER_H;
    let y3 = y2 + row_h;
    let rows = [
        RectF { x: row_x, y: y0, w: row_w, h: row_h },
        RectF { x: row_x, y: y1, w: row_w, h: row_h },
        RectF { x: row_x, y: y2, w: row_w, h: row_h },
        RectF { x: row_x, y: y3, w: row_w, h: row_h },
    ];
    PowerFlyoutLayout { rect, rows, divider_y }
}

/// Content and search layout constants (`docs/design/STARTMENU_SPEC.md`).
pub const CONTENT_PAD_X: f32 = 28.0;
pub const SEARCH_TOP_PAD: f32 = 22.0;
pub const SEARCH_BAR_H: f32 = 42.0;
pub const SEARCH_BAR_RADIUS: f32 = 21.0;
pub const SEARCH_LIST_GAP: f32 = 12.0;
pub const SEARCH_HINTS_H: f32 = 30.0;
pub const LIST_PAD_X: f32 = 20.0;

/// Search bar pill rectangle in DIPs.
pub fn search_bar_rect(size_dip: (f32, f32)) -> RectF {
    RectF {
        x: CONTENT_PAD_X,
        y: SEARCH_TOP_PAD,
        w: (size_dip.0 - 2.0 * CONTENT_PAD_X).max(0.0),
        h: SEARCH_BAR_H,
    }
}

/// Keyboard hints strip directly above the footer in DIPs (`03-Search`).
pub fn search_hints_rect(size_dip: (f32, f32)) -> RectF {
    let footer = footer_rect(size_dip);
    let h = SEARCH_HINTS_H.min(footer.y);
    RectF {
        x: CONTENT_PAD_X,
        y: (footer.y - h).max(0.0),
        w: (size_dip.0 - 2.0 * CONTENT_PAD_X).max(0.0),
        h,
    }
}

/// Main body rectangle below the search bar, above the hints strip (when
/// showing results) or the footer (when showing home).
pub fn search_body_rect(size_dip: (f32, f32), showing_results: bool) -> RectF {
    let top = SEARCH_TOP_PAD + SEARCH_BAR_H + SEARCH_LIST_GAP;
    let bottom = if showing_results {
        search_hints_rect(size_dip).y
    } else {
        footer_rect(size_dip).y
    };
    RectF {
        x: LIST_PAD_X,
        y: top,
        w: (size_dip.0 - 2.0 * LIST_PAD_X).max(0.0),
        h: (bottom - top).max(0.0),
    }
}

/// Home view layout constants (`docs/design/STARTMENU_SPEC.md`, `01-Home` & `02-All-Apps-Power`).
pub const HOME_HEADER_TOP: f32 = 84.0;
pub const HOME_HEADER_H: f32 = 28.0;
pub const HOME_VIEWPORT_TOP: f32 = 122.0;
pub const HOME_BOTTOM_PAD: f32 = 16.0;
pub const PIN_COLS: usize = 6;
pub const PIN_CELL_W: f32 = 94.0;
pub const PIN_CELL_H: f32 = 84.0;
pub const PIN_VISIBLE_ROWS: usize = 3;
pub const RECENT_HEADER_H: f32 = 26.0;
pub const RECENT_HEADER_GAP: f32 = 8.0;
pub const RECENT_CARD_H: f32 = 54.0;
pub const RECENT_COLS: usize = 2;
pub const RECENT_ROWS: usize = 2;
pub const RECENT_COL_GAP: f32 = 12.0;
pub const RECENT_ROW_GAP: f32 = 10.0;
const DIVIDER_GAP: f32 = 12.0;

/// Computed layout rectangles for the `01-Home` Pinned + Recent view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PinnedHomeLayout {
    pub header: RectF,
    pub grid: RectF,
    pub divider_y: Option<f32>,
    pub recent_header: Option<RectF>,
    pub recent_grid: Option<RectF>,
}

/// Header strip rectangle for `"Pinned"` / `"All apps"` views in DIPs.
pub fn home_header_rect(size_dip: (f32, f32)) -> RectF {
    RectF {
        x: CONTENT_PAD_X,
        y: HOME_HEADER_TOP,
        w: (size_dip.0 - 2.0 * CONTENT_PAD_X).max(0.0),
        h: HOME_HEADER_H,
    }
}

/// Scrollable viewport rectangle for the `02-All-Apps-Power` list in DIPs.
pub fn all_apps_viewport_rect(size_dip: (f32, f32)) -> RectF {
    let bottom = (footer_rect(size_dip).y - HOME_BOTTOM_PAD).max(HOME_VIEWPORT_TOP);
    RectF {
        x: CONTENT_PAD_X,
        y: HOME_VIEWPORT_TOP,
        w: (size_dip.0 - 2.0 * CONTENT_PAD_X).max(0.0),
        h: (bottom - HOME_VIEWPORT_TOP).max(0.0),
    }
}

/// Computes the `01-Home` Pinned grid and optional Recent section rectangles in DIPs.
pub fn pinned_home_layout(size_dip: (f32, f32), show_recent: bool) -> PinnedHomeLayout {
    let header = home_header_rect(size_dip);
    let content_w = (size_dip.0 - 2.0 * CONTENT_PAD_X).max(0.0);
    let bottom = (footer_rect(size_dip).y - HOME_BOTTOM_PAD).max(HOME_VIEWPORT_TOP);
    let available = (bottom - HOME_VIEWPORT_TOP).max(0.0);

    let recent_cards_h = RECENT_ROWS as f32 * RECENT_CARD_H + (RECENT_ROWS - 1) as f32 * RECENT_ROW_GAP;
    let recent_total_h = RECENT_HEADER_H + RECENT_HEADER_GAP + recent_cards_h;
    let divider_total_h = DIVIDER_GAP + 1.0 + DIVIDER_GAP;

    if !show_recent || available <= recent_total_h + divider_total_h + 1.0 {
        return PinnedHomeLayout {
            header,
            grid: RectF { x: CONTENT_PAD_X, y: HOME_VIEWPORT_TOP, w: content_w, h: available },
            divider_y: None,
            recent_header: None,
            recent_grid: None,
        };
    }

    let grid_h = (available - recent_total_h - divider_total_h)
        .min(PIN_VISIBLE_ROWS as f32 * PIN_CELL_H)
        .max(PIN_CELL_H.min(available));
    let grid = RectF { x: CONTENT_PAD_X, y: HOME_VIEWPORT_TOP, w: content_w, h: grid_h };
    let divider_y = grid.y + grid.h + DIVIDER_GAP;
    let recent_header = RectF {
        x: CONTENT_PAD_X,
        y: divider_y + 1.0 + DIVIDER_GAP,
        w: content_w,
        h: RECENT_HEADER_H,
    };
    let recent_grid = RectF {
        x: CONTENT_PAD_X,
        y: recent_header.y + recent_header.h + RECENT_HEADER_GAP,
        w: content_w,
        h: recent_cards_h,
    };

    PinnedHomeLayout {
        header,
        grid,
        divider_y: Some(divider_y),
        recent_header: Some(recent_header),
        recent_grid: Some(recent_grid),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL_HD: RectI = RectI { left: 0, top: 0, right: 1920, bottom: 1080 };

    #[test]
    fn bottom_dock_center_and_start_alignment() {
        let dock = RectI { left: 660, top: 1020, right: 1260, bottom: 1072 };
        let center = menu_placement(FULL_HD, Some(dock), None, Side::Bottom, StartMenuAlign::Center, 1.0);
        assert_eq!(center.rect, RectI { left: 650, top: 334, right: 1270, bottom: 1006 });
        assert_eq!(center.size_dip, (PANEL_W, PANEL_H));
        assert_eq!(center.origin_px, (310.0, 672.0));

        let start = menu_placement(FULL_HD, Some(dock), None, Side::Bottom, StartMenuAlign::Start, 1.0);
        assert_eq!(start.rect, RectI { left: 660, top: 334, right: 1280, bottom: 1006 });

        let full_width_dock = RectI { left: 0, top: 1032, right: 1920, bottom: 1080 };
        let start_full = menu_placement(FULL_HD, Some(full_width_dock), None, Side::Bottom, StartMenuAlign::Start, 1.0);
        assert_eq!(start_full.rect.left, 14);
        assert_eq!(start_full.rect.bottom, 1018);

        let no_dock = menu_placement(FULL_HD, None, None, Side::Bottom, StartMenuAlign::Start, 1.0);
        assert_eq!(no_dock.rect, RectI { left: 14, top: 394, right: 634, bottom: 1066 });
    }

    #[test]
    fn top_left_and_right_docks_place_menu_on_inner_side() {
        let top_dock = RectI { left: 500, top: 8, right: 1420, bottom: 56 };
        let top = menu_placement(FULL_HD, Some(top_dock), None, Side::Top, StartMenuAlign::Center, 1.0);
        assert_eq!(top.rect.top, 70);
        assert_eq!(top.rect.left, 650);
        assert_eq!(top.origin_px, (310.0, 0.0));

        let top_start = menu_placement(FULL_HD, Some(top_dock), None, Side::Top, StartMenuAlign::Start, 1.0);
        assert_eq!(top_start.rect.left, 500);
        assert_eq!(top_start.rect.top, 70);

        let left_dock = RectI { left: 8, top: 200, right: 56, bottom: 880 };
        let left_center = menu_placement(FULL_HD, Some(left_dock), None, Side::Left, StartMenuAlign::Center, 1.0);
        assert_eq!(left_center.rect.left, 70);
        assert_eq!(left_center.rect.top, 204);
        assert_eq!(left_center.origin_px, (0.0, 336.0));

        let left_start = menu_placement(FULL_HD, Some(left_dock), None, Side::Left, StartMenuAlign::Start, 1.0);
        assert_eq!(left_start.rect.left, 70);
        assert_eq!(left_start.rect.top, 200);

        let right_dock = RectI { left: 1864, top: 200, right: 1912, bottom: 880 };
        let right_center = menu_placement(FULL_HD, Some(right_dock), None, Side::Right, StartMenuAlign::Center, 1.0);
        assert_eq!(right_center.rect.right, 1850);
        assert_eq!(right_center.rect.top, 204);
        assert_eq!(right_center.origin_px, (620.0, 336.0));

        let right_start = menu_placement(FULL_HD, Some(right_dock), None, Side::Right, StartMenuAlign::Start, 1.0);
        assert_eq!(right_start.rect.right, 1850);
        assert_eq!(right_start.rect.top, 200);
    }

    #[test]
    fn multi_monitor_offsets_and_negative_coordinates_work() {
        let right_mon = RectI { left: 1920, top: 0, right: 4480, bottom: 1440 };
        let p_right = menu_placement(right_mon, None, None, Side::Bottom, StartMenuAlign::Center, 1.0);
        assert_eq!(p_right.rect.left, 1920 + (2560 - 620) / 2);
        assert_eq!(p_right.rect.bottom, 1440 - 14);

        let neg_mon = RectI { left: -1920, top: -200, right: 0, bottom: 880 };
        let neg_dock = RectI { left: -1880, top: 820, right: -40, bottom: 872 };
        let p_neg = menu_placement(neg_mon, Some(neg_dock), None, Side::Bottom, StartMenuAlign::Start, 1.0);
        assert_eq!(p_neg.rect.left, -1880);
        assert_eq!(p_neg.rect.bottom, 806);
        assert!(p_neg.rect.top >= neg_mon.top);
    }

    #[test]
    fn dpi_scaling_and_small_work_area_clamping() {
        for (scale, exp_w, exp_h) in [(1.0, 620, 672), (1.25, 775, 840), (1.5, 930, 1008), (2.0, 1240, 1344)] {
            let big = RectI { left: 0, top: 0, right: 3840, bottom: 2160 };
            assert_eq!(panel_size_px(big, scale), (exp_w, exp_h));
        }

        // Small monitor at 1.5x scale clamps panel size to work area bounds.
        let small = RectI { left: 0, top: 0, right: 1280, bottom: 720 };
        let p = menu_placement(small, None, None, Side::Bottom, StartMenuAlign::Center, 1.5);
        assert_eq!(p.rect.width(), 930);
        assert_eq!(p.rect.height(), 720);
        assert_eq!(p.rect.top, 0);
        assert_eq!(p.rect.bottom, 720);
        assert!((p.size_dip.0 - 620.0).abs() < 0.01);
        assert!((p.size_dip.1 - 480.0).abs() < 0.01);

        // Dock far outside bottom/right still clamps inside work area.
        let far_dock = RectI { left: 1800, top: 10, right: 1920, bottom: 60 };
        let clamped = menu_placement(FULL_HD, Some(far_dock), None, Side::Bottom, StartMenuAlign::Start, 1.0);
        assert_eq!(clamped.rect.left, FULL_HD.right - 620);
        assert_eq!(clamped.rect.top, FULL_HD.top);
    }

    #[test]
    fn pop_origin_uses_clamped_anchor_center_or_edge_midpoint() {
        let menu = RectI { left: 650, top: 334, right: 1270, bottom: 1006 };
        let anchor = RectI { left: 680, top: 1020, right: 720, bottom: 1060 };
        assert_eq!(pop_origin(menu, Some(anchor), Side::Bottom), (50.0, 672.0));

        let far_anchor = RectI { left: 0, top: 0, right: 20, bottom: 20 };
        assert_eq!(pop_origin(menu, Some(far_anchor), Side::Bottom), (0.0, 0.0));

        assert_eq!(pop_origin(menu, None, Side::Bottom), (310.0, 672.0));
        assert_eq!(pop_origin(menu, None, Side::Top), (310.0, 0.0));
        assert_eq!(pop_origin(menu, None, Side::Left), (0.0, 336.0));
        assert_eq!(pop_origin(menu, None, Side::Right), (620.0, 336.0));
    }

    #[test]
    fn reopen_debounce_waits_300ms() {
        assert!(should_reopen(None, 0));
        assert!(!should_reopen(Some(1_000), 1_000));
        assert!(!should_reopen(Some(1_000), 1_299));
        assert!(should_reopen(Some(1_000), 1_300));
        assert!(should_reopen(Some(1_000), 1_500));
        assert!(!should_reopen(Some(1_000), 900));
    }

    #[test]
    fn rtl_coordinate_mapping_and_footer_rect() {
        assert_eq!(client_to_dip(155, 100, 1.0, 620.0, false), (155.0, 100.0));
        assert_eq!(client_to_dip(155, 100, 1.0, 620.0, true), (465.0, 100.0));
        assert_eq!(client_to_dip(155, 100, 1.25, 620.0, true), (496.0, 80.0));

        let r = RectF { x: 20.0, y: 10.0, w: 100.0, h: 40.0 };
        assert_eq!(visual_rect(r, 620.0, false), r);
        assert_eq!(visual_rect(r, 620.0, true), RectF { x: 500.0, y: 10.0, w: 100.0, h: 40.0 });

        assert_eq!(footer_rect((620.0, 672.0)), RectF { x: 0.0, y: 616.0, w: 620.0, h: 56.0 });
        assert_eq!(footer_rect((620.0, 40.0)), RectF { x: 0.0, y: 0.0, w: 620.0, h: 40.0 });
    }

    #[test]
    fn search_rects_fit_full_and_clamped_panels() {
        let bar = search_bar_rect((620.0, 672.0));
        assert_eq!(bar, RectF { x: 28.0, y: 22.0, w: 564.0, h: 42.0 });

        let hints = search_hints_rect((620.0, 672.0));
        assert_eq!(hints, RectF { x: 28.0, y: 586.0, w: 564.0, h: 30.0 });

        let body_search = search_body_rect((620.0, 672.0), true);
        assert_eq!(body_search, RectF { x: 20.0, y: 76.0, w: 580.0, h: 510.0 });

        let body_home = search_body_rect((620.0, 672.0), false);
        assert_eq!(body_home, RectF { x: 20.0, y: 76.0, w: 580.0, h: 540.0 });

        let small_hints = search_hints_rect((620.0, 480.0));
        assert_eq!(small_hints, RectF { x: 28.0, y: 394.0, w: 564.0, h: 30.0 });
        let small_body = search_body_rect((620.0, 480.0), true);
        assert_eq!(small_body, RectF { x: 20.0, y: 76.0, w: 580.0, h: 318.0 });
    }

    #[test]
    fn home_and_all_apps_layout_match_spec_and_clamp() {
        let header = home_header_rect((620.0, 672.0));
        assert_eq!(header, RectF { x: 28.0, y: 84.0, w: 564.0, h: 28.0 });

        let all_apps = all_apps_viewport_rect((620.0, 672.0));
        assert_eq!(all_apps, RectF { x: 28.0, y: 122.0, w: 564.0, h: 478.0 });

        let with_recent = pinned_home_layout((620.0, 672.0), true);
        assert_eq!(with_recent.grid, RectF { x: 28.0, y: 122.0, w: 564.0, h: 252.0 });
        assert_eq!(with_recent.divider_y, Some(386.0));
        assert_eq!(with_recent.recent_header, Some(RectF { x: 28.0, y: 399.0, w: 564.0, h: 26.0 }));
        let rg = with_recent.recent_grid.unwrap();
        assert_eq!(rg, RectF { x: 28.0, y: 433.0, w: 564.0, h: 118.0 });
        assert!(rg.y + rg.h <= footer_rect((620.0, 672.0)).y);

        let no_recent = pinned_home_layout((620.0, 672.0), false);
        assert_eq!(no_recent.grid.h, 478.0);
        assert!(no_recent.divider_y.is_none());
        assert!(no_recent.recent_header.is_none());
        assert!(no_recent.recent_grid.is_none());

        // Very short clamped panel omits Recent instead of overflowing footer.
        let tiny = pinned_home_layout((620.0, 320.0), true);
        assert!(tiny.recent_grid.is_none());
        assert!(tiny.grid.y + tiny.grid.h <= footer_rect((620.0, 320.0)).y);
    }

    #[test]
    fn footer_layout_and_power_flyout_match_spec_clamp_and_rtl() {
        let size = (620.0, 672.0);
        let fl = footer_layout(size);
        assert_eq!(fl.bar, RectF { x: 0.0, y: 616.0, w: 620.0, h: 56.0 });
        assert_eq!(fl.avatar.x, CONTENT_PAD_X);
        assert_eq!(fl.avatar.w, FOOTER_AVATAR_SIZE);
        assert!(fl.name.x >= fl.avatar.x + fl.avatar.w);
        assert!(fl.name.x + fl.name.w <= fl.folder_btn.x);
        assert!(fl.folder_btn.x < fl.settings_btn.x);
        assert!(fl.settings_btn.x < fl.power_btn.x);
        assert_eq!(fl.power_btn.x + fl.power_btn.w, 620.0 - CONTENT_PAD_X);
        for r in [fl.avatar, fl.folder_btn, fl.settings_btn, fl.power_btn] {
            assert!(r.y >= fl.bar.y && r.y + r.h <= fl.bar.y + fl.bar.h);
        }

        let pf = power_flyout_layout(size, fl.power_btn);
        assert_eq!(pf.rect.w, POWER_FLYOUT_W);
        assert_eq!(pf.rect.h, POWER_FLYOUT_H);
        assert_eq!(pf.rect.x + pf.rect.w, fl.power_btn.x + fl.power_btn.w);
        assert_eq!(pf.rect.y + pf.rect.h, fl.bar.y - POWER_FLYOUT_GAP);
        assert!(pf.rows[0].y + pf.rows[0].h <= pf.rows[1].y);
        assert!(pf.rows[1].y + pf.rows[1].h < pf.divider_y);
        assert!(pf.divider_y < pf.rows[2].y);
        assert!(pf.rows[2].y + pf.rows[2].h <= pf.rows[3].y);
        assert!(pf.rows[3].y + pf.rows[3].h <= pf.rect.y + pf.rect.h);

        // Small panel clamps flyout and rows cleanly inside panel bounds.
        let small = (220.0, 200.0);
        let sfl = footer_layout(small);
        let spf = power_flyout_layout(small, sfl.power_btn);
        assert!(spf.rect.x >= POWER_FLYOUT_MARGIN);
        assert!(spf.rect.y >= POWER_FLYOUT_MARGIN);
        assert!(spf.rect.x + spf.rect.w <= small.0 - POWER_FLYOUT_MARGIN + 0.01);
        assert!(spf.rect.y + spf.rect.h <= small.1 - POWER_FLYOUT_MARGIN + 0.01);
        assert!(spf.rows[3].y + spf.rows[3].h <= spf.rect.y + spf.rect.h + 0.01);

        // RTL mirrors avatar to the right and aligns mirrored Power flyout with mirrored button.
        let m_avatar = visual_rect(fl.avatar, size.0, true);
        let m_power = visual_rect(fl.power_btn, size.0, true);
        let m_flyout = visual_rect(pf.rect, size.0, true);
        assert!(m_avatar.x > size.0 / 2.0);
        assert!(m_power.x < size.0 / 2.0);
        assert!((m_flyout.x - m_power.x).abs() < 0.01);
    }
}
