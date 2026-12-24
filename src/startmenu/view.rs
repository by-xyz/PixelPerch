//! Start Menu home view: Pinned Apps 6x3 grid, All Apps A–Z list,
//! Recent 2x2 cards, and in-window right-click context menu.

use super::layout::{
    PIN_CELL_H, PIN_COLS, RECENT_CARD_H, RECENT_COL_GAP, RECENT_COLS, RECENT_ROW_GAP,
    all_apps_viewport_rect, pinned_home_layout,
};
use super::pins::{self, PinList};
use super::search::{LaunchAction, LaunchPlan, SearchState};
use super::window::context_menu_fill;
use crate::config::{Rgba, StartMenuCfg, Theme};
use crate::i18n::tr;
use crate::layout::RectF;
use crate::search::panel::{glyph_of, icon_of};
use crate::search::{AppItem, Found, Target, split_path};
use crate::ui::painter::{Align, Painter, TextStyle};
use crate::ui::scroll::ScrollInfo;

/// Fetch icons large enough for crisp 42x42 DIP Pinned tiles at 1.5x DPI.
const HOME_ICON_PX: i32 = 64;
const PIN_TILE_SIZE: f32 = 42.0;
const PIN_TILE_RADIUS: f32 = 11.0;
const PIN_TILE_TOP_PAD: f32 = 10.0;
const PIN_ICON_INSET: f32 = 3.0;
const PIN_LABEL_GAP: f32 = 6.0;
const PIN_LABEL_H: f32 = 16.0;
const PIN_WHEEL_STEP: f32 = PIN_CELL_H;

const RECENT_ICON_SIZE: f32 = 34.0;
const RECENT_ICON_RADIUS: f32 = 8.0;
const RECENT_CARD_RADIUS: f32 = 11.0;
const RECENT_MAX_CARDS: usize = 4;

pub const ALL_APPS_HEADER_H: f32 = 26.0;
pub const ALL_APPS_ROW_H: f32 = 36.0;
const ALL_APPS_ICON_SIZE: f32 = 26.0;
const ALL_APPS_WHEEL_STEP: f32 = ALL_APPS_ROW_H * 2.0;
const ALL_APPS_PILL_H: f32 = 24.0;
const ALL_APPS_PILL_RADIUS: f32 = 7.0;

const HEADER_BTN_H: f32 = 28.0;
const HEADER_BTN_RADIUS: f32 = 8.0;
pub const SCROLLBAR_W: f32 = 4.0;
pub const SCROLLBAR_GRAB_W: f32 = 14.0;
const SCROLLBAR_GUTTER: f32 = 10.0;

const CTX_MENU_W: f32 = 224.0;
const CTX_MENU_PAD: f32 = 6.0;
const CTX_MENU_ROW_H: f32 = 32.0;
const CTX_MENU_DIVIDER_H: f32 = 9.0;
const CTX_MENU_MARGIN: f32 = 8.0;
const CTX_MENU_RADIUS: f32 = 11.0;

const FILE_EXPLORER_GUID: &str = "::{52205FD8-5DFB-447D-801A-D0B52F2E83E1}";

const GLYPH_CHEVRON_LEFT: char = '\u{E76B}';
const GLYPH_CHEVRON_RIGHT: char = '\u{E76C}';
const GLYPH_PIN: char = '\u{E718}';
const GLYPH_UNPIN: char = '\u{E77A}';
const GLYPH_OPEN: char = '\u{E8A7}';
const GLYPH_ADMIN: char = '\u{EA18}';
const GLYPH_MOVE_LEFT: char = '\u{E72B}';
const GLYPH_MOVE_RIGHT: char = '\u{E72A}';
const GLYPH_FOLDER: char = '\u{E838}';
const GLYPH_UNINSTALL: char = '\u{E74D}';

/// Which scrollable Start Menu area owns an active scrollbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollTarget {
    Search,
    Pinned,
    AllApps,
}

/// Visual emphasis state for Start Menu scrollbars.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ScrollbarVisual {
    #[default]
    Idle,
    Hovered,
    Dragging,
}

/// Outcome of pressing the primary mouse button inside a scrollbar grab strip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollPress {
    Thumb { grab_offset: f32 },
    Track { new_offset: f32, grab_offset: f32 },
}

/// Active sub-view shown when the search box is empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HomeMode {
    #[default]
    Pinned,
    AllApps,
}

/// Row emitted in the scrollable A–Z All Apps list.
#[derive(Clone, Debug, PartialEq)]
pub enum AllAppsRow {
    Header(char),
    App(AppItem),
}

/// A pin entry resolved against the live `shell:AppsFolder` list when available.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedPin {
    pub entry: String,
    pub name: String,
    pub target: Target,
    pub icon_key: String,
    pub file_path: Option<String>,
}

/// Target captured when the user right-clicks a Pinned cell, All Apps row, Recent card, or Search result.
#[derive(Clone, Debug, PartialEq)]
pub struct ContextTarget {
    pub found: Found,
    pub pin_entry: Option<String>,
    pub taskbar_entry: Option<String>,
    pub file_path: Option<String>,
    pub elevate_path: Option<String>,
    pub pinned_index: Option<usize>,
    pub pinned_count: usize,
}

/// Raw item captured during a right-click while `HOST` is borrowed,
/// before resolving COM/dock state outside the borrow.
#[derive(Clone, Debug, PartialEq)]
pub struct RawContextHit {
    pub anchor: (f32, f32),
    pub found: Found,
    pub pinned_pos: Option<(usize, usize)>,
}

/// Actions offered inside the in-window glass context menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextAction {
    Open,
    RunAsAdmin,
    TogglePin,
    MoveLeft,
    MoveRight,
    ToggleTaskbarPin,
    OpenFileLocation,
    Uninstall,
}

/// Visual entry inside the in-window context menu (action row or group divider).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextMenuEntry {
    Action(ContextAction),
    Divider,
}

/// State of the in-window right-click context menu overlay.
#[derive(Clone, Debug, PartialEq)]
pub struct ContextMenu {
    pub anchor: (f32, f32),
    pub target: ContextTarget,
    pub is_pinned: bool,
    pub is_taskbar_pinned: bool,
}

/// Result of activating an item in the in-window context menu.
#[derive(Clone, Debug, PartialEq)]
pub enum ContextOutcome {
    None,
    Redraw,
    Launch(LaunchPlan),
    ToggleTaskbarPin(String),
}

/// Escape key resolution across search, context menu, All Apps, and Pinned states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HomeEscape {
    ClearSearch,
    DismissContextMenu,
    BackToPinned,
    CloseMenu,
}

/// Interactive hit-test kinds emitted by `HomeView::draw`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HomeHitKind {
    ShowAllApps,
    ShowPinned,
    ClearRecent,
    LaunchPinned(usize),
    LaunchRecent(usize),
    LaunchAllApp(usize),
    TogglePinAllApp(usize),
    DismissContextMenu,
    ContextItem(ContextAction),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HomeHit {
    pub rect: RectF,
    pub kind: HomeHitKind,
    pub hoverable: bool,
}

/// Cached geometry of a drawn app row/cell/card for right-click hit-testing.
#[derive(Clone, Copy, Debug)]
struct ItemBounds {
    rect: RectF,
    kind: RightClickSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RightClickSource {
    Pinned(usize),
    Recent(usize),
    AllApp(usize),
}

fn with_alpha(c: Rgba, a: u8) -> Rgba {
    Rgba(c.0, c.1, c.2, a)
}

fn clip_rect(r: RectF, bounds: RectF) -> RectF {
    let top = r.y.max(bounds.y);
    let bottom = (r.y + r.h).min(bounds.y + bounds.h);
    RectF { x: r.x, y: top, w: r.w, h: (bottom - top).max(0.0) }
}

fn strip_ext(name: &str) -> &str {
    for ext in [".exe", ".lnk", ".url"] {
        if name.len() > ext.len() && name[name.len() - ext.len()..].eq_ignore_ascii_case(ext) {
            return &name[..name.len() - ext.len()];
        }
    }
    name
}

/// Returns the alphabetical bucket for `name`: `'#'` for digits, symbols,
/// non-ASCII, or empty names; `'A'..='Z'` otherwise.
pub fn alpha_bucket(name: &str) -> char {
    match name.trim_start().chars().next() {
        Some(c) if c.is_ascii_alphabetic() => c.to_ascii_uppercase(),
        _ => '#',
    }
}

/// Groups apps into `'#'` then `'A'..='Z'`, sorting each bucket case-insensitively
/// with deterministic tie-breaking, and omitting empty buckets.
pub fn group_all_apps(apps: &[AppItem]) -> Vec<AllAppsRow> {
    let mut buckets: [Vec<AppItem>; 27] = std::array::from_fn(|_| Vec::new());
    for app in apps {
        let ch = alpha_bucket(&app.name);
        let idx = if ch == '#' { 0 } else { (ch as u8 - b'A' + 1) as usize };
        buckets[idx].push(app.clone());
    }
    let mut out = Vec::with_capacity(apps.len() + 27);
    for (idx, mut list) in buckets.into_iter().enumerate() {
        if list.is_empty() {
            continue;
        }
        list.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.id.cmp(&b.id))
        });
        let header = if idx == 0 { '#' } else { (b'A' + (idx - 1) as u8) as char };
        out.push(AllAppsRow::Header(header));
        for app in list {
            out.push(AllAppsRow::App(app));
        }
    }
    out
}

/// Resolves a persisted pin entry into display label, launch target, icon key,
/// and optional filesystem path for `"Open file location"`.
pub fn resolve_pin(entry: &str, apps: &[AppItem]) -> ResolvedPin {
    if let Some(id) = pins::app_id_from_pin(entry) {
        if let Some(app) = apps.iter().find(|a| a.id.eq_ignore_ascii_case(id)) {
            return ResolvedPin {
                entry: entry.to_string(),
                name: app.name.clone(),
                target: Target::App(app.id.clone()),
                icon_key: pins::app_pin_entry(&app.id),
                file_path: None,
            };
        }
        let tail = id.rsplit('\\').next().unwrap_or(id);
        let tail = tail.rsplit('!').next().unwrap_or(tail);
        let friendly = strip_ext(tail);
        let name = if friendly.is_empty() || friendly.eq_ignore_ascii_case("App") {
            let pkg = id.split('_').next().unwrap_or(id);
            let pkg_tail = pkg.rsplit('.').next().unwrap_or(pkg);
            if pkg_tail.is_empty() { id.to_string() } else { pkg_tail.to_string() }
        } else {
            friendly.to_string()
        };
        return ResolvedPin {
            entry: entry.to_string(),
            name,
            target: Target::App(id.to_string()),
            icon_key: entry.to_string(),
            file_path: None,
        };
    }

    if entry.starts_with("::{") {
        let name = if entry.eq_ignore_ascii_case(FILE_EXPLORER_GUID) {
            "File Explorer".to_string()
        } else {
            entry.to_string()
        };
        return ResolvedPin {
            entry: entry.to_string(),
            name,
            target: Target::File(entry.to_string()),
            icon_key: entry.to_string(),
            file_path: None,
        };
    }

    let (raw_name, _) = split_path(entry);
    let clean = strip_ext(raw_name);
    let name = if clean.is_empty() { entry.to_string() } else { clean.to_string() };
    ResolvedPin {
        entry: entry.to_string(),
        name,
        target: Target::File(entry.to_string()),
        icon_key: entry.to_string(),
        file_path: Some(entry.to_string()),
    }
}

/// Converts a `Found` item into a valid `PinList` entry when pinnable.
pub fn pin_entry_for_found(f: &Found) -> Option<String> {
    match &f.target {
        Target::App(id) => {
            let entry = pins::app_pin_entry(id);
            pins::is_valid_entry(&entry).then_some(entry)
        }
        Target::File(path) => pins::is_valid_entry(path).then(|| path.clone()),
        Target::Page(_) | Target::Web(_) | Target::Answer(_) | Target::Window(_) => None,
    }
}

/// Returns the local filesystem path for `"Open file location"` when applicable.
pub fn file_path_for_found(f: &Found) -> Option<String> {
    match &f.target {
        Target::File(path) if !path.starts_with("::{") => Some(path.clone()),
        _ => None,
    }
}

/// Whether `path` points to a launchable desktop executable/shortcut/script
/// that can be elevated with `"runas"`.
pub fn is_elevatable_path(path: &str) -> bool {
    if path.is_empty() || path.starts_with("::{") {
        return false;
    }
    let lower = path.to_ascii_lowercase();
    [".exe", ".lnk", ".bat", ".cmd", ".msc"].iter().any(|ext| lower.ends_with(ext))
}

/// Converts a `Found` item into a Glass Dock pin entry when applicable.
pub fn taskbar_entry_for_found(f: &Found) -> Option<String> {
    match &f.target {
        Target::App(id) => {
            let entry = pins::app_pin_entry(id);
            pins::is_valid_entry(&entry).then_some(entry)
        }
        Target::File(path)
            if pins::is_valid_entry(path)
                && (is_elevatable_path(path) || path.eq_ignore_ascii_case(FILE_EXPLORER_GUID)) =>
        {
            Some(path.clone())
        }
        _ => None,
    }
}

/// Resolves the backing executable path for a desktop app id.
/// Call outside any `HOST` `RefCell` borrow (uses COM via `Shell`).
pub fn resolve_app_program(id: &str) -> Option<String> {
    use crate::taskbar::pins::{expand_known_folder, known_folder, program_of_app};
    if let Some(raw) = program_of_app(id) {
        let expanded = expand_known_folder(&raw, known_folder);
        if !expanded.is_empty() && !expanded.starts_with("::{") && !expanded.starts_with('{') {
            return Some(expanded);
        }
    }
    if id.starts_with('{') {
        let expanded = expand_known_folder(id, known_folder);
        if !expanded.starts_with('{') && is_elevatable_path(&expanded) {
            return Some(expanded);
        }
    }
    None
}

/// Builds a full `ContextTarget` from a right-clicked item and any resolved app path.
pub fn build_context_target(
    found: Found,
    resolved_app_program: Option<String>,
    pinned_pos: Option<(usize, usize)>,
) -> ContextTarget {
    let pin_entry = pin_entry_for_found(&found);
    let taskbar_entry = taskbar_entry_for_found(&found);
    let file_path = match &found.target {
        Target::App(_) => resolved_app_program.clone(),
        _ => file_path_for_found(&found),
    };
    let elevate_path = match &found.target {
        Target::App(_) => resolved_app_program,
        Target::File(p) if is_elevatable_path(p) => Some(p.clone()),
        _ => None,
    };
    let (pinned_index, pinned_count) = match pinned_pos {
        Some((i, n)) => (Some(i), n),
        None => (None, 0),
    };
    ContextTarget { found, pin_entry, taskbar_entry, file_path, elevate_path, pinned_index, pinned_count }
}

/// Rectangle (DIP) of cell `idx` inside the 6-column Pinned grid at `scroll`.
pub fn pinned_cell_rect(grid: RectF, idx: usize, scroll: f32) -> RectF {
    let col = idx % PIN_COLS;
    let row = idx / PIN_COLS;
    let cell_w = grid.w / PIN_COLS as f32;
    RectF {
        x: grid.x + col as f32 * cell_w,
        y: grid.y + row as f32 * PIN_CELL_H - scroll,
        w: cell_w,
        h: PIN_CELL_H,
    }
}

/// Total logical height (DIP) of `count` pinned cells in a 6-column grid.
pub fn pinned_content_height(count: usize) -> f32 {
    count.div_ceil(PIN_COLS) as f32 * PIN_CELL_H
}

/// Pure hit-test returning the pinned cell index under `(x, y)` inside `grid`.
pub fn pinned_cell_at(grid: RectF, count: usize, scroll: f32, x: f32, y: f32) -> Option<usize> {
    if count == 0 || grid.w <= 0.0 || !grid.contains(x, y) {
        return None;
    }
    let cell_w = grid.w / PIN_COLS as f32;
    let col = ((x - grid.x) / cell_w).floor() as isize;
    let row = ((y - grid.y + scroll) / PIN_CELL_H).floor() as isize;
    if col < 0 || col >= PIN_COLS as isize || row < 0 {
        return None;
    }
    let idx = row as usize * PIN_COLS + col as usize;
    (idx < count).then_some(idx)
}

/// Rectangle (DIP) of card `idx` (`0..4`) inside the 2x2 Recent grid.
pub fn recent_card_rect(grid: RectF, idx: usize) -> RectF {
    let col = idx % RECENT_COLS;
    let row = idx / RECENT_COLS;
    let card_w = ((grid.w - RECENT_COL_GAP * (RECENT_COLS - 1) as f32) / RECENT_COLS as f32).max(0.0);
    RectF {
        x: grid.x + col as f32 * (card_w + RECENT_COL_GAP),
        y: grid.y + row as f32 * (RECENT_CARD_H + RECENT_ROW_GAP),
        w: card_w,
        h: RECENT_CARD_H,
    }
}

/// Total logical height (DIP) of the grouped All Apps list.
pub fn all_apps_content_height(rows: &[AllAppsRow]) -> f32 {
    rows.iter()
        .map(|row| match row {
            AllAppsRow::Header(_) => ALL_APPS_HEADER_H,
            AllAppsRow::App(_) => ALL_APPS_ROW_H,
        })
        .sum()
}

/// Clamps `scroll` against `view` and `content_h`, returning both the clamped offset and `ScrollInfo`.
pub fn clamp_scroll(scroll: f32, view: RectF, content_h: f32, step: f32) -> (f32, ScrollInfo) {
    let mut info = ScrollInfo {
        view,
        offset: scroll,
        content: content_h,
        horizontal: false,
        step,
        bar: true,
    };
    let clamped = scroll.clamp(0.0, info.max());
    info.offset = clamped;
    (clamped, info)
}

/// Actions and group dividers displayed in the context menu for `target`.
pub fn context_menu_entries(target: &ContextTarget) -> Vec<ContextMenuEntry> {
    let mut g1 = vec![ContextAction::Open];
    if target.elevate_path.is_some() {
        g1.push(ContextAction::RunAsAdmin);
    }
    let mut g2 = Vec::new();
    if target.pin_entry.is_some() {
        g2.push(ContextAction::TogglePin);
    }
    if matches!(target.pinned_index, Some(i) if i > 0) {
        g2.push(ContextAction::MoveLeft);
    }
    if matches!(target.pinned_index, Some(i) if i + 1 < target.pinned_count) {
        g2.push(ContextAction::MoveRight);
    }
    if target.taskbar_entry.is_some() {
        g2.push(ContextAction::ToggleTaskbarPin);
    }
    let mut g3 = Vec::new();
    if target.file_path.is_some() {
        g3.push(ContextAction::OpenFileLocation);
    }
    if matches!(target.found.target, Target::App(_)) {
        g3.push(ContextAction::Uninstall);
    }

    let mut out = Vec::new();
    for group in [g1, g2, g3] {
        if group.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(ContextMenuEntry::Divider);
        }
        out.extend(group.into_iter().map(ContextMenuEntry::Action));
    }
    out
}

/// Action items displayed in the context menu for `target` (without dividers).
#[allow(dead_code)]
pub fn context_menu_items(target: &ContextTarget) -> Vec<ContextAction> {
    context_menu_entries(target)
        .into_iter()
        .filter_map(|e| match e {
            ContextMenuEntry::Action(a) => Some(a),
            ContextMenuEntry::Divider => None,
        })
        .collect()
}

/// Logical height (DIP) of a context menu containing `entries`.
pub fn context_menu_height(entries: &[ContextMenuEntry]) -> f32 {
    CTX_MENU_PAD * 2.0
        + entries
            .iter()
            .map(|e| match e {
                ContextMenuEntry::Action(_) => CTX_MENU_ROW_H,
                ContextMenuEntry::Divider => CTX_MENU_DIVIDER_H,
            })
            .sum::<f32>()
}

/// Computes the overlay context menu rectangle clamped inside `panel_size`.
pub fn context_menu_rect(anchor: (f32, f32), entries: &[ContextMenuEntry], panel_size: (f32, f32)) -> RectF {
    let w = CTX_MENU_W.min((panel_size.0 - 2.0 * CTX_MENU_MARGIN).max(80.0));
    let h = context_menu_height(entries);
    let max_x = (panel_size.0 - w - CTX_MENU_MARGIN).max(CTX_MENU_MARGIN);
    let max_y = (panel_size.1 - h - CTX_MENU_MARGIN).max(CTX_MENU_MARGIN);
    RectF {
        x: anchor.0.clamp(CTX_MENU_MARGIN, max_x),
        y: anchor.1.clamp(CTX_MENU_MARGIN, max_y),
        w,
        h,
    }
}

/// Determines what pressing `Esc` should do in the Start Menu.
pub fn decide_escape(is_searching: bool, has_context_menu: bool, mode: HomeMode) -> HomeEscape {
    if has_context_menu {
        HomeEscape::DismissContextMenu
    } else if is_searching {
        HomeEscape::ClearSearch
    } else if mode == HomeMode::AllApps {
        HomeEscape::BackToPinned
    } else {
        HomeEscape::CloseMenu
    }
}

/// Grab strip rectangle (`14 DIP` wide) centered around the `4 DIP` scrollbar track.
pub fn scrollbar_grab_rect(track_x: f32, view_y: f32, view_h: f32) -> RectF {
    RectF {
        x: track_x - (SCROLLBAR_GRAB_W - SCROLLBAR_W) / 2.0,
        y: view_y,
        w: SCROLLBAR_GRAB_W,
        h: view_h,
    }
}

/// Classifies a primary button press at `(dx, dy)` inside a scrollbar grab strip.
pub fn scrollbar_press(info: &ScrollInfo, grab_rect: RectF, dx: f32, dy: f32) -> Option<ScrollPress> {
    if !grab_rect.contains(dx, dy) {
        return None;
    }
    let thumb = info.thumb()?;
    if info.grabs(thumb.x + thumb.w * 0.5, dy) {
        Some(ScrollPress::Thumb { grab_offset: dy - info.thumb_start() })
    } else {
        let grab_offset = thumb.h * 0.5;
        let new_offset = info.offset_for(dy - grab_offset);
        Some(ScrollPress::Track { new_offset, grab_offset })
    }
}

/// Computes the clamped scroll offset while dragging a scrollbar thumb to `dy`.
pub fn scrollbar_drag_offset(info: &ScrollInfo, grab_offset: f32, dy: f32) -> f32 {
    info.offset_for(dy - grab_offset)
}

/// Draws a thin 4 DIP scrollbar track and thumb aligned to `track_x`.
pub(crate) fn draw_scrollbar(
    p: &mut Painter,
    track_x: f32,
    view_y: f32,
    view_h: f32,
    info: &ScrollInfo,
    visual: ScrollbarVisual,
    theme: &Theme,
) {
    let Some(thumb) = info.thumb() else { return };
    let (track_alpha, thumb_alpha) = match visual {
        ScrollbarVisual::Idle => (0x10, 0x48),
        ScrollbarVisual::Hovered => (0x18, 0x78),
        ScrollbarVisual::Dragging => (0x1E, 0xA0),
    };
    p.round_rect(
        RectF { x: track_x, y: view_y, w: SCROLLBAR_W, h: view_h },
        SCROLLBAR_W / 2.0,
        with_alpha(theme.text, track_alpha),
    );
    p.round_rect(
        RectF { x: track_x, y: thumb.y, w: SCROLLBAR_W, h: thumb.h },
        SCROLLBAR_W / 2.0,
        with_alpha(theme.text, thumb_alpha),
    );
}

fn draw_header_pill(p: &mut Painter, header: RectF, label: &str, glyph: char, glyph_after: bool, min_w: f32, theme: &Theme) -> RectF {
    let st = TextStyle { size: 12.0, weight: 500, color: theme.text, align: Align::Center, ..TextStyle::default() };
    let w = (p.text_width(label, &st).ceil() + 30.0).max(min_w).min(header.w);
    let btn = RectF {
        x: header.x + header.w - w,
        y: header.y + (header.h - HEADER_BTN_H) / 2.0,
        w,
        h: HEADER_BTN_H,
    };
    p.round_rect(btn, HEADER_BTN_RADIUS, with_alpha(theme.text, 0x12));
    p.round_rect_stroke(btn, HEADER_BTN_RADIUS, 1.0, with_alpha(theme.text, 0x1D));
    if glyph_after {
        p.text(label, RectF { x: btn.x + 8.0, y: btn.y, w: (btn.w - 26.0).max(0.0), h: btn.h }, &st);
        p.icon(glyph, RectF { x: btn.x + btn.w - 20.0, y: btn.y, w: 14.0, h: btn.h }, 10.0, theme.subtext);
    } else {
        p.icon(glyph, RectF { x: btn.x + 6.0, y: btn.y, w: 14.0, h: btn.h }, 10.0, theme.subtext);
        p.text(label, RectF { x: btn.x + 18.0, y: btn.y, w: (btn.w - 26.0).max(0.0), h: btn.h }, &st);
    }
    btn
}

/// Start Menu home view state (`Pinned` / `AllApps`, scroll offsets, pins, and context menu).
#[derive(Default)]
pub struct HomeView {
    mode: HomeMode,
    pins: PinList,
    show_recent: bool,
    pinned_scroll: f32,
    pinned_view: RectF,
    all_apps_scroll: f32,
    all_apps_view: RectF,
    grouped: Vec<AllAppsRow>,
    apps_generation: u64,
    hovered_all_apps: Option<usize>,
    context_menu: Option<ContextMenu>,
    item_bounds: Vec<ItemBounds>,
}

impl HomeView {
    pub fn on_open(&mut self, cfg: &StartMenuCfg) {
        self.mode = HomeMode::Pinned;
        self.pins = PinList::load(PinList::default_file(), &cfg.pinned);
        self.show_recent = cfg.show_recent;
        self.pinned_scroll = 0.0;
        self.all_apps_scroll = 0.0;
        self.hovered_all_apps = None;
        self.context_menu = None;
        self.item_bounds.clear();
    }

    pub fn on_close(&mut self) {
        self.mode = HomeMode::Pinned;
        self.pinned_scroll = 0.0;
        self.all_apps_scroll = 0.0;
        self.hovered_all_apps = None;
        self.context_menu = None;
        self.item_bounds.clear();
    }

    pub fn on_shutdown(&mut self) {
        self.on_close();
        self.grouped.clear();
        self.apps_generation = 0;
    }

    pub fn mode(&self) -> HomeMode {
        self.mode
    }

    #[cfg(test)]
    pub(crate) fn seed_for_picture(&mut self, pins: Vec<String>, show_recent: bool) {
        self.mode = HomeMode::Pinned;
        self.pins = PinList::from_entries(&pins);
        self.show_recent = show_recent;
        self.pinned_scroll = 0.0;
        self.all_apps_scroll = 0.0;
        self.context_menu = None;
    }

    pub fn set_mode(&mut self, mode: HomeMode) {
        if self.mode != mode {
            self.mode = mode;
            self.hovered_all_apps = None;
            self.context_menu = None;
            self.item_bounds.clear();
        }
    }

    pub fn has_context_menu(&self) -> bool {
        self.context_menu.is_some()
    }

    pub fn close_context_menu(&mut self) {
        self.context_menu = None;
    }

    #[allow(dead_code)]
    pub fn pins(&self) -> &PinList {
        &self.pins
    }

    pub fn ensure_grouped(&mut self, search: &SearchState) {
        let generation = search.apps_generation();
        if self.apps_generation != generation {
            self.grouped = group_all_apps(search.apps());
            self.apps_generation = generation;
            self.hovered_all_apps = None;
        }
    }

    /// Updates which All Apps row is hovered so the inline Pin/Unpin pill can appear.
    pub fn on_hover(&mut self, dx: f32, dy: f32) -> bool {
        if self.mode != HomeMode::AllApps || self.context_menu.is_some() {
            return false;
        }
        let next = self.item_bounds.iter().find_map(|b| match b.kind {
            RightClickSource::AllApp(idx) if b.rect.contains(dx, dy) => Some(idx),
            _ => None,
        });
        if next != self.hovered_all_apps {
            self.hovered_all_apps = next;
            true
        } else {
            false
        }
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        self.hovered_all_apps.take().is_some()
    }

    /// Scrolls either the Pinned grid or the All Apps list on mouse wheel input.
    pub fn on_wheel(&mut self, delta: i32) -> bool {
        if self.context_menu.is_some() {
            return false;
        }
        let step_delta = delta as f32 / 120.0;
        match self.mode {
            HomeMode::Pinned => {
                let content_h = pinned_content_height(self.pins.entries().len());
                let (next, _) = clamp_scroll(
                    self.pinned_scroll - step_delta * PIN_WHEEL_STEP,
                    self.pinned_view,
                    content_h,
                    PIN_WHEEL_STEP,
                );
                let changed = (next - self.pinned_scroll).abs() > 0.01;
                self.pinned_scroll = next;
                changed
            }
            HomeMode::AllApps => {
                let content_h = all_apps_content_height(&self.grouped);
                let (next, _) = clamp_scroll(
                    self.all_apps_scroll - step_delta * ALL_APPS_WHEEL_STEP,
                    self.all_apps_view,
                    content_h,
                    ALL_APPS_WHEEL_STEP,
                );
                let changed = (next - self.all_apps_scroll).abs() > 0.01;
                self.all_apps_scroll = next;
                changed
            }
        }
    }

    /// Sets the Pinned grid scroll offset directly (e.g. from scrollbar drag/jump).
    pub fn set_pinned_scroll(&mut self, offset: f32) -> bool {
        let content_h = pinned_content_height(self.pins.entries().len());
        let (next, _) = clamp_scroll(offset, self.pinned_view, content_h, PIN_WHEEL_STEP);
        let changed = (next - self.pinned_scroll).abs() > 0.01;
        self.pinned_scroll = next;
        changed
    }

    /// Sets the All Apps list scroll offset directly (e.g. from scrollbar drag/jump).
    pub fn set_all_apps_scroll(&mut self, offset: f32) -> bool {
        let content_h = all_apps_content_height(&self.grouped);
        let (next, _) = clamp_scroll(offset, self.all_apps_view, content_h, ALL_APPS_WHEEL_STEP);
        let changed = (next - self.all_apps_scroll).abs() > 0.01;
        self.all_apps_scroll = next;
        changed
    }

    /// Captures a right-clicked item from the Pinned, Recent, or All Apps views
    /// while `HOST` is borrowed (no COM or dock calls).
    pub fn hit_right_click(&self, pt: (f32, f32), search: &SearchState) -> Option<RawContextHit> {
        let source = self.item_bounds.iter().rev().find(|b| b.rect.contains(pt.0, pt.1))?.kind;
        match source {
            RightClickSource::Pinned(idx) => {
                let entry = self.pins.entries().get(idx)?;
                let resolved = resolve_pin(entry, search.apps());
                Some(RawContextHit {
                    anchor: pt,
                    found: Found { name: resolved.name, detail: String::new(), target: resolved.target },
                    pinned_pos: Some((idx, self.pins.entries().len())),
                })
            }
            RightClickSource::Recent(idx) => {
                let found = search.recent().get(idx)?.clone();
                Some(RawContextHit { anchor: pt, found, pinned_pos: None })
            }
            RightClickSource::AllApp(row_idx) => {
                let AllAppsRow::App(app) = self.grouped.get(row_idx)? else { return None };
                Some(RawContextHit {
                    anchor: pt,
                    found: Found { name: app.name.clone(), detail: "App".into(), target: Target::App(app.id.clone()) },
                    pinned_pos: None,
                })
            }
        }
    }

    /// Stores a fully resolved context menu overlay.
    pub fn set_context_menu(&mut self, anchor: (f32, f32), target: ContextTarget, is_taskbar_pinned: bool) {
        let is_pinned = target.pin_entry.as_deref().is_some_and(|e| self.pins.contains(e));
        self.context_menu = Some(ContextMenu { anchor, target, is_pinned, is_taskbar_pinned });
    }

    /// Toggles the pin state of the All Apps row at `row_idx`.
    pub fn toggle_pin_all_app(&mut self, row_idx: usize) -> bool {
        let Some(AllAppsRow::App(app)) = self.grouped.get(row_idx) else { return false };
        let entry = pins::app_pin_entry(&app.id);
        self.pins.toggle(&entry);
        true
    }

    /// Executes a context menu action, returning a `ContextOutcome` for any
    /// follow-up redraw or work that must run outside `HOST` borrows.
    pub fn activate_context_item(&mut self, action: ContextAction, search: &SearchState) -> ContextOutcome {
        let Some(menu) = self.context_menu.take() else {
            return ContextOutcome::None;
        };
        match action {
            ContextAction::Open => {
                let item = menu.target.found;
                let recent_item = (!matches!(item.target, Target::Answer(_) | Target::Window(_))).then(|| item.clone());
                ContextOutcome::Launch(LaunchPlan {
                    index: 0,
                    action: LaunchAction::Open(item),
                    recent_item,
                    many: search.many().to_vec(),
                })
            }
            ContextAction::RunAsAdmin => {
                let Some(path) = menu.target.elevate_path else {
                    return ContextOutcome::Redraw;
                };
                let item = menu.target.found;
                let recent_item = (!matches!(item.target, Target::Answer(_) | Target::Window(_))).then_some(item);
                ContextOutcome::Launch(LaunchPlan {
                    index: 0,
                    action: LaunchAction::RunAsAdmin(path),
                    recent_item,
                    many: Vec::new(),
                })
            }
            ContextAction::TogglePin => {
                if let Some(entry) = &menu.target.pin_entry {
                    self.pins.toggle(entry);
                }
                ContextOutcome::Redraw
            }
            ContextAction::MoveLeft => {
                if let Some(idx) = menu.target.pinned_index
                    && idx > 0
                {
                    self.pins.move_item(idx, idx - 1);
                }
                ContextOutcome::Redraw
            }
            ContextAction::MoveRight => {
                if let Some(idx) = menu.target.pinned_index {
                    self.pins.move_item(idx, idx + 1);
                }
                ContextOutcome::Redraw
            }
            ContextAction::ToggleTaskbarPin => match menu.target.taskbar_entry {
                Some(entry) => ContextOutcome::ToggleTaskbarPin(entry),
                None => ContextOutcome::Redraw,
            },
            ContextAction::OpenFileLocation => {
                let Some(path) = menu.target.file_path else {
                    return ContextOutcome::Redraw;
                };
                ContextOutcome::Launch(LaunchPlan {
                    index: 0,
                    action: LaunchAction::ShowInFolder(path),
                    recent_item: None,
                    many: Vec::new(),
                })
            }
            ContextAction::Uninstall => ContextOutcome::Launch(LaunchPlan {
                index: 0,
                action: LaunchAction::Uninstall,
                recent_item: None,
                many: Vec::new(),
            }),
        }
    }

    pub fn plan_pinned_launch(&self, idx: usize, search: &SearchState) -> Option<LaunchPlan> {
        let entry = self.pins.entries().get(idx)?;
        let resolved = resolve_pin(entry, search.apps());
        let item = Found {
            name: resolved.name,
            detail: match resolved.target {
                Target::App(_) => "App".into(),
                _ => String::new(),
            },
            target: resolved.target,
        };
        Some(LaunchPlan {
            index: idx,
            action: LaunchAction::Open(item.clone()),
            recent_item: Some(item),
            many: search.many().to_vec(),
        })
    }

    pub fn plan_recent_launch(&self, idx: usize, search: &SearchState) -> Option<LaunchPlan> {
        let item = search.recent().get(idx)?.clone();
        Some(LaunchPlan {
            index: idx,
            action: LaunchAction::Open(item.clone()),
            recent_item: (!matches!(item.target, Target::Answer(_) | Target::Window(_))).then_some(item),
            many: search.many().to_vec(),
        })
    }

    pub fn plan_all_app_launch(&self, row_idx: usize, search: &SearchState) -> Option<LaunchPlan> {
        let AllAppsRow::App(app) = self.grouped.get(row_idx)? else { return None };
        let item = Found { name: app.name.clone(), detail: "App".into(), target: Target::App(app.id.clone()) };
        Some(LaunchPlan {
            index: row_idx,
            action: LaunchAction::Open(item.clone()),
            recent_item: Some(item),
            many: search.many().to_vec(),
        })
    }

    /// Renders either the `01-Home` Pinned/Recent view or `02-All-Apps-Power` list,
    /// returning the active scrollbar metadata when scrollable.
    pub fn draw(
        &mut self,
        p: &mut Painter,
        size: (f32, f32),
        search: &mut SearchState,
        scroll_visual: ScrollbarVisual,
        hits: &mut Vec<HomeHit>,
    ) -> Option<(ScrollTarget, ScrollInfo, RectF)> {
        let theme = p.theme.clone();
        self.item_bounds.clear();
        match self.mode {
            HomeMode::Pinned => self.draw_pinned(p, size, search, &theme, scroll_visual, hits),
            HomeMode::AllApps => self.draw_all_apps(p, size, search, &theme, scroll_visual, hits),
        }
    }

    /// Renders the in-window right-click context menu overlay above body and footer chrome.
    pub fn draw_context_menu_if_open(
        &self,
        p: &mut Painter,
        size: (f32, f32),
        theme: &Theme,
        hits: &mut Vec<HomeHit>,
    ) {
        if let Some(menu) = self.context_menu.as_ref() {
            self.draw_context_menu(p, size, menu, theme, hits);
        }
    }

    fn draw_pinned(
        &mut self,
        p: &mut Painter,
        size: (f32, f32),
        search: &mut SearchState,
        theme: &Theme,
        scroll_visual: ScrollbarVisual,
        hits: &mut Vec<HomeHit>,
    ) -> Option<(ScrollTarget, ScrollInfo, RectF)> {
        let layout = pinned_home_layout(size, self.show_recent);
        let head_st = TextStyle { size: 14.0, weight: 600, color: theme.text, ..TextStyle::default() };
        p.text(tr("Pinned"), layout.header, &head_st);

        let all_btn = draw_header_pill(p, layout.header, tr("All apps"), GLYPH_CHEVRON_RIGHT, true, 90.0, theme);
        hits.push(HomeHit { rect: all_btn, kind: HomeHitKind::ShowAllApps, hoverable: true });

        let grid = layout.grid;
        self.pinned_view = grid;
        let entries: Vec<String> = self.pins.entries().to_vec();
        let content_h = pinned_content_height(entries.len());
        let (scroll, scroll_info) = clamp_scroll(self.pinned_scroll, grid, content_h, PIN_WHEEL_STEP);
        self.pinned_scroll = scroll;
        let mut active_scroll = None;

        if entries.is_empty() {
            let st = TextStyle { size: 12.5, color: theme.subtext, align: Align::Center, ..TextStyle::default() };
            p.text(tr("No pinned apps yet"), grid, &st);
        } else {
            let label_st = TextStyle { size: 11.2, weight: 400, color: theme.text, align: Align::Center, ..TextStyle::default() };
            p.push_clip(grid);
            for (idx, entry) in entries.iter().enumerate() {
                let cell = pinned_cell_rect(grid, idx, scroll);
                if cell.y + cell.h < grid.y || cell.y > grid.y + grid.h {
                    continue;
                }
                let resolved = resolve_pin(entry, search.apps());
                search.request_icon(&resolved.icon_key, HOME_ICON_PX);

                let tile = RectF {
                    x: cell.x + (cell.w - PIN_TILE_SIZE) / 2.0,
                    y: cell.y + PIN_TILE_TOP_PAD,
                    w: PIN_TILE_SIZE,
                    h: PIN_TILE_SIZE,
                };
                p.round_rect(tile, PIN_TILE_RADIUS, with_alpha(theme.text, 0x0E));
                let inner = tile.inset(PIN_ICON_INSET);
                match search.icon(&resolved.icon_key) {
                    Some(bmp) => p.scaled_image(bmp, inner),
                    None => p.icon(glyph_of(&resolved.target), tile, 20.0, theme.subtext),
                }

                let label_r = RectF {
                    x: cell.x + 4.0,
                    y: tile.y + tile.h + PIN_LABEL_GAP,
                    w: (cell.w - 8.0).max(0.0),
                    h: PIN_LABEL_H,
                };
                p.text(&resolved.name, label_r, &label_st);

                let hit_r = clip_rect(cell, grid);
                if hit_r.h > 0.0 {
                    hits.push(HomeHit { rect: hit_r, kind: HomeHitKind::LaunchPinned(idx), hoverable: true });
                    self.item_bounds.push(ItemBounds { rect: hit_r, kind: RightClickSource::Pinned(idx) });
                }
            }
            p.pop_clip();
            if scroll_info.thumb().is_some() {
                let track_x = grid.x + grid.w + 6.0;
                draw_scrollbar(p, track_x, grid.y, grid.h, &scroll_info, scroll_visual, theme);
                active_scroll = Some((ScrollTarget::Pinned, scroll_info, scrollbar_grab_rect(track_x, grid.y, grid.h)));
            }
        }

        if let (Some(divider_y), Some(recent_header), Some(recent_grid)) =
            (layout.divider_y, layout.recent_header, layout.recent_grid)
        {
            p.round_rect(
                RectF { x: grid.x, y: divider_y, w: grid.w, h: 1.0 },
                0.0,
                with_alpha(theme.text, 0x16),
            );
            p.text(tr("Recent"), recent_header, &head_st);

            let recent_items: Vec<Found> = search.recent().iter().take(RECENT_MAX_CARDS).cloned().collect();
            if !recent_items.is_empty() {
                let clear_st = TextStyle { size: 12.0, weight: 500, color: theme.subtext, align: Align::Center, ..TextStyle::default() };
                let clear_w = (p.text_width(tr("Clear"), &clear_st).ceil() + 18.0).max(48.0);
                let clear_r = RectF {
                    x: recent_header.x + recent_header.w - clear_w,
                    y: recent_header.y,
                    w: clear_w,
                    h: recent_header.h,
                };
                p.text(tr("Clear"), clear_r, &clear_st);
                hits.push(HomeHit { rect: clear_r, kind: HomeHitKind::ClearRecent, hoverable: true });
            }

            if recent_items.is_empty() {
                let st = TextStyle { size: 12.5, color: theme.subtext, align: Align::Center, ..TextStyle::default() };
                p.text(tr("No recent items"), recent_grid, &st);
            } else {
                let title_st = TextStyle { size: 12.5, weight: 500, color: theme.text, ..TextStyle::default() };
                let detail_st = TextStyle { size: 11.0, weight: 400, color: theme.subtext, ..TextStyle::default() };
                for (idx, item) in recent_items.iter().enumerate() {
                    let card = recent_card_rect(recent_grid, idx);
                    p.round_rect(card, RECENT_CARD_RADIUS, with_alpha(theme.text, 0x0A));
                    p.round_rect_stroke(card, RECENT_CARD_RADIUS, 1.0, with_alpha(theme.text, 0x12));

                    let icon_key = icon_of(&item.target);
                    if let Some(ref key) = icon_key {
                        search.request_icon(key, HOME_ICON_PX);
                    }
                    let icon_box = RectF {
                        x: card.x + 10.0,
                        y: card.y + (card.h - RECENT_ICON_SIZE) / 2.0,
                        w: RECENT_ICON_SIZE,
                        h: RECENT_ICON_SIZE,
                    };
                    p.round_rect(icon_box, RECENT_ICON_RADIUS, with_alpha(theme.text, 0x0D));
                    match icon_key.as_deref().and_then(|k| search.icon(k)) {
                        Some(bmp) => p.scaled_image(bmp, icon_box.inset(3.0)),
                        None => p.icon(glyph_of(&item.target), icon_box, 16.0, theme.subtext),
                    }

                    let tx = icon_box.x + icon_box.w + 10.0;
                    let tw = (card.x + card.w - tx - 10.0).max(0.0);
                    let detail = item.shown_detail();
                    if detail.is_empty() {
                        p.text(item.shown_name(), RectF { x: tx, y: card.y, w: tw, h: card.h }, &title_st);
                    } else {
                        p.text(item.shown_name(), RectF { x: tx, y: card.y + 9.0, w: tw, h: 18.0 }, &title_st);
                        p.text(detail, RectF { x: tx, y: card.y + 27.0, w: tw, h: 16.0 }, &detail_st);
                    }

                    hits.push(HomeHit { rect: card, kind: HomeHitKind::LaunchRecent(idx), hoverable: true });
                    self.item_bounds.push(ItemBounds { rect: card, kind: RightClickSource::Recent(idx) });
                }
            }
        }
        active_scroll
    }

    fn draw_all_apps(
        &mut self,
        p: &mut Painter,
        size: (f32, f32),
        search: &mut SearchState,
        theme: &Theme,
        scroll_visual: ScrollbarVisual,
        hits: &mut Vec<HomeHit>,
    ) -> Option<(ScrollTarget, ScrollInfo, RectF)> {
        self.ensure_grouped(search);
        let header = super::layout::home_header_rect(size);
        let head_st = TextStyle { size: 14.0, weight: 600, color: theme.text, ..TextStyle::default() };
        p.text(tr("All apps"), header, &head_st);

        let back_btn = draw_header_pill(p, header, tr("Back"), GLYPH_CHEVRON_LEFT, false, 76.0, theme);
        hits.push(HomeHit { rect: back_btn, kind: HomeHitKind::ShowPinned, hoverable: true });

        let viewport = all_apps_viewport_rect(size);
        self.all_apps_view = viewport;
        let content_h = all_apps_content_height(&self.grouped);
        let (scroll, scroll_info) = clamp_scroll(self.all_apps_scroll, viewport, content_h, ALL_APPS_WHEEL_STEP);
        self.all_apps_scroll = scroll;

        if self.grouped.is_empty() {
            let st = TextStyle { size: 12.5, color: theme.subtext, align: Align::Center, ..TextStyle::default() };
            p.text(tr("Loading apps…"), viewport, &st);
            return None;
        }

        let has_bar = scroll_info.thumb().is_some();
        let gutter = if has_bar { SCROLLBAR_GUTTER } else { 0.0 };
        let letter_st = TextStyle { size: 12.5, weight: 600, color: theme.accent, ..TextStyle::default() };
        let name_st = TextStyle { size: 13.0, weight: 400, color: theme.text, ..TextStyle::default() };
        let pill_st = TextStyle { size: 11.5, weight: 500, color: theme.text, align: Align::Center, ..TextStyle::default() };

        p.push_clip(viewport);
        let mut y = viewport.y - scroll;
        let hovered = self.hovered_all_apps;
        let has_ctx = self.context_menu.is_some();
        let pins = &self.pins;
        let item_bounds = &mut self.item_bounds;
        for (row_idx, row) in self.grouped.iter().enumerate() {
            match row {
                AllAppsRow::Header(ch) => {
                    if y + ALL_APPS_HEADER_H >= viewport.y && y <= viewport.y + viewport.h {
                        let mut buf = [0u8; 4];
                        p.text(
                            ch.encode_utf8(&mut buf),
                            RectF { x: viewport.x + 8.0, y, w: (viewport.w - gutter - 16.0).max(0.0), h: ALL_APPS_HEADER_H },
                            &letter_st,
                        );
                    }
                    y += ALL_APPS_HEADER_H;
                }
                AllAppsRow::App(app) => {
                    if y + ALL_APPS_ROW_H >= viewport.y && y <= viewport.y + viewport.h {
                        let r = RectF { x: viewport.x, y, w: (viewport.w - gutter).max(0.0), h: ALL_APPS_ROW_H };
                        let hit_r = clip_rect(r, viewport);
                        if hit_r.h > 0.0 {
                            hits.push(HomeHit { rect: hit_r, kind: HomeHitKind::LaunchAllApp(row_idx), hoverable: true });
                            item_bounds.push(ItemBounds { rect: hit_r, kind: RightClickSource::AllApp(row_idx) });
                        }

                        let icon_key = pins::app_pin_entry(&app.id);
                        search.request_icon(&icon_key, HOME_ICON_PX);
                        let icon_r = RectF {
                            x: r.x + 8.0,
                            y: r.y + (r.h - ALL_APPS_ICON_SIZE) / 2.0,
                            w: ALL_APPS_ICON_SIZE,
                            h: ALL_APPS_ICON_SIZE,
                        };
                        match search.icon(&icon_key) {
                            Some(bmp) => p.scaled_image(bmp, icon_r),
                            None => p.icon(glyph_of(&Target::App(app.id.clone())), icon_r, 15.0, theme.subtext),
                        }

                        let mut right_x = r.x + r.w - 8.0;
                        if hovered == Some(row_idx) && !has_ctx {
                            let is_pinned = pins.contains(&icon_key);
                            let label = if is_pinned { tr("Unpin") } else { tr("Pin") };
                            let glyph = if is_pinned { GLYPH_UNPIN } else { GLYPH_PIN };
                            let pill_w = (p.text_width(label, &pill_st).ceil() + 30.0).max(58.0);
                            let pill = RectF {
                                x: right_x - pill_w,
                                y: r.y + (r.h - ALL_APPS_PILL_H) / 2.0,
                                w: pill_w,
                                h: ALL_APPS_PILL_H,
                            };
                            p.round_rect(pill, ALL_APPS_PILL_RADIUS, with_alpha(theme.text, 0x16));
                            p.round_rect_stroke(pill, ALL_APPS_PILL_RADIUS, 1.0, with_alpha(theme.text, 0x24));
                            p.icon(glyph, RectF { x: pill.x + 7.0, y: pill.y, w: 14.0, h: pill.h }, 11.0, theme.text);
                            p.text(label, RectF { x: pill.x + 22.0, y: pill.y, w: (pill.w - 28.0).max(0.0), h: pill.h }, &pill_st);
                            let pill_hit = clip_rect(pill, viewport);
                            if pill_hit.h > 0.0 {
                                hits.push(HomeHit { rect: pill_hit, kind: HomeHitKind::TogglePinAllApp(row_idx), hoverable: true });
                            }
                            right_x = pill.x - 8.0;
                        }

                        let text_x = icon_r.x + icon_r.w + 10.0;
                        p.text(&app.name, RectF { x: text_x, y: r.y, w: (right_x - text_x).max(0.0), h: r.h }, &name_st);
                    }
                    y += ALL_APPS_ROW_H;
                }
            }
        }
        p.pop_clip();

        if has_bar {
            let track_x = viewport.x + viewport.w - SCROLLBAR_W;
            draw_scrollbar(p, track_x, viewport.y, viewport.h, &scroll_info, scroll_visual, theme);
            Some((ScrollTarget::AllApps, scroll_info, scrollbar_grab_rect(track_x, viewport.y, viewport.h)))
        } else {
            None
        }
    }

    fn draw_context_menu(&self, p: &mut Painter, size: (f32, f32), menu: &ContextMenu, theme: &Theme, hits: &mut Vec<HomeHit>) {
        hits.push(HomeHit {
            rect: RectF { x: 0.0, y: 0.0, w: size.0, h: size.1 },
            kind: HomeHitKind::DismissContextMenu,
            hoverable: false,
        });
        let entries = context_menu_entries(&menu.target);
        let rect = context_menu_rect(menu.anchor, &entries, size);
        p.round_rect(rect, CTX_MENU_RADIUS, context_menu_fill(theme));
        p.round_rect_stroke(rect, CTX_MENU_RADIUS, 1.0, with_alpha(theme.text, 0x2A));

        let st = TextStyle { size: 12.5, weight: 400, color: theme.text, ..TextStyle::default() };
        let mut y = rect.y + CTX_MENU_PAD;
        for entry in entries {
            match entry {
                ContextMenuEntry::Divider => {
                    let line = RectF {
                        x: rect.x + CTX_MENU_PAD + 6.0,
                        y: y + (CTX_MENU_DIVIDER_H - 1.0) / 2.0,
                        w: (rect.w - 2.0 * CTX_MENU_PAD - 12.0).max(0.0),
                        h: 1.0,
                    };
                    p.round_rect(line, 0.0, with_alpha(theme.text, 0x16));
                    y += CTX_MENU_DIVIDER_H;
                }
                ContextMenuEntry::Action(action) => {
                    let row = RectF {
                        x: rect.x + CTX_MENU_PAD,
                        y,
                        w: (rect.w - 2.0 * CTX_MENU_PAD).max(0.0),
                        h: CTX_MENU_ROW_H,
                    };
                    let (glyph, label) = match action {
                        ContextAction::Open => (GLYPH_OPEN, tr("Open")),
                        ContextAction::RunAsAdmin => (GLYPH_ADMIN, tr("Run as administrator")),
                        ContextAction::TogglePin if menu.is_pinned => (GLYPH_UNPIN, tr("Unpin from Start")),
                        ContextAction::TogglePin => (GLYPH_PIN, tr("Pin to Start")),
                        ContextAction::MoveLeft => (GLYPH_MOVE_LEFT, tr("Move left")),
                        ContextAction::MoveRight => (GLYPH_MOVE_RIGHT, tr("Move right")),
                        ContextAction::ToggleTaskbarPin if menu.is_taskbar_pinned => (GLYPH_UNPIN, tr("Unpin from taskbar")),
                        ContextAction::ToggleTaskbarPin => (GLYPH_PIN, tr("Pin to taskbar")),
                        ContextAction::OpenFileLocation => (GLYPH_FOLDER, tr("Open file location")),
                        ContextAction::Uninstall => (GLYPH_UNINSTALL, tr("Uninstall")),
                    };
                    p.icon(glyph, RectF { x: row.x + 6.0, y: row.y, w: 18.0, h: row.h }, 13.0, theme.subtext);
                    p.text(label, RectF { x: row.x + 30.0, y: row.y, w: (row.w - 36.0).max(0.0), h: row.h }, &st);
                    hits.push(HomeHit { rect: row, kind: HomeHitKind::ContextItem(action), hoverable: true });
                    y += CTX_MENU_ROW_H;
                }
            }
        }
    }
}

/// Captures a right-clicked app or file result from the active Search list
/// while `HOST` is borrowed (no COM or dock calls).
pub fn raw_search_context_hit(pt: (f32, f32), search: &SearchState) -> Option<RawContextHit> {
    let found = search.result_at(pt.0, pt.1)?;
    matches!(found.target, Target::App(_) | Target::File(_)).then(|| RawContextHit {
        anchor: pt,
        found: found.clone(),
        pinned_pos: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kept;

    fn app(name: &str, id: &str) -> AppItem {
        AppItem { name: name.into(), id: id.into() }
    }

    #[test]
    fn alpha_bucket_groups_digits_symbols_and_non_ascii_under_hash() {
        assert_eq!(alpha_bucket("7-Zip"), '#');
        assert_eq!(alpha_bucket("_Tool"), '#');
        assert_eq!(alpha_bucket("Éditeur"), '#');
        assert_eq!(alpha_bucket("アプリ"), '#');
        assert_eq!(alpha_bucket(""), '#');
        assert_eq!(alpha_bucket("   "), '#');
        assert_eq!(alpha_bucket("  alpha"), 'A');
        assert_eq!(alpha_bucket("Zoom"), 'Z');
    }

    #[test]
    fn group_all_apps_sorts_case_insensitively_and_omits_empty_buckets() {
        let apps = vec![
            app("Zoom", "zoom"),
            app("7-Zip", "7zip"),
            app("Éditeur", "editeur"),
            app("alpha", "alpha-2"),
            app("Alpha", "alpha-1"),
            app("Calculator", "calc"),
        ];
        let grouped = group_all_apps(&apps);
        let labels: Vec<String> = grouped
            .iter()
            .map(|r| match r {
                AllAppsRow::Header(c) => format!("[{c}]"),
                AllAppsRow::App(a) => format!("{} ({})", a.name, a.id),
            })
            .collect();
        assert_eq!(
            labels,
            [
                "[#]",
                "7-Zip (7zip)",
                "Éditeur (editeur)",
                "[A]",
                "Alpha (alpha-1)",
                "alpha (alpha-2)",
                "[C]",
                "Calculator (calc)",
                "[Z]",
                "Zoom (zoom)",
            ]
        );
    }

    #[test]
    fn resolve_pin_maps_apps_folder_and_fallbacks_cleanly() {
        let apps = vec![app("Windows Terminal", "Microsoft.WindowsTerminal_8wekyb3d8bbwe!App")];
        let matched = resolve_pin("shell:AppsFolder\\microsoft.windowsterminal_8wekyb3d8bbwe!app", &apps);
        assert_eq!(matched.name, "Windows Terminal");
        assert_eq!(matched.target, Target::App("Microsoft.WindowsTerminal_8wekyb3d8bbwe!App".into()));
        assert_eq!(matched.icon_key, "shell:AppsFolder\\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App");
        assert!(matched.file_path.is_none());

        let unknown_app = resolve_pin("shell:AppsFolder\\Vendor.SampleApp_1234!App", &[]);
        assert_eq!(unknown_app.name, "SampleApp");
        assert_eq!(unknown_app.target, Target::App("Vendor.SampleApp_1234!App".into()));
        assert!(unknown_app.file_path.is_none());

        let guid = resolve_pin(FILE_EXPLORER_GUID, &[]);
        assert_eq!(guid.name, "File Explorer");
        assert!(guid.file_path.is_none());

        let exe = resolve_pin("C:\\Tools\\Viewer.exe", &[]);
        assert_eq!(exe.name, "Viewer");
        assert_eq!(exe.target, Target::File("C:\\Tools\\Viewer.exe".into()));
        assert_eq!(exe.file_path.as_deref(), Some("C:\\Tools\\Viewer.exe"));
    }

    #[test]
    fn pinned_grid_layout_hit_testing_and_scroll_clamping() {
        let grid = RectF { x: 28.0, y: 122.0, w: 564.0, h: 252.0 };
        assert_eq!(pinned_cell_rect(grid, 0, 0.0), RectF { x: 28.0, y: 122.0, w: 94.0, h: 84.0 });
        assert_eq!(pinned_cell_rect(grid, 6, 0.0), RectF { x: 28.0, y: 206.0, w: 94.0, h: 84.0 });
        assert_eq!(pinned_content_height(18), 252.0);
        assert_eq!(pinned_content_height(19), 336.0);

        assert_eq!(pinned_cell_at(grid, 19, 0.0, 30.0, 130.0), Some(0));
        assert_eq!(pinned_cell_at(grid, 19, 0.0, 560.0, 130.0), Some(5));
        assert_eq!(pinned_cell_at(grid, 19, 0.0, 30.0, 210.0), Some(6));
        assert_eq!(pinned_cell_at(grid, 19, 84.0, 30.0, 300.0), Some(18));
        assert_eq!(pinned_cell_at(grid, 19, 84.0, 130.0, 300.0), None);
        assert_eq!(pinned_cell_at(grid, 19, 0.0, 10.0, 130.0), None);

        let (clamped, info) = clamp_scroll(999.0, grid, pinned_content_height(20), PIN_WHEEL_STEP);
        assert!((clamped - 84.0).abs() < 0.01);
        assert!(info.thumb().is_some());

        let (clamped_fit, info_fit) = clamp_scroll(50.0, grid, pinned_content_height(12), PIN_WHEEL_STEP);
        assert_eq!(clamped_fit, 0.0);
        assert!(info_fit.thumb().is_none());
    }

    #[test]
    fn context_menu_items_clamping_and_pin_toggle_work() {
        let app_target = build_context_target(
            Found { name: "Notepad".into(), detail: "App".into(), target: Target::App("notepad".into()) },
            None,
            None,
        );
        assert_eq!(
            context_menu_entries(&app_target),
            [
                ContextMenuEntry::Action(ContextAction::Open),
                ContextMenuEntry::Divider,
                ContextMenuEntry::Action(ContextAction::TogglePin),
                ContextMenuEntry::Action(ContextAction::ToggleTaskbarPin),
                ContextMenuEntry::Divider,
                ContextMenuEntry::Action(ContextAction::Uninstall),
            ]
        );

        let desktop_pinned_mid = build_context_target(
            Found { name: "Code".into(), detail: "App".into(), target: Target::App("Code".into()) },
            Some("C:\\Apps\\Code.exe".into()),
            Some((1, 3)),
        );
        assert_eq!(
            context_menu_entries(&desktop_pinned_mid),
            [
                ContextMenuEntry::Action(ContextAction::Open),
                ContextMenuEntry::Action(ContextAction::RunAsAdmin),
                ContextMenuEntry::Divider,
                ContextMenuEntry::Action(ContextAction::TogglePin),
                ContextMenuEntry::Action(ContextAction::MoveLeft),
                ContextMenuEntry::Action(ContextAction::MoveRight),
                ContextMenuEntry::Action(ContextAction::ToggleTaskbarPin),
                ContextMenuEntry::Divider,
                ContextMenuEntry::Action(ContextAction::OpenFileLocation),
                ContextMenuEntry::Action(ContextAction::Uninstall),
            ]
        );

        let pinned_first = build_context_target(
            Found { name: "First".into(), detail: "App".into(), target: Target::App("First".into()) },
            None,
            Some((0, 2)),
        );
        assert!(!context_menu_items(&pinned_first).contains(&ContextAction::MoveLeft));
        assert!(context_menu_items(&pinned_first).contains(&ContextAction::MoveRight));

        let pinned_last = build_context_target(
            Found { name: "Last".into(), detail: "App".into(), target: Target::App("Last".into()) },
            None,
            Some((1, 2)),
        );
        assert!(context_menu_items(&pinned_last).contains(&ContextAction::MoveLeft));
        assert!(!context_menu_items(&pinned_last).contains(&ContextAction::MoveRight));

        let pinned_only = build_context_target(
            Found { name: "Only".into(), detail: "App".into(), target: Target::App("Only".into()) },
            None,
            Some((0, 1)),
        );
        assert!(!context_menu_items(&pinned_only).contains(&ContextAction::MoveLeft));
        assert!(!context_menu_items(&pinned_only).contains(&ContextAction::MoveRight));

        let file_target = build_context_target(
            Found { name: "Notes.txt".into(), detail: "C:\\Docs".into(), target: Target::File("C:\\Docs\\Notes.txt".into()) },
            None,
            None,
        );
        assert_eq!(
            context_menu_items(&file_target),
            [ContextAction::Open, ContextAction::TogglePin, ContextAction::OpenFileLocation]
        );

        let exe_target = build_context_target(
            Found { name: "tool.exe".into(), detail: "C:\\Tools".into(), target: Target::File("C:\\Tools\\tool.exe".into()) },
            None,
            None,
        );
        assert_eq!(
            context_menu_items(&exe_target),
            [
                ContextAction::Open,
                ContextAction::RunAsAdmin,
                ContextAction::TogglePin,
                ContextAction::ToggleTaskbarPin,
                ContextAction::OpenFileLocation,
            ]
        );
        assert!(is_elevatable_path("C:\\Tools\\app.EXE"));
        assert!(is_elevatable_path("C:\\Tools\\app.lnk"));
        assert!(is_elevatable_path("C:\\Tools\\run.bat"));
        assert!(is_elevatable_path("C:\\Tools\\run.cmd"));
        assert!(is_elevatable_path("C:\\Windows\\System32\\services.msc"));
        assert!(!is_elevatable_path("C:\\Docs\\Notes.txt"));
        assert!(!is_elevatable_path(FILE_EXPLORER_GUID));

        let entries = context_menu_entries(&desktop_pinned_mid);
        let clamped = context_menu_rect((610.0, 660.0), &entries, (620.0, 672.0));
        assert!(clamped.x + clamped.w <= 620.0 - CTX_MENU_MARGIN + 0.01);
        assert!(clamped.y + clamped.h <= 672.0 - CTX_MENU_MARGIN + 0.01);

        let file = kept::test_file("startmenu-view-pin");
        let _ = std::fs::remove_file(&file);
        let mut view = HomeView::default();
        view.pins = PinList::load(file.clone(), &[]);
        view.set_context_menu((40.0, 40.0), app_target.clone(), false);
        let search = SearchState::new();
        assert_eq!(view.activate_context_item(ContextAction::TogglePin, &search), ContextOutcome::Redraw);
        assert!(!view.has_context_menu());
        assert!(view.pins.contains(&pins::app_pin_entry("notepad")));
        assert_eq!(PinList::load(file.clone(), &[]).entries(), [pins::app_pin_entry("notepad").as_str()]);

        // MoveRight / MoveLeft persist pin reordering.
        assert!(view.pins.add(&pins::app_pin_entry("calc")));
        let first_target = build_context_target(
            Found { name: "Notepad".into(), detail: "App".into(), target: Target::App("notepad".into()) },
            None,
            Some((0, 2)),
        );
        view.set_context_menu((40.0, 40.0), first_target, false);
        assert_eq!(view.activate_context_item(ContextAction::MoveRight, &search), ContextOutcome::Redraw);
        assert_eq!(
            view.pins.entries(),
            [pins::app_pin_entry("calc"), pins::app_pin_entry("notepad")]
        );
        let moved_target = build_context_target(
            Found { name: "Notepad".into(), detail: "App".into(), target: Target::App("notepad".into()) },
            None,
            Some((1, 2)),
        );
        view.set_context_menu((40.0, 40.0), moved_target, false);
        assert_eq!(view.activate_context_item(ContextAction::MoveLeft, &search), ContextOutcome::Redraw);
        assert_eq!(
            view.pins.entries(),
            [pins::app_pin_entry("notepad"), pins::app_pin_entry("calc")]
        );

        // RunAsAdmin returns a LaunchPlan with RunAsAdmin action.
        view.set_context_menu((40.0, 40.0), desktop_pinned_mid, false);
        match view.activate_context_item(ContextAction::RunAsAdmin, &search) {
            ContextOutcome::Launch(plan) => {
                assert_eq!(plan.action, LaunchAction::RunAsAdmin("C:\\Apps\\Code.exe".into()));
            }
            other => panic!("expected RunAsAdmin launch, got {other:?}"),
        }

        // ToggleTaskbarPin returns the entry to toggle outside HOST borrow.
        view.set_context_menu((40.0, 40.0), app_target.clone(), false);
        assert_eq!(
            view.activate_context_item(ContextAction::ToggleTaskbarPin, &search),
            ContextOutcome::ToggleTaskbarPin(pins::app_pin_entry("notepad"))
        );

        // Uninstall returns Uninstall launch plan.
        view.set_context_menu((40.0, 40.0), app_target, false);
        match view.activate_context_item(ContextAction::Uninstall, &search) {
            ContextOutcome::Launch(plan) => {
                assert_eq!(plan.action, LaunchAction::Uninstall);
                assert!(plan.recent_item.is_none());
            }
            other => panic!("expected Uninstall launch, got {other:?}"),
        }

        // Clicking OpenFileLocation returns a ShowInFolder plan with no Recent side effect.
        view.set_context_menu((40.0, 40.0), file_target, false);
        match view.activate_context_item(ContextAction::OpenFileLocation, &search) {
            ContextOutcome::Launch(plan) => {
                assert_eq!(plan.action, LaunchAction::ShowInFolder("C:\\Docs\\Notes.txt".into()));
                assert!(plan.recent_item.is_none());
            }
            other => panic!("expected ShowInFolder launch, got {other:?}"),
        }
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn scrollbar_press_drag_jump_and_rtl_coordinates() {
        let view = RectF { x: 28.0, y: 122.0, w: 564.0, h: 252.0 };
        let (_, info) = clamp_scroll(0.0, view, 1008.0, PIN_WHEEL_STEP);
        let track_x = view.x + view.w - SCROLLBAR_W;
        let grab = scrollbar_grab_rect(track_x, view.y, view.h);
        assert_eq!(grab.w, SCROLLBAR_GRAB_W);
        assert!((grab.x + grab.w / 2.0 - (track_x + SCROLLBAR_W / 2.0)).abs() < 0.01);

        let thumb = info.thumb().unwrap();
        // Press on thumb starts drag preserving grab offset.
        let p_thumb = scrollbar_press(&info, grab, track_x + 1.0, thumb.y + 10.0).unwrap();
        match p_thumb {
            ScrollPress::Thumb { grab_offset } => {
                assert!((grab_offset - 10.0).abs() < 0.01);
                let dragged = scrollbar_drag_offset(&info, grab_offset, thumb.y + 110.0);
                assert!(dragged > 0.0 && dragged <= info.max());
                assert_eq!(scrollbar_drag_offset(&info, grab_offset, -100.0), 0.0);
                assert_eq!(scrollbar_drag_offset(&info, grab_offset, 2000.0), info.max());
            }
            other => panic!("expected Thumb press, got {other:?}"),
        }

        // Press on track below thumb jumps and centers thumb on cursor.
        let track_y = view.y + view.h - 20.0;
        match scrollbar_press(&info, grab, track_x + 1.0, track_y).unwrap() {
            ScrollPress::Track { new_offset, grab_offset } => {
                assert!((grab_offset - thumb.h / 2.0).abs() < 0.01);
                assert!(new_offset > 0.0 && new_offset <= info.max());
            }
            other => panic!("expected Track press, got {other:?}"),
        }

        // Outside grab strip returns None.
        assert!(scrollbar_press(&info, grab, track_x - 30.0, thumb.y + 10.0).is_none());

        // RTL: physical pointer on mirrored left edge maps back into logical grab strip.
        let (dx, dy) = super::super::layout::client_to_dip((620.0 - (track_x + 2.0)) as i32, (thumb.y + 10.0) as i32, 1.0, 620.0, true);
        assert!(matches!(scrollbar_press(&info, grab, dx, dy), Some(ScrollPress::Thumb { .. })));
    }

    #[test]
    fn escape_transitions_follow_menu_search_all_apps_then_close() {
        assert_eq!(decide_escape(true, true, HomeMode::AllApps), HomeEscape::DismissContextMenu);
        assert_eq!(decide_escape(true, false, HomeMode::Pinned), HomeEscape::ClearSearch);
        assert_eq!(decide_escape(false, true, HomeMode::AllApps), HomeEscape::DismissContextMenu);
        assert_eq!(decide_escape(false, true, HomeMode::Pinned), HomeEscape::DismissContextMenu);
        assert_eq!(decide_escape(false, false, HomeMode::AllApps), HomeEscape::BackToPinned);
        assert_eq!(decide_escape(false, false, HomeMode::Pinned), HomeEscape::CloseMenu);
    }
}
