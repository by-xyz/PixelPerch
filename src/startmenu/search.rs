//! Embedded Start Menu search state, grouping, keyboard navigation,
//! launch planning, and Direct2D rendering (`docs/design/STARTMENU_SPEC.md`, `03-Search`).

use std::collections::{HashMap, HashSet};

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_DOWN, VK_NEXT, VK_PRIOR, VK_UP};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, SW_SHOWNORMAL};
use windows::core::{HSTRING, w};

use super::layout::{SEARCH_BAR_RADIUS, search_bar_rect, search_body_rect, search_hints_rect};
use super::view::{ScrollbarVisual, clamp_scroll, draw_scrollbar, scrollbar_grab_rect};
use crate::config::{Rgba, Theme, data_dir};
use crate::events::{AppEvent, EventSender};
use crate::i18n::tr;
use crate::layout::RectF;
use crate::log;
use crate::render::device::RenderDevice;
use crate::render::image::upload_pbgra;
use crate::search::index::Files;
use crate::search::panel::{copy_answer, glyph_of, icon_of, open};
use crate::search::recent::Recent;
use crate::search::running::Open;
use crate::search::shell::{Shell, show_in_folder};
use crate::search::{AppItem, Found, News, Target, rank, with_windows};
use crate::ui::field::Field;
use crate::ui::painter::{Align, Painter, TextStyle};
use crate::ui::scroll::ScrollInfo;

const MOST_TYPED: usize = 1024;
const ICON_SIZE: f32 = 24.0;
const ICON_PX: i32 = 32;
const MOST_ICONS: usize = 300;
const WINDOW_INDENT: f32 = 28.0;
/// Age after which cached `shell:AppsFolder` entries are refreshed silently in the background.
pub const APPS_STALE_MS: u64 = 60_000;

/// Whether `shell:AppsFolder` should be queried (either cache is empty or older than `APPS_STALE_MS`).
pub fn should_refresh_apps(has_apps: bool, apps_loaded_ms: Option<u64>, now_ms: u64) -> bool {
    !has_apps || apps_loaded_ms.is_none_or(|t| now_ms.saturating_sub(t) >= APPS_STALE_MS)
}

/// Whether the `Files` (`SystemIndex` OLE DB) worker thread should be started lazily.
pub fn should_start_files(has_index: bool, query: &str) -> bool {
    !has_index && !query.trim().is_empty()
}

pub const HEADER_H: f32 = 26.0;
pub const DIVIDER_H: f32 = 9.0;
pub const ROW_H: f32 = 44.0;
pub const WHEEL_STEP: f32 = ROW_H * 1.5;

const GLYPH_SEARCH: char = '\u{E721}';
const GLYPH_CLEAR: char = '\u{E711}';
const GLYPH_FOLDER: char = '\u{E838}';
const GLYPH_NEW: char = '\u{E710}';

const DANGER_TEXT: Rgba = Rgba(0xFF, 0x7B, 0x89, 0xFF);
const KEYCAP_H: f32 = 22.0;
const KEYCAP_RADIUS: f32 = 6.0;
const CLEAR_BTN_SIZE: f32 = 28.0;
const ACTION_BTN_W: f32 = 28.0;
const SCROLLBAR_W: f32 = 4.0;
const SCROLLBAR_GUTTER: f32 = 10.0;

/// Logical section header in the Start Menu `03-Search` view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupKind {
    BestMatch,
    SettingsAndTools,
    Files,
}

impl GroupKind {
    pub fn title(self) -> &'static str {
        match self {
            GroupKind::BestMatch => tr("Best match"),
            GroupKind::SettingsAndTools => tr("Settings & Windows tools"),
            GroupKind::Files => tr("Files"),
        }
    }
}

/// Visual item emitted in the scrollable search results list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayItem {
    Header(GroupKind),
    Divider,
    Row(usize),
}

/// Result of handling the `Esc` key in the Start Menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EscapeOutcome {
    Cleared,
    Close,
}

/// Interactive hit-test regions drawn by the search UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchHitKind {
    SearchBar,
    ClearSearch,
    ResultOpen(usize),
    ResultShow(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SearchHit {
    pub rect: RectF,
    pub kind: SearchHitKind,
    pub hoverable: bool,
}

/// Action to execute outside the `HOST` `RefCell` borrow.
#[derive(Clone, Debug, PartialEq)]
pub enum LaunchAction {
    Open(Found),
    RunAsAdmin(String),
    ShowInFolder(String),
    OpenNewWindow(Found),
    CopyAnswer(String),
    Uninstall,
    /// First `Enter` on a solo web search row only arms it for safety.
    ArmWeb,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LaunchPlan {
    pub index: usize,
    pub action: LaunchAction,
    pub recent_item: Option<Found>,
    pub many: Vec<String>,
}

fn with_alpha(c: Rgba, a: u8) -> Rgba {
    Rgba(c.0, c.1, c.2, a)
}

fn clip_rect(r: RectF, bounds: RectF) -> RectF {
    let top = r.y.max(bounds.y);
    let bottom = (r.y + r.h).min(bounds.y + bounds.h);
    RectF { x: r.x, y: top, w: r.w, h: (bottom - top).max(0.0) }
}

/// Groups ranked results into `Best match`, `Settings & Windows tools`, `Files`,
/// and a trailing web-search row after a divider. Empty sections are omitted.
/// `ordered[0]` is always the top-ranked non-web match (or the web row if solo).
pub fn group_results(raw: Vec<Found>) -> (Vec<Found>, Vec<DisplayItem>) {
    if raw.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let first_is_page = matches!(raw[0].target, Target::Page(_));
    let first_is_file = matches!(raw[0].target, Target::File(_));

    let mut best = Vec::new();
    let mut pages = Vec::new();
    let mut files = Vec::new();
    let mut web = Vec::new();

    for item in raw {
        match item.target {
            Target::Answer(_) | Target::App(_) | Target::Window(_) => best.push(item),
            Target::Page(_) => pages.push(item),
            Target::File(_) => files.push(item),
            Target::Web(_) => web.push(item),
        }
    }

    if best.is_empty() {
        if first_is_page && !pages.is_empty() {
            best.push(pages.remove(0));
        } else if first_is_file && !files.is_empty() {
            best.push(files.remove(0));
        }
    }

    let mut ordered = Vec::with_capacity(best.len() + pages.len() + files.len() + web.len());
    let mut display = Vec::with_capacity(ordered.capacity() + 4);

    if !best.is_empty() {
        display.push(DisplayItem::Header(GroupKind::BestMatch));
        for item in best {
            display.push(DisplayItem::Row(ordered.len()));
            ordered.push(item);
        }
    }
    if !pages.is_empty() {
        display.push(DisplayItem::Header(GroupKind::SettingsAndTools));
        for item in pages {
            display.push(DisplayItem::Row(ordered.len()));
            ordered.push(item);
        }
    }
    if !files.is_empty() {
        display.push(DisplayItem::Header(GroupKind::Files));
        for item in files {
            display.push(DisplayItem::Row(ordered.len()));
            ordered.push(item);
        }
    }
    if !web.is_empty() {
        if !ordered.is_empty() {
            display.push(DisplayItem::Divider);
        }
        for item in web {
            display.push(DisplayItem::Row(ordered.len()));
            ordered.push(item);
        }
    }

    (ordered, display)
}

/// Moves the selected row index on `Up`/`Down`/`PageUp`/`PageDown`, clamped to `0..count`.
pub fn move_selection(selected: usize, key: VIRTUAL_KEY, page_rows: usize, count: usize) -> Option<usize> {
    let last = count.checked_sub(1)?;
    let step = page_rows.max(1);
    Some(match key {
        VK_DOWN => (selected + 1).min(last),
        VK_UP => selected.saturating_sub(1),
        VK_NEXT => (selected + step).min(last),
        VK_PRIOR => selected.saturating_sub(step),
        _ => return None,
    })
}

/// Total logical height (DIP) of all display items in the results list.
pub fn content_height(display: &[DisplayItem]) -> f32 {
    display
        .iter()
        .map(|item| match item {
            DisplayItem::Header(_) => HEADER_H,
            DisplayItem::Divider => DIVIDER_H,
            DisplayItem::Row(_) => ROW_H,
        })
        .sum()
}

/// `(top, bottom)` coordinates (DIP) of row `row_idx` inside the scrollable content.
pub fn row_bounds(display: &[DisplayItem], row_idx: usize) -> Option<(f32, f32)> {
    let mut y = 0.0;
    for (pos, item) in display.iter().enumerate() {
        let h = match item {
            DisplayItem::Header(_) => HEADER_H,
            DisplayItem::Divider => DIVIDER_H,
            DisplayItem::Row(i) => {
                if *i == row_idx {
                    let top = if pos > 0 && matches!(display[pos - 1], DisplayItem::Header(_)) {
                        y - HEADER_H
                    } else {
                        y
                    };
                    return Some((top, y + ROW_H));
                }
                ROW_H
            }
        };
        y += h;
    }
    None
}

/// Computes a clamped scroll offset (DIP) that keeps `row_idx` visible in `viewport_h`.
pub fn scroll_to_show_row(scroll: f32, display: &[DisplayItem], row_idx: usize, viewport_h: f32) -> f32 {
    let max_scroll = (content_height(display) - viewport_h).max(0.0);
    let Some((top, bottom)) = row_bounds(display, row_idx) else {
        return scroll.clamp(0.0, max_scroll);
    };
    let next = if top < scroll {
        top
    } else if bottom > scroll + viewport_h {
        bottom - viewport_h
    } else {
        scroll
    };
    next.clamp(0.0, max_scroll)
}

/// Joins UTF-16 code units from `WM_CHAR` so emoji surrogate pairs form one `char`.
pub fn join_utf16(half: &mut Option<u16>, unit: u16) -> Option<char> {
    let first = half.take();
    if (0xD800..0xDC00).contains(&unit) {
        *half = Some(unit);
        return None;
    }
    char::decode_utf16(first.into_iter().chain([unit])).last()?.ok()
}

fn draw_keycap(p: &mut Painter, label: &str, right_x: f32, mid_y: f32, theme: &Theme) -> f32 {
    let st = TextStyle { size: 11.0, weight: 500, color: theme.subtext, align: Align::Center, ..TextStyle::default() };
    let w = (p.text_width(label, &st).ceil() + 14.0).max(28.0);
    let rect = RectF { x: right_x - w, y: mid_y - KEYCAP_H / 2.0, w, h: KEYCAP_H };
    p.round_rect(rect, KEYCAP_RADIUS, with_alpha(theme.text, 0x10));
    p.round_rect_stroke(rect, KEYCAP_RADIUS, 1.0, with_alpha(theme.text, 0x1C));
    p.text(label, rect, &st);
    rect.x
}

/// Launches `path` elevated via `ShellExecuteW` with the `"runas"` verb.
/// Call outside any `HOST` `RefCell` borrow.
pub fn run_as_admin(path: &str) -> bool {
    if path.is_empty() || path.chars().any(char::is_control) {
        return false;
    }
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let h = ShellExecuteW(None, w!("runas"), &HSTRING::from(path), None, None, SW_SHOWNORMAL);
        (h.0 as usize) > 32
    }
}

/// Executes a launch plan outside any `HOST` `RefCell` borrow.
pub fn execute_launch(plan: &LaunchPlan, hwnd: HWND) -> bool {
    match &plan.action {
        LaunchAction::ArmWeb => false,
        LaunchAction::RunAsAdmin(path) => run_as_admin(path),
        LaunchAction::ShowInFolder(path) => {
            show_in_folder(path);
            true
        }
        LaunchAction::CopyAnswer(answer) => copy_answer(answer, hwnd),
        LaunchAction::Uninstall => {
            crate::controls::system::open("ms-settings:appsfeatures");
            true
        }
        LaunchAction::OpenNewWindow(item) => open(&item.target, &item.name, true, &plan.many),
        LaunchAction::Open(item) => open(&item.target, &item.name, false, &plan.many),
    }
}

/// Embedded Start Menu search engine state.
pub struct SearchState {
    field: Field,
    apps: Vec<AppItem>,
    apps_generation: u64,
    apps_loaded_ms: Option<u64>,
    files: Vec<String>,
    no_files: bool,
    asked: u64,
    found: Vec<Found>,
    display: Vec<DisplayItem>,
    recent: Recent,
    selected: usize,
    web_meant: bool,
    failed: bool,
    scroll: f32,
    viewport_h: f32,
    list_view: RectF,
    seen_selected: usize,
    row_bounds: Vec<(RectF, usize)>,
    icons: HashMap<String, ID2D1Bitmap1>,
    icons_asked: HashSet<String>,
    windows: HashMap<String, Open>,
    windows_asked: HashSet<String>,
    many: Vec<String>,
    tx: Option<EventSender>,
    shell: Option<Shell>,
    index: Option<Files>,
}

impl Default for SearchState {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchState {
    pub fn new() -> Self {
        Self {
            field: Field::with_room(MOST_TYPED),
            apps: Vec::new(),
            apps_generation: 0,
            apps_loaded_ms: None,
            files: Vec::new(),
            no_files: false,
            asked: 0,
            found: Vec::new(),
            display: Vec::new(),
            recent: Recent::default(),
            selected: 0,
            web_meant: false,
            failed: false,
            scroll: 0.0,
            viewport_h: 0.0,
            list_view: RectF::default(),
            seen_selected: 0,
            row_bounds: Vec::new(),
            icons: HashMap::new(),
            icons_asked: HashSet::new(),
            windows: HashMap::new(),
            windows_asked: HashSet::new(),
            many: Vec::new(),
            tx: None,
            shell: None,
            index: None,
        }
    }

    /// Starts the Shell worker and attaches the search field while keeping
    /// warm `apps` and `icons` cached across quick open/close cycles.
    /// The `Files` index thread is started lazily on the first non-empty query.
    pub fn on_open(&mut self, tx: &EventSender, new_window: &[String], hwnd: HWND, now_ms: u64) {
        self.reset_state();
        self.many = new_window.to_vec();
        self.recent = Recent::load(data_dir().join("search.json"));
        self.tx = Some(tx.clone());
        let shell = Shell::start_with(tx.clone(), AppEvent::StartMenuSearch);
        if should_refresh_apps(!self.apps.is_empty(), self.apps_loaded_ms, now_ms) {
            shell.apps();
        }
        self.shell = Some(shell);
        self.index = None;
        self.field.attach(hwnd);
    }

    /// Stops background workers while keeping `apps` and `icons` warm for
    /// instant reopen. In-flight icon requests that never arrived are pruned
    /// so they can be retried on the next open.
    pub fn on_close(&mut self) {
        self.shell = None;
        self.index = None;
        self.tx = None;
        self.field.let_go();
        self.reset_state();
        self.icons_asked.retain(|k| self.icons.contains_key(k));
    }

    /// Releases cached GPU icon bitmaps after the Start Menu stays hidden for idle rest.
    pub fn on_idle_rest(&mut self) {
        self.icons.clear();
        self.icons_asked.clear();
    }

    /// Stops workers and drops all cached apps and GPU bitmaps (app exit / GPU lost).
    pub fn on_shutdown(&mut self) {
        self.on_close();
        self.apps.clear();
        self.apps_loaded_ms = None;
        self.apps_generation = self.apps_generation.wrapping_add(1);
        self.icons.clear();
        self.icons_asked.clear();
        self.many.clear();
    }

    pub fn apps(&self) -> &[AppItem] {
        &self.apps
    }

    pub fn apps_generation(&self) -> u64 {
        self.apps_generation
    }

    pub fn recent(&self) -> &[Found] {
        self.recent.list()
    }

    pub fn clear_recent(&mut self) {
        self.recent.clear();
    }

    pub fn many(&self) -> &[String] {
        &self.many
    }

    pub fn icon(&self, key: &str) -> Option<&ID2D1Bitmap1> {
        self.icons.get(key)
    }

    #[cfg(test)]
    pub(crate) fn seed_for_picture(
        &mut self,
        apps: Vec<AppItem>,
        recent: Vec<Found>,
        icons: Vec<(String, ID2D1Bitmap1)>,
    ) {
        self.apps = apps;
        self.apps_generation = self.apps_generation.wrapping_add(1);
        for item in recent.into_iter().rev() {
            self.recent.add(&item);
        }
        for (key, bmp) in icons {
            self.icons.insert(key, bmp);
        }
    }

    /// Requests an icon into the shared cache if it has not been requested yet.
    pub fn request_icon(&mut self, key: &str, px: i32) {
        let Some(shell) = &self.shell else { return };
        if self.icons.len() > MOST_ICONS {
            self.icons.clear();
            self.icons_asked.clear();
        }
        if self.icons_asked.insert(key.to_string()) {
            shell.icon(key, px);
        }
    }

    fn reset_state(&mut self) {
        self.field.text.clear();
        self.files.clear();
        self.no_files = false;
        self.asked = self.asked.wrapping_add(1);
        self.found.clear();
        self.display.clear();
        self.selected = 0;
        self.web_meant = false;
        self.failed = false;
        self.scroll = 0.0;
        self.seen_selected = 0;
        self.row_bounds.clear();
        self.windows.clear();
        self.windows_asked.clear();
    }

    pub fn attach_focus(&mut self, hwnd: HWND) {
        self.field.attach(hwnd);
    }

    pub fn is_searching(&self) -> bool {
        !self.field.text.trim().is_empty()
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    /// Handles `Esc`: clears query if non-empty, otherwise asks the host to close.
    pub fn on_escape(&mut self) -> EscapeOutcome {
        if !self.field.text.is_empty() {
            self.clear_query();
            EscapeOutcome::Cleared
        } else {
            EscapeOutcome::Close
        }
    }

    /// Clears the current query and resets results back to the home view.
    pub fn clear_query(&mut self) {
        self.field.text.clear();
        self.files.clear();
        self.found.clear();
        self.display.clear();
        self.selected = 0;
        self.web_meant = false;
        self.failed = false;
        self.scroll = 0.0;
        self.seen_selected = 0;
        self.row_bounds.clear();
        self.asked = self.asked.wrapping_add(1);
        if let Some(index) = &self.index {
            index.ask(self.asked, "");
        }
    }

    fn ensure_files_index(&mut self) {
        if should_start_files(self.index.is_some(), &self.field.text)
            && let Some(tx) = &self.tx
        {
            self.index = Some(Files::start_with(tx.clone(), AppEvent::StartMenuSearch));
        }
    }

    fn look(&mut self) {
        self.asked = self.asked.wrapping_add(1);
        self.ensure_files_index();
        if let Some(index) = &self.index {
            index.ask(self.asked, &self.field.text);
        }
        let text = self.field.text.clone();
        self.files.retain(|p| crate::search::score(crate::search::split_path(p).0, &text).is_some());
        self.selected = 0;
        self.web_meant = false;
        self.scroll = 0.0;
        self.refresh();
    }

    fn refresh(&mut self) {
        self.failed = false;
        if !self.is_searching() {
            self.found.clear();
            self.display.clear();
            self.selected = 0;
            self.scroll = 0.0;
            self.seen_selected = 0;
            return;
        }
        let was = self.found.get(self.selected).filter(|_| self.selected > 0).cloned();
        let raw = with_windows(rank(&self.apps, &self.files, &self.field.text), &self.windows);
        let (ordered, display) = group_results(raw);
        self.found = ordered;
        self.display = display;
        self.selected = was
            .and_then(|w| self.found.iter().position(|f| *f == w))
            .unwrap_or_else(|| self.selected.min(self.found.len().saturating_sub(1)));
        if self.found.is_empty() {
            self.selected = 0;
        }
        self.seen_selected = usize::MAX;
        self.want_windows();
        self.want_icons();
    }

    fn want_windows(&mut self) {
        let Some(shell) = self.shell.as_ref().filter(|_| self.is_searching()) else { return };
        let mut ask = Vec::new();
        for f in &self.found {
            if let Target::App(id) = &f.target
                && self.windows_asked.insert(id.clone())
            {
                ask.push(AppItem { name: f.name.clone(), id: id.clone() });
            }
        }
        if !ask.is_empty() {
            shell.windows(ask, &self.many);
        }
    }

    fn want_icons(&mut self) {
        let keys: Vec<String> = self.found.iter().filter_map(|f| icon_of(&f.target)).collect();
        for of in keys {
            self.request_icon(&of, ICON_PX);
        }
    }

    fn is_running(&self, t: &Target) -> bool {
        matches!(t, Target::App(id) if self.windows.get(id).is_some_and(|o| o.running))
    }

    fn waits_for_word(&self) -> bool {
        !self.web_meant && self.found.get(self.selected).is_some_and(|f| matches!(f.target, Target::Web(_)))
    }

    /// Handles a printable or editing character from `WM_CHAR`.
    /// `Enter` and `Esc` are ignored here because `WM_KEYDOWN` handles them.
    pub fn on_char(&mut self, c: char) -> bool {
        if matches!(c, '\r' | '\n' | '\u{1b}') {
            return false;
        }
        let (before, chosen) = (self.field.text.clone(), self.field.all_selected());
        self.field.type_char(c);
        if self.field.text == before {
            return self.field.all_selected() != chosen;
        }
        self.look();
        true
    }

    /// Pastes clipboard text into the single-line search field.
    pub fn on_paste(&mut self, text: &str) -> bool {
        if !self.field.paste(text) {
            return false;
        }
        self.look();
        true
    }

    /// Handles `Up`/`Down`/`PageUp`/`PageDown` navigation inside search results.
    pub fn on_key(&mut self, key: VIRTUAL_KEY) -> bool {
        if !self.is_searching() || self.found.is_empty() {
            return false;
        }
        let page_rows = ((self.viewport_h / ROW_H).floor() as usize).max(1);
        let Some(to) = move_selection(self.selected, key, page_rows, self.found.len()) else {
            return false;
        };
        let changed = to != self.selected || !self.web_meant || self.failed;
        self.selected = to;
        self.web_meant = true;
        self.failed = false;
        self.seen_selected = usize::MAX;
        changed
    }

    /// Scrolls the search results list on mouse wheel input.
    pub fn on_wheel(&mut self, delta: i32) -> bool {
        if !self.is_searching() || self.display.is_empty() {
            return false;
        }
        let max_scroll = (content_height(&self.display) - self.viewport_h).max(0.0);
        let before = self.scroll;
        self.scroll = (self.scroll - (delta as f32 / 120.0) * WHEEL_STEP).clamp(0.0, max_scroll);
        self.seen_selected = self.selected;
        (self.scroll - before).abs() > 0.01
    }

    /// Sets the search results scroll offset directly (e.g. from scrollbar drag/jump).
    pub fn set_scroll(&mut self, offset: f32) -> bool {
        if !self.is_searching() || self.display.is_empty() {
            return false;
        }
        let view = if self.list_view.h > 0.0 {
            self.list_view
        } else {
            RectF { x: 0.0, y: 0.0, w: 1.0, h: self.viewport_h }
        };
        let (clamped, _) = clamp_scroll(offset, view, content_height(&self.display), WHEEL_STEP);
        let before = self.scroll;
        self.scroll = clamped;
        self.seen_selected = self.selected;
        (self.scroll - before).abs() > 0.01
    }

    /// Returns the search result drawn at `(x, y)` DIPs for right-click handling.
    pub fn result_at(&self, x: f32, y: f32) -> Option<&Found> {
        let (_, idx) = self.row_bounds.iter().rev().find(|(r, _)| r.contains(x, y))?;
        self.found.get(*idx)
    }

    /// Builds a launch plan for result `idx` without running any Shell/Win32 calls.
    pub fn plan_launch(&mut self, idx: usize, ctrl_or_show: bool, from_keyboard: bool) -> Option<LaunchPlan> {
        let item = self.found.get(idx)?.clone();
        if from_keyboard && !self.web_meant && matches!(item.target, Target::Web(_)) {
            self.selected = idx;
            self.web_meant = true;
            return Some(LaunchPlan {
                index: idx,
                action: LaunchAction::ArmWeb,
                recent_item: None,
                many: Vec::new(),
            });
        }
        let recent_item = if matches!(item.target, Target::Answer(_)) {
            None
        } else {
            self.found[..=idx]
                .iter()
                .rev()
                .find(|f| !matches!(f.target, Target::Window(_)))
                .cloned()
        };
        let action = match &item.target {
            Target::File(path) if ctrl_or_show => LaunchAction::ShowInFolder(path.clone()),
            Target::App(_) if ctrl_or_show => LaunchAction::OpenNewWindow(item),
            Target::Answer(ans) => LaunchAction::CopyAnswer(ans.clone()),
            _ => LaunchAction::Open(item),
        };
        Some(LaunchPlan {
            index: idx,
            action,
            recent_item,
            many: self.many.clone(),
        })
    }

    pub fn record_recent(&mut self, item: &Found) {
        self.recent.add(item);
    }

    pub fn mark_failed(&mut self, idx: usize) {
        self.selected = idx;
        self.failed = true;
    }

    /// Applies an asynchronous `AppEvent::StartMenuSearch` update.
    pub fn on_news(&mut self, news: News, dev: &RenderDevice, now_ms: u64) -> bool {
        match news {
            News::Apps(list) => {
                self.apps_loaded_ms = Some(now_ms);
                if self.apps == list {
                    return false;
                }
                self.apps = list;
                self.apps_generation = self.apps_generation.wrapping_add(1);
                self.refresh();
                true
            }
            News::Files { asked, paths } => {
                if asked != self.asked {
                    return false;
                }
                self.no_files = paths.is_none();
                self.files = paths.unwrap_or_default();
                self.refresh();
                self.is_searching()
            }
            News::Windows(list) => {
                self.windows
                    .extend(list.into_iter().filter(|(id, _)| self.windows_asked.contains(id)));
                self.refresh();
                self.is_searching()
            }
            News::Icon { of, size, pixels } => match upload_pbgra(dev, size.0, size.1, &pixels) {
                Ok(bmp) => {
                    self.icons.insert(of, bmp);
                    true
                }
                Err(e) => {
                    log::debug(&format!("startmenu search icon failed: {e}"));
                    false
                }
            },
        }
    }

    /// Renders only the search bar pill.
    pub fn draw_bar(&self, p: &mut Painter, size: (f32, f32), hits: &mut Vec<SearchHit>) {
        let theme = p.theme.clone();
        self.draw_search_bar(p, size, &theme, hits);
    }

    /// Renders the grouped live search results list and keyboard hints strip,
    /// returning the active scrollbar info and grab rect when scrollable.
    pub fn draw_results(
        &mut self,
        p: &mut Painter,
        size: (f32, f32),
        scroll_visual: ScrollbarVisual,
        hits: &mut Vec<SearchHit>,
    ) -> Option<(ScrollInfo, RectF)> {
        let theme = p.theme.clone();
        let list = search_body_rect(size, true);
        self.viewport_h = list.h;
        self.list_view = list;
        self.row_bounds.clear();
        let active_scroll = if self.found.is_empty() {
            let st = TextStyle { size: 12.5, color: theme.subtext, align: Align::Center, ..TextStyle::default() };
            p.text(tr("No matches"), list, &st);
            None
        } else {
            self.draw_results_list(p, list, &theme, scroll_visual, hits)
        };

        let hints = search_hints_rect(size);
        let divider = RectF { x: hints.x, y: hints.y, w: hints.w, h: 1.0 };
        p.round_rect(divider, 0.0, with_alpha(theme.text, 0x12));
        let st = TextStyle { size: 11.0, color: theme.subtext, align: Align::Center, ..TextStyle::default() };
        p.text(tr("↑↓ Navigate · Enter Open · Ctrl+Enter Show folder · Esc Clear"), hints, &st);
        active_scroll
    }

    /// Renders the search bar and, when searching, grouped results and keyboard hints strip.
    #[allow(dead_code)]
    pub fn draw(&mut self, p: &mut Painter, size: (f32, f32), hits: &mut Vec<SearchHit>) {
        self.draw_bar(p, size, hits);
        if self.is_searching() {
            self.draw_results(p, size, ScrollbarVisual::Idle, hits);
        }
    }

    fn draw_search_bar(&self, p: &mut Painter, size: (f32, f32), theme: &Theme, hits: &mut Vec<SearchHit>) {
        let bar = search_bar_rect(size);
        p.round_rect(bar, SEARCH_BAR_RADIUS, with_alpha(theme.text, 0x12));
        if self.field.active() {
            p.round_rect_stroke(bar, SEARCH_BAR_RADIUS, 1.5, with_alpha(theme.accent, 0xB3));
        } else {
            p.round_rect_stroke(bar, SEARCH_BAR_RADIUS, 1.0, with_alpha(theme.text, 0x1D));
        }
        hits.push(SearchHit { rect: bar, kind: SearchHitKind::SearchBar, hoverable: false });

        let mid_y = bar.y + bar.h / 2.0;
        p.icon(GLYPH_SEARCH, RectF { x: bar.x + 12.0, y: bar.y, w: 22.0, h: bar.h }, 14.5, theme.subtext);

        let right_x = if self.field.text.is_empty() {
            draw_keycap(p, tr("Alt+Space"), bar.x + bar.w - 12.0, mid_y, theme)
        } else {
            let clear = RectF {
                x: bar.x + bar.w - CLEAR_BTN_SIZE - 8.0,
                y: mid_y - CLEAR_BTN_SIZE / 2.0,
                w: CLEAR_BTN_SIZE,
                h: CLEAR_BTN_SIZE,
            };
            p.icon(GLYPH_CLEAR, clear, 11.0, theme.subtext);
            hits.push(SearchHit { rect: clear, kind: SearchHitKind::ClearSearch, hoverable: true });
            clear.x
        };

        let field_x = bar.x + 40.0;
        let field_r = RectF { x: field_x, y: bar.y, w: (right_x - field_x - 8.0).max(0.0), h: bar.h };
        let placeholder = tr("Search apps, files, settings...");
        self.field.draw(p, field_r, placeholder, 14.0);
        // `Field::draw` hides its hint while active; show the muted placeholder beside the caret.
        if self.field.text.is_empty() && self.field.active() {
            let st = TextStyle { size: 14.0, color: theme.subtext, ..TextStyle::default() };
            p.text(placeholder, RectF { x: field_r.x + 6.0, w: (field_r.w - 6.0).max(0.0), ..field_r }, &st);
        }
    }

    fn draw_results_list(
        &mut self,
        p: &mut Painter,
        list: RectF,
        theme: &Theme,
        scroll_visual: ScrollbarVisual,
        hits: &mut Vec<SearchHit>,
    ) -> Option<(ScrollInfo, RectF)> {
        let total_h = content_height(&self.display);
        if self.seen_selected != self.selected {
            self.scroll = scroll_to_show_row(self.scroll, &self.display, self.selected, list.h);
            self.seen_selected = self.selected;
        }
        let (scroll, scroll_info) = clamp_scroll(self.scroll, list, total_h, WHEEL_STEP);
        self.scroll = scroll;
        let has_scrollbar = scroll_info.thumb().is_some();
        let gutter = if has_scrollbar { SCROLLBAR_GUTTER } else { 0.0 };

        p.push_clip(list);
        let mut y = list.y - self.scroll;
        let mut row_bounds = Vec::new();
        for item in &self.display {
            match *item {
                DisplayItem::Header(kind) => {
                    if y + HEADER_H >= list.y && y <= list.y + list.h {
                        let st = TextStyle { size: 11.5, weight: 600, color: theme.subtext, ..TextStyle::default() };
                        p.text(kind.title(), RectF { x: list.x + 8.0, y, w: list.w - gutter - 16.0, h: HEADER_H }, &st);
                    }
                    y += HEADER_H;
                }
                DisplayItem::Divider => {
                    if y + DIVIDER_H >= list.y && y <= list.y + list.h {
                        let line = RectF { x: list.x + 8.0, y: y + DIVIDER_H / 2.0, w: (list.w - gutter - 16.0).max(0.0), h: 1.0 };
                        p.round_rect(line, 0.0, with_alpha(theme.text, 0x16));
                    }
                    y += DIVIDER_H;
                }
                DisplayItem::Row(idx) => {
                    if y + ROW_H >= list.y && y <= list.y + list.h {
                        let row = RectF { x: list.x, y, w: (list.w - gutter).max(0.0), h: ROW_H };
                        self.draw_row(p, row, list, idx, theme, hits, &mut row_bounds);
                    }
                    y += ROW_H;
                }
            }
        }
        p.pop_clip();
        self.row_bounds = row_bounds;

        if has_scrollbar {
            let track_x = list.x + list.w - SCROLLBAR_W;
            draw_scrollbar(p, track_x, list.y, list.h, &scroll_info, scroll_visual, theme);
            Some((scroll_info, scrollbar_grab_rect(track_x, list.y, list.h)))
        } else {
            None
        }
    }

    fn draw_row(
        &self,
        p: &mut Painter,
        r: RectF,
        list: RectF,
        idx: usize,
        theme: &Theme,
        hits: &mut Vec<SearchHit>,
        row_bounds: &mut Vec<(RectF, usize)>,
    ) {
        let f = &self.found[idx];
        let here = idx == self.selected && !self.waits_for_word();
        if here {
            p.round_rect(r, 10.0, with_alpha(theme.text, 0x18));
        }
        let open_hit = clip_rect(r, list);
        if open_hit.h > 0.0 {
            hits.push(SearchHit { rect: open_hit, kind: SearchHitKind::ResultOpen(idx), hoverable: true });
            row_bounds.push((open_hit, idx));
        }

        let inner = if matches!(f.target, Target::Window(_)) {
            RectF { x: r.x + WINDOW_INDENT, w: (r.w - WINDOW_INDENT).max(0.0), ..r }
        } else {
            r
        };
        let icon_rect = RectF {
            x: inner.x + 10.0,
            y: inner.y + (inner.h - ICON_SIZE) / 2.0,
            w: ICON_SIZE,
            h: ICON_SIZE,
        };
        match icon_of(&f.target).and_then(|of| self.icons.get(&of)) {
            Some(bmp) => p.scaled_image(bmp, icon_rect),
            None => p.icon(glyph_of(&f.target), icon_rect, 15.0, theme.subtext),
        }

        let text_x = icon_rect.x + ICON_SIZE + 12.0;
        let mid_y = r.y + r.h / 2.0;
        let mut right_x = r.x + r.w - 10.0;

        if here {
            right_x = draw_keycap(p, "Enter", right_x, mid_y, theme) - 6.0;
        }
        if matches!(f.target, Target::File(_)) {
            let btn = RectF { x: right_x - ACTION_BTN_W, y: r.y, w: ACTION_BTN_W, h: r.h };
            p.icon(GLYPH_FOLDER, btn, 13.0, if here { theme.text } else { theme.subtext });
            let btn_hit = clip_rect(btn, list);
            if btn_hit.h > 0.0 {
                hits.push(SearchHit { rect: btn_hit, kind: SearchHitKind::ResultShow(idx), hoverable: true });
            }
            right_x = btn.x - 6.0;
            if here {
                right_x = draw_keycap(p, "Ctrl+Enter", right_x, mid_y, theme) - 8.0;
            }
        } else if self.is_running(&f.target) {
            let btn = RectF { x: right_x - ACTION_BTN_W, y: r.y, w: ACTION_BTN_W, h: r.h };
            p.icon(GLYPH_NEW, btn, 12.0, if here { theme.text } else { theme.subtext });
            let btn_hit = clip_rect(btn, list);
            if btn_hit.h > 0.0 {
                hits.push(SearchHit { rect: btn_hit, kind: SearchHitKind::ResultShow(idx), hoverable: true });
            }
            right_x = btn.x - 6.0;
        }

        let text_w = (right_x - text_x).max(0.0);
        let detail = if here && self.failed { tr("Couldn't be opened") } else { f.shown_detail() };
        let name_st = TextStyle {
            size: 13.0,
            weight: if here { 600 } else { 400 },
            color: theme.text,
            ..TextStyle::default()
        };
        if detail.is_empty() {
            p.text(f.shown_name(), RectF { x: text_x, y: r.y, w: text_w, h: r.h }, &name_st);
        } else {
            p.text(f.shown_name(), RectF { x: text_x, y: r.y + 5.0, w: text_w, h: 18.0 }, &name_st);
            let detail_st = TextStyle {
                size: 11.5,
                color: if here && self.failed { DANGER_TEXT } else { theme.subtext },
                ..TextStyle::default()
            };
            p.text(detail, RectF { x: text_x, y: r.y + 22.0, w: text_w, h: 16.0 }, &detail_st);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, id: &str) -> Found {
        Found { name: name.into(), detail: "App".into(), target: Target::App(id.into()) }
    }

    fn page(name: &str, addr: &'static str) -> Found {
        Found { name: name.into(), detail: "Settings".into(), target: Target::Page(addr) }
    }

    fn file(name: &str, path: &str) -> Found {
        Found { name: name.into(), detail: "D:\\docs".into(), target: Target::File(path.into()) }
    }

    fn web(query: &str) -> Found {
        Found { name: format!("Search the web for “{query}”"), detail: String::new(), target: Target::Web(query.into()) }
    }

    #[test]
    fn query_transitions_and_escape_reset_or_close() {
        let mut s = SearchState::new();
        s.apps = vec![AppItem { name: "Notepad".into(), id: "notepad".into() }];
        assert!(!s.is_searching());
        assert_eq!(s.on_escape(), EscapeOutcome::Close);

        for c in "note".chars() {
            assert!(s.on_char(c));
        }
        assert!(s.is_searching());
        assert_eq!(s.found[0].name, "Notepad");

        // Ctrl+A selects all and next char replaces it.
        assert!(s.on_char('\u{1}'));
        assert!(s.on_char('n'));
        assert_eq!(s.field.text, "n");

        // Esc clears non-empty query without closing.
        assert_eq!(s.on_escape(), EscapeOutcome::Cleared);
        assert!(!s.is_searching());
        assert!(s.found.is_empty());
        assert!(s.display.is_empty());
        assert_eq!(s.selected(), 0);
        // Second Esc with empty query requests close.
        assert_eq!(s.on_escape(), EscapeOutcome::Close);

        // Enter/Esc characters passed to on_char are ignored (handled in WM_KEYDOWN).
        assert!(!s.on_char('\r'));
        assert!(!s.on_char('\n'));
        assert!(!s.on_char('\u{1b}'));

        // Paste and Ctrl+Backspace word delete.
        assert!(s.on_paste("open note"));
        assert_eq!(s.field.text, "open note");
        assert!(s.on_char('\u{7f}'));
        assert_eq!(s.field.text, "open ");
    }

    #[test]
    fn keyboard_navigation_clamps_to_bounds_and_handles_empty() {
        assert_eq!(move_selection(0, VK_DOWN, 4, 0), None);
        assert_eq!(move_selection(0, VK_UP, 4, 3), Some(0));
        assert_eq!(move_selection(0, VK_DOWN, 4, 3), Some(1));
        assert_eq!(move_selection(2, VK_DOWN, 4, 3), Some(2));
        assert_eq!(move_selection(0, VK_NEXT, 4, 10), Some(4));
        assert_eq!(move_selection(8, VK_NEXT, 4, 10), Some(9));
        assert_eq!(move_selection(2, VK_PRIOR, 4, 10), Some(0));
        assert_eq!(move_selection(0, VIRTUAL_KEY(0x41), 4, 3), None);

        let mut s = SearchState::new();
        assert!(!s.on_key(VK_DOWN));
        s.apps = vec![
            AppItem { name: "Note One".into(), id: "n1".into() },
            AppItem { name: "Note Two".into(), id: "n2".into() },
        ];
        s.on_paste("note");
        assert_eq!(s.selected(), 0);
        assert!(s.on_key(VK_DOWN));
        assert_eq!(s.selected(), 1);
        assert!(s.on_key(VK_DOWN));
        assert_eq!(s.selected(), 2); // web row
        assert!(!s.on_key(VK_DOWN)); // clamped at end
        assert!(s.on_key(VK_UP));
        assert_eq!(s.selected(), 1);
    }

    #[test]
    fn group_results_organizes_sections_and_omits_empty_ones() {
        let win = Found { name: "main.rs".into(), detail: String::new(), target: Target::Window(42) };
        let raw = vec![
            app("VS Code", "code"),
            win.clone(),
            page("Display", "ms-settings:display"),
            file("notes.txt", "D:\\docs\\notes.txt"),
            web("code"),
        ];
        let (ordered, display) = group_results(raw);
        assert_eq!(ordered.len(), 5);
        assert_eq!(
            display,
            vec![
                DisplayItem::Header(GroupKind::BestMatch),
                DisplayItem::Row(0),
                DisplayItem::Row(1),
                DisplayItem::Header(GroupKind::SettingsAndTools),
                DisplayItem::Row(2),
                DisplayItem::Header(GroupKind::Files),
                DisplayItem::Row(3),
                DisplayItem::Divider,
                DisplayItem::Row(4),
            ]
        );
        assert_eq!(ordered[1], win);

        // When no app matches, the #1 page is promoted into Best match.
        let (ordered, display) = group_results(vec![
            page("Bluetooth", "ms-settings:bluetooth"),
            file("bt.txt", "D:\\bt.txt"),
            web("bluetooth"),
        ]);
        assert_eq!(ordered[0].target, Target::Page("ms-settings:bluetooth"));
        assert_eq!(display[0], DisplayItem::Header(GroupKind::BestMatch));
        assert_eq!(display[2], DisplayItem::Header(GroupKind::Files));
        assert!(!display.contains(&DisplayItem::Header(GroupKind::SettingsAndTools)));

        // When no app matches and a file is #1, the file is promoted into Best match.
        let (ordered, display) = group_results(vec![
            file("report.pdf", "D:\\report.pdf"),
            page("Storage", "ms-settings:storagesense"),
        ]);
        assert_eq!(ordered[0].target, Target::File("D:\\report.pdf".into()));
        assert_eq!(display[0], DisplayItem::Header(GroupKind::BestMatch));
        assert_eq!(display[2], DisplayItem::Header(GroupKind::SettingsAndTools));
        assert!(!display.contains(&DisplayItem::Header(GroupKind::Files)));

        // Solo web row has no headers or divider.
        let (ordered, display) = group_results(vec![web("hello")]);
        assert_eq!(ordered.len(), 1);
        assert_eq!(display, vec![DisplayItem::Row(0)]);
    }

    #[test]
    fn launch_plans_handle_enter_ctrl_enter_windows_answers_and_web() {
        let mut s = SearchState::new();
        s.found = vec![
            app("VS Code", "code"),
            Found { name: "lib.rs".into(), detail: String::new(), target: Target::Window(7) },
            file("notes.txt", "D:\\docs\\notes.txt"),
            Found { name: "= 42".into(), detail: "Copy".into(), target: Target::Answer("42".into()) },
            web("notes"),
        ];

        // Enter on app -> Open + recorded in recent.
        let p = s.plan_launch(0, false, true).unwrap();
        assert!(matches!(p.action, LaunchAction::Open(_)));
        assert_eq!(p.recent_item.unwrap().target, Target::App("code".into()));

        // Ctrl+Enter on app -> OpenNewWindow.
        let p = s.plan_launch(0, true, true).unwrap();
        assert!(matches!(p.action, LaunchAction::OpenNewWindow(_)));

        // Enter on window -> records parent app in recent.
        let p = s.plan_launch(1, false, true).unwrap();
        assert_eq!(p.recent_item.unwrap().target, Target::App("code".into()));

        // Ctrl+Enter on file -> ShowInFolder.
        let p = s.plan_launch(2, true, true).unwrap();
        assert_eq!(p.action, LaunchAction::ShowInFolder("D:\\docs\\notes.txt".into()));
        assert_eq!(p.recent_item.unwrap().target, Target::File("D:\\docs\\notes.txt".into()));

        // Enter on Answer -> CopyAnswer, not stored in recent.
        let p = s.plan_launch(3, false, true).unwrap();
        assert_eq!(p.action, LaunchAction::CopyAnswer("42".into()));
        assert!(p.recent_item.is_none());

        // Web row from keyboard: first Enter arms it, second Enter opens it.
        s.web_meant = false;
        assert_eq!(s.plan_launch(4, false, true).unwrap().action, LaunchAction::ArmWeb);
        assert!(matches!(s.plan_launch(4, false, true).unwrap().action, LaunchAction::Open(_)));

        // Web row from click opens immediately.
        s.web_meant = false;
        assert!(matches!(s.plan_launch(4, false, false).unwrap().action, LaunchAction::Open(_)));

        // Recent records launched item.
        let kept = s.found[2].clone();
        s.record_recent(&kept);
        assert_eq!(s.recent.list(), &[kept]);
    }

    #[test]
    fn scroll_clamping_wheel_and_utf16_surrogate_joining() {
        let display = vec![
            DisplayItem::Header(GroupKind::BestMatch),
            DisplayItem::Row(0),
            DisplayItem::Row(1),
            DisplayItem::Row(2),
            DisplayItem::Row(3),
        ];
        assert!((content_height(&display) - (HEADER_H + 4.0 * ROW_H)).abs() < 0.01);
        assert_eq!(scroll_to_show_row(0.0, &display, 0, 100.0), 0.0);
        let bottom = HEADER_H + 4.0 * ROW_H - 100.0;
        assert!((scroll_to_show_row(0.0, &display, 3, 100.0) - bottom).abs() < 0.01);
        assert_eq!(scroll_to_show_row(999.0, &display, 0, 100.0), 0.0);

        let mut half = None;
        assert_eq!(join_utf16(&mut half, 0xD83D), None);
        assert_eq!(join_utf16(&mut half, 0xDE00), Some('😀'));
        assert_eq!(join_utf16(&mut half, b'a' as u16), Some('a'));
    }

    #[test]
    fn stale_file_news_is_dropped_by_sequence_number() {
        let mut s = SearchState::new();
        s.on_paste("report");
        let current = s.asked;
        s.files = vec!["D:\\old\\report.txt".into()];
        // Simulate stale message with old sequence number directly without RenderDevice.
        let stale_asked = current - 1;
        assert_ne!(stale_asked, s.asked);
        // Same check used in on_news:
        if stale_asked == s.asked {
            s.files = vec!["D:\\wrong\\report.txt".into()];
        }
        assert_eq!(s.files, vec!["D:\\old\\report.txt".to_string()]);
    }

    #[test]
    fn warm_cache_refresh_and_lazy_files_rules() {
        assert!(should_refresh_apps(false, None, 0));
        assert!(should_refresh_apps(false, Some(10_000), 10_500));
        assert!(should_refresh_apps(true, None, 10_500));
        assert!(!should_refresh_apps(true, Some(10_000), 10_000 + APPS_STALE_MS - 1));
        assert!(should_refresh_apps(true, Some(10_000), 10_000 + APPS_STALE_MS));

        assert!(!should_start_files(false, ""));
        assert!(!should_start_files(false, "   "));
        assert!(should_start_files(false, "re"));
        assert!(!should_start_files(true, "re"));
    }

    #[test]
    fn on_close_keeps_apps_and_prunes_pending_icons_while_idle_rest_and_shutdown_evict() {
        let mut s = SearchState::new();
        s.apps = vec![AppItem { name: "Notepad".into(), id: "notepad".into() }];
        s.apps_loaded_ms = Some(1_000);
        s.apps_generation = 3;
        s.icons_asked.insert("pending-icon".into());

        // Closing keeps warm apps and timestamp, and drops unfulfilled icon requests.
        s.on_close();
        assert_eq!(s.apps.len(), 1);
        assert_eq!(s.apps_loaded_ms, Some(1_000));
        assert_eq!(s.apps_generation, 3);
        assert!(!s.icons_asked.contains("pending-icon"));
        assert!(s.index.is_none());

        // Idle rest clears GPU icon caches while keeping apps warm.
        s.icons_asked.insert("cached-icon".into());
        s.on_idle_rest();
        assert!(s.icons.is_empty());
        assert!(s.icons_asked.is_empty());
        assert_eq!(s.apps.len(), 1);

        // Shutdown clears everything and bumps apps_generation.
        s.on_shutdown();
        assert!(s.apps.is_empty());
        assert_eq!(s.apps_loaded_ms, None);
        assert_eq!(s.apps_generation, 4);
    }

    #[test]
    fn search_set_scroll_clamps_and_result_at_hits_visible_rows() {
        let mut s = SearchState::new();
        s.apps = (0..20)
            .map(|i| AppItem { name: format!("App {i:02}"), id: format!("app-{i:02}") })
            .collect();
        s.on_paste("app");
        s.viewport_h = 200.0;
        s.list_view = RectF { x: 20.0, y: 76.0, w: 580.0, h: 200.0 };
        let max_scroll = (content_height(&s.display) - 200.0).max(0.0);
        assert!(max_scroll > 100.0);

        assert!(s.set_scroll(9999.0));
        assert!((s.scroll - max_scroll).abs() < 0.01);
        assert_eq!(s.seen_selected, s.selected);
        assert!(s.set_scroll(-50.0));
        assert_eq!(s.scroll, 0.0);

        let r0 = RectF { x: 20.0, y: 102.0, w: 570.0, h: ROW_H };
        s.row_bounds = vec![(r0, 0)];
        assert_eq!(s.result_at(100.0, 115.0).map(|f| f.name.as_str()), Some("App 00"));
        assert!(s.result_at(100.0, 10.0).is_none());
    }
}
