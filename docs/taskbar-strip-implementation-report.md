# Taskbar Strip mode and two-row tray hover — implementation evidence

## Taskbar Strip window order and full-screen behavior

The strip requests topmost window order when it fits inside the taskbar. Within the same Windows window band, it can sit above Explorer's taskbar and below an overlapping flyout. Above the taskbar, including placement fallback, it uses the same **Keep desktop widget on top** preference and window-order policy as Floating, Screen Edge, and Compact HUD. Strip-anchored previews and Overview popups stay above the strip. The standard Overview window follows normal desktop window order.

The native coordinator checks in-taskbar order as Start or the network flyout opens and closes. It uses existing foreground, reorder, and window visibility events, pre-filters irrelevant WinEvents before acquiring the hook lock, and combines queued checks. It queries read-only `GetWindowBand` dynamically from `user32.dll` (degrading safely when absent) so higher-band shell flyouts (`StartMenuExperienceHost`, `ShellHost`, `ShellExperienceHost`) never block same-band taskbar recovery or cause cross-band relative insert attempts, while temporary OS band elevation of `Shell_TrayWnd` defers cleanly without futile `SetWindowPos` writes or spurious coordination faults. The strip keeps its position and Windows retains focus. Hidden and DWM-cloaked windows can retain their places in the window order; tracked higher-band flyouts and same-band covers re-evaluate on dismissal, and visible same-band overlapping popups remain above the strip.

A physical taskbar mouse-up schedules a 180 ms settle check because `WH_MOUSE_LL` runs before Explorer processes the click. An intervening clear check preserves that deadline. If a dismissal leaves the order unresolved, the coordinator checks again at 250, 500, and 900 ms after the initial check. It stops when the strip is back above the taskbar, when the watch ends, or when the sequence runs out. Foreground changes and the post-click check can also start a recovery sequence when order remains unresolved. These checks read window order and can reposition the strip in that order without activation. Explicit hide, full-screen suppression, session lock, mode changes, dragging, and widget menu entry cancel pending timed work. The strip observes the full-screen foreground window's dismissal while suppressed, and known Windows shell flyout `CoreWindow` hosts are excluded from full-screen suppression.

The strip and its hover preview hide when a full-screen foreground app covers the strip's monitor, even when shared full-screen suppression is off. A strip-anchored popup closes on entry. The strip returns without activation after coverage ends if it was kept visible. DWM frame bounds exclude invisible resize borders, and an unavailable foreground reading retains the previous result.

### Show Desktop and calendar dismissal cleanup

The user verified that the in-taskbar strip recovered after clicking **Show Desktop** and after clicking the clock a second time to close the calendar, without selecting another application. This verification was on the build before the cleanup. Placement now passes the taskbar handle from the geometry lookup directly to the window-order watcher. If the lookup only finds a reserved work-area band, the strip uses the existing geometry fallback. The repair branches share one diagnostics emitter and retain their existing event and timer behavior.

The Settings text now explains that Windows can cover the in-taskbar strip. On the interactive Windows 11 desktop, Start and Network raised Explorer's taskbar from band 1 to band 6. The strip stayed visible and topmost in band 1, and Explorer's taskbar remained above it after flyout dismissal until the user activated an app window.

The cleanup passed `npm.cmd run build`, `npm.cmd test` (171 tests), and `npm.cmd run rust:fmt`, `rust:check`, `rust:clippy`, and `rust:test` (189 app tests and 3 autostart tests, with the live protocol probe ignored). The rebuilt debug executable passed `--check-native-topmost`, including native popup stacking. The side-by-side release build is `src-tauri/target/release/Usage-strip-cleanup.exe`. A repeat of the two real clicks on that build remains pending because the validation session had no accessible Explorer desktop.

### Recovery under Start and Network flyouts (2026-12-01)

`Usage-bandfix.exe` still reproduced the failure on the interactive desktop. The previous repair returned early when it found an overlapping window and the strip still had its topmost flag, even if a safe position existed immediately above the taskbar. It also canceled an outstanding post-click check on an early clear observation. The new repair verifies both relevant window orders after a move. If the taskbar is in a higher Windows band, it waits for Explorer to release priority before attempting a Z-order write.

For an interactive trace, enable **Settings → Connection & diagnostics → Enable local diagnostic logging**, save, and open the logs folder from that page. In `widget.jsonl`, use `taskbar_strip_order`, `taskbar_strip_watch`, and `taskbar_strip_repair` to compare Start and Network opening, dismissal with Escape or a taskbar click, and the normal app click if the strip is still covered. The records include event source, visibility, suppression, window bands, taskbar order before and after, and repair results. Window titles and handles are excluded. The original isolated validation did not have an Explorer shell. The later interactive trace is summarized above.

| Check | Actual result |
| --- | --- |
| `npm.cmd run build` and `npm.cmd test` | Passed, including 171 frontend tests. |
| `npm.cmd run rust:fmt`, `npm.cmd run rust:check`, `npm.cmd run rust:clippy`, and `npm.cmd run rust:test` | Passed, including 189 app tests and 3 autostart tests. The live protocol probe was ignored. |
| `src-tauri/target/debug/Usage.exe --check-native-topmost` | Passed with 95 assertions. Simulated flyout fixtures verified in-place ordering below a flyout, the post-click check surviving an early clear observation, delayed recovery without a foreground event, and three follow-ups when taskbar order stayed blocked. Native popup activation was skipped because the session had no foreground window. |
| `cargo rustc --release --manifest-path src-tauri/Cargo.toml --locked --bin Usage --features tauri/custom-protocol -- -C extra-filename=-strip-recovery` | Passed. The side-by-side binary is at `src-tauri/target/release/Usage-strip-recovery.exe` for interactive verification. |

### Initial topmost validation

| Validation | Result |
| --- | --- |
| `npm.cmd run build` and `npm.cmd test` | Passed, including all 171 frontend tests. |
| `npm.cmd run rust:fmt`, `npm.cmd run rust:check`, `npm.cmd run rust:test`, and `npm.cmd run rust:clippy` | Passed. Rust ran 186 app tests and 3 autostart tests. The live protocol gate was ignored. |
| `cargo build --manifest-path src-tauri/Cargo.toml --locked --bin Usage --features tauri/custom-protocol` | Passed. Used the existing Cargo toolchain after `npm.cmd run desktop:build -- --debug` could not load the installed Tauri CLI's Windows binding. |
| `src-tauri/target/debug/Usage.exe --check-native-topmost` | Passed in an isolated Windows 11 session, build 26300. Synthetic windows exercised both placements and desktop preference values, reorder recovery under a higher flyout, native hide/minimize/demotion, full-screen suppression and recovery, unchanged foreground, and explicit hide. An unchanged order produced zero repair writes. Native popup stacking was skipped because the session denied foreground activation. The Rust test verified that full-screen entry closes a strip-anchored popup. See `src-tauri/target/validation/native-topmost/result.log`. |

### Popup dismissal follow-up (2026-11-30)

The reported build recovered after Show Desktop. Start, the network flyout, and taskbar thumbnails could leave the strip covered until another window gained focus. A native fixture confirmed that hide and DWM cloak can leave the predecessor and foreground unchanged.

The rebuilt debug executable passed `src-tauri/target/debug/Usage.exe --check-native-topmost` on isolated Windows 11 build 26300. It recovered within one second after synthetic popup hide, cloak, and destruction without a foreground switch. An overlapping popup kept priority, an unchanged order produced zero repair writes, and a dismissal with another popup still visible fired exactly one timed follow-up. The check also passed both placements at 114% scale, a too-short taskbar fallback, native visibility and style recovery, full-screen exit by resize or hide, and explicit hide. The session denied foreground activation for the native popup stacking fixture.

`npm.cmd run build`, `npm.cmd run rust:fmt`, `npm.cmd run rust:check`, `npm.cmd run rust:test`, and `npm.cmd run rust:clippy` passed. Rust ran 186 app tests and 3 autostart tests with the live protocol check ignored. Live Start, network flyout, thumbnail, popup stacking, multi-monitor, and idle CPU checks remain open on interactive Windows 10 and 11 desktops.

`cargo build --release --manifest-path src-tauri/Cargo.toml --locked --bin Usage --features tauri/custom-protocol` passed and produced `src-tauri/target/release/Usage.exe` for interactive retesting.

### Keeping the strip visible while a flyout is open (2026-11-30)

The isolated `Usage.exe --check-native-topmost` run passed on Windows 11 build 26300. At 114% strip scale it confirmed that a taskbar reorder is repaired while a simulated non-overlapping flyout remains open, including when the relative move is deliberately refused. Both repairs preserved strip position and foreground focus. An unchanged order produced zero repair writes. Overlapping popups kept priority, and above-taskbar placement followed the desktop preference with both values, including when an inside-taskbar placement was too short. The native check also passed explicit hide and full-screen suppression and recovery.

`npm.cmd run build`, `npm.cmd test` (171 tests), `npm.cmd run rust:fmt`, `npm.cmd run rust:check`, `npm.cmd run rust:test` (186 app and 3 autostart tests, live protocol gate ignored), and `npm.cmd run rust:clippy` passed. `cargo build --release --manifest-path src-tauri/Cargo.toml --locked --bin Usage --features tauri/custom-protocol` rebuilt `src-tauri/target/release/Usage.exe`. The open Start and network flyout cases and Show Desktop still need real desktop testing on Windows 10 and 11.

### Band-aware Start & Network flyout recovery (2026-11-30)

Live Windows 11 testing showed that opening Start or the Network flyout could leave the taskbar covering the in-taskbar strip both while the flyout was open and after dismissing it via `Esc`, a second click on Start/Network, or clicking empty taskbar, until clicking a normal app window. Investigation identified cross-band `strip_cover` / `topmost_above` walks, untracked higher-band flyout dismissals (`EVENT_OBJECT_CLOAKED` / `EVENT_OBJECT_HIDE`), a latched `order.failed` signature that was not cleared on flyout dismissal or foreground transitions, pre-dispatch `WH_MOUSE_LL` taskbar click timing, and missing shell-host `CoreWindow` exclusions in `foreground_window_rect`.

| Validation | Result |
| --- | --- |
| `npm.cmd run rust:fmt`, `npm.cmd run rust:check`, `npm.cmd run rust:clippy` | Passed (`-D warnings`). |
| `npm.cmd run rust:test` | Passed — 189 app tests + 3 `auto-launch` tests (1 live probe ignored), including 3 new `native_windows::tests` covering `StripOrder` flyout ring tracking, `same_band_values`, and Windows shell `CoreWindow` host filtering. |
| `npm.cmd run build` and `npm.cmd test` | Passed — TypeScript check, Vite production bundle, and 171 / 171 frontend tests. |
| `src-tauri/target/debug/Usage.exe --check-native-topmost` | Passed (`native-check result=pass` in `src-tauri/target/validation/native-topmost/result.log`), including new `strip_band_check` assertions verifying recovery above the taskbar with an overlapping higher-band flyout, zero writes and zero `window_diagnostic` fault while the taskbar is band-elevated, automatic recovery on flyout cloak without a foreground switch, and zero steady-state follow-up timers. Native popup stacking remained skipped because the unattended session denied foreground activation. |
| Side-by-side release build (`cargo rustc --release ... -C extra-filename=-bandfix`) | Passed; produced `src-tauri/target/release/Usage-bandfix.exe` (`Usage.exe` was locked by an active instance). |

Interactive Windows 10 and 11 desktop verification remains required for live Start and Network flyout open/close (`Esc`, second click, empty taskbar, desktop, and normal app window) and optional `taskbar_strip_order` diagnostic log inspection.

Date: 2026-11-27
Specification: [Two-line taskbar strip design](taskbar-two-line-display-design.md) (Phase 1 §§1–6 & §8, §5.2 opt-in unparented in-taskbar transparent overlay, and §7.1 two-row tray hover preview and native tooltip; §7.2 dynamic RGBA tray icon remains deferred).
Application version baseline: **0.1.5** (settings schema **13 → 14**). No dependencies, lockfiles, Tauri capabilities, Codex protocol reads, or installer/release artifacts were changed.

## Neutral text, aligned readings, and border controls — 2026-11-27

The strip uses neutral text and the app’s regular-weight Segoe UI Variable and Segoe UI font stack with tabular digits. The period labels align left and the percentages align right. The reset times start immediately after the shared middle-dot column. Words mode leaves eight logical pixels of padding after `5h` and `7d` at default text size, and Badges mode shows the circular `5` and `W` labels. The existing bold and higher-contrast options apply to every text column, and the quota bars retain the active Light or Dark swatches.

The strip fits the visible readings up to 112 logical pixels at 100% scale, with 2 pixels of side padding and up to 16 additional pixels for the status indicator. Both rows share columns sized to their readings. The existing window anchor is used when the strip resizes. Countdown text follows the compact format, including `2h3m` and `2h`.

**Display → Taskbar Strip** groups placement, transparency, the outline, and micro bars. The border preference is saved in schema 14 as `taskbarStripBorder`. It defaults to Automatic when absent. Automatic follows the shared border preference for opaque cards and hides the outline when transparent. Show and Hide apply independently of background paint. Windows high contrast keeps its system outline and opaque background. The Taskbar Strip appearance settings use the existing live preview, Save, and Cancel flow.

Rust publishes the active transparency state after placing the window and configuring its native region. That state drives webview paint. The strip stays clear under the pointer when transparent. Moving above the taskbar, turning off Windows transparency effects, turning on Windows high contrast, or losing native composition uses an opaque fallback while preserving the preference. Inside the taskbar the strip follows the Windows taskbar theme. Above it the strip follows the app theme.

### Validation for the neutral-text and border update

| Check | Result |
| --- | --- |
| `npm.cmd test` | Passed, 171 tests. Includes both label styles, unknown periods, border policy, the Light/Dark swatch editor, and fallback messaging. |
| `npm.cmd run build` | Passed, including TypeScript checking and the production Vite build. |
| `npm.cmd run rust:fmt`, `npm.cmd run rust:check`, `npm.cmd run rust:clippy` | Passed. |
| `npm.cmd run rust:test` | Passed, 184 application tests and 3 autostart tests. The live protocol probe remained ignored. |
| `npm.cmd run desktop:build` | The installed Tauri CLI binding failed to load with `ERR_DLOPEN_FAILED`. |
| `cargo build --release --manifest-path src-tauri/Cargo.toml --locked --features tauri/custom-protocol` | Passed. Built the executable used for isolated Windows validation. |
| `Usage.exe --check-native-compact-options` | Passed, 194 assertions. Covered all-column readability controls, equal widths, fitting wide readings, app and taskbar theme selection, native and webview transparency, independent border paint, widget scale, and live preview, Cancel, and Save. See `src-tauri/target/validation/native-compact-options/result.log`. |
| `Usage.exe --check-native-appearance` | Passed, 871 assertions. Includes Taskbar Strip and existing compact widget and dashboard appearance checks. See `src-tauri/target/validation/native-appearance/result.log`. |

The Arial layout passed all 20 focused frontend tests (`node --test tests/taskbar-strip.test.mjs tests/compact-layout.test.mjs tests/compact-scaling.test.mjs tests/presentation.test.mjs`), the frontend build, Rust formatting, and four targeted Rust tests covering Taskbar Strip defaults and sizing. The isolated `Usage-arial.exe --check-native-compact-options` check passed for both label styles and font weights, including column alignment and room for `99.9%` and `23h59m`.

During the Arial build, Windows denied replacement of the existing `Usage.exe`. The release build succeeded with `cargo rustc --release --manifest-path src-tauri/Cargo.toml --locked --bin Usage --features tauri/custom-protocol -- -C extra-filename=-arial` and the verified copy is at `src-tauri/target/release/Usage-arial.exe`.

The Segoe UI layout passed 15 focused frontend tests, the frontend build, and the Rust formatting check. The release build produced `src-tauri/target/release/Usage.exe`. Its `--check-native-compact-options` run passed for both label styles and weights, including reset alignment beside the dot and room for the longest standard readings.

Content fitting passed 20 focused Taskbar Strip, sizing, and countdown tests, the frontend build, and the Rust formatting check. The isolated Windows compact-options check verified that the strip shrinks for short times, expands for wide readings, and retains column alignment in Words and Badges mode at both weights. Windows denied replacement of `Usage.exe`, so the release build used `cargo rustc --release --manifest-path src-tauri/Cargo.toml --locked --bin Usage --features tauri/custom-protocol -- -C extra-filename=-fit`. The tested copy is `src-tauri/target/release/Usage-fit.exe`.

The period separators passed all five focused Taskbar Strip tests, the frontend build, and the Rust formatting check. The Windows compact-options check on the rebuilt `Usage.exe` verified aligned pipes in Words mode and compact fit in both label styles.

The spacing update passed all five focused Taskbar Strip tests, the frontend build, and the Rust formatting check. The isolated Windows compact-options check measured the gap between the label and percentage in Words mode and verified that wide readings still fit. Windows denied replacement of `Usage.exe`, so the tested release is `src-tauri/target/release/Usage-spaced.exe`.

Manual checks remain for the physical pointer over the transparent strip, the effect of toggling Windows transparency and high contrast live, mixed-DPI monitor movement, and an actual Explorer restart on interactive Windows 10 and 11 desktops. The isolated Windows session exercised taskbar-band geometry and webview rendering using synthetic data.

## Phase 2 increment — Unparented in-taskbar overlay & transparent text-only style (2026-11-27)

Added user-requested in-taskbar placement and transparent background styling for **Taskbar Strip** without `SetParent` shell injection or DeskBand COM extensions:

- **Settings (`widget_appearance.rs`, `widgetAppearance.ts`, `WidgetAppearanceSettings.tsx`):**
  - `widgetAppearance.taskbarStripInTaskbar` (default `true`, serde-default backward-compatible with schema v14): places the unparented `TaskbarStrip` shell window inside the horizontal Windows taskbar band flush left of `TrayNotifyWnd` (or the system tray icon / right-edge fallback), vertically centered inside the taskbar height. Automatically falls back to Phase 1 bottom-right work-area docking above the taskbar when unchecked, auto-hide (`ABS_AUTOHIDE`) is enabled, the taskbar is vertical/missing, or the scaled strip exceeds taskbar height (`bar.height + 4 * scale`).
  - `widgetAppearance.taskbarStripTransparent` (default `true`): hides the card background gradient and outer border while placed inside the taskbar (`appearance.taskbarOverlayActive === true`), leaving crisp color-coded quota text (and optional 2 px micro bars via `taskbarStripShowBars`) over the native Windows taskbar chrome with a subtle native hover tint. Automatically stays opaque when fallen back above the taskbar, when Windows High Contrast is active, or when DWM composition is unavailable.
  - Both controls participate in live temporary preview via `display_preview::Patch` and revert cleanly on Cancel.
- **Win32 coordination (`native_windows.rs`, `geometry.rs`, `windows.rs`, `service.rs`):**
  - Added `native_windows::taskbar_band(monitor, work)` inspecting `Shell_TrayWnd` / `Shell_SecondaryTrayWnd` + `TrayNotifyWnd` (with OS work-area band fallback when `Shell_TrayWnd` is not exposed in an isolated desktop session) and pure `geometry::taskbar_overlay_rect(...)`.
  - Added `native_windows::is_above_taskbar(...)`, `raise_above_taskbar(...)`, taskbar mouse-up Z-order repair in `WH_MOUSE_LL`, and `clear_window_region(...)` (executed on the owning UI thread via `on_window_thread`) to remove GDI corner clipping while transparent.
  - Preserves horizontal dragging and Left/Right arrow nudging inside the taskbar band, with **Reset position** snapping back flush left of `TrayNotifyWnd`.
  - Forces `topmost: true` on `shell`, `preview`, and `main` popup while `taskbar_overlay_active` is active so the strip stays above `Shell_TrayWnd` and popups stay above the strip (while fullscreen suppression still hides it cleanly).
  - Replaced full `state.appearance = platform::appearance(...)` overwrites in `service.rs` with `refresh_platform_appearance(...)` so coordinator-owned fields (`taskbar_overlay_active`, `placement_constraints`) are never clobbered on settings save or 60-second reconciliation.

### Phase 2 validation (2026-11-27)

| Check | Actual result |
| --- | --- |
| `npm.cmd run typecheck` | **Passed** (0 errors). |
| `npm.cmd test` | **Passed — 170 / 170 tests** (including new `taskbarStripInTaskbar` / `taskbarStripTransparent` default, resolution, and disabled-state Settings assertions in `tests/taskbar-strip.test.mjs`). |
| `npm.cmd run build` | **Passed**. |
| `npm.cmd run rust:fmt`, `rust:check`, `rust:clippy` | **Passed** (`-D warnings`). |
| `npm.cmd run rust:test` | **Passed — 184 app tests + 3 `auto-launch` tests passed; 1 live probe ignored**, including new `geometry::tests::taskbar_overlay_places_flush_left_of_tray_and_falls_back_cleanly` and extended `widget_appearance` / `display_preview` tests. |
| Release executable build (`cargo rustc --release --locked --bin Usage --features tauri/custom-protocol -- -C extra-filename=-taskbar`) | **Passed** (`src-tauri/target/release/Usage-taskbar.exe`, **14,134,272 bytes**, SHA-256 `80FD874E3E49F6D838A3CD142BBA3EEB79F5B4347CF376BA8875D17FD82BC2CD`; built side-by-side because `Usage.exe` was locked by an active instance). |
| `Usage-taskbar.exe --check-native-compact-options` | **Passed — `native-check result=pass` (188 / 188 pass assertions)**, including `taskbar-strip-positioned-inside-taskbar-band=pass`, `taskbar-strip-transparent-clears-window-region=pass`, and `taskbar-strip-in-taskbar-transparent=pass` in both Light and Dark themes. |
| `Usage-taskbar.exe --check-native-appearance` | **Passed — `native-check result=pass` (865 pass assertions)**. |

Manual Windows 10/11 verification remains required for real `Shell_TrayWnd` / `TrayNotifyWnd` placement, taskbar click Z-order recovery, Win+D, Light/Dark acrylic readability, auto-hide fallback, and Explorer restart recovery.

---

## Summary of implemented behavior (Phase 1 + §7.1)

### 1. Settings schema v14, migration, and Rust policy (`src-tauri/src/`)

- **Fifth display mode (`DisplayMode::TaskbarStrip` / `"taskbar-strip"`):** Added to `model.rs`, `windows.rs`, `compact_sizing.rs`, `interaction.rs`, `lib.rs` (tray *Display mode* submenu), and `Settings::validate()` allowlists (`placements`, `snap_anchors`, `visible_periods`, `reset_countdowns`).
- **Schema 13 → 14 migration (`storage.rs`):** Preserves existing settings, reminders, revisions, placements, and legacy unanchored modes while injecting the default `"taskbar-strip"` placement `(0, 0)` and bottom-right work-area snap anchor (`HorizontalAnchor::Right`, `VerticalAnchor::Bottom`). Newer schemas (`> 14`) remain protected from overwrite.
- **Taskbar-strip appearance controls (`widget_appearance.rs`, `display_preview.rs`, `compact_sizing.rs`):**
  - `widgetAppearance.taskbarStripShowBars` (default `true`): propagated into `EffectiveAppearance` so live temporary display previews update immediately and revert cleanly on Cancel.
  - `widgetAppearance.taskbarStripScalePercent` (default `100`, validated `80..=300`): shares the per-monitor client-space fitting policy and fallback-to-100% logic with Edge and HUD.
  - Base logical dimensions at 100% text/scale: `122 × 42` (both periods, bars On), `122 × 36` (both periods, bars Off), `122 × 28` (single period, bars On), `122 × 24` (single period, bars Off), plus `+16 px` width (`138 px`) when a status warning or critical `!` indicator is active.
- **Windows taskbar polarity (`platform.rs`, `service.rs`, `model.rs`):**
  - Reads `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\SystemUsesLightTheme` into `Appearance.system_resolved_theme` (falling back to `AppsUseLightTheme` when absent; overridden by explicit Light or Dark theme preference).
  - Computes `Appearance.taskbar_widget` from `system_resolved_theme` while keeping `Appearance.resolved_theme` and `Appearance.widget` on `AppsUseLightTheme` for all other surfaces (including Tray Hover Preview, Overview, Floating, Screen Edge, and Compact HUD).
- **Window coordination & Explorer recovery (`windows.rs`, `native_windows.rs`, `service.rs`):**
  - Defaults `TaskbarStrip` to bottom-right work-area docking (`default_anchors()`), `8 px` scaled corner rounding, centered hover preview, and click-to-Overview popup above/below the strip.
  - Registers `RegisterWindowMessageW("TaskbarCreated")` in `native_windows::initialize()` and handles it in `control_proc` by dispatching `Action::Appearance` and `Input::Layout` to re-query polarity and re-clamp/re-dock after an Explorer restart.
  - Fixed a pre-existing bug in `windows.rs` where foreground `activation_denied` dispatched `Input::Reconcile` (which runs sleep/clock-resume stale-marking in `service.rs`) instead of `Input::Environment`, and guarded `freshness_deadline` expiration during synthetic presentation checks so static fixtures do not expire mid-validation.

### 2. Frontend Taskbar Strip surface, Settings UI, and §7.1 Tray Hover / Tooltip (`src/`)

- **Two-line Taskbar Strip (`src/taskbarStrip.ts`, `src/TaskbarStripReadings.tsx`, `src/WidgetContents.tsx`, `src/SurfaceView.tsx`, `src/styles.css`):**
  - Renders strict CSS Grid rows (`22 px` colon label `5h:` / `Wk:` + `35 px` right-aligned tabular remaining `%` + `1fr` right-aligned reset countdown) using the active theme's contrast-checked `--quota-five-hour-text` and `--quota-weekly-text` tokens and exact `122 px` / `138 px` border-box geometry.
  - Formats non-standard window durations honestly (`1h:`, `1d:`, `17m:`) and unknown durations as `P1:` / `P2:`; displays `<1%` with a `2 px` (`0.125rem`) minimum visible sliver, `due?` for elapsed unconfirmed resets, hollow dashed tracks for unavailable values, muted italic styling for retained/stale values, and a critical `!` glyph when `ordinaryUsageAllowed === false`.
  - Omits `.micro-bar` DOM elements completely when `taskbarStripShowBars` is `false`.
  - Applies `systemResolvedTheme` and `taskbarWidget` **only** to the docked `shell` surface when `mode === "taskbar-strip"`. Windows High Contrast / `forced-colors` rules retain system colors.
- **Settings UI (`src/App.tsx`, `src/WidgetAppearanceSettings.tsx`, `src/PeriodSettings.tsx`, `src/visuals.tsx`):**
  - Adds the *Taskbar Strip* mode card and miniature preview (`ModePreview`), *Show micro quota bars in Taskbar Strip* checkbox, *Taskbar Strip size (%)* slider/input (80–300% with per-monitor cap), *Taskbar Strip* period selector (`Both` / `5-hour only` / `Weekly only`), and a taskbar-matched theme editor label when `Follow Windows` has mixed app/taskbar polarity.
- **§7.1 Two-row Tray Hover Preview & native tooltip (`src/summary.ts`, `src/WidgetContents.tsx`, `src-tauri/src/service.rs`):**
  - Upgrades `trayPreview` to two aligned, read-only color-coded rows (`5h:` and `Wk:` with `%` and reset countdowns) plus an optional concise status line for stale, blocked, partial, verifying, or unavailable states. Continues honoring `windows.hoverEnabled` and the standard `resolvedTheme` / `state.appearance.widget` appearance logic.
  - Upgrades the Win32 native tray tooltip (`service::tooltip_at`) to a two-row fresh layout (`5h: 68% · 2h17m\nWk: 42% · 4d12h`) with honest stale/blocked/verifying/partial status priority and strict UTF-16 length capping (`<= 127` UTF-16 code units).

## Validation performed

All checks below ran against the final working tree after the last code edit unless noted. No live Codex CLI probe, inference request, credential access, installer build, or remote push was performed.

| Check | Command | Actual result |
| --- | --- | --- |
| Frontend type check | `npm.cmd run typecheck` | **Passed** (0 errors). |
| Frontend policy & layout tests | `npm.cmd test` | **Passed — 170 / 170 tests**, including new `tests/taskbar-strip.test.mjs`, updated `tests/compact-layout.test.mjs`, `tests/compact-scaling.test.mjs` (6 Taskbar Strip fixtures in `tests/fixtures/compact-scaling.json`), `tests/summary.test.mjs` (`trayHoverSummary`), and `tests/quota-presentation.test.mjs`. |
| Frontend production build | `npm.cmd run build` | **Passed** (`dist/` bundled with TypeScript check). |
| Rust formatting check | `npm.cmd run rust:fmt` | **Passed** (root crate and vendored `auto-launch`). |
| Rust compilation check | `npm.cmd run rust:check` | **Passed**. |
| Rust behavioral tests | `npm.cmd run rust:test` | **Passed — 183 app tests + 3 `auto-launch` tests passed; 1 explicit live probe ignored**. Covers schema-14 defaults/migration, `SystemUsesLightTheme` fallback, `taskbar_strip_show_bars` & `taskbar_strip_scale_percent` validation/preview, shared layout fixtures, bottom-right default anchor, `TaskbarStrip` interaction state machine, and two-row 127-UTF16 tooltip capping. |
| Rust lint checks | `npm.cmd run rust:clippy` | **Passed** (`--all-targets -- -D warnings`). |
| Tauri CLI wrapper build | `npm.cmd run desktop:build` | **Blocked by pre-existing environment issue:** installed `@tauri-apps/cli-win32-x64-msvc` native binding fails with `ERR_DLOPEN_FAILED` (consistent with earlier entries in [implementation-report.md](implementation-report.md)). No tooling or `node_modules` changes were made. |
| Embedded release executable build | `cargo build --release --manifest-path src-tauri/Cargo.toml --locked --features tauri/custom-protocol` | **Passed**. Produced `src-tauri/target/release/Usage.exe` (**14,106,624 bytes**, SHA-256 `82EDA8169A0BA40E2928CBCCA67A49B290E459E3BD89B2DF8FAB5352F432C701`). |
| Isolated native compact-options check | `Usage.exe --check-native-compact-options` | **Passed — `native-check result=pass` (182 / 182 pass assertions)** in `src-tauri/target/validation/native-compact-options/result.log`. Verifies Taskbar Strip bold/high-contrast countdowns, `taskbar-strip-micro-bars-off`, uniform scaling (80–300%), rounded regions, oversized rejection, and Settings preview/Cancel/Save reopen. |
| Isolated native appearance check | `Usage.exe --check-native-appearance` | **Passed — `native-check result=pass` (859 pass assertions)** in `src-tauri/target/validation/native-appearance/result.log`. Verifies Taskbar Strip bottom-right `ResetPosition` across `0/8/16/48 px` snap gaps, all preset/theme/border checks, two-row `TrayPreview` showcase styles, `compact_options_check`, dashboard navigation, and Settings preview/Cancel/Save. |
| Isolated native sizing check | `Usage.exe --check-native-sizing` | **Partial (environmental stop at final probe) — 1,711 pass assertions** covering all Taskbar Strip `both`/`five-hour`/`weekly` × `showBars: true/false` layouts (`122×42`, `122×36`, `122×28`, `122×24`), hover/tray preview sizing, `edge_docking`, full `appearance_check`, `reveal_check`, `popup_stacking` (including Taskbar Strip), and `floating_close_to_tray`. Stopped only on the final `activation_fallback` precondition (`activation-denial-precondition-inactive-popup`) because `GetForegroundWindow()` returned `0` after hiding `main` in an unattended desktop session. |
| Whitespace & process cleanup | `git diff --check` and `Get-Process -Name Usage` | **Passed**; zero lingering `Usage.exe` processes after validation. |

## Remaining manual Windows verification

Automated synthetic checks do not replace manual verification on real Windows 10 and Windows 11 desktops:

- [ ] Inspect Taskbar Strip inside and above the taskbar clock on Windows 10 and Windows 11 with micro bars **On** (up to `112 × 42`) and **Off** (up to `112 × 36`). Watch the anchor as short and long reset times change the width.
- [ ] Check live mixed Windows polarity with light apps and a dark taskbar. Confirm the strip uses the taskbar theme inside it and the app theme above it, including when the app theme is set explicitly.
- [ ] **DPI & Text Scaling:** Verify crisp alignment and zero clipping at 100%, 125%, 150%, 175%, and 200% DPI and Windows Text Scale 100%–225%, plus worst-case strings (`100%`, `99.9%`, `<1%`, `23h59m`, `6d23h`, `due?`).
- [ ] **Windows High Contrast / Contrast Themes:** Confirm forced-colors legibility on Taskbar Strip and two-row Tray Hover Preview.
- [ ] **Multi-monitor & Taskbar edge cases:** Drag across mixed-DPI monitors, snap/release, *Reset position*, auto-hide taskbar behavior, and fullscreen video/game suppression.
- [ ] **Explorer restart recovery.** Restart `explorer.exe` via Task Manager while Taskbar Strip is active and verify automatic re-docking and polarity refresh on `TaskbarCreated`.
- [ ] **Window order and recovery on Windows 10 and 11.** For both placements and both desktop topmost preference values, exercise taskbar thumbnails, Start, clock and notification flyouts, the Show Desktop button, and `Win+D`. Confirm Windows controls stay usable, the strip recovers within one second, and focus and appearance stay stable. Exercise full-screen entry and exit on each available monitor. Record Windows builds and compare idle CPU with the baseline. If recovery misses the target, capture which Windows events fired.
- [ ] **Two-row Tray Hover Preview & native tooltip:** Verify real pointer hover timing, `windows.hoverEnabled` toggle, click-to-Overview, and native Win32 tooltip display when tooltip fallback is active.
