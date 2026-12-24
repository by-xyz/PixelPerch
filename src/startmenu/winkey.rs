//! Low-level single-tap Windows key hook for opening the PixelPerch Start Menu.
//!
//! Runs on a dedicated thread via `crate::window::keyhook::KeyHook` so a busy
//! UI thread cannot delay keystrokes or cause Windows to drop the hook. When
//! `VK_LWIN`/`VK_RWIN` is tapped alone (no other key pressed — including
//! `VK_NOTHING` injected by `taskbar::numkeys` for `Win+1..9` — and no
//! `Ctrl`/`Alt`/`Shift` held), `VK_NOTHING (0xE8)` is sent in one atomic
//! `SendInput` batch followed by a synthetic extended `Win` key-UP while
//! swallowing the physical `Win` key-UP, suppressing Windows' native Start Menu
//! without ever leaving `Win` stuck down.

use std::sync::Mutex;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_LCONTROL,
    VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLKHF_UP,
};

use crate::events::{AppEvent, EventSender, StartMenuRequest};
use crate::window::keyhook::KeyHook;

/// A virtual key Windows assigns no meaning to; sent while `Win` is still down
/// to suppress the native Start Menu on key-UP without leaving `Win` stuck.
const VK_NOTHING: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);

/// Minimal snapshot of a keyboard hook event for pure state-machine testing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub vk: u32,
    pub is_up: bool,
    pub injected: bool,
    pub other_mods_down: bool,
}

/// Decision emitted by `WinKeyDetector::on_key`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WinKeyAction {
    /// Forward the key unchanged.
    Pass,
    /// Swallow the physical `Win` key-UP, inject an atomic
    /// `[VK_NOTHING DOWN, VK_NOTHING UP, win_vk UP]` batch, and toggle Start Menu.
    SuppressAndToggle,
}

/// Pure single-tap `Win`-key state machine (100% unit-testable without OS hooks).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WinKeyDetector {
    enabled: bool,
    lwin_down: bool,
    rwin_down: bool,
    combo_used: bool,
}

impl WinKeyDetector {
    pub const fn new(enabled: bool) -> Self {
        Self {
            enabled,
            lwin_down: false,
            rwin_down: false,
            combo_used: false,
        }
    }

    pub fn reset(&mut self) {
        self.lwin_down = false;
        self.rwin_down = false;
        self.combo_used = false;
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.reset();
        }
    }

    pub fn is_win_down(&self) -> bool {
        self.lwin_down || self.rwin_down
    }

    pub fn on_key(&mut self, ev: KeyEvent) -> WinKeyAction {
        if !self.enabled {
            self.reset();
            return WinKeyAction::Pass;
        }
        let is_lwin = ev.vk == u32::from(VK_LWIN.0);
        let is_rwin = ev.vk == u32::from(VK_RWIN.0);
        if is_lwin || is_rwin {
            // Ignore synthetic Win keys (e.g. PixelPerch's own Win+N / Win+D / Win+X).
            if ev.injected {
                return WinKeyAction::Pass;
            }
            if !ev.is_up {
                let already_down = (is_lwin && self.lwin_down) || (is_rwin && self.rwin_down);
                let other_win_down = (is_lwin && self.rwin_down) || (is_rwin && self.lwin_down);
                if already_down {
                    // Key repeat while held must not mark a combo used.
                    return WinKeyAction::Pass;
                }
                if is_lwin {
                    self.lwin_down = true;
                } else {
                    self.rwin_down = true;
                }
                if other_win_down {
                    self.combo_used = true;
                } else {
                    self.combo_used = ev.other_mods_down;
                }
                return WinKeyAction::Pass;
            }
            let was_down = if is_lwin {
                std::mem::take(&mut self.lwin_down)
            } else {
                std::mem::take(&mut self.rwin_down)
            };
            if !was_down {
                return WinKeyAction::Pass;
            }
            if self.is_win_down() {
                self.combo_used = true;
                return WinKeyAction::Pass;
            }
            let clean = !self.combo_used && !ev.other_mods_down;
            self.combo_used = false;
            return if clean {
                WinKeyAction::SuppressAndToggle
            } else {
                WinKeyAction::Pass
            };
        }

        // Any other key pressed while Win is held — including injected VK_NOTHING
        // from `taskbar::numkeys` for Win+1..9 — marks this hold as a shortcut combo.
        if !ev.is_up && self.is_win_down() {
            self.combo_used = true;
        }
        WinKeyAction::Pass
    }
}

static DETECTOR: Mutex<WinKeyDetector> = Mutex::new(WinKeyDetector::new(false));
static SENDER: Mutex<Option<EventSender>> = Mutex::new(None);

fn key_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(i32::from(vk.0)) < 0 }
}

fn other_mods_down() -> bool {
    [
        VK_CONTROL, VK_LCONTROL, VK_RCONTROL,
        VK_MENU, VK_LMENU, VK_RMENU,
        VK_SHIFT, VK_LSHIFT, VK_RSHIFT,
    ]
    .into_iter()
    .any(key_down)
}

/// Builds the atomic 3-event `SendInput` batch that suppresses Windows' native
/// Start Menu on `Win` key-UP without leaving `win_vk` stuck down:
/// `[VK_NOTHING DOWN, VK_NOTHING UP, win_vk (EXTENDEDKEY | KEYUP)]`.
pub fn suppression_inputs(win_vk: VIRTUAL_KEY) -> [INPUT; 3] {
    let key = |vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    [
        key(VK_NOTHING, KEYBD_EVENT_FLAGS(0)),
        key(VK_NOTHING, KEYEVENTF_KEYUP),
        key(win_vk, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
    ]
}

unsafe extern "system" fn hook_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, lParam points to the key's KBDLLHOOKSTRUCT.
        let k = unsafe { &*(lp.0 as *const KBDLLHOOKSTRUCT) };
        let ev = KeyEvent {
            vk: k.vkCode,
            is_up: k.flags.0 & LLKHF_UP.0 != 0,
            injected: k.flags.0 & LLKHF_INJECTED.0 != 0,
            other_mods_down: other_mods_down(),
        };
        // Release DETECTOR before SendInput so re-entrant hook delivery cannot deadlock.
        let action = {
            let mut d = DETECTOR.lock().unwrap_or_else(|e| e.into_inner());
            d.on_key(ev)
        };
        if action == WinKeyAction::SuppressAndToggle {
            let inputs = suppression_inputs(VIRTUAL_KEY(k.vkCode as u16));
            unsafe {
                SendInput(&inputs, size_of::<INPUT>() as i32);
            }
            let tx = {
                let guard = SENDER.lock().unwrap_or_else(|e| e.into_inner());
                guard.clone()
            };
            if let Some(tx) = tx {
                tx.send(AppEvent::ToggleStartMenu(StartMenuRequest {
                    monitor: None,
                    dock: None,
                    anchor: None,
                    side: None,
                    close_only: false,
                    from_dock: false,
                }));
            }
            // Swallow the physical Win key-UP so Explorer receives our synthetic
            // Win key-UP strictly after VK_NOTHING in the input stream.
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

/// Active low-level `Win`-key hook; dropping it disables detection and stops its thread.
pub struct WinKeyHook {
    _hook: KeyHook,
}

impl WinKeyHook {
    pub fn start(tx: EventSender) -> Result<WinKeyHook, String> {
        {
            let mut s = SENDER.lock().unwrap_or_else(|e| e.into_inner());
            *s = Some(tx);
        }
        {
            let mut d = DETECTOR.lock().unwrap_or_else(|e| e.into_inner());
            d.set_enabled(true);
            d.reset();
        }
        match KeyHook::start("win-key", hook_proc) {
            Ok(hook) => Ok(WinKeyHook { _hook: hook }),
            Err(e) => {
                let mut d = DETECTOR.lock().unwrap_or_else(|e| e.into_inner());
                d.set_enabled(false);
                let mut s = SENDER.lock().unwrap_or_else(|e| e.into_inner());
                *s = None;
                Err(e)
            }
        }
    }
}

impl Drop for WinKeyHook {
    fn drop(&mut self) {
        {
            let mut d = DETECTOR.lock().unwrap_or_else(|e| e.into_inner());
            d.set_enabled(false);
        }
        {
            let mut s = SENDER.lock().unwrap_or_else(|e| e.into_inner());
            *s = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_D, VK_E, VK_R, VK_S, VK_TAB};

    fn down(vk: VIRTUAL_KEY) -> KeyEvent {
        KeyEvent { vk: u32::from(vk.0), is_up: false, injected: false, other_mods_down: false }
    }

    fn up(vk: VIRTUAL_KEY) -> KeyEvent {
        KeyEvent { vk: u32::from(vk.0), is_up: true, injected: false, other_mods_down: false }
    }

    #[test]
    fn clean_single_tap_lwin_and_rwin_toggle_start_menu() {
        let mut d = WinKeyDetector::new(true);
        assert_eq!(d.on_key(down(VK_LWIN)), WinKeyAction::Pass);
        assert_eq!(d.on_key(up(VK_LWIN)), WinKeyAction::SuppressAndToggle);

        assert_eq!(d.on_key(down(VK_RWIN)), WinKeyAction::Pass);
        assert_eq!(d.on_key(up(VK_RWIN)), WinKeyAction::SuppressAndToggle);
    }

    #[test]
    fn win_shortcuts_pass_through_without_toggling() {
        let mut d = WinKeyDetector::new(true);
        for key in [VK_E, VK_R, VK_D, VK_TAB] {
            assert_eq!(d.on_key(down(VK_LWIN)), WinKeyAction::Pass);
            assert_eq!(d.on_key(down(key)), WinKeyAction::Pass);
            assert_eq!(d.on_key(up(key)), WinKeyAction::Pass);
            assert_eq!(d.on_key(up(VK_LWIN)), WinKeyAction::Pass);
        }
    }

    #[test]
    fn win_number_keys_and_injected_vk_nothing_cancel_tap() {
        let mut d = WinKeyDetector::new(true);
        // Direct digit observed.
        assert_eq!(d.on_key(down(VK_LWIN)), WinKeyAction::Pass);
        assert_eq!(d.on_key(down(VIRTUAL_KEY(u16::from(b'1')))), WinKeyAction::Pass);
        assert_eq!(d.on_key(up(VIRTUAL_KEY(u16::from(b'1')))), WinKeyAction::Pass);
        assert_eq!(d.on_key(up(VK_LWIN)), WinKeyAction::Pass);

        // Digit swallowed by numkeys.rs, which injects VK_NOTHING (0xE8).
        assert_eq!(d.on_key(down(VK_LWIN)), WinKeyAction::Pass);
        assert_eq!(
            d.on_key(KeyEvent {
                vk: u32::from(VK_NOTHING.0),
                is_up: false,
                injected: true,
                other_mods_down: false,
            }),
            WinKeyAction::Pass
        );
        assert_eq!(
            d.on_key(KeyEvent {
                vk: u32::from(VK_NOTHING.0),
                is_up: true,
                injected: true,
                other_mods_down: false,
            }),
            WinKeyAction::Pass
        );
        assert_eq!(d.on_key(up(VK_LWIN)), WinKeyAction::Pass);
    }

    #[test]
    fn win_shift_s_passes_through() {
        let mut d = WinKeyDetector::new(true);
        assert_eq!(d.on_key(down(VK_LWIN)), WinKeyAction::Pass);
        assert_eq!(d.on_key(KeyEvent { vk: u32::from(VK_SHIFT.0), is_up: false, injected: false, other_mods_down: true }), WinKeyAction::Pass);
        assert_eq!(d.on_key(KeyEvent { vk: u32::from(VK_S.0), is_up: false, injected: false, other_mods_down: true }), WinKeyAction::Pass);
        assert_eq!(d.on_key(KeyEvent { vk: u32::from(VK_S.0), is_up: true, injected: false, other_mods_down: true }), WinKeyAction::Pass);
        assert_eq!(d.on_key(up(VK_SHIFT)), WinKeyAction::Pass);
        assert_eq!(d.on_key(up(VK_LWIN)), WinKeyAction::Pass);
    }

    #[test]
    fn modifier_held_before_win_prevents_toggle_even_if_released_first() {
        let mut d = WinKeyDetector::new(true);
        assert_eq!(
            d.on_key(KeyEvent { vk: u32::from(VK_LWIN.0), is_up: false, injected: false, other_mods_down: true }),
            WinKeyAction::Pass
        );
        assert_eq!(d.on_key(up(VK_LWIN)), WinKeyAction::Pass);

        // Next clean tap works again.
        assert_eq!(d.on_key(down(VK_LWIN)), WinKeyAction::Pass);
        assert_eq!(d.on_key(up(VK_LWIN)), WinKeyAction::SuppressAndToggle);
    }

    #[test]
    fn key_repeat_does_not_cancel_clean_tap() {
        let mut d = WinKeyDetector::new(true);
        assert_eq!(d.on_key(down(VK_LWIN)), WinKeyAction::Pass);
        assert_eq!(d.on_key(down(VK_LWIN)), WinKeyAction::Pass);
        assert_eq!(d.on_key(down(VK_LWIN)), WinKeyAction::Pass);
        assert_eq!(d.on_key(up(VK_LWIN)), WinKeyAction::SuppressAndToggle);
    }

    #[test]
    fn injected_win_keys_are_ignored() {
        let mut d = WinKeyDetector::new(true);
        assert_eq!(
            d.on_key(KeyEvent { vk: u32::from(VK_LWIN.0), is_up: false, injected: true, other_mods_down: false }),
            WinKeyAction::Pass
        );
        assert_eq!(
            d.on_key(KeyEvent { vk: u32::from(VK_LWIN.0), is_up: true, injected: true, other_mods_down: false }),
            WinKeyAction::Pass
        );
        assert!(!d.is_win_down());

        // Synthetic Win during a physical Win hold does not trigger on its own.
        assert_eq!(d.on_key(down(VK_RWIN)), WinKeyAction::Pass);
        assert_eq!(
            d.on_key(KeyEvent { vk: u32::from(VK_LWIN.0), is_up: true, injected: true, other_mods_down: false }),
            WinKeyAction::Pass
        );
        assert!(d.is_win_down());
        assert_eq!(d.on_key(up(VK_RWIN)), WinKeyAction::SuppressAndToggle);
    }

    #[test]
    fn both_win_keys_pressed_together_do_not_toggle() {
        let mut d = WinKeyDetector::new(true);
        assert_eq!(d.on_key(down(VK_LWIN)), WinKeyAction::Pass);
        assert_eq!(d.on_key(down(VK_RWIN)), WinKeyAction::Pass);
        assert_eq!(d.on_key(up(VK_LWIN)), WinKeyAction::Pass);
        assert_eq!(d.on_key(up(VK_RWIN)), WinKeyAction::Pass);
    }

    #[test]
    fn disable_or_reset_mid_press_cancels_pending_tap() {
        let mut d = WinKeyDetector::new(true);
        assert_eq!(d.on_key(down(VK_LWIN)), WinKeyAction::Pass);
        d.set_enabled(false);
        d.set_enabled(true);
        assert_eq!(d.on_key(up(VK_LWIN)), WinKeyAction::Pass);

        assert_eq!(d.on_key(down(VK_RWIN)), WinKeyAction::Pass);
        d.reset();
        assert_eq!(d.on_key(up(VK_RWIN)), WinKeyAction::Pass);

        // Disabled detector never toggles.
        d.set_enabled(false);
        assert_eq!(d.on_key(down(VK_LWIN)), WinKeyAction::Pass);
        assert_eq!(d.on_key(up(VK_LWIN)), WinKeyAction::Pass);
    }

    #[test]
    fn suppression_inputs_emits_atomic_nothing_then_extended_win_up() {
        for win_vk in [VK_LWIN, VK_RWIN] {
            let inputs = suppression_inputs(win_vk);
            assert_eq!(inputs.len(), 3);
            for input in &inputs {
                assert_eq!(input.r#type, INPUT_KEYBOARD);
            }
            unsafe {
                let k0 = inputs[0].Anonymous.ki;
                assert_eq!(k0.wVk, VK_NOTHING);
                assert_eq!(k0.dwFlags, KEYBD_EVENT_FLAGS(0));

                let k1 = inputs[1].Anonymous.ki;
                assert_eq!(k1.wVk, VK_NOTHING);
                assert_eq!(k1.dwFlags, KEYEVENTF_KEYUP);

                let k2 = inputs[2].Anonymous.ki;
                assert_eq!(k2.wVk, win_vk);
                assert_eq!(k2.dwFlags, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP);
            }
        }
    }

    #[test]
    fn synthetic_suppression_sequence_leaves_detector_clean_for_rapid_retap() {
        let mut d = WinKeyDetector::new(true);
        assert_eq!(d.on_key(down(VK_LWIN)), WinKeyAction::Pass);
        assert_eq!(d.on_key(up(VK_LWIN)), WinKeyAction::SuppressAndToggle);
        assert!(!d.is_win_down());

        // Atomic batch arrives injected through the hook: all pass without altering state.
        assert_eq!(
            d.on_key(KeyEvent { vk: u32::from(VK_NOTHING.0), is_up: false, injected: true, other_mods_down: false }),
            WinKeyAction::Pass
        );
        assert_eq!(
            d.on_key(KeyEvent { vk: u32::from(VK_NOTHING.0), is_up: true, injected: true, other_mods_down: false }),
            WinKeyAction::Pass
        );
        assert_eq!(
            d.on_key(KeyEvent { vk: u32::from(VK_LWIN.0), is_up: true, injected: true, other_mods_down: false }),
            WinKeyAction::Pass
        );
        assert!(!d.is_win_down());

        // Immediate second physical tap closes cleanly.
        assert_eq!(d.on_key(down(VK_LWIN)), WinKeyAction::Pass);
        assert_eq!(d.on_key(up(VK_LWIN)), WinKeyAction::SuppressAndToggle);
    }
}
