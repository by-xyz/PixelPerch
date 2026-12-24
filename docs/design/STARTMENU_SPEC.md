# Start Menu Design Specification

Approved visual tokens and layout reference for the PixelPerch floating glass Start Menu. Editable mockup: [startmenu-design.figcraft](startmenu-design.figcraft) (created with `figcraft-cli.exe`).

## Shared Visual System

| Token / Property | Value |
| --- | --- |
| Panel Size | `620 × 672 DIP` |
| Panel Corner Radius | `20 DIP` |
| Gap from Glass Dock | `14 DIP` (clamped inside target monitor work area) |
| Glass Surface Fill | `#1B1928D4` (follows active `Theme` tint/opacity at runtime) |
| Backdrop Blur | `36` on Windows 11 (`winver::is_11()`); denser solid/translucent tint fallback on Windows 10 |
| Inner Rim Border | `1 DIP`, `#FFFFFF24` |
| Footer Surface | `h: 56 DIP`, `#12101D88`, top border `1 DIP #FFFFFF16` |
| Text Primary / Secondary / Dim | `#F5F6FA` / `#A6AAC0` / `#7D819A` |
| Accent | `#3CE3EC` (active theme accent at runtime) |
| Danger (Shut down hover) | Icon/text `#FF7B89`, fill `#E5394B38` |
| Fonts | `Segoe UI Variable` (Win11) / `Segoe UI` (Win10); `Inter` in FigCraft mockup |
| Icons | App icons via `search::shell` / `icon_pixels`; UI glyphs via Segoe Fluent Icons with `old_glyph` MDL2 fallback |

## Three Reference States

### 1. `01-Home` (Pinned & Recent)
- **Search bar**: `h: 42 DIP`, pill radius `21 DIP`, fill `#FFFFFF12`, border `1 DIP #FFFFFF1D`, magnifier icon, placeholder `"Search apps, files, settings..."`, `Alt+Space` keycap hint.
- **Pinned section**: header `"Pinned"` + `"All apps ›"` glass pill button (`90 × 28 DIP`, radius `8`).
- **Pinned grid**: `6 × 3` grid (`94 × 84 DIP` cells), `42 × 42 DIP` squircle app tiles (`cornerRadius: ~11`), centered `11.2 DIP` label, subtle hover highlight (`#FFFFFF18`, radius `11`).
- **Divider**: `1 DIP #FFFFFF16`.
- **Recent section** (controlled by `startmenu.show_recent`): header `"Recent"` + `"Clear"` action, `2 × 2` compact cards (`h: 54 DIP`, radius `11`, `34 × 34 DIP` icon, title + muted detail).
- **Footer**: user initials/avatar + display name on left; Folder, Settings, and Power buttons on right.

### 2. `02-All-Apps-Power` (All Apps A–Z & Power Flyout)
- Header `"All apps"` + `"‹ Back"` button (`76 × 28 DIP`).
- Clipped scrollable viewport (`h: 478 DIP`) with alphabetical headers (`A`, `C`, `D`, ... in accent color), `36 DIP` app rows (`26 × 26 DIP` icon, name, hover `Pin` pill action), thin `4 DIP` scrollbar track/thumb on right.
- **Power flyout**: `182 × 160 DIP`, radius `13`, fill `#1E1C2EF2`, blur `28`, border `1 DIP #FFFFFF2A`, anchored above the footer Power button with `Lock`, `Sleep`, divider, `Restart`, and `Shut down`.

### 3. `03-Search` (Live Search Results)
- Focused search bar: accent border `1.5 DIP #3CE3ECB3`, caret bar, clear `×` button.
- Grouped ranked results: `"Best match"` (selected row `#FFFFFF18`, `Enter` keycap), `"Settings & Windows tools"`, and `"Files"` (`Ctrl+Enter` hint).
- Keyboard hints strip above footer: `↑↓ Navigate · Enter Open · Ctrl+Enter Show folder · Esc Clear`.

## Issue Mapping

- **Issue #2** (Phase 1): `[startmenu]` config schema & pinned apps persistence.
- **Issue #3** (Phase 2): Floating glass window shell, spring animation, positioning, dismissal.
- **Issue #4** (Phase 3): Embedded Search bar & live results (`03-Search`).
- **Issue #5** (Phase 4): Pinned 6×3 grid, All Apps A–Z list, Recent cards (`01-Home`, `02-All-Apps-Power`).
- **Issue #6** (Phase 5): Footer user profile & Power flyout (`02-All-Apps-Power`).
- **Issue #7** (Phase 6): Glass Dock Start button, `Win`-key hook (`VK_NOTHING`), Settings UI.
