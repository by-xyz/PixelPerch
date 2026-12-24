//! Floating glass Start Menu: configuration, pinned apps, layout, search, and window host.

pub mod layout;
pub mod pins;
pub mod power;
pub mod search;
pub mod view;
pub mod window;
pub mod winkey;

use std::cell::{Cell, RefCell};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_NEXT, VK_PRIOR, VK_RETURN, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    KillTimer, WM_CHAR, WM_CLOSE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSCHAR, WM_TIMER,
};

use crate::config::{StartMenuCfg, Theme};
use crate::events::EventSender;
use crate::layout::{RectF, RectI};
use crate::log;
use crate::monitors::{self, MonitorInfo};
use crate::render::device::RenderDevice;
use crate::search::News;
use crate::taskbar::geometry::Side;
use crate::ui::painter::TextCache;
use crate::window::foreground::{self, AppWindow};

#[allow(unused_imports)]
pub use layout::{DOCK_GAP, FOOTER_H, PANEL_H, PANEL_RADIUS, PANEL_W, Placement, REOPEN_MS, menu_placement, should_reopen};
#[allow(unused_imports)]
pub use pins::{PinList, is_valid_entry};
#[allow(unused_imports)]
pub use window::{CLASS, FADE_MS, StartMenuWindow};

const WM_MOUSELEAVE: u32 = 0x02A3;
const CTRL_V: char = '\u{16}';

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
    pub tx: &'a EventSender,
    pub new_window: &'a [String],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuHitKind {
    Search(search::SearchHitKind),
    Home(view::HomeHitKind),
    Footer(power::FooterHitKind),
    Power(power::PowerHitKind),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct MenuHit {
    rect: RectF,
    kind: MenuHitKind,
    hoverable: bool,
}

#[derive(Default)]
struct StartMenuHost {
    active: Option<StartMenuWindow>,
    fading: Vec<StartMenuWindow>,
    last_close_ms: Option<u64>,
    text: TextCache,
    dev: Option<RenderDevice>,
    theme: Theme,
    search: search::SearchState,
    home: view::HomeView,
    power: power::PowerMenuState,
    hits: Vec<MenuHit>,
    half_char: Option<u16>,
    tracking_leave: bool,
}

thread_local! {
    static HOST: RefCell<StartMenuHost> = RefCell::new(StartMenuHost::default());
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

fn now_ms() -> u64 {
    unsafe { GetTickCount64() }
}

fn redraw_host(h: &mut StartMenuHost) {
    let (Some(win), Some(dev)) = (h.active.as_ref(), h.dev.as_ref()) else { return };
    let size = win.size;
    let theme = h.theme.clone();
    let mut search_hits = Vec::new();
    let mut home_hits = Vec::new();
    let mut footer_hits = Vec::new();
    let mut power_hits = Vec::new();
    let res = win.draw(dev, &h.text, &theme, |p| {
        window::draw_shell_chrome(p, size, &theme);
        h.search.draw_bar(p, size, &mut search_hits);
        if h.search.is_searching() {
            h.search.draw_results(p, size, &mut search_hits);
        } else {
            h.home.draw(p, size, &mut h.search, &mut home_hits);
        }
        h.power.draw_footer(p, size, &theme, &mut footer_hits);
        // Render Power flyout last so it floats above all body content.
        h.power.draw_flyout(p, size, &theme, &mut power_hits);
    });
    if let Err(e) = res {
        log::debug(&format!("startmenu redraw failed: {e}"));
    }
    let mut hits = Vec::with_capacity(
        search_hits.len() + home_hits.len() + footer_hits.len() + power_hits.len(),
    );
    hits.extend(search_hits.into_iter().map(|s| MenuHit {
        rect: s.rect,
        kind: MenuHitKind::Search(s.kind),
        hoverable: s.hoverable,
    }));
    hits.extend(home_hits.into_iter().map(|s| MenuHit {
        rect: s.rect,
        kind: MenuHitKind::Home(s.kind),
        hoverable: s.hoverable,
    }));
    hits.extend(footer_hits.into_iter().map(|s| MenuHit {
        rect: s.rect,
        kind: MenuHitKind::Footer(s.kind),
        hoverable: s.hoverable,
    }));
    hits.extend(power_hits.into_iter().map(|s| MenuHit {
        rect: s.rect,
        kind: MenuHitKind::Power(s.kind),
        hoverable: s.hoverable,
    }));
    h.hits = hits;
}

fn close_active(h: &mut StartMenuHost) -> bool {
    let Some(w) = h.active.take() else { return false };
    h.search.on_close();
    h.home.on_close();
    h.power.on_close();
    h.hits.clear();
    h.half_char = None;
    h.tracking_leave = false;
    h.dev = None;
    h.last_close_ms = Some(now_ms());
    w.fade_out();
    h.fading.push(w);
    true
}

fn run_power_dispatch(dispatch: power::PowerDispatch) {
    // Execute Win32 power APIs outside any HOST RefCell borrow.
    let mut exec = power::SystemPower;
    match power::dispatch_power(dispatch, &mut exec) {
        Ok(true) => {
            close();
        }
        Ok(false) => {}
        Err(e) => {
            log::debug(&format!("startmenu power action failed: {e}"));
        }
    }
}

fn run_launch_plan(plan: Option<search::LaunchPlan>, hwnd: HWND) {
    let Some(plan) = plan else { return };
    if matches!(plan.action, search::LaunchAction::ArmWeb) {
        HOST.with_borrow_mut(|h| redraw_host(h));
        return;
    }
    // Execute Shell / Win32 activation outside any HOST RefCell borrow.
    let opened = search::execute_launch(&plan, hwnd);
    if opened {
        if let Some(kept) = &plan.recent_item {
            HOST.with_borrow_mut(|h| h.search.record_recent(kept));
        }
        close();
    } else {
        HOST.with_borrow_mut(|h| {
            if h.search.is_searching() {
                h.search.mark_failed(plan.index);
            }
            redraw_host(h);
        });
    }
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
    let hwnd = win.hwnd;

    BUSY.set(true);
    HOST.with_borrow_mut(|h| {
        if let Some(old) = h.active.take() {
            h.search.on_close();
            h.home.on_close();
            h.power.on_close();
            old.fade_out();
            h.fading.push(old);
        }
        h.dev = Some(params.dev.clone());
        h.theme = params.theme.clone();
        h.hits.clear();
        h.half_char = None;
        h.tracking_leave = false;
        h.home.on_open(params.cfg);
        h.power.on_open();
        h.search.on_open(params.tx, params.new_window, hwnd);
        h.active = Some(win);
        redraw_host(h);
        if let Some(w) = &h.active {
            w.pop_in();
        }
    });
    BUSY.set(false);

    // Activate outside the borrow since SetWindowPos/SetForegroundWindow pump messages.
    window::activate_hwnd(hwnd);
    true
}

/// Delivers asynchronous Start Menu search results from background workers.
pub fn on_search_news(news: News, dev: &RenderDevice) {
    if BUSY.get() {
        return;
    }
    HOST.with_borrow_mut(|h| {
        if h.active.is_some() && h.search.on_news(news, dev) {
            redraw_host(h);
        }
    });
}

/// Closes the active Start Menu with its fade-out animation, returning `true`
/// if one was open.
pub fn close() -> bool {
    if BUSY.get() {
        return false;
    }
    BUSY.set(true);
    let closed = HOST.with_borrow_mut(close_active);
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
        h.dev = Some(dev.clone());
        h.theme = theme.clone();
        if let Some(w) = h.active.as_mut() {
            if let Err(e) = w.set_theme(theme, pace) {
                log::debug(&format!("startmenu theme update failed: {e}"));
            }
            redraw_host(h);
        }
    });
}

/// Immediately destroys any active or fading Start Menu windows (called on app exit).
pub fn shutdown() {
    if BUSY.get() {
        return;
    }
    BUSY.set(true);
    let (active, fading) = HOST.with_borrow_mut(|h| {
        h.search.on_close();
        h.home.on_close();
        h.power.on_close();
        h.hits.clear();
        h.half_char = None;
        h.tracking_leave = false;
        h.dev = None;
        (h.active.take(), std::mem::take(&mut h.fading))
    });
    BUSY.set(false);
    drop(active);
    drop(fading);
}

fn active_dip(hwnd: HWND, lp: LPARAM) -> Option<(f32, f32)> {
    let key = hwnd.0 as isize;
    let (x, y) = ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32);
    HOST.with_borrow(|h| {
        let w = h.active.as_ref().filter(|w| w.hwnd.0 as isize == key)?;
        Some(w.to_dip(x, y))
    })
}

/// Window procedure hook for `PixelPerchStartMenu`.
pub(crate) fn route(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    if BUSY.get() {
        return None;
    }
    let key = hwnd.0 as isize;
    match msg {
        WM_CLOSE => {
            BUSY.set(true);
            let handled = HOST.with_borrow_mut(|h| {
                if h.active.as_ref().is_some_and(|w| w.hwnd.0 as isize == key) {
                    close_active(h)
                } else {
                    false
                }
            });
            BUSY.set(false);
            if handled { Some(LRESULT(0)) } else { None }
        }
        WM_TIMER if wp.0 == window::TIMER_FADE => {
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
        WM_KEYDOWN => {
            let vk = VIRTUAL_KEY(wp.0 as u16);
            match vk {
                VK_ESCAPE => {
                    let close_menu = HOST.with_borrow_mut(|h| {
                        if !h.active.as_ref().is_some_and(|w| w.hwnd.0 as isize == key) {
                            return false;
                        }
                        match power::decide_menu_escape(
                            h.power.is_open(),
                            h.search.is_searching(),
                            h.home.has_context_menu(),
                            h.home.mode(),
                        ) {
                            power::MenuEscape::DismissPowerMenu => {
                                h.power.close();
                                redraw_host(h);
                                false
                            }
                            power::MenuEscape::ClearSearch => {
                                h.search.clear_query();
                                redraw_host(h);
                                false
                            }
                            power::MenuEscape::DismissContextMenu => {
                                h.home.close_context_menu();
                                redraw_host(h);
                                false
                            }
                            power::MenuEscape::BackToPinned => {
                                h.home.set_mode(view::HomeMode::Pinned);
                                redraw_host(h);
                                false
                            }
                            power::MenuEscape::CloseMenu => true,
                        }
                    });
                    if close_menu {
                        window::request_close(hwnd);
                    }
                    Some(LRESULT(0))
                }
                VK_RETURN => {
                    let power_dispatch = HOST.with_borrow_mut(|h| {
                        if !h.active.as_ref().is_some_and(|w| w.hwnd.0 as isize == key) || !h.power.is_open() {
                            return None;
                        }
                        let d = h.power.activate_selected();
                        if d.is_some() {
                            redraw_host(h);
                        }
                        d
                    });
                    if let Some(d) = power_dispatch {
                        run_power_dispatch(d);
                        return Some(LRESULT(0));
                    }
                    let ctrl = unsafe { (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 };
                    let plan = HOST.with_borrow_mut(|h| {
                        if !h.active.as_ref().is_some_and(|w| w.hwnd.0 as isize == key) {
                            return None;
                        }
                        h.search.plan_launch(h.search.selected(), ctrl, true)
                    });
                    run_launch_plan(plan, hwnd);
                    Some(LRESULT(0))
                }
                VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT => {
                    HOST.with_borrow_mut(|h| {
                        if !h.active.as_ref().is_some_and(|w| w.hwnd.0 as isize == key) {
                            return;
                        }
                        if h.power.is_open() {
                            if h.power.on_key(vk) {
                                redraw_host(h);
                            }
                        } else if h.search.on_key(vk) {
                            redraw_host(h);
                        }
                    });
                    Some(LRESULT(0))
                }
                _ => None,
            }
        }
        WM_CHAR => {
            let ch = HOST.with_borrow_mut(|h| {
                if !h.active.as_ref().is_some_and(|w| w.hwnd.0 as isize == key) {
                    return None;
                }
                search::join_utf16(&mut h.half_char, wp.0 as u16)
            });
            let Some(c) = ch else { return Some(LRESULT(0)) };
            if c == CTRL_V {
                let text = crate::clipboard::watch::read_text(hwnd);
                if let Some(t) = text {
                    HOST.with_borrow_mut(|h| {
                        if h.active.as_ref().is_some_and(|w| w.hwnd.0 as isize == key) && h.search.on_paste(&t) {
                            h.power.close();
                            h.home.close_context_menu();
                            redraw_host(h);
                        }
                    });
                }
            } else {
                HOST.with_borrow_mut(|h| {
                    if h.active.as_ref().is_some_and(|w| w.hwnd.0 as isize == key) && h.search.on_char(c) {
                        h.power.close();
                        h.home.close_context_menu();
                        redraw_host(h);
                    }
                });
            }
            Some(LRESULT(0))
        }
        WM_SYSCHAR => Some(LRESULT(0)),
        WM_MOUSEMOVE => {
            let (dx, dy) = active_dip(hwnd, lp)?;
            let need_track = HOST.with_borrow(|h| !h.tracking_leave);
            if need_track && window::track_mouse_leave(hwnd) {
                HOST.with_borrow_mut(|h| h.tracking_leave = true);
            }
            HOST.with_borrow_mut(|h| {
                if h.power.is_open() {
                    if h.power.on_hover(dx, dy) {
                        redraw_host(h);
                    }
                } else if !h.search.is_searching() && h.home.on_hover(dx, dy) {
                    redraw_host(h);
                }
                let hover = h
                    .hits
                    .iter()
                    .rev()
                    .find(|hit| hit.rect.contains(dx, dy))
                    .filter(|hit| hit.hoverable)
                    .map(|hit| hit.rect);
                let theme = h.theme.clone();
                if let Some(w) = h.active.as_mut().filter(|w| w.hwnd.0 as isize == key) {
                    w.show_hover(hover, &theme);
                }
            });
            Some(LRESULT(0))
        }
        WM_MOUSELEAVE => {
            HOST.with_borrow_mut(|h| {
                h.tracking_leave = false;
                let power_changed = h.power.on_mouse_leave();
                let home_changed = h.home.on_mouse_leave();
                if power_changed || home_changed {
                    redraw_host(h);
                }
                let theme = h.theme.clone();
                if let Some(w) = h.active.as_mut().filter(|w| w.hwnd.0 as isize == key) {
                    w.show_hover(None, &theme);
                }
            });
            Some(LRESULT(0))
        }
        WM_LBUTTONDOWN => {
            let (dx, dy) = active_dip(hwnd, lp)?;
            let hit = HOST.with_borrow(|h| {
                h.hits.iter().rev().find(|hit| hit.rect.contains(dx, dy)).map(|hit| hit.kind)
            });
            let Some(kind) = hit else { return Some(LRESULT(0)) };
            match kind {
                MenuHitKind::Search(search::SearchHitKind::SearchBar) => {
                    HOST.with_borrow_mut(|h| {
                        h.home.close_context_menu();
                        h.search.attach_focus(hwnd);
                        redraw_host(h);
                    });
                    window::focus_hwnd(hwnd);
                }
                MenuHitKind::Search(search::SearchHitKind::ClearSearch) => {
                    HOST.with_borrow_mut(|h| {
                        h.search.clear_query();
                        redraw_host(h);
                    });
                }
                MenuHitKind::Search(search::SearchHitKind::ResultOpen(i)) => {
                    let plan = HOST.with_borrow_mut(|h| h.search.plan_launch(i, false, false));
                    run_launch_plan(plan, hwnd);
                }
                MenuHitKind::Search(search::SearchHitKind::ResultShow(i)) => {
                    let plan = HOST.with_borrow_mut(|h| h.search.plan_launch(i, true, false));
                    run_launch_plan(plan, hwnd);
                }
                MenuHitKind::Home(view::HomeHitKind::ShowAllApps) => {
                    HOST.with_borrow_mut(|h| {
                        h.home.set_mode(view::HomeMode::AllApps);
                        redraw_host(h);
                    });
                }
                MenuHitKind::Home(view::HomeHitKind::ShowPinned) => {
                    HOST.with_borrow_mut(|h| {
                        h.home.set_mode(view::HomeMode::Pinned);
                        redraw_host(h);
                    });
                }
                MenuHitKind::Home(view::HomeHitKind::ClearRecent) => {
                    HOST.with_borrow_mut(|h| {
                        h.search.clear_recent();
                        redraw_host(h);
                    });
                }
                MenuHitKind::Home(view::HomeHitKind::LaunchPinned(i)) => {
                    let plan = HOST.with_borrow(|h| h.home.plan_pinned_launch(i, &h.search));
                    run_launch_plan(plan, hwnd);
                }
                MenuHitKind::Home(view::HomeHitKind::LaunchRecent(i)) => {
                    let plan = HOST.with_borrow(|h| h.home.plan_recent_launch(i, &h.search));
                    run_launch_plan(plan, hwnd);
                }
                MenuHitKind::Home(view::HomeHitKind::LaunchAllApp(i)) => {
                    let plan = HOST.with_borrow(|h| h.home.plan_all_app_launch(i, &h.search));
                    run_launch_plan(plan, hwnd);
                }
                MenuHitKind::Home(view::HomeHitKind::TogglePinAllApp(i)) => {
                    HOST.with_borrow_mut(|h| {
                        if h.home.toggle_pin_all_app(i) {
                            redraw_host(h);
                        }
                    });
                }
                MenuHitKind::Home(view::HomeHitKind::DismissContextMenu) => {
                    HOST.with_borrow_mut(|h| {
                        h.home.close_context_menu();
                        redraw_host(h);
                    });
                }
                MenuHitKind::Home(view::HomeHitKind::ContextItem(action)) => {
                    let plan = HOST.with_borrow_mut(|h| {
                        let p = h.home.activate_context_item(action, &h.search);
                        if p.is_none() {
                            redraw_host(h);
                        }
                        p
                    });
                    run_launch_plan(plan, hwnd);
                }
                MenuHitKind::Footer(power::FooterHitKind::OpenUserFolder) => {
                    HOST.with_borrow_mut(|h| {
                        h.power.close();
                        h.home.close_context_menu();
                    });
                    if power::open_user_folder() {
                        close();
                    }
                }
                MenuHitKind::Footer(power::FooterHitKind::OpenSettings) => {
                    HOST.with_borrow_mut(|h| {
                        h.power.close();
                        h.home.close_context_menu();
                    });
                    if power::open_settings() {
                        close();
                    }
                }
                MenuHitKind::Footer(power::FooterHitKind::TogglePowerMenu) => {
                    HOST.with_borrow_mut(|h| {
                        h.home.close_context_menu();
                        h.power.toggle();
                        redraw_host(h);
                    });
                }
                MenuHitKind::Power(power::PowerHitKind::Dismiss) => {
                    HOST.with_borrow_mut(|h| {
                        if h.power.close() {
                            redraw_host(h);
                        }
                    });
                }
                MenuHitKind::Power(power::PowerHitKind::Action(action)) => {
                    let dispatch = HOST.with_borrow_mut(|h| {
                        let d = h.power.click_action(action);
                        redraw_host(h);
                        d
                    });
                    run_power_dispatch(dispatch);
                }
            }
            Some(LRESULT(0))
        }
        WM_RBUTTONDOWN => {
            let (dx, dy) = active_dip(hwnd, lp)?;
            HOST.with_borrow_mut(|h| {
                if !h.active.as_ref().is_some_and(|w| w.hwnd.0 as isize == key) {
                    return;
                }
                if h.power.is_open() {
                    h.power.close();
                    redraw_host(h);
                    return;
                }
                if h.search.is_searching() {
                    return;
                }
                if h.home.open_context_menu_at((dx, dy), &h.search) {
                    h.power.close();
                    redraw_host(h);
                }
            });
            Some(LRESULT(0))
        }
        WM_RBUTTONUP => Some(LRESULT(0)),
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xFFFF) as i16 as i32;
            HOST.with_borrow_mut(|h| {
                if !h.active.as_ref().is_some_and(|w| w.hwnd.0 as isize == key) || h.power.is_open() {
                    return;
                }
                let changed = if h.search.is_searching() {
                    h.search.on_wheel(delta)
                } else {
                    h.home.on_wheel(delta)
                };
                if changed {
                    redraw_host(h);
                }
            });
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

    #[test]
    #[ignore = "a picture for the Start Menu"]
    fn picture_startmenu() {
        use crate::config::Rgba;
        use crate::search::{AppItem, Found, Target};
        use crate::ui::painter::shot;

        let apps_spec: &[(&str, &str, char, Rgba)] = &[
            ("Demo.Browser", "Browser", '\u{E774}', Rgba(0x2F, 0x7F, 0xEA, 0xFF)),
            ("Demo.Mail", "Mail", '\u{E715}', Rgba(0x3B, 0x82, 0xF6, 0xFF)),
            ("Demo.Terminal", "Terminal", '\u{E756}', Rgba(0x33, 0x41, 0x55, 0xFF)),
            ("Demo.Notes", "Notes", '\u{E70B}', Rgba(0xE3, 0x9D, 0x12, 0xFF)),
            ("Demo.Photos", "Photos", '\u{EB9F}', Rgba(0x13, 0xAF, 0xA8, 0xFF)),
            ("Demo.Music", "Music", '\u{E8D6}', Rgba(0xF0, 0x48, 0x7F, 0xFF)),
            ("Demo.Calendar", "Calendar", '\u{E787}', Rgba(0xE8, 0x45, 0x45, 0xFF)),
            ("Demo.Files", "Files", '\u{E8B7}', Rgba(0xF5, 0x9E, 0x0B, 0xFF)),
            ("Demo.Code", "Code", '\u{E943}', Rgba(0x0E, 0xA5, 0xE9, 0xFF)),
            ("Demo.Clock", "Clock", '\u{E823}', Rgba(0x63, 0x66, 0xF1, 0xFF)),
            ("Demo.Calc", "Calculator", '\u{E8EF}', Rgba(0x10, 0xB9, 0x81, 0xFF)),
            ("Demo.Settings", "Settings", '\u{E713}', Rgba(0x64, 0x74, 0x8B, 0xFF)),
        ];

        let size = (PANEL_W, PANEL_H);
        let theme = Theme {
            tint: Rgba(0x1B, 0x19, 0x28, 0xD4),
            text: Rgba(0xF5, 0xF6, 0xFA, 0xFF),
            subtext: Rgba(0xA6, 0xAA, 0xC0, 0xFF),
            accent: Rgba(0x3C, 0xE3, 0xEC, 0xFF),
            ..Theme::default()
        };

        shot::take("startmenu", PANEL_W as u32, PANEL_H as u32, |p| {
            let mut apps = Vec::with_capacity(apps_spec.len());
            let mut pin_entries = Vec::with_capacity(apps_spec.len());
            let mut icons = Vec::with_capacity(apps_spec.len());
            for &(id, name, glyph, color) in apps_spec {
                apps.push(AppItem { name: name.into(), id: id.into() });
                pin_entries.push(pins::app_pin_entry(id));
                icons.push((id.into(), shot::app_icon(p, 64, glyph, color)));
            }
            let recent = vec![
                Found {
                    name: "Quarterly Plan.docx".into(),
                    detail: r"C:\Users\Demo\Documents".into(),
                    target: Target::File(r"C:\Users\Demo\Documents\Quarterly Plan.docx".into()),
                },
                Found {
                    name: "Design Spec.pdf".into(),
                    detail: r"C:\Users\Demo\Documents".into(),
                    target: Target::File(r"C:\Users\Demo\Documents\Design Spec.pdf".into()),
                },
                Found {
                    name: "Budget 2026.xlsx".into(),
                    detail: r"C:\Users\Demo\Documents".into(),
                    target: Target::File(r"C:\Users\Demo\Documents\Budget 2026.xlsx".into()),
                },
                Found {
                    name: "Release Notes.md".into(),
                    detail: r"C:\Users\Demo\Documents".into(),
                    target: Target::File(r"C:\Users\Demo\Documents\Release Notes.md".into()),
                },
            ];

            let mut search_state = search::SearchState::new();
            search_state.seed_for_picture(apps, recent, icons);
            let mut home_state = view::HomeView::default();
            home_state.seed_for_picture(pin_entries, true);
            let mut power_state = power::PowerMenuState::default();
            power_state.seed_for_picture("Alex Rivera", false);

            let mut search_hits = Vec::new();
            let mut home_hits = Vec::new();
            let mut footer_hits = Vec::new();
            let mut power_hits = Vec::new();

            window::draw_shell_chrome(p, size, &theme);
            search_state.draw_bar(p, size, &mut search_hits);
            home_state.draw(p, size, &mut search_state, &mut home_hits);
            power_state.draw_footer(p, size, &theme, &mut footer_hits);
            power_state.draw_flyout(p, size, &theme, &mut power_hits);
        });
    }
}
