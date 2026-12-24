//! Start Menu footer bar (user profile avatar, display name, quick actions)
//! and expandable Power flyout (`Lock`, `Sleep`, `Restart`, `Shut down`).

use windows::Win32::Foundation::{CloseHandle, ERROR_NOT_ALL_ASSIGNED, GetLastError, HANDLE, LUID};
use windows::Win32::Security::{
    AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED,
    SE_SHUTDOWN_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows::Win32::System::Power::SetSuspendState;
use windows::Win32::System::Shutdown::{
    EWX_POWEROFF, EWX_REBOOT, EWX_SHUTDOWN, ExitWindowsEx, LockWorkStation,
    SHTDN_REASON_FLAG_PLANNED,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::System::WindowsProgramming::GetUserNameW;
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_DOWN, VK_UP};
use windows::core::PWSTR;

use super::layout::{POWER_FLYOUT_PAD, POWER_FLYOUT_RADIUS, footer_layout, power_flyout_layout};
use super::view::{HomeEscape, HomeMode, decide_escape};
use super::window::context_menu_fill;
use crate::config::{Rgba, Theme};
use crate::i18n::tr;
use crate::layout::RectF;
use crate::log;
use crate::search::Target;
use crate::search::panel::open as open_target;
use crate::ui::painter::{Align, Painter, TextStyle};

/// All glyphs exist in both Segoe Fluent Icons (Win11) and Segoe MDL2 Assets (Win10).
const GLYPH_FOLDER: char = '\u{E8B7}';
const GLYPH_SETTINGS: char = '\u{E713}';
const GLYPH_POWER: char = '\u{E7E8}';
const GLYPH_LOCK: char = '\u{E72E}';
const GLYPH_SLEEP: char = '\u{E708}';
const GLYPH_RESTART: char = '\u{E777}';

const FOOTER_BTN_RADIUS: f32 = 9.0;
const ROW_RADIUS: f32 = 8.0;

/// Actions exposed in the Start Menu Power flyout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerAction {
    Lock,
    Sleep,
    Restart,
    ShutDown,
}

impl PowerAction {
    pub const ALL: [PowerAction; 4] = [
        PowerAction::Lock,
        PowerAction::Sleep,
        PowerAction::Restart,
        PowerAction::ShutDown,
    ];

    /// Destructive power transitions require a second click/Enter confirmation.
    pub fn requires_confirm(self) -> bool {
        matches!(self, PowerAction::Restart | PowerAction::ShutDown)
    }

    pub fn is_danger(self) -> bool {
        matches!(self, PowerAction::ShutDown)
    }

    pub fn glyph(self) -> char {
        match self {
            PowerAction::Lock => GLYPH_LOCK,
            PowerAction::Sleep => GLYPH_SLEEP,
            PowerAction::Restart => GLYPH_RESTART,
            PowerAction::ShutDown => GLYPH_POWER,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PowerAction::Lock => tr("Lock"),
            PowerAction::Sleep => tr("Sleep"),
            PowerAction::Restart => tr("Restart"),
            PowerAction::ShutDown => tr("Shut down"),
        }
    }

    pub fn confirm_label(self) -> &'static str {
        match self {
            PowerAction::Restart => tr("Confirm restart"),
            PowerAction::ShutDown => tr("Confirm shut down"),
            other => other.label(),
        }
    }
}

/// Abstracts OS power transitions so unit tests never trigger real actions.
pub trait PowerExecutor {
    fn execute(&mut self, action: PowerAction) -> Result<(), String>;
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Enables `SE_SHUTDOWN_NAME` on the current process token before calling `ExitWindowsEx`.
fn enable_shutdown_privilege() -> Result<(), String> {
    let mut raw = HANDLE::default();
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut raw,
        )
    }
    .map_err(|e| {
        let msg = format!("OpenProcessToken failed: {e}");
        log::debug(&msg);
        msg
    })?;
    let token = OwnedHandle(raw);

    let mut luid = LUID::default();
    unsafe { LookupPrivilegeValueW(None, SE_SHUTDOWN_NAME, &mut luid) }.map_err(|e| {
        let msg = format!("LookupPrivilegeValueW(SE_SHUTDOWN_NAME) failed: {e}");
        log::debug(&msg);
        msg
    })?;

    let tp = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: luid,
            Attributes: SE_PRIVILEGE_ENABLED,
        }],
    };
    unsafe { AdjustTokenPrivileges(token.0, false, Some(&tp), 0, None, None) }.map_err(|e| {
        let msg = format!("AdjustTokenPrivileges failed: {e}");
        log::debug(&msg);
        msg
    })?;

    // AdjustTokenPrivileges can report success while leaving privileges unassigned.
    let err = unsafe { GetLastError() };
    if err == ERROR_NOT_ALL_ASSIGNED {
        let msg = "SE_SHUTDOWN_NAME privilege was not assigned".to_string();
        log::debug(&msg);
        return Err(msg);
    }
    Ok(())
}

/// Production `PowerExecutor` backed by Win32 power/session APIs.
pub struct SystemPower;

impl PowerExecutor for SystemPower {
    fn execute(&mut self, action: PowerAction) -> Result<(), String> {
        match action {
            PowerAction::Lock => unsafe { LockWorkStation() }.map_err(|e| {
                let msg = format!("LockWorkStation failed: {e}");
                log::debug(&msg);
                msg
            }),
            PowerAction::Sleep => {
                let ok = unsafe { SetSuspendState(0, 0, 0) } != 0;
                if !ok {
                    let err = unsafe { GetLastError() };
                    let msg = format!("SetSuspendState failed: {err:?}");
                    log::debug(&msg);
                    return Err(msg);
                }
                Ok(())
            }
            PowerAction::Restart => {
                enable_shutdown_privilege()?;
                unsafe { ExitWindowsEx(EWX_REBOOT, SHTDN_REASON_FLAG_PLANNED) }.map_err(|e| {
                    let msg = format!("ExitWindowsEx(EWX_REBOOT) failed: {e}");
                    log::debug(&msg);
                    msg
                })
            }
            PowerAction::ShutDown => {
                enable_shutdown_privilege()?;
                unsafe { ExitWindowsEx(EWX_SHUTDOWN | EWX_POWEROFF, SHTDN_REASON_FLAG_PLANNED) }
                    .map_err(|e| {
                        let msg = format!("ExitWindowsEx(EWX_SHUTDOWN|EWX_POWEROFF) failed: {e}");
                        log::debug(&msg);
                        msg
                    })
            }
        }
    }
}

/// Resolves a display name from Windows API, `USERNAME` env var, or fallback literal.
pub fn resolve_user_name(win_name: Option<&str>, env_name: Option<&str>, fallback: &str) -> String {
    for candidate in [win_name, env_name].into_iter().flatten() {
        let trimmed = candidate.trim_matches(|c: char| c.is_whitespace() || c == '\0');
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    fallback.to_string()
}

/// Reads the current Windows user name via `GetUserNameW`, falling back to `USERNAME` then `tr("User")`.
pub fn current_user_name() -> String {
    let mut buf = [0u16; 257];
    let mut len = buf.len() as u32;
    let win_name = unsafe { GetUserNameW(Some(PWSTR(buf.as_mut_ptr())), &mut len) }
        .ok()
        .map(|()| {
            let n = (len as usize).saturating_sub(1).min(buf.len());
            String::from_utf16_lossy(&buf[..n])
        });
    let env_name = std::env::var("USERNAME").ok();
    resolve_user_name(win_name.as_deref(), env_name.as_deref(), tr("User"))
}

/// Extracts 1–2 uppercase avatar initials from `name`, safely handling Unicode and empty strings.
pub fn user_initials(name: &str) -> String {
    let tokens: Vec<char> = name
        .split(|c: char| c.is_whitespace() || matches!(c, '.' | '_' | '-'))
        .filter_map(|part| part.chars().find(|c| c.is_alphanumeric()))
        .collect();

    if tokens.is_empty() {
        return name
            .chars()
            .find(|c| !c.is_whitespace())
            .and_then(|c| c.to_uppercase().next())
            .map(|c| c.to_string())
            .unwrap_or_else(|| "U".to_string());
    }

    let mut out = String::new();
    if let Some(first) = tokens[0].to_uppercase().next() {
        out.push(first);
    }
    if tokens.len() >= 2
        && let Some(last) = tokens[tokens.len() - 1].to_uppercase().next()
    {
        out.push(last);
    }
    if out.is_empty() { "U".to_string() } else { out }
}

/// Resolves the user profile directory from `USERPROFILE`, or `HOMEDRIVE` + `HOMEPATH`.
pub fn resolve_user_profile_dir(
    userprofile: Option<&str>,
    homedrive: Option<&str>,
    homepath: Option<&str>,
) -> Option<String> {
    if let Some(p) = userprofile.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(p.to_string());
    }
    let drive = homedrive.map(str::trim).filter(|s| !s.is_empty())?;
    let path = homepath.map(str::trim).filter(|s| !s.is_empty())?;
    Some(format!("{drive}{path}"))
}

pub fn user_profile_dir() -> Option<String> {
    let profile = std::env::var("USERPROFILE").ok();
    let drive = std::env::var("HOMEDRIVE").ok();
    let path = std::env::var("HOMEPATH").ok();
    resolve_user_profile_dir(profile.as_deref(), drive.as_deref(), path.as_deref())
}

/// Opens the user's profile folder in File Explorer. Call outside `HOST` borrows.
pub fn open_user_folder() -> bool {
    let Some(dir) = user_profile_dir() else {
        log::debug("startmenu: USERPROFILE not set");
        return false;
    };
    open_target(&Target::File(dir), "", false, &[])
}

/// Opens Windows Settings (`ms-settings:`). Call outside `HOST` borrows.
pub fn open_settings() -> bool {
    open_target(&Target::Page("ms-settings:".into()), "", false, &[])
}

/// Interactive hit-test kinds emitted by the footer bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FooterHitKind {
    OpenUserFolder,
    OpenSettings,
    TogglePowerMenu,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FooterHit {
    pub rect: RectF,
    pub kind: FooterHitKind,
    pub hoverable: bool,
}

/// Interactive hit-test kinds emitted by the Power flyout overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerHitKind {
    Dismiss,
    Action(PowerAction),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PowerHit {
    pub rect: RectF,
    pub kind: PowerHitKind,
    pub hoverable: bool,
}

/// Result of clicking or activating an item inside the Power flyout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerDispatch {
    /// First click on Restart/Shut down armed confirmation state.
    Armed(PowerAction),
    /// Ready to invoke `PowerExecutor::execute`.
    Execute(PowerAction),
}

/// Dispatches `dispatch` via `exec`, returning `Ok(true)` when a power action executed.
pub fn dispatch_power<E: PowerExecutor>(
    dispatch: PowerDispatch,
    exec: &mut E,
) -> Result<bool, String> {
    match dispatch {
        PowerDispatch::Armed(_) => Ok(false),
        PowerDispatch::Execute(action) => exec.execute(action).map(|()| true),
    }
}

/// Unified Escape key resolution covering Power flyout, Search, context menu, All Apps, and close.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuEscape {
    DismissPowerMenu,
    ClearSearch,
    DismissContextMenu,
    BackToPinned,
    CloseMenu,
}

/// Determines what pressing `Esc` should do in the Start Menu.
pub fn decide_menu_escape(
    power_open: bool,
    is_searching: bool,
    has_context_menu: bool,
    mode: HomeMode,
) -> MenuEscape {
    if power_open {
        return MenuEscape::DismissPowerMenu;
    }
    match decide_escape(is_searching, has_context_menu, mode) {
        HomeEscape::DismissContextMenu => MenuEscape::DismissContextMenu,
        HomeEscape::ClearSearch => MenuEscape::ClearSearch,
        HomeEscape::BackToPinned => MenuEscape::BackToPinned,
        HomeEscape::CloseMenu => MenuEscape::CloseMenu,
    }
}

/// Returns optional `(fill, stroke)` chrome for a footer icon button.
/// Idle buttons have no resting box (hover uses `show_hover`); active buttons
/// (Power while its flyout is open) show a soft accent highlight.
pub fn footer_button_chrome(theme: &Theme, active: bool) -> Option<(Rgba, Rgba)> {
    active.then(|| (with_alpha(theme.accent, 0x22), with_alpha(theme.accent, 0x55)))
}

fn with_alpha(c: Rgba, a: u8) -> Rgba {
    Rgba(c.0, c.1, c.2, a)
}

/// Danger hover/armed `(text_color, fill_color)` adapted for dark and light themes.
pub fn danger_colors(theme: &Theme, armed: bool) -> (Rgba, Rgba) {
    if theme.text.0 > 0x80 {
        (
            Rgba(0xFF, 0x7B, 0x89, 0xFF),
            Rgba(0xE5, 0x39, 0x4B, if armed { 0x4C } else { 0x38 }),
        )
    } else {
        (
            Rgba(0xC6, 0x28, 0x38, 0xFF),
            Rgba(0xE5, 0x39, 0x4B, if armed { 0x38 } else { 0x28 }),
        )
    }
}

/// Footer profile info and Power flyout interactive state.
#[derive(Default)]
pub struct PowerMenuState {
    user_name: String,
    initials: String,
    open: bool,
    armed: Option<PowerAction>,
    hovered: Option<PowerAction>,
    selected: Option<usize>,
    flyout_rows: [RectF; 4],
}

impl PowerMenuState {
    pub fn on_open(&mut self) {
        let name = current_user_name();
        self.initials = user_initials(&name);
        self.user_name = name;
        self.close();
    }

    pub fn on_close(&mut self) {
        self.user_name.clear();
        self.initials.clear();
        self.close();
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn contains_flyout(&self, size: (f32, f32), dx: f32, dy: f32) -> bool {
        self.open && power_flyout_layout(size, footer_layout(size).power_btn).rect.contains(dx, dy)
    }

    #[cfg(test)]
    pub(crate) fn seed_for_picture(&mut self, user_name: &str, open: bool) {
        self.initials = user_initials(user_name);
        self.user_name = user_name.to_string();
        self.open = open;
        self.armed = None;
        self.hovered = None;
        self.selected = None;
    }

    #[allow(dead_code)]
    pub fn armed(&self) -> Option<PowerAction> {
        self.armed
    }

    #[allow(dead_code)]
    pub fn hovered(&self) -> Option<PowerAction> {
        self.hovered
    }

    #[allow(dead_code)]
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    pub fn toggle(&mut self) -> bool {
        if self.open {
            self.close();
            false
        } else {
            self.open = true;
            self.armed = None;
            self.hovered = None;
            self.selected = None;
            true
        }
    }

    pub fn close(&mut self) -> bool {
        let was_open = self.open;
        self.open = false;
        self.armed = None;
        self.hovered = None;
        self.selected = None;
        self.flyout_rows = [RectF::default(); 4];
        was_open
    }

    /// Processes a click/Enter on `action`, enforcing 2-click confirmation on Restart/Shut down.
    pub fn click_action(&mut self, action: PowerAction) -> PowerDispatch {
        if action.requires_confirm() && self.armed != Some(action) {
            self.armed = Some(action);
            PowerDispatch::Armed(action)
        } else {
            self.close();
            PowerDispatch::Execute(action)
        }
    }

    /// Handles `Up`/`Down` navigation while the Power flyout is open.
    pub fn on_key(&mut self, key: VIRTUAL_KEY) -> bool {
        if !self.open {
            return false;
        }
        let last = PowerAction::ALL.len() - 1;
        let next = match (key, self.selected) {
            (VK_DOWN, None) => 0,
            (VK_DOWN, Some(i)) => (i + 1).min(last),
            (VK_UP, None) => last,
            (VK_UP, Some(i)) => i.saturating_sub(1),
            _ => return false,
        };
        let changed = self.selected != Some(next);
        self.selected = Some(next);
        self.hovered = Some(PowerAction::ALL[next]);
        if self.armed.is_some_and(|a| a != PowerAction::ALL[next]) {
            self.armed = None;
        }
        changed
    }

    /// Activates the currently selected flyout item (Enter key).
    pub fn activate_selected(&mut self) -> Option<PowerDispatch> {
        if !self.open {
            return None;
        }
        let idx = self.selected?;
        let action = *PowerAction::ALL.get(idx)?;
        Some(self.click_action(action))
    }

    /// Tracks pointer hover inside the Power flyout rows.
    pub fn on_hover(&mut self, dx: f32, dy: f32) -> bool {
        if !self.open {
            return false;
        }
        let next = self
            .flyout_rows
            .iter()
            .enumerate()
            .find_map(|(i, r)| r.contains(dx, dy).then_some(i));
        let next_action = next.map(|i| PowerAction::ALL[i]);
        if next_action != self.hovered {
            self.hovered = next_action;
            self.selected = next;
            true
        } else {
            false
        }
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        self.hovered.take().is_some()
    }

    /// Draws the footer bar with avatar initials, user name, Folder, Settings, and Power buttons.
    pub fn draw_footer(
        &self,
        p: &mut Painter,
        size: (f32, f32),
        theme: &Theme,
        hits: &mut Vec<FooterHit>,
    ) {
        let layout = footer_layout(size);
        let av = layout.avatar;
        let radius = av.w / 2.0;
        p.circle(av.x + radius, av.y + radius, radius, with_alpha(theme.accent, 0x38));
        p.round_rect_stroke(av, radius, 1.0, with_alpha(theme.accent, 0x70));

        let init_st = TextStyle {
            size: 12.0,
            weight: 600,
            color: theme.text,
            align: Align::Center,
            ..TextStyle::default()
        };
        p.text(&self.initials, av, &init_st);

        let name_st = TextStyle {
            size: 13.0,
            weight: 500,
            color: theme.text,
            ..TextStyle::default()
        };
        p.text(&self.user_name, layout.name, &name_st);

        let buttons = [
            (layout.folder_btn, GLYPH_FOLDER, FooterHitKind::OpenUserFolder, false),
            (layout.settings_btn, GLYPH_SETTINGS, FooterHitKind::OpenSettings, false),
            (layout.power_btn, GLYPH_POWER, FooterHitKind::TogglePowerMenu, self.open),
        ];
        for (rect, glyph, kind, active) in buttons {
            if let Some((fill, stroke)) = footer_button_chrome(theme, active) {
                p.round_rect(rect, FOOTER_BTN_RADIUS, fill);
                p.round_rect_stroke(rect, FOOTER_BTN_RADIUS, 1.0, stroke);
            }
            p.icon(glyph, rect, 15.0, theme.text);
            hits.push(FooterHit { rect, kind, hoverable: true });
        }
    }

    /// Draws the floating Power flyout above the footer Power button when open.
    pub fn draw_flyout(
        &mut self,
        p: &mut Painter,
        size: (f32, f32),
        theme: &Theme,
        hits: &mut Vec<PowerHit>,
    ) {
        if !self.open {
            self.flyout_rows = [RectF::default(); 4];
            return;
        }
        hits.push(PowerHit {
            rect: RectF { x: 0.0, y: 0.0, w: size.0, h: size.1 },
            kind: PowerHitKind::Dismiss,
            hoverable: false,
        });

        let fl = footer_layout(size);
        let flyout = power_flyout_layout(size, fl.power_btn);
        self.flyout_rows = flyout.rows;

        p.round_rect(flyout.rect, POWER_FLYOUT_RADIUS, context_menu_fill(theme));
        p.round_rect_stroke(flyout.rect, POWER_FLYOUT_RADIUS, 1.0, with_alpha(theme.text, 0x2A));

        let divider = RectF {
            x: flyout.rect.x + POWER_FLYOUT_PAD,
            y: flyout.divider_y,
            w: (flyout.rect.w - 2.0 * POWER_FLYOUT_PAD).max(0.0),
            h: 1.0,
        };
        p.round_rect(divider, 0.0, with_alpha(theme.text, 0x16));

        for (idx, action) in PowerAction::ALL.into_iter().enumerate() {
            let row = flyout.rows[idx];
            let is_active = self.hovered == Some(action) || self.selected == Some(idx);
            let is_armed = self.armed == Some(action);

            let (fg, bg, stroke) = if action.is_danger() && (is_active || is_armed) {
                let (danger_fg, danger_bg) = danger_colors(theme, is_armed);
                (danger_fg, Some(danger_bg), None)
            } else if is_armed {
                (theme.text, Some(with_alpha(theme.accent, 0x2A)), Some(with_alpha(theme.accent, 0x66)))
            } else if is_active {
                (theme.text, Some(with_alpha(theme.text, 0x18)), None)
            } else {
                (theme.text, None, None)
            };

            if let Some(fill) = bg {
                p.round_rect(row, ROW_RADIUS, fill);
            }
            if let Some(border) = stroke {
                p.round_rect_stroke(row, ROW_RADIUS, 1.0, border);
            }

            let icon_color = if action.is_danger() && (is_active || is_armed) {
                fg
            } else {
                theme.subtext
            };
            p.icon(action.glyph(), RectF { x: row.x + 8.0, y: row.y, w: 18.0, h: row.h }, 14.0, icon_color);

            let label = if is_armed { action.confirm_label() } else { action.label() };
            let st = TextStyle {
                size: if is_armed { 12.0 } else { 12.5 },
                weight: if is_armed { 600 } else { 400 },
                color: fg,
                ..TextStyle::default()
            };
            p.text(label, RectF { x: row.x + 32.0, y: row.y, w: (row.w - 38.0).max(0.0), h: row.h }, &st);

            // Direct2D renders exact hover/danger/armed fills for flyout items.
            hits.push(PowerHit { rect: row, kind: PowerHitKind::Action(action), hoverable: false });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct MockPower {
        calls: Vec<PowerAction>,
        fail_with: Option<String>,
    }

    impl PowerExecutor for MockPower {
        fn execute(&mut self, action: PowerAction) -> Result<(), String> {
            self.calls.push(action);
            match &self.fail_with {
                Some(err) => Err(err.clone()),
                None => Ok(()),
            }
        }
    }

    #[test]
    fn user_name_fallback_prefers_windows_then_env_then_literal() {
        assert_eq!(resolve_user_name(Some("Alice"), Some("bob"), "User"), "Alice");
        assert_eq!(resolve_user_name(Some("  \0 "), Some("bob"), "User"), "bob");
        assert_eq!(resolve_user_name(None, Some("   "), "User"), "User");
        assert_eq!(resolve_user_name(None, None, "User"), "User");
    }

    #[test]
    fn user_initials_handles_ascii_multiword_separators_unicode_and_empty() {
        assert_eq!(user_initials("Alice"), "A");
        assert_eq!(user_initials("Alice Smith"), "AS");
        assert_eq!(user_initials("john.doe"), "JD");
        assert_eq!(user_initials("jane_marie-lee"), "JL");
        assert_eq!(user_initials("  élise   dupont  "), "ÉD");
        assert_eq!(user_initials("太郎 山田"), "太山");
        assert_eq!(user_initials(""), "U");
        assert_eq!(user_initials("   "), "U");
        assert_eq!(user_initials("___"), "_");
    }

    #[test]
    fn user_profile_dir_fallback_uses_userprofile_then_homedrive_homepath() {
        assert_eq!(
            resolve_user_profile_dir(Some("C:\\Users\\Alice"), Some("D:"), Some("\\Alt")).as_deref(),
            Some("C:\\Users\\Alice")
        );
        assert_eq!(
            resolve_user_profile_dir(Some("  "), Some("C:"), Some("\\Users\\Bob")).as_deref(),
            Some("C:\\Users\\Bob")
        );
        assert_eq!(resolve_user_profile_dir(None, Some("C:"), None), None);
        assert_eq!(resolve_user_profile_dir(None, None, None), None);
    }

    #[test]
    fn power_flyout_toggle_close_and_escape_priority() {
        let mut state = PowerMenuState::default();
        assert!(!state.is_open());
        assert!(state.toggle());
        assert!(state.is_open());

        assert_eq!(
            decide_menu_escape(true, true, true, HomeMode::AllApps),
            MenuEscape::DismissPowerMenu
        );
        assert_eq!(
            decide_menu_escape(false, true, true, HomeMode::AllApps),
            MenuEscape::DismissContextMenu
        );
        assert_eq!(
            decide_menu_escape(false, true, false, HomeMode::AllApps),
            MenuEscape::ClearSearch
        );
        assert_eq!(
            decide_menu_escape(false, false, true, HomeMode::AllApps),
            MenuEscape::DismissContextMenu
        );
        assert_eq!(
            decide_menu_escape(false, false, false, HomeMode::AllApps),
            MenuEscape::BackToPinned
        );
        assert_eq!(
            decide_menu_escape(false, false, false, HomeMode::Pinned),
            MenuEscape::CloseMenu
        );

        assert_eq!(state.click_action(PowerAction::ShutDown), PowerDispatch::Armed(PowerAction::ShutDown));
        assert_eq!(state.armed(), Some(PowerAction::ShutDown));
        assert!(state.close());
        assert!(!state.is_open());
        assert_eq!(state.armed(), None);
        assert!(state.toggle());
        assert!(!state.toggle());
        assert!(!state.is_open());
    }

    #[test]
    fn power_dispatch_executes_lock_and_sleep_immediately_and_requires_two_clicks_for_restart_and_shutdown() {
        let mut mock = MockPower::default();
        let mut state = PowerMenuState::default();

        state.toggle();
        let d_lock = state.click_action(PowerAction::Lock);
        assert_eq!(d_lock, PowerDispatch::Execute(PowerAction::Lock));
        assert_eq!(dispatch_power(d_lock, &mut mock), Ok(true));
        assert!(!state.is_open());

        state.toggle();
        let d_sleep = state.click_action(PowerAction::Sleep);
        assert_eq!(d_sleep, PowerDispatch::Execute(PowerAction::Sleep));
        assert_eq!(dispatch_power(d_sleep, &mut mock), Ok(true));
        assert!(!state.is_open());

        // Restart requires 2 clicks.
        state.toggle();
        let d1 = state.click_action(PowerAction::Restart);
        assert_eq!(d1, PowerDispatch::Armed(PowerAction::Restart));
        assert_eq!(dispatch_power(d1, &mut mock), Ok(false));
        assert!(state.is_open());
        let d2 = state.click_action(PowerAction::Restart);
        assert_eq!(d2, PowerDispatch::Execute(PowerAction::Restart));
        assert_eq!(dispatch_power(d2, &mut mock), Ok(true));
        assert!(!state.is_open());

        // Switching from armed Restart to Shut down arms Shut down instead of executing.
        state.toggle();
        assert_eq!(state.click_action(PowerAction::Restart), PowerDispatch::Armed(PowerAction::Restart));
        assert_eq!(state.click_action(PowerAction::ShutDown), PowerDispatch::Armed(PowerAction::ShutDown));
        assert_eq!(state.armed(), Some(PowerAction::ShutDown));
        let d_shut = state.click_action(PowerAction::ShutDown);
        assert_eq!(dispatch_power(d_shut, &mut mock), Ok(true));
        assert_eq!(
            mock.calls,
            [PowerAction::Lock, PowerAction::Sleep, PowerAction::Restart, PowerAction::ShutDown]
        );

        // Executor errors propagate cleanly.
        mock.fail_with = Some("denied".into());
        assert_eq!(
            dispatch_power(PowerDispatch::Execute(PowerAction::ShutDown), &mut mock),
            Err("denied".into())
        );
    }

    #[test]
    fn power_flyout_keyboard_navigation_and_enter_confirmation_flow() {
        let mut mock = MockPower::default();
        let mut state = PowerMenuState::default();
        assert!(!state.on_key(VK_DOWN));
        assert_eq!(state.activate_selected(), None);

        state.toggle();
        assert!(state.on_key(VK_DOWN));
        assert_eq!(state.selected(), Some(0)); // Lock
        let d_lock = state.activate_selected().unwrap();
        assert_eq!(dispatch_power(d_lock, &mut mock), Ok(true));

        state.toggle();
        assert!(state.on_key(VK_UP));
        assert_eq!(state.selected(), Some(3)); // Shut down
        assert_eq!(state.activate_selected(), Some(PowerDispatch::Armed(PowerAction::ShutDown)));
        assert_eq!(state.armed(), Some(PowerAction::ShutDown));

        // Moving selection clears armed confirmation.
        assert!(state.on_key(VK_UP));
        assert_eq!(state.selected(), Some(2)); // Restart
        assert_eq!(state.armed(), None);
        assert_eq!(state.activate_selected(), Some(PowerDispatch::Armed(PowerAction::Restart)));
        let d_restart = state.activate_selected().unwrap();
        assert_eq!(dispatch_power(d_restart, &mut mock), Ok(true));
        assert_eq!(mock.calls, [PowerAction::Lock, PowerAction::Restart]);
    }

    #[test]
    fn power_flyout_hover_updates_danger_state_and_clears_on_leave() {
        let mut state = PowerMenuState::default();
        state.toggle();
        let fl = footer_layout((620.0, 672.0));
        let flyout = power_flyout_layout((620.0, 672.0), fl.power_btn);
        state.flyout_rows = flyout.rows;

        let shut_row = flyout.rows[3];
        assert!(state.on_hover(shut_row.x + 10.0, shut_row.y + 10.0));
        assert_eq!(state.hovered(), Some(PowerAction::ShutDown));
        assert_eq!(state.selected(), Some(3));
        assert!(!state.on_hover(shut_row.x + 12.0, shut_row.y + 12.0));
        assert!(state.on_mouse_leave());
        assert_eq!(state.hovered(), None);
        assert!(!state.on_mouse_leave());
    }

    #[test]
    fn power_danger_colors_adapt_to_dark_and_light_themes() {
        let dark = Theme::default();
        assert_eq!(danger_colors(&dark, false), (Rgba(0xFF, 0x7B, 0x89, 0xFF), Rgba(0xE5, 0x39, 0x4B, 0x38)));
        assert_eq!(danger_colors(&dark, true).1.3, 0x4C);

        let light = Theme { text: Rgba(0x1C, 0x1C, 0x1E, 0xFF), ..Theme::default() };
        assert_eq!(danger_colors(&light, false).0, Rgba(0xC6, 0x28, 0x38, 0xFF));
        assert_eq!(danger_colors(&light, true).1.3, 0x38);
    }

    #[test]
    fn footer_buttons_have_no_resting_box_and_highlight_when_active() {
        let theme = Theme::default();
        assert_eq!(footer_button_chrome(&theme, false), None);
        let active = footer_button_chrome(&theme, true).expect("active chrome");
        assert_eq!(active.0, with_alpha(theme.accent, 0x22));
        assert_eq!(active.1, with_alpha(theme.accent, 0x55));
    }
}
