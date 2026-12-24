//! Native Win32 popup window (`PixelPerchStartMenu`) hosting the floating
//! glass Start Menu compositor visual and Direct2D painter.

use std::sync::Once;

use windows::Foundation::Numerics::Vector2;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CreateWindowExW, DefWindowProcW, DestroyWindow, GWL_EXSTYLE, GetWindowLongW, HWND_TOPMOST,
    IDC_ARROW, KillTimer, LoadCursorW, PostMessageW, RegisterClassExW, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    SetForegroundWindow, SetTimer, SetWindowLongW, SetWindowPos, WA_INACTIVE, WM_ACTIVATE, WM_CLOSE,
    WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    WS_POPUP,
};
use windows::core::{BOOL, PCWSTR, Result, w};

use super::layout::{FOOTER_BORDER_ALPHA, PANEL_RADIUS, Placement, RIM_ALPHA, RIM_WIDTH, footer_rect, visual_rect};
use crate::config::{Backdrop, Rgba, Theme};
use crate::layout::{RectF, RectI};
use crate::log;
use crate::render::device::RenderDevice;
use crate::render::island::IslandVisual;
use crate::ui::painter::{Painter, TextCache, draw_on};

pub const CLASS: PCWSTR = w!("PixelPerchStartMenu");
/// Base fade-out duration before a dismissed Start Menu window is destroyed (ms).
pub const FADE_MS: u32 = 160;
pub(crate) const TIMER_FADE: usize = 1;
/// Hover highlight styling from `docs/design/STARTMENU_SPEC.md`.
const HOVER_RADIUS: f32 = 11.0;
const HOVER_ALPHA: u8 = 0x18;

/// Whether host backdrop blur is enabled for `theme` on the given platform state.
pub fn uses_backdrop_blur(theme: &Theme, is_win11: bool, transparency: bool) -> bool {
    theme.backdrop == Backdrop::Glass && is_win11 && transparency
}

/// Fade-out timer duration scaled by animation `pace` (never shorter than `FADE_MS`).
pub fn fade_duration_ms(pace: f32) -> u32 {
    ((FADE_MS as f32 * pace.clamp(0.25, 4.0)).round() as u32).max(FADE_MS)
}

/// Inner 1 DIP glass rim border colour for `theme`.
pub fn shell_rim_color(theme: &Theme) -> Rgba {
    Rgba(theme.text.0, theme.text.1, theme.text.2, RIM_ALPHA)
}

/// Footer background fill matching `docs/design/STARTMENU_SPEC.md`.
pub fn footer_fill_color(theme: &Theme) -> Rgba {
    if theme.text.0 > 0x80 {
        Rgba(0x12, 0x10, 0x1D, 0x88)
    } else {
        Rgba(0x00, 0x00, 0x00, 0x10)
    }
}

/// Overlay context menu background fill matching `docs/design/STARTMENU_SPEC.md` (`#1E1C2EF2`).
pub fn context_menu_fill(theme: &Theme) -> Rgba {
    if theme.text.0 > 0x80 {
        Rgba(0x1E, 0x1C, 0x2E, 0xF2)
    } else {
        Rgba(0xF5, 0xF5, 0xF7, 0xF2)
    }
}

/// Draws the base Start Menu chrome (footer surface, top border, and glass rim).
pub fn draw_shell_chrome(p: &mut Painter, size: (f32, f32), theme: &Theme) {
    let footer = footer_rect(size);
    p.round_rect(footer, 0.0, footer_fill_color(theme));
    let border = RectF { x: 0.0, y: footer.y, w: size.0, h: 1.0 };
    p.round_rect(border, 0.0, Rgba(theme.text.0, theme.text.1, theme.text.2, FOOTER_BORDER_ALPHA));
    p.round_rect_stroke(RectF { x: 0.0, y: 0.0, w: size.0, h: size.1 }, PANEL_RADIUS, RIM_WIDTH, shell_rim_color(theme));
}

fn register_class() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let Ok(instance) = GetModuleHandleW(None) else { return };
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
    });
}

/// Shows `hwnd` topmost and brings it to the foreground. Call outside `HOST` borrows.
pub(crate) fn activate_hwnd(hwnd: HWND) {
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE);
        let _ = SetForegroundWindow(hwnd);
    }
}

/// Gives keyboard focus to `hwnd`. Call outside `HOST` borrows.
pub(crate) fn focus_hwnd(hwnd: HWND) {
    unsafe {
        let _ = SetForegroundWindow(hwnd);
    }
}

/// Requests closing `hwnd` asynchronously. Call outside `HOST` borrows.
pub(crate) fn request_close(hwnd: HWND) {
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

/// Arms `WM_MOUSELEAVE` notifications for `hwnd`.
pub(crate) fn track_mouse_leave(hwnd: HWND) -> bool {
    let mut tme = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    unsafe { TrackMouseEvent(&mut tme).is_ok() }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_ACTIVATE && (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
        request_close(hwnd);
        return LRESULT(0);
    }
    if let Some(r) = super::route(hwnd, msg, wp, lp) {
        return r;
    }
    // The Start Menu host owns the window lifetime; never let Windows destroy it directly.
    if msg == WM_CLOSE {
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Floating glass popup window hosting the Start Menu visual tree.
pub struct StartMenuWindow {
    pub hwnd: HWND,
    visual: IslandVisual,
    scale: f32,
    pub size: (f32, f32),
    pub rect: RectI,
    origin: Vector2,
    pace: f32,
}

impl StartMenuWindow {
    /// Creates a hidden Start Menu window positioned at `placement`.
    /// Call `draw_shell` (or `draw`) and then `show` to animate it in.
    pub fn open(dev: &RenderDevice, theme: &Theme, placement: Placement, scale: f32, pace: f32) -> Result<StartMenuWindow> {
        register_class();
        let s = scale.max(0.5);
        let (w, h) = (placement.rect.width().max(1), placement.rect.height().max(1));
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP,
                CLASS,
                w!("PixelPerch Start Menu"),
                WS_POPUP,
                placement.rect.left,
                placement.rect.top,
                w,
                h,
                None,
                None,
                Some(GetModuleHandleW(None)?.into()),
                None,
            )?
        };
        let built = (|| {
            // Only Windows 11 supports host backdrop blur; Windows 10 uses the denser tint fallback.
            if crate::winver::is_11() {
                let on = BOOL(1);
                unsafe {
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_USE_HOSTBACKDROPBRUSH,
                        (&on as *const BOOL).cast(),
                        size_of::<BOOL>() as u32,
                    );
                }
            }
            let mut visual = IslandVisual::new(dev, hwnd)?;
            visual.set_pace(pace);
            visual.set_theme(theme)?;
            visual.resize_content(dev, w as f32, h as f32)?;
            let size = Vector2 { x: w as f32, y: h as f32 };
            visual.set_shape(size, Vector2 { x: 0.0, y: 0.0 }, PANEL_RADIUS * s, None, 0.0, false)?;
            Ok(visual)
        })();
        match built {
            Ok(visual) => Ok(StartMenuWindow {
                hwnd,
                visual,
                scale: s,
                size: placement.size_dip,
                rect: placement.rect,
                origin: Vector2 { x: placement.origin_px.0, y: placement.origin_px.1 },
                pace,
            }),
            Err(e) => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                Err(e)
            }
        }
    }

    /// Paints onto the Start Menu's content surface in DIP coordinates,
    /// mirroring automatically in right-to-left languages.
    pub fn draw(&self, dev: &RenderDevice, text: &TextCache, theme: &Theme, f: impl FnOnce(&mut Painter)) -> Result<()> {
        draw_on(self.visual.content_surface(), &dev.dwrite, text, theme, self.scale, |p| {
            if crate::i18n::rtl() {
                p.mirror(self.size.0);
            }
            f(p);
        })
    }

    /// Paints the base shell chrome (footer surface, divider, inner rim border).
    pub fn draw_shell(&self, dev: &RenderDevice, text: &TextCache, theme: &Theme) -> Result<()> {
        let size = self.size;
        self.draw(dev, text, theme, |p| draw_shell_chrome(p, size, theme))
    }

    /// Updates the theme backdrop and animation pace live.
    pub fn set_theme(&mut self, theme: &Theme, pace: f32) -> Result<()> {
        self.pace = pace;
        self.visual.set_pace(pace);
        self.visual.set_theme(theme)
    }

    /// Plays the spring pop-in animation without pumping foreground messages.
    pub fn pop_in(&self) {
        if let Err(e) = self.visual.pop(self.origin, true) {
            log::debug(&format!("startmenu pop-in animation failed: {e}"));
        }
    }

    /// Shows the window with a spring pop-in animation and takes focus so
    /// clicking outside or pressing Escape dismisses it.
    pub fn show(&self) {
        self.pop_in();
        activate_hwnd(self.hwnd);
    }

    /// Makes the window click-through, plays the pop-out fade animation, and
    /// arms the teardown timer.
    pub fn fade_out(&self) {
        unsafe {
            let ex = GetWindowLongW(self.hwnd, GWL_EXSTYLE);
            let next = ex | WS_EX_TRANSPARENT.0 as i32 | WS_EX_NOACTIVATE.0 as i32;
            let _ = SetWindowLongW(self.hwnd, GWL_EXSTYLE, next);
        }
        if let Err(e) = self.visual.pop(self.origin, false) {
            log::debug(&format!("startmenu fade-out animation failed: {e}"));
        }
        unsafe {
            SetTimer(Some(self.hwnd), TIMER_FADE, fade_duration_ms(self.pace), None);
        }
    }

    /// Moves the compositor hover highlight to `r` (DIP), or fades it out.
    pub fn show_hover(&mut self, r: Option<RectF>, theme: &Theme) {
        let s = self.scale;
        let px = r
            .map(|r| self.shown_at(r))
            .map(|r| RectF { x: r.x * s, y: r.y * s, w: r.w * s, h: r.h * s });
        let col = Rgba(theme.text.0, theme.text.1, theme.text.2, HOVER_ALPHA);
        if let Err(e) = self.visual.set_highlight_now(px, HOVER_RADIUS * s, col) {
            log::debug(&format!("startmenu hover highlight failed: {e}"));
        }
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Converts a client point (physical px) into DIPs, mirroring for RTL.
    pub fn to_dip(&self, x: i32, y: i32) -> (f32, f32) {
        super::layout::client_to_dip(x, y, self.scale, self.size.0, crate::i18n::rtl())
    }

    /// Where a rectangle drawn at `r` appears on screen (flipped for RTL).
    pub fn shown_at(&self, r: RectF) -> RectF {
        visual_rect(r, self.size.0, crate::i18n::rtl())
    }
}

impl Drop for StartMenuWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_FADE);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backdrop_blur_requires_glass_win11_and_transparency() {
        let glass = Theme::default();
        let solid = Theme { backdrop: Backdrop::Solid, ..Theme::default() };

        assert!(uses_backdrop_blur(&glass, true, true));
        assert!(!uses_backdrop_blur(&glass, false, true));
        assert!(!uses_backdrop_blur(&glass, true, false));
        assert!(!uses_backdrop_blur(&solid, true, true));
    }

    #[test]
    fn fade_duration_scales_with_pace_and_keeps_minimum() {
        assert_eq!(fade_duration_ms(0.6), FADE_MS);
        assert_eq!(fade_duration_ms(1.0), FADE_MS);
        assert_eq!(fade_duration_ms(1.5), 240);
    }

    #[test]
    fn shell_colors_adapt_to_dark_and_light_themes() {
        let dark = Theme::default();
        assert_eq!(shell_rim_color(&dark), Rgba(0xFF, 0xFF, 0xFF, RIM_ALPHA));
        assert_eq!(footer_fill_color(&dark), Rgba(0x12, 0x10, 0x1D, 0x88));

        let light = Theme {
            text: Rgba(0x1C, 0x1C, 0x1E, 0xFF),
            ..Theme::default()
        };
        assert_eq!(shell_rim_color(&light), Rgba(0x1C, 0x1C, 0x1E, RIM_ALPHA));
        assert_eq!(footer_fill_color(&light), Rgba(0x00, 0x00, 0x00, 0x10));
    }
}
