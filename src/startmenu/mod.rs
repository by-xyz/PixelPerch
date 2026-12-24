//! Floating glass Start Menu: configuration, pinned apps, layout, and window host.

pub mod layout;
pub mod pins;
pub mod window;

use std::cell::{Cell, RefCell};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, WM_CLOSE, WM_TIMER};

use crate::config::{StartMenuCfg, Theme};
use crate::layout::RectI;
use crate::log;
use crate::monitors::{self, MonitorInfo};
use crate::render::device::RenderDevice;
use crate::taskbar::geometry::Side;
use crate::ui::painter::TextCache;
use crate::window::foreground::{self, AppWindow};

#[allow(unused_imports)]
pub use layout::{DOCK_GAP, FOOTER_H, PANEL_H, PANEL_RADIUS, PANEL_W, Placement, REOPEN_MS, menu_placement, should_reopen};
#[allow(unused_imports)]
pub use pins::{PinList, is_valid_entry};
#[allow(unused_imports)]
pub use window::{CLASS, FADE_MS, StartMenuWindow};

/// Decision made when toggling the Start Menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToggleOutcome {
    Close,
    Open,
    Ignore,
}

/// Decides whether a toggle request should close, open, or ignore.
pub fn decide_toggle(is_open: bool, enabled: bool, last_close_ms: Option<u64>, now_ms: u64, fullscreen: bool) -> ToggleOutcome {
    if is_open {
        return ToggleOutcome::Close;
    }
    if !enabled || fullscreen || !should_reopen(last_close_ms, now_ms) {
        return ToggleOutcome::Ignore;
    }
    ToggleOutcome::Open
}

/// Whether opening the Start Menu should be suppressed because a fullscreen
/// game or app currently owns the target monitor.
pub fn blocked_by_fullscreen(d3d_game: bool, windows: &[AppWindow], screen: RectI) -> bool {
    d3d_game || foreground::screen_state(windows, screen).0
}

/// Checks whether a fullscreen app or exclusive Direct3D game is active on `monitor`.
pub fn is_fullscreen_active(monitor: &MonitorInfo) -> bool {
    if monitors::game_holds_screen() {
        return true;
    }
    let windows = foreground::app_windows(monitor.rect);
    blocked_by_fullscreen(false, &windows, monitor.rect)
}

/// Parameters required to open or toggle the Start Menu window.
pub struct OpenParams<'a> {
    pub dev: &'a RenderDevice,
    pub theme: &'a Theme,
    pub cfg: &'a StartMenuCfg,
    pub monitor: &'a MonitorInfo,
    pub work_area: Option<RectI>,
    pub dock: Option<RectI>,
    pub anchor: Option<RectI>,
    pub side: Side,
    pub pace: f32,
}

#[derive(Default)]
struct StartMenuHost {
    active: Option<StartMenuWindow>,
    fading: Vec<StartMenuWindow>,
    last_close_ms: Option<u64>,
    text: TextCache,
}

thread_local! {
    static HOST: RefCell<StartMenuHost> = RefCell::new(StartMenuHost::default());
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

fn now_ms() -> u64 {
    unsafe { GetTickCount64() }
}

/// Whether a Start Menu window is currently open (not counting fading-out windows).
pub fn is_open() -> bool {
    HOST.with_borrow(|h| h.active.is_some())
}

/// Whether `hwnd` belongs to the active or a fading Start Menu window.
pub fn is_window(hwnd: isize) -> bool {
    HOST.with_borrow(|h| {
        h.active.as_ref().is_some_and(|w| w.hwnd.0 as isize == hwnd)
            || h.fading.iter().any(|w| w.hwnd.0 as isize == hwnd)
    })
}

/// Opens the Start Menu on the target monitor, returning `true` if opened.
/// Does nothing when disabled, blocked by a fullscreen app, or inside the
/// 300 ms reopen debounce window.
pub fn open(params: &OpenParams<'_>) -> bool {
    if !params.cfg.enabled || BUSY.get() {
        return false;
    }
    let (already_open, last_close_ms) = HOST.with_borrow(|h| (h.active.is_some(), h.last_close_ms));
    if already_open || !should_reopen(last_close_ms, now_ms()) {
        return false;
    }
    if is_fullscreen_active(params.monitor) {
        return false;
    }
    let work_area = params
        .work_area
        .or_else(|| monitors::work_area(params.monitor.rect))
        .unwrap_or(params.monitor.rect);
    let placement = menu_placement(
        work_area,
        params.dock,
        params.anchor,
        params.side,
        params.cfg.align,
        params.monitor.scale,
    );

    // Create the window outside the RefCell borrow so Win32 messages never re-enter HOST.
    let win = match StartMenuWindow::open(params.dev, params.theme, placement, params.monitor.scale, params.pace) {
        Ok(w) => w,
        Err(e) => {
            log::debug(&format!("startmenu open failed: {e}"));
            return false;
        }
    };
    let drew = HOST.with_borrow(|h| win.draw_shell(params.dev, &h.text, params.theme));
    if let Err(e) = drew {
        log::debug(&format!("startmenu initial draw failed: {e}"));
    }

    BUSY.set(true);
    let replaced = HOST.with_borrow_mut(|h| {
        if let Some(old) = h.active.take() {
            old.fade_out();
            h.fading.push(old);
        }
        h.active = Some(win);
        None::<StartMenuWindow>
    });
    BUSY.set(false);
    drop(replaced);

    // Show outside the borrow since SetWindowPos/SetForegroundWindow pump messages.
    let hwnd = HOST.with_borrow(|h| {
        if let Some(w) = &h.active {
            w.show();
            Some(w.hwnd.0 as isize)
        } else {
            None
        }
    });
    hwnd.is_some()
}

/// Closes the active Start Menu with its fade-out animation, returning `true`
/// if one was open.
pub fn close() -> bool {
    if BUSY.get() {
        return false;
    }
    BUSY.set(true);
    let closed = HOST.with_borrow_mut(|h| {
        let Some(w) = h.active.take() else { return false };
        h.last_close_ms = Some(now_ms());
        w.fade_out();
        h.fading.push(w);
        true
    });
    BUSY.set(false);
    closed
}

/// Toggles the Start Menu: closes if open, otherwise opens if allowed.
pub fn toggle(params: &OpenParams<'_>) -> bool {
    let (open_now, last_close_ms) = HOST.with_borrow(|h| (h.active.is_some(), h.last_close_ms));
    let fs = if open_now || !params.cfg.enabled {
        false
    } else {
        is_fullscreen_active(params.monitor)
    };
    match decide_toggle(open_now, params.cfg.enabled, last_close_ms, now_ms(), fs) {
        ToggleOutcome::Close => close(),
        ToggleOutcome::Open => open(params),
        ToggleOutcome::Ignore => false,
    }
}

/// Updates the active Start Menu's theme and animation pace.
pub fn set_theme(dev: &RenderDevice, theme: &Theme, pace: f32) {
    if BUSY.get() {
        return;
    }
    HOST.with_borrow_mut(|h| {
        if let Some(w) = h.active.as_mut() {
            if let Err(e) = w.set_theme(theme, pace) {
                log::debug(&format!("startmenu theme update failed: {e}"));
            }
            if let Err(e) = w.draw_shell(dev, &h.text, theme) {
                log::debug(&format!("startmenu redraw failed: {e}"));
            }
        }
    });
}

/// Immediately destroys any active or fading Start Menu windows (called on app exit).
pub fn shutdown() {
    if BUSY.get() {
        return;
    }
    BUSY.set(true);
    let (active, fading) = HOST.with_borrow_mut(|h| (h.active.take(), std::mem::take(&mut h.fading)));
    BUSY.set(false);
    drop(active);
    drop(fading);
}

/// Window procedure hook for `PixelPerchStartMenu`.
pub(crate) fn route(hwnd: HWND, msg: u32, wp: WPARAM, _lp: LPARAM) -> Option<LRESULT> {
    if BUSY.get() {
        return None;
    }
    match msg {
        WM_CLOSE => {
            let key = hwnd.0 as isize;
            BUSY.set(true);
            let handled = HOST.with_borrow_mut(|h| {
                let matches = h.active.as_ref().is_some_and(|w| w.hwnd.0 as isize == key);
                if matches {
                    if let Some(w) = h.active.take() {
                        h.last_close_ms = Some(now_ms());
                        w.fade_out();
                        h.fading.push(w);
                    }
                    true
                } else {
                    false
                }
            });
            BUSY.set(false);
            if handled { Some(LRESULT(0)) } else { None }
        }
        WM_TIMER if wp.0 == window::TIMER_FADE => {
            let key = hwnd.0 as isize;
            unsafe {
                let _ = KillTimer(Some(hwnd), window::TIMER_FADE);
            }
            BUSY.set(true);
            let dropped = HOST.with_borrow_mut(|h| {
                h.fading
                    .iter()
                    .position(|w| w.hwnd.0 as isize == key)
                    .map(|idx| h.fading.swap_remove(idx))
            });
            BUSY.set(false);
            drop(dropped);
            Some(LRESULT(0))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: RectI = RectI { left: 0, top: 0, right: 1920, bottom: 1080 };

    fn app(rect: RectI, zoomed: bool, framed: bool, topmost: bool, class: &str) -> AppWindow {
        AppWindow { rect, class: class.into(), zoomed, framed, topmost, snapped: false }
    }

    #[test]
    fn decide_toggle_handles_open_disabled_debounce_and_fullscreen() {
        assert_eq!(decide_toggle(true, true, None, 1_000, false), ToggleOutcome::Close);
        assert_eq!(decide_toggle(true, false, None, 1_000, true), ToggleOutcome::Close);
        assert_eq!(decide_toggle(false, false, None, 1_000, false), ToggleOutcome::Ignore);
        assert_eq!(decide_toggle(false, true, None, 1_000, true), ToggleOutcome::Ignore);
        assert_eq!(decide_toggle(false, true, Some(900), 1_100, false), ToggleOutcome::Ignore);
        assert_eq!(decide_toggle(false, true, Some(900), 1_200, false), ToggleOutcome::Open);
        assert_eq!(decide_toggle(false, true, None, 1_000, false), ToggleOutcome::Open);
    }

    #[test]
    fn fullscreen_guard_blocks_games_and_fullscreen_apps_only() {
        assert!(blocked_by_fullscreen(true, &[], SCREEN));
        assert!(!blocked_by_fullscreen(false, &[], SCREEN));

        let full = app(SCREEN, false, true, false, "UnrealWindow");
        assert!(blocked_by_fullscreen(false, &[full.clone()], SCREEN));

        let video = app(SCREEN, true, false, false, "Chrome_WidgetWin_1");
        assert!(blocked_by_fullscreen(false, &[video], SCREEN));

        let max_app = app(RectI { left: -8, top: -8, right: 1928, bottom: 1088 }, true, true, false, "Chrome_WidgetWin_1");
        assert!(!blocked_by_fullscreen(false, &[max_app], SCREEN));

        let pip = app(RectI { left: 1400, top: 700, right: 1900, bottom: 1000 }, false, true, true, "PiP");
        assert!(blocked_by_fullscreen(false, &[pip, full.clone()], SCREEN));

        let desktop = app(SCREEN, false, true, false, "Progman");
        assert!(!blocked_by_fullscreen(false, &[desktop, full], SCREEN));
    }
}
