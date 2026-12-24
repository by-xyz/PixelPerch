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
    KillTimer, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSCHAR, WM_TIMER,
};

use crate::config::{StartMenuCfg, Theme};
use crate::events::EventSender;
use crate::layout::{RectF, RectI};
use crate::log;
use crate::monitors::{self, MonitorInfo};
use crate::render::device::RenderDevice;
use crate::search::{News, Target};
use crate::taskbar::geometry::Side;
use crate::ui::painter::TextCache;
use crate::ui::scroll::ScrollInfo;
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
/// The 300 ms reopen debounce only applies to Glass Dock clicks (`from_dock`).
pub fn decide_toggle(
    is_open: bool,
    enabled: bool,
    last_close_ms: Option<u64>,
    now_ms: u64,
    fullscreen: bool,
    from_dock: bool,
) -> ToggleOutcome {
    if is_open {
        return ToggleOutcome::Close;
    }
    if !enabled || fullscreen || (from_dock && !should_reopen(last_close_ms, now_ms)) {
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
    pub from_dock: bool,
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
    radius: f32,
}

fn hover_radius(kind: MenuHitKind) -> f32 {
    match kind {
        MenuHitKind::Home(
            view::HomeHitKind::ShowAllApps
            | view::HomeHitKind::ShowPinned
            | view::HomeHitKind::ClearRecent
            | view::HomeHitKind::LaunchAllApp(_),
        ) => 8.0,
        MenuHitKind::Home(view::HomeHitKind::TogglePinAllApp(_) | view::HomeHitKind::ContextItem(_)) => 7.0,
        MenuHitKind::Home(view::HomeHitKind::LaunchPinned(_) | view::HomeHitKind::LaunchRecent(_)) => 11.0,
        MenuHitKind::Search(search::SearchHitKind::ClearSearch) => 14.0,
        MenuHitKind::Search(search::SearchHitKind::ResultOpen(_)) => 10.0,
        MenuHitKind::Search(search::SearchHitKind::ResultShow(_)) => 8.0,
        MenuHitKind::Footer(_) => 9.0,
        _ => window::HOVER_RADIUS,
    }
}

fn resolve_hover(hits: &[MenuHit], cursor: Option<(f32, f32)>) -> Option<(RectF, f32)> {
    let (dx, dy) = cursor?;
    hits.iter()
        .rev()
        .find(|hit| hit.rect.contains(dx, dy))
        .filter(|hit| hit.hoverable)
        .map(|hit| (hit.rect, hit.radius))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum WindowPhase {
    #[default]
    Hidden,
    Open,
    Fading,
}

#[derive(Default)]
struct StartMenuHost {
    window: Option<StartMenuWindow>,
    phase: WindowPhase,
    open_gen: usize,
    last_close_ms: Option<u64>,
    cursor_dip: Option<(f32, f32)>,
    last_hover: Option<(RectF, f32)>,
    text: TextCache,
    dev: Option<RenderDevice>,
    theme: Theme,
    search: search::SearchState,
    home: view::HomeView,
    power: power::PowerMenuState,
    hits: Vec<MenuHit>,
    active_scroll: Option<(view::ScrollTarget, ScrollInfo, RectF)>,
    scroll_drag: Option<(view::ScrollTarget, ScrollInfo, f32)>,
    scroll_hovered: bool,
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

fn sync_hover(h: &mut StartMenuHost) {
    if h.phase != WindowPhase::Open {
        return;
    }
    let next = if h.scroll_drag.is_some() || h.scroll_hovered {
        None
    } else {
        resolve_hover(&h.hits, h.cursor_dip)
    };
    if next != h.last_hover {
        h.last_hover = next;
        let theme = h.theme.clone();
        if let Some(w) = h.window.as_mut() {
            w.show_hover(next, &theme);
        }
    }
}

fn apply_scroll_offset(h: &mut StartMenuHost, target: view::ScrollTarget, offset: f32) -> bool {
    match target {
        view::ScrollTarget::Search => h.search.set_scroll(offset),
        view::ScrollTarget::Pinned => h.home.set_pinned_scroll(offset),
        view::ScrollTarget::AllApps => h.home.set_all_apps_scroll(offset),
    }
}

fn redraw_host(h: &mut StartMenuHost) {
    if h.phase != WindowPhase::Open {
        return;
    }
    let (Some(win), Some(dev)) = (h.window.as_ref(), h.dev.as_ref()) else { return };
    let size = win.size;
    let theme = h.theme.clone();
    let scroll_visual = if h.scroll_drag.is_some() {
        view::ScrollbarVisual::Dragging
    } else if h.scroll_hovered {
        view::ScrollbarVisual::Hovered
    } else {
        view::ScrollbarVisual::Idle
    };
    let mut search_hits = Vec::new();
    let mut home_hits = Vec::new();
    let mut footer_hits = Vec::new();
    let mut ctx_hits = Vec::new();
    let mut power_hits = Vec::new();
    let mut active_scroll = None;
    let res = win.draw(dev, &h.text, &theme, |p| {
        window::draw_shell_chrome(p, size, &theme);
        h.search.draw_bar(p, size, &mut search_hits);
        if h.search.is_searching() {
            active_scroll = h
                .search
                .draw_results(p, size, scroll_visual, &mut search_hits)
                .map(|(info, grab)| (view::ScrollTarget::Search, info, grab));
        } else {
            active_scroll = h.home.draw(p, size, &mut h.search, scroll_visual, &mut home_hits);
        }
        h.power.draw_footer(p, size, &theme, &mut footer_hits);
        // Render context menu above Search/Home/Footer and below Power flyout.
        h.home.draw_context_menu_if_open(p, size, &theme, &mut ctx_hits);
        // Render Power flyout last so it floats above all body content.
        h.power.draw_flyout(p, size, &theme, &mut power_hits);
    });
    if let Err(e) = res {
        log::debug(&format!("startmenu redraw failed: {e}"));
    }
    h.active_scroll = active_scroll;
    if h.active_scroll.is_none() {
        h.scroll_hovered = false;
    }
    let mut hits = Vec::with_capacity(
        search_hits.len() + home_hits.len() + footer_hits.len() + ctx_hits.len() + power_hits.len(),
    );
    hits.extend(search_hits.into_iter().map(|s| {
        let kind = MenuHitKind::Search(s.kind);
        MenuHit { rect: s.rect, kind, hoverable: s.hoverable, radius: hover_radius(kind) }
    }));
    hits.extend(home_hits.into_iter().map(|s| {
        let kind = MenuHitKind::Home(s.kind);
        MenuHit { rect: s.rect, kind, hoverable: s.hoverable, radius: hover_radius(kind) }
    }));
    hits.extend(footer_hits.into_iter().map(|s| {
        let kind = MenuHitKind::Footer(s.kind);
        MenuHit { rect: s.rect, kind, hoverable: s.hoverable, radius: hover_radius(kind) }
    }));
    hits.extend(ctx_hits.into_iter().map(|s| {
        let kind = MenuHitKind::Home(s.kind);
        MenuHit { rect: s.rect, kind, hoverable: s.hoverable, radius: hover_radius(kind) }
    }));
    hits.extend(power_hits.into_iter().map(|s| {
        let kind = MenuHitKind::Power(s.kind);
        MenuHit { rect: s.rect, kind, hoverable: s.hoverable, radius: hover_radius(kind) }
    }));
    h.hits = hits;
    sync_hover(h);
}

fn close_active(h: &mut StartMenuHost) -> (bool, bool) {
    if h.phase != WindowPhase::Open {
        return (false, false);
    }
    let had_drag = h.scroll_drag.take().is_some();
    h.active_scroll = None;
    h.scroll_hovered = false;
    h.search.on_close();
    h.home.on_close();
    h.power.on_close();
    h.hits.clear();
    h.half_char = None;
    h.tracking_leave = false;
    h.cursor_dip = None;
    h.last_hover = None;
    h.phase = WindowPhase::Fading;
    h.last_close_ms = Some(now_ms());
    let theme = h.theme.clone();
    if let Some(w) = h.window.as_mut() {
        w.show_hover(None, &theme);
        w.fade_out();
        w.arm_idle_rest();
    }
    (true, had_drag)
}

/// Returns the active open generation if `hwnd` is the currently open Start Menu window.
pub(crate) fn active_open_gen(hwnd: HWND) -> Option<usize> {
    HOST.with_borrow(|h| {
        (h.phase == WindowPhase::Open && h.window.as_ref().is_some_and(|w| w.hwnd == hwnd))
            .then_some(h.open_gen)
    })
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
    } else if !matches!(plan.action, search::LaunchAction::RunAsAdmin(_)) {
        HOST.with_borrow_mut(|h| {
            if h.search.is_searching() {
                h.search.mark_failed(plan.index);
            }
            redraw_host(h);
        });
    }
}

/// Whether the Start Menu window is currently open (not counting fading-out or hidden).
pub fn is_open() -> bool {
    HOST.with_borrow(|h| h.phase == WindowPhase::Open)
}

/// Whether `hwnd` belongs to the persistent Start Menu window.
pub fn is_window(hwnd: isize) -> bool {
    HOST.with_borrow(|h| h.window.as_ref().is_some_and(|w| w.hwnd.0 as isize == hwnd))
}

/// Opens the Start Menu on the target monitor, returning `true` if opened.
/// Reuses the persistent `StartMenuWindow` across open/close cycles.
/// Applies the 300 ms reopen debounce only when `params.from_dock` is true.
pub fn open(params: &OpenParams<'_>) -> bool {
    if !params.cfg.enabled || BUSY.get() {
        return false;
    }
    let (already_open, last_close_ms, has_window) = HOST.with_borrow(|h| {
        (h.phase == WindowPhase::Open, h.last_close_ms, h.window.is_some())
    });
    if already_open || (params.from_dock && !should_reopen(last_close_ms, now_ms())) {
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

    // Create the persistent window outside the RefCell borrow so Win32 messages never re-enter HOST.
    let created = if has_window {
        None
    } else {
        match StartMenuWindow::open(params.dev, params.theme, placement, params.monitor.scale, params.pace) {
            Ok(w) => Some(w),
            Err(e) => {
                log::debug(&format!("startmenu open failed: {e}"));
                return false;
            }
        }
    };

    let mut target_hwnd = None;
    let mut move_rect = None;
    let mut opened = false;
    let t = now_ms();

    BUSY.set(true);
    HOST.with_borrow_mut(|h| {
        if let Some(w) = created {
            h.window = Some(w);
        } else if let Some(w) = h.window.as_mut() {
            match w.prepare_reopen(params.dev, params.theme, placement, params.monitor.scale, params.pace) {
                Ok(rect) => move_rect = rect,
                Err(e) => {
                    log::debug(&format!("startmenu reopen prepare failed: {e}"));
                    return;
                }
            }
        } else {
            return;
        }
        let hwnd = h.window.as_ref().expect("startmenu window").hwnd;
        h.open_gen = h.open_gen.wrapping_add(1);
        if h.open_gen == 0 {
            h.open_gen = 1;
        }
        h.phase = WindowPhase::Open;
        h.dev = Some(params.dev.clone());
        h.theme = params.theme.clone();
        h.hits.clear();
        h.active_scroll = None;
        h.scroll_drag = None;
        h.scroll_hovered = false;
        h.half_char = None;
        h.tracking_leave = false;
        h.cursor_dip = None;
        h.last_hover = None;
        h.home.on_open(params.cfg);
        h.power.on_open();
        h.search.on_open(params.tx, params.new_window, hwnd, t);
        redraw_host(h);
        if let Some(w) = &h.window {
            w.pop_in();
        }
        target_hwnd = Some(hwnd);
        opened = true;
    });
    BUSY.set(false);

    if let Some(hwnd) = target_hwnd {
        // Move/activate outside the borrow since SetWindowPos/SetForegroundWindow pump messages.
        if let Some(rect) = move_rect {
            window::move_hwnd(hwnd, rect);
        }
        window::activate_hwnd(hwnd);
    }
    opened
}

/// Delivers asynchronous Start Menu search results from background workers.
pub fn on_search_news(news: News, dev: &RenderDevice) {
    if BUSY.get() {
        return;
    }
    let t = now_ms();
    HOST.with_borrow_mut(|h| {
        if h.phase == WindowPhase::Open && h.search.on_news(news, dev, t) {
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
    let (closed, release) = HOST.with_borrow_mut(close_active);
    BUSY.set(false);
    if release {
        window::release_capture();
    }
    closed
}

/// Toggles the Start Menu: closes if open, otherwise opens if allowed.
pub fn toggle(params: &OpenParams<'_>) -> bool {
    let (open_now, last_close_ms) = HOST.with_borrow(|h| (h.phase == WindowPhase::Open, h.last_close_ms));
    let fs = if open_now || !params.cfg.enabled {
        false
    } else {
        is_fullscreen_active(params.monitor)
    };
    match decide_toggle(open_now, params.cfg.enabled, last_close_ms, now_ms(), fs, params.from_dock) {
        ToggleOutcome::Close => close(),
        ToggleOutcome::Open => open(params),
        ToggleOutcome::Ignore => false,
    }
}

/// Updates the Start Menu's theme and animation pace.
pub fn set_theme(dev: &RenderDevice, theme: &Theme, pace: f32) {
    if BUSY.get() {
        return;
    }
    HOST.with_borrow_mut(|h| {
        h.dev = Some(dev.clone());
        h.theme = theme.clone();
        h.last_hover = None;
        if let Some(w) = h.window.as_mut() {
            if let Err(e) = w.set_theme(theme, pace) {
                log::debug(&format!("startmenu theme update failed: {e}"));
            }
            if h.phase == WindowPhase::Open {
                redraw_host(h);
            }
        }
    });
}

/// Immediately destroys the persistent Start Menu window and frees all caches
/// (called on app exit or GPU device loss).
pub fn shutdown() {
    if BUSY.get() {
        return;
    }
    BUSY.set(true);
    let (win, release) = HOST.with_borrow_mut(|h| {
        let release = h.scroll_drag.take().is_some();
        h.active_scroll = None;
        h.scroll_hovered = false;
        h.search.on_shutdown();
        h.home.on_shutdown();
        h.power.on_close();
        h.phase = WindowPhase::Hidden;
        h.hits.clear();
        h.half_char = None;
        h.tracking_leave = false;
        h.cursor_dip = None;
        h.last_hover = None;
        h.dev = None;
        (h.window.take(), release)
    });
    BUSY.set(false);
    if release {
        window::release_capture();
    }
    drop(win);
}

fn active_dip(hwnd: HWND, lp: LPARAM) -> Option<(f32, f32)> {
    let key = hwnd.0 as isize;
    let (x, y) = ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32);
    HOST.with_borrow(|h| {
        if h.phase != WindowPhase::Open {
            return None;
        }
        let w = h.window.as_ref().filter(|w| w.hwnd.0 as isize == key)?;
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
            let (handled, release) = HOST.with_borrow_mut(|h| {
                let matches_gen = wp.0 == 0 || wp.0 == h.open_gen;
                if matches_gen
                    && h.phase == WindowPhase::Open
                    && h.window.as_ref().is_some_and(|w| w.hwnd.0 as isize == key)
                {
                    close_active(h)
                } else {
                    (false, false)
                }
            });
            BUSY.set(false);
            if release {
                window::release_capture();
            }
            if handled { Some(LRESULT(0)) } else { None }
        }
        WM_TIMER if wp.0 == window::TIMER_FADE => {
            unsafe {
                let _ = KillTimer(Some(hwnd), window::TIMER_FADE);
            }
            BUSY.set(true);
            let should_hide = HOST.with_borrow_mut(|h| {
                if h.phase == WindowPhase::Fading
                    && h.window.as_ref().is_some_and(|w| w.hwnd.0 as isize == key)
                {
                    h.phase = WindowPhase::Hidden;
                    h.last_hover = None;
                    let theme = h.theme.clone();
                    if let Some(w) = h.window.as_mut() {
                        w.show_hover(None, &theme);
                    }
                    true
                } else {
                    false
                }
            });
            BUSY.set(false);
            if should_hide {
                window::hide_hwnd(hwnd);
            }
            Some(LRESULT(0))
        }
        WM_TIMER if wp.0 == window::TIMER_IDLE_REST => {
            unsafe {
                let _ = KillTimer(Some(hwnd), window::TIMER_IDLE_REST);
            }
            BUSY.set(true);
            HOST.with_borrow_mut(|h| {
                if h.phase == WindowPhase::Hidden
                    && h.window.as_ref().is_some_and(|w| w.hwnd.0 as isize == key)
                {
                    h.search.on_idle_rest();
                    h.dev = None;
                }
            });
            BUSY.set(false);
            Some(LRESULT(0))
        }
        WM_KEYDOWN => {
            let vk = VIRTUAL_KEY(wp.0 as u16);
            match vk {
                VK_ESCAPE => {
                    let close_gen = HOST.with_borrow_mut(|h| {
                        if h.phase != WindowPhase::Open
                            || !h.window.as_ref().is_some_and(|w| w.hwnd.0 as isize == key)
                        {
                            return None;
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
                                None
                            }
                            power::MenuEscape::ClearSearch => {
                                h.search.clear_query();
                                redraw_host(h);
                                None
                            }
                            power::MenuEscape::DismissContextMenu => {
                                h.home.close_context_menu();
                                redraw_host(h);
                                None
                            }
                            power::MenuEscape::BackToPinned => {
                                h.home.set_mode(view::HomeMode::Pinned);
                                redraw_host(h);
                                None
                            }
                            power::MenuEscape::CloseMenu => Some(h.open_gen),
                        }
                    });
                    if let Some(open_gen) = close_gen {
                        window::request_close(hwnd, open_gen);
                    }
                    Some(LRESULT(0))
                }
                VK_RETURN => {
                    let power_dispatch = HOST.with_borrow_mut(|h| {
                        if h.phase != WindowPhase::Open
                            || !h.window.as_ref().is_some_and(|w| w.hwnd.0 as isize == key)
                            || !h.power.is_open()
                        {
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
                        if h.phase != WindowPhase::Open
                            || !h.window.as_ref().is_some_and(|w| w.hwnd.0 as isize == key)
                            || h.home.has_context_menu()
                        {
                            return None;
                        }
                        h.search.plan_launch(h.search.selected(), ctrl, true)
                    });
                    run_launch_plan(plan, hwnd);
                    Some(LRESULT(0))
                }
                VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT => {
                    HOST.with_borrow_mut(|h| {
                        if h.phase != WindowPhase::Open
                            || !h.window.as_ref().is_some_and(|w| w.hwnd.0 as isize == key)
                        {
                            return;
                        }
                        if h.power.is_open() {
                            if h.power.on_key(vk) {
                                redraw_host(h);
                            }
                        } else if h.home.has_context_menu() {
                            h.home.close_context_menu();
                            redraw_host(h);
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
                if h.phase != WindowPhase::Open
                    || !h.window.as_ref().is_some_and(|w| w.hwnd.0 as isize == key)
                {
                    return None;
                }
                search::join_utf16(&mut h.half_char, wp.0 as u16)
            });
            let Some(c) = ch else { return Some(LRESULT(0)) };
            if c == CTRL_V {
                let text = crate::clipboard::watch::read_text(hwnd);
                if let Some(t) = text {
                    HOST.with_borrow_mut(|h| {
                        if h.phase == WindowPhase::Open
                            && h.window.as_ref().is_some_and(|w| w.hwnd.0 as isize == key)
                            && h.search.on_paste(&t)
                        {
                            h.power.close();
                            h.home.close_context_menu();
                            redraw_host(h);
                        }
                    });
                }
            } else {
                HOST.with_borrow_mut(|h| {
                    if h.phase == WindowPhase::Open
                        && h.window.as_ref().is_some_and(|w| w.hwnd.0 as isize == key)
                        && h.search.on_char(c)
                    {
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
                h.cursor_dip = Some((dx, dy));
                if let Some((target, info, grab_offset)) = h.scroll_drag {
                    let next = view::scrollbar_drag_offset(&info, grab_offset, dy);
                    if apply_scroll_offset(h, target, next) {
                        redraw_host(h);
                    }
                    return;
                }
                let over_scroll = !h.power.is_open()
                    && !h.home.has_context_menu()
                    && h.active_scroll.is_some_and(|(_, _, r)| r.contains(dx, dy));
                let scroll_changed = over_scroll != h.scroll_hovered;
                h.scroll_hovered = over_scroll;
                let mut need_redraw = scroll_changed;
                if over_scroll {
                    need_redraw |= h.home.on_mouse_leave();
                } else if h.power.is_open() {
                    need_redraw |= h.power.on_hover(dx, dy);
                } else if !h.search.is_searching() {
                    need_redraw |= h.home.on_hover(dx, dy);
                }
                if need_redraw {
                    redraw_host(h);
                } else {
                    sync_hover(h);
                }
            });
            Some(LRESULT(0))
        }
        WM_MOUSELEAVE => {
            HOST.with_borrow_mut(|h| {
                h.tracking_leave = false;
                h.cursor_dip = None;
                let scroll_changed = h.scroll_drag.is_none() && std::mem::take(&mut h.scroll_hovered);
                let power_changed = h.power.on_mouse_leave();
                let home_changed = h.home.on_mouse_leave();
                if scroll_changed || power_changed || home_changed {
                    redraw_host(h);
                }
                h.last_hover = None;
                let theme = h.theme.clone();
                if let Some(w) = h.window.as_mut().filter(|w| w.hwnd.0 as isize == key) {
                    w.show_hover(None, &theme);
                }
            });
            Some(LRESULT(0))
        }
        WM_LBUTTONDOWN => {
            let (dx, dy) = active_dip(hwnd, lp)?;
            let started_drag = HOST.with_borrow_mut(|h| {
                h.cursor_dip = Some((dx, dy));
                if h.power.is_open() || h.home.has_context_menu() {
                    return false;
                }
                let Some((target, info, grab_rect)) = h.active_scroll else {
                    return false;
                };
                let Some(press) = view::scrollbar_press(&info, grab_rect, dx, dy) else {
                    return false;
                };
                match press {
                    view::ScrollPress::Thumb { grab_offset } => {
                        h.scroll_drag = Some((target, info, grab_offset));
                    }
                    view::ScrollPress::Track { new_offset, grab_offset } => {
                        apply_scroll_offset(h, target, new_offset);
                        h.scroll_drag = Some((target, info, grab_offset));
                    }
                }
                h.scroll_hovered = true;
                redraw_host(h);
                true
            });
            if started_drag {
                window::set_capture(hwnd);
                return Some(LRESULT(0));
            }
            let hit = HOST.with_borrow_mut(|h| {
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
                        h.home.close_context_menu();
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
                    let outcome = HOST.with_borrow_mut(|h| {
                        let out = h.home.activate_context_item(action, &h.search);
                        if matches!(out, view::ContextOutcome::Redraw | view::ContextOutcome::ToggleTaskbarPin(_)) {
                            redraw_host(h);
                        }
                        out
                    });
                    match outcome {
                        view::ContextOutcome::None | view::ContextOutcome::Redraw => {}
                        view::ContextOutcome::Launch(plan) => run_launch_plan(Some(plan), hwnd),
                        view::ContextOutcome::ToggleTaskbarPin(entry) => {
                            crate::taskbar::toggle_pin_entry(&entry);
                        }
                    }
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
        WM_LBUTTONUP => {
            let had_drag = HOST.with_borrow_mut(|h| {
                let had_drag = h.scroll_drag.take().is_some();
                if had_drag {
                    h.scroll_hovered = h.cursor_dip.is_some_and(|(dx, dy)| {
                        h.active_scroll.is_some_and(|(_, _, r)| r.contains(dx, dy))
                    });
                    redraw_host(h);
                }
                had_drag
            });
            if had_drag {
                window::release_capture();
            }
            Some(LRESULT(0))
        }
        WM_CAPTURECHANGED => {
            HOST.with_borrow_mut(|h| {
                if h.scroll_drag.take().is_some() {
                    h.scroll_hovered = false;
                    redraw_host(h);
                }
            });
            Some(LRESULT(0))
        }
        WM_RBUTTONDOWN => {
            let (dx, dy) = active_dip(hwnd, lp)?;
            let raw = HOST.with_borrow_mut(|h| {
                if h.phase != WindowPhase::Open
                    || !h.window.as_ref().is_some_and(|w| w.hwnd.0 as isize == key)
                    || h.scroll_drag.is_some()
                {
                    return None;
                }
                h.cursor_dip = Some((dx, dy));
                let power_was_open = h.power.is_open();
                if power_was_open {
                    let inside_power = h
                        .window
                        .as_ref()
                        .is_some_and(|w| h.power.contains_flyout(w.size, dx, dy));
                    h.power.close();
                    if inside_power {
                        redraw_host(h);
                        return None;
                    }
                }
                let raw = if h.search.is_searching() {
                    view::raw_search_context_hit((dx, dy), &h.search)
                } else {
                    h.home.hit_right_click((dx, dy), &h.search)
                };
                if raw.is_none() && (h.home.has_context_menu() || power_was_open) {
                    h.home.close_context_menu();
                    redraw_host(h);
                }
                raw
            });
            let Some(raw) = raw else { return Some(LRESULT(0)) };
            // Resolve COM shell link target and Glass Dock pin state outside HOST borrows.
            let program = match &raw.found.target {
                Target::App(id) => view::resolve_app_program(id),
                _ => None,
            };
            let target = view::build_context_target(raw.found, program, raw.pinned_pos);
            let is_taskbar_pinned = target
                .taskbar_entry
                .as_deref()
                .is_some_and(crate::taskbar::is_pinned_entry);
            HOST.with_borrow_mut(|h| {
                if h.phase == WindowPhase::Open
                    && h.window.as_ref().is_some_and(|w| w.hwnd.0 as isize == key)
                {
                    h.home.set_context_menu(raw.anchor, target, is_taskbar_pinned);
                    redraw_host(h);
                }
            });
            Some(LRESULT(0))
        }
        WM_RBUTTONUP => Some(LRESULT(0)),
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xFFFF) as i16 as i32;
            HOST.with_borrow_mut(|h| {
                if h.phase != WindowPhase::Open
                    || !h.window.as_ref().is_some_and(|w| w.hwnd.0 as isize == key)
                    || h.power.is_open()
                    || h.home.has_context_menu()
                    || h.scroll_drag.is_some()
                {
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
        assert_eq!(decide_toggle(true, true, None, 1_000, false, true), ToggleOutcome::Close);
        assert_eq!(decide_toggle(true, false, None, 1_000, true, false), ToggleOutcome::Close);
        assert_eq!(decide_toggle(false, false, None, 1_000, false, true), ToggleOutcome::Ignore);
        assert_eq!(decide_toggle(false, true, None, 1_000, true, false), ToggleOutcome::Ignore);
        // Dock click is debounced for REOPEN_MS (300 ms).
        assert_eq!(decide_toggle(false, true, Some(900), 1_100, false, true), ToggleOutcome::Ignore);
        assert_eq!(decide_toggle(false, true, Some(900), 1_199, false, true), ToggleOutcome::Ignore);
        assert_eq!(decide_toggle(false, true, Some(900), 1_200, false, true), ToggleOutcome::Open);
        // Keyboard Win-key toggle is never debounced.
        assert_eq!(decide_toggle(false, true, Some(900), 900, false, false), ToggleOutcome::Open);
        assert_eq!(decide_toggle(false, true, Some(900), 950, false, false), ToggleOutcome::Open);
        assert_eq!(decide_toggle(false, true, None, 1_000, false, true), ToggleOutcome::Open);
    }

    #[test]
    fn resolve_hover_uses_per_hit_radius_and_clears_ghost_after_view_switch() {
        let all_apps_btn = RectF { x: 502.0, y: 84.0, w: 90.0, h: 28.0 };
        let back_btn = RectF { x: 516.0, y: 84.0, w: 76.0, h: 28.0 };
        let pin_tile = RectF { x: 28.0, y: 122.0, w: 94.0, h: 84.0 };

        let home_hits = vec![
            MenuHit {
                rect: all_apps_btn,
                kind: MenuHitKind::Home(view::HomeHitKind::ShowAllApps),
                hoverable: true,
                radius: hover_radius(MenuHitKind::Home(view::HomeHitKind::ShowAllApps)),
            },
            MenuHit {
                rect: pin_tile,
                kind: MenuHitKind::Home(view::HomeHitKind::LaunchPinned(0)),
                hoverable: true,
                radius: hover_radius(MenuHitKind::Home(view::HomeHitKind::LaunchPinned(0))),
            },
        ];
        // Hover over Pinned tile uses 11.0 radius.
        assert_eq!(resolve_hover(&home_hits, Some((50.0, 150.0))), Some((pin_tile, 11.0)));
        // Hover over left edge of wider "All apps ›" button uses 8.0 radius.
        let left_overhang = Some((506.0, 98.0));
        assert_eq!(resolve_hover(&home_hits, left_overhang), Some((all_apps_btn, 8.0)));

        // After switching to All Apps view, narrower "‹ Back" button replaces "All apps ›".
        let all_apps_hits = vec![MenuHit {
            rect: back_btn,
            kind: MenuHitKind::Home(view::HomeHitKind::ShowPinned),
            hoverable: true,
            radius: hover_radius(MenuHitKind::Home(view::HomeHitKind::ShowPinned)),
        }];
        // Cursor left in the overhang clears hover immediately instead of ghosting.
        assert_eq!(resolve_hover(&all_apps_hits, left_overhang), None);
        // Cursor inside "‹ Back" updates hover immediately to the narrower rect.
        assert_eq!(resolve_hover(&all_apps_hits, Some((550.0, 98.0))), Some((back_btn, 8.0)));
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
            let mut icons = Vec::with_capacity(apps_spec.len() + 4);
            for &(id, name, glyph, color) in apps_spec {
                let pin_entry = pins::app_pin_entry(id);
                apps.push(AppItem { name: name.into(), id: id.into() });
                pin_entries.push(pin_entry.clone());
                icons.push((pin_entry, shot::app_icon(p, 64, glyph, color)));
            }
            let recent_spec: &[(&str, &str, char, Rgba)] = &[
                (r"C:\Users\Demo\Documents\Quarterly Plan.docx", "Quarterly Plan.docx", '\u{E8A5}', Rgba(0x25, 0x63, 0xEB, 0xFF)),
                (r"C:\Users\Demo\Documents\Design Spec.pdf", "Design Spec.pdf", '\u{E7C3}', Rgba(0xDC, 0x26, 0x26, 0xFF)),
                (r"C:\Users\Demo\Documents\Budget 2026.xlsx", "Budget 2026.xlsx", '\u{E9D9}', Rgba(0x05, 0x96, 0x69, 0xFF)),
                (r"C:\Users\Demo\Documents\Release Notes.md", "Release Notes.md", '\u{E70B}', Rgba(0x7C, 0x3A, 0xED, 0xFF)),
            ];
            let mut recent = Vec::with_capacity(recent_spec.len());
            for &(path, name, glyph, color) in recent_spec {
                recent.push(Found {
                    name: name.into(),
                    detail: r"C:\Users\Demo\Documents".into(),
                    target: Target::File(path.into()),
                });
                icons.push((path.into(), shot::app_icon(p, 64, glyph, color)));
            }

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
            home_state.draw(p, size, &mut search_state, view::ScrollbarVisual::Idle, &mut home_hits);
            power_state.draw_footer(p, size, &theme, &mut footer_hits);
            home_state.draw_context_menu_if_open(p, size, &theme, &mut home_hits);
            power_state.draw_flyout(p, size, &theme, &mut power_hits);
        });
    }

    #[test]
    fn picture_icon_keys_match_resolve_pin_and_search_icon_of() {
        use crate::search::AppItem;
        let apps = vec![AppItem { name: "Browser".into(), id: "Demo.Browser".into() }];
        let entry = pins::app_pin_entry("Demo.Browser");
        let resolved = view::resolve_pin(&entry, &apps);
        assert_eq!(resolved.icon_key, entry);

        let path = r"C:\Users\Demo\Documents\Design Spec.pdf";
        assert_eq!(crate::search::panel::icon_of(&Target::File(path.into())), Some(path.into()));
    }
}
