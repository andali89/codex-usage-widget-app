//! Small Win32 boundary: own-window styles/messages and event-driven pointer regions.
//! Mouse input is always forwarded. No pointer history or other-window text is retained.
use crate::{
    geometry::{corridor_contains, Rect},
    interaction::Surface,
    service::{Action, Service},
    windows::Input,
};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};
use tauri::{Manager, WebviewWindow};
use windows_sys::Win32::{
    Foundation::*,
    UI::{Accessibility::*, Shell::*, WindowsAndMessaging::*},
};

pub fn app_identity(identifier: &str) -> Result<(), &'static str> {
    let wide = identifier.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    if identifier.contains('\0') || wide.len() > 129 {
        return Err("native-app-identity-invalid");
    }
    if unsafe { SetCurrentProcessExplicitAppUserModelID(wide.as_ptr()) } < 0 {
        Err("native-app-identity-unavailable")
    } else {
        Ok(())
    }
}

pub fn double_click_interval() -> u64 {
    unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() as u64 }
}

pub fn identity_matches(identifier: &str) -> bool {
    let mut value = std::ptr::null_mut();
    if unsafe { GetCurrentProcessExplicitAppUserModelID(&mut value) } < 0 || value.is_null() {
        return false;
    }
    let mut actual = Vec::new();
    for index in 0..=128 {
        let ch = unsafe { *value.add(index) };
        if ch == 0 {
            break;
        }
        actual.push(ch);
    }
    unsafe {
        windows_sys::Win32::System::Com::CoTaskMemFree(value.cast());
    }
    actual == identifier.encode_utf16().collect::<Vec<_>>()
}

#[derive(Clone, Copy, Default)]
pub struct Regions {
    pub generation: u64,
    pub trigger: Option<Rect>,
    pub preview: Option<Rect>,
    pub popup: Option<Rect>,
    pub monitor: Option<Rect>,
    pub second_monitor: Option<Rect>,
    pub shell: Option<Rect>,
    pub tray: Option<Rect>,
    pub taskbar: Option<Rect>,
    pub source: Surface,
}
struct Hooks {
    service: Service,
    regions: Regions,
    last_pointer: Option<(u64, Surface, bool, bool, bool)>,
    last_menu: bool,
    mouse: usize,
    foreground: usize,
    location: usize,
    reorder: usize,
    visibility: [usize; 2],
    strip: Option<StripWatch>,
    strip_check_pending: bool,
    strip_follow_up_pending: bool,
    strip_click_settle_pending: bool,
    strip_timer: Option<(usize, Instant)>,
    strip_click_deadline: Option<Instant>,
    strip_recovery: Option<StripRecovery>,
    strip_check_source: Option<&'static str>,
    next_strip_timer: usize,
    strip_repairing: bool,
    strip_order: StripOrder,
    suppressing_foreground: usize,
    fullscreen: Option<(bool, bool, bool)>,
    control: usize,
    session_registered: bool,
}
static HOOKS: OnceLock<Mutex<Hooks>> = OnceLock::new();

#[derive(Clone, Copy, PartialEq, Eq)]
struct StripWatch {
    shell: usize,
    taskbar: usize,
    dragging: bool,
    suppressed: bool,
}

const MAX_TRACKED_FLYOUTS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StripRepairOutcome {
    Clear,
    Covered,
    Blocked,
    BandElevated,
    Failed,
}

impl StripRepairOutcome {
    fn settled(self) -> bool {
        matches!(self, Self::Clear | Self::Covered)
    }
}

struct StripRecovery {
    started: Instant,
    next: usize,
}

impl StripRecovery {
    fn deadline(&self) -> Instant {
        self.started + Duration::from_millis(STRIP_RECOVERY_DELAYS_MS[self.next])
    }
}

#[derive(Clone, Copy, Default)]
struct StripOrder {
    cover: Option<usize>,
    flyouts: [usize; MAX_TRACKED_FLYOUTS],
    taskbar_elevated: bool,
    failed: Option<(usize, usize, Option<u32>, usize)>,
}

impl StripOrder {
    fn track_flyout(&mut self, hwnd: usize) {
        if hwnd == 0 || self.contains_flyout(hwnd) {
            return;
        }
        self.flyouts.rotate_right(1);
        self.flyouts[0] = hwnd;
    }

    fn contains_flyout(&self, hwnd: usize) -> bool {
        hwnd != 0 && self.flyouts.contains(&hwnd)
    }

    fn remove_flyout(&mut self, hwnd: usize) -> bool {
        if hwnd == 0 {
            return false;
        }
        let mut removed = false;
        for slot in &mut self.flyouts {
            if *slot == hwnd {
                *slot = 0;
                removed = true;
            }
        }
        removed
    }
}

const STRIP_CHECK: u32 = WM_APP + 1;
const STRIP_CLICK_SETTLE_DELAY_MS: u64 = 180;
const STRIP_RECOVERY_DELAYS_MS: [u64; 3] = [250, 500, 900];

fn strip_dismissal(source: &str) -> bool {
    matches!(source, "hide" | "cloak" | "destroy")
}

fn queue_strip_check(hooks: &mut Hooks, source: &'static str, follow_up: bool, click_settle: bool) {
    if hooks.strip.is_none_or(|strip| strip.dragging) || hooks.strip_repairing {
        return;
    }
    if hooks.strip_check_pending
        || unsafe { PostMessageW(hooks.control as HWND, STRIP_CHECK, 0, 0) } != 0
    {
        hooks.strip_check_pending = true;
        hooks.strip_follow_up_pending |= follow_up;
        hooks.strip_click_settle_pending |= click_settle;
        if strip_dismissal(source)
            || (follow_up || click_settle || hooks.strip_check_source.is_none())
                && !hooks.strip_check_source.is_some_and(strip_dismissal)
        {
            hooks.strip_check_source = Some(source);
        }
    }
}

unsafe extern "system" fn strip_event_callback(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if child != 0 || hwnd.is_null() {
        return;
    }
    if event == EVENT_OBJECT_REORDER {
        if object != OBJID_CLIENT && object != OBJID_WINDOW {
            return;
        }
    } else if object != OBJID_WINDOW {
        return;
    }
    let Some(mut hooks) = HOOKS.get().and_then(|hooks| hooks.try_lock().ok()) else {
        return;
    };
    let Some(watch) = hooks.strip else { return };
    let closing = matches!(
        event,
        EVENT_OBJECT_HIDE | EVENT_OBJECT_CLOAKED | EVENT_OBJECT_DESTROY
    );
    if watch.suppressed {
        if closing && object == OBJID_WINDOW && hwnd as usize == hooks.suppressing_foreground {
            hooks.suppressing_foreground = 0;
            hooks
                .service
                .dispatch_reliable(Action::Window(Input::StripForegroundDismissed));
        }
        return;
    }
    let handle = hwnd as usize;
    let failed_neighbor = hooks
        .strip_order
        .failed
        .is_some_and(|(target, predecessor, _, _)| handle == target || handle == predecessor);
    let tracked_flyout = hooks.strip_order.contains_flyout(handle);
    let tracked = handle == watch.taskbar
        || failed_neighbor
        || tracked_flyout
        || hooks.strip_order.cover == Some(handle);
    if event == EVENT_OBJECT_REORDER {
        // Win32 reports top-level reorders on the desktop's client object.
        if tracked || (object == OBJID_CLIENT && hwnd == GetDesktopWindow()) {
            queue_strip_check(&mut hooks, "reorder", false, false);
        }
        return;
    }
    let shell_band = window_band(watch.shell as HWND);
    let top_level = event != EVENT_OBJECT_DESTROY && GetAncestor(hwnd, GA_ROOT) == hwnd;
    let higher_band_top_level = top_level && !same_band_values(window_band(hwnd), shell_band);
    let opening = matches!(event, EVENT_OBJECT_SHOW | EVENT_OBJECT_UNCLOAKED);
    let same_band_overlapping_topmost = top_level
        && !higher_band_top_level
        && GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0
        && hooks
            .regions
            .shell
            .is_some_and(|bounds| window_overlaps(hwnd, bounds));
    if tracked
        || handle == watch.shell
        || higher_band_top_level
        || (opening && hwnd == foreground_handle())
        || same_band_overlapping_topmost
    {
        // A closed window can retain its Z-order position, and a destroyed one
        // may no longer be queryable. Match previously observed covers/flyouts by HWND.
        if opening && handle != watch.shell && handle != watch.taskbar && higher_band_top_level {
            hooks.strip_order.track_flyout(handle);
            hooks.strip_order.failed = None;
        }
        let dismissal = handle != watch.shell && closing;
        if dismissal {
            if tracked_flyout {
                hooks.strip_order.remove_flyout(handle);
            }
            if failed_neighbor || tracked_flyout || higher_band_top_level {
                hooks.strip_order.failed = None;
            }
        }
        let follow_up = dismissal || (opening && higher_band_top_level);
        let source = if handle == watch.shell {
            "strip_window"
        } else {
            match event {
                EVENT_OBJECT_HIDE => "hide",
                EVENT_OBJECT_CLOAKED => "cloak",
                EVENT_OBJECT_DESTROY => "destroy",
                EVENT_OBJECT_SHOW => "show",
                EVENT_OBJECT_UNCLOAKED => "uncloak",
                _ => "visibility",
            }
        };
        queue_strip_check(&mut hooks, source, follow_up, false);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowPolicy {
    pub tool: bool,
    pub no_activate: bool,
    pub topmost: bool,
    pub shadow: bool,
    pub standard: Option<bool>,
}
#[derive(Clone, Copy)]
struct AppliedPolicy {
    policy: WindowPolicy,
    applying: bool,
    repair_queued: bool,
}
static POLICIES: OnceLock<Mutex<HashMap<usize, AppliedPolicy>>> = OnceLock::new();

fn policy_mismatch(policy: WindowPolicy, flags: u32) -> bool {
    (flags & WS_EX_TOPMOST != 0) != policy.topmost
        || (flags & WS_EX_NOACTIVATE != 0) != policy.no_activate
        || (flags & WS_EX_TOOLWINDOW != 0) != policy.tool
}

// Tauri setters execute synchronously when called on the owning UI thread. Mixing
// their queued style rewrites with service-thread SetWindowLong snapshots loses
// native flags. Keep both caches coherent, then verify the HWND in the same task.
fn on_window_thread<T: Send + 'static>(
    window: &WebviewWindow,
    operation: impl FnOnce(WebviewWindow) -> Result<T, &'static str> + Send + 'static,
) -> Result<T, &'static str> {
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    let copy = window.clone();
    window
        .run_on_main_thread(move || {
            let _ = send.send(operation(copy));
        })
        .map_err(|_| "native-window-thread")?;
    receive.recv().map_err(|_| "native-window-completion")?
}

pub fn configure(window: &WebviewWindow, policy: WindowPolicy) -> Result<(), &'static str> {
    on_window_thread(window, move |window| {
        let hwnd = window.hwnd().map_err(|_| "native-window-handle")?.0 as usize;
        let strip_owns_order = policy.topmost
            && HOOKS
                .get()
                .and_then(|hooks| hooks.lock().ok())
                .is_some_and(|hooks| hooks.strip.is_some_and(|strip| strip.shell == hwnd));
        let previous = {
            let mut policies = POLICIES
                .get_or_init(Default::default)
                .lock()
                .map_err(|_| "native-window-policy")?;
            policies.insert(
                hwnd,
                AppliedPolicy {
                    policy,
                    applying: true,
                    repair_queued: false,
                },
            )
        };
        let result = (|| {
            if previous.is_none_or(|p| p.policy.topmost != policy.topmost) {
                window
                    .set_always_on_top(policy.topmost)
                    .map_err(|_| "native-topmost")?;
            }
            if previous.is_none_or(|p| p.policy.no_activate != policy.no_activate) {
                window
                    .set_focusable(!policy.no_activate)
                    .map_err(|_| "native-focusable")?;
            }
            if previous.is_none_or(|p| p.policy.shadow != policy.shadow) {
                window
                    .set_shadow(policy.shadow)
                    .map_err(|_| "native-shadow")?;
            }
            if let Some(standard) = policy.standard {
                if previous.is_none_or(|p| p.policy.standard != policy.standard) {
                    window
                        .set_decorations(standard)
                        .map_err(|_| "native-decorations")?;
                    window
                        .set_resizable(standard)
                        .map_err(|_| "native-resizable")?;
                    window
                        .set_skip_taskbar(!standard)
                        .map_err(|_| "native-taskbar")?;
                    window
                        .set_min_size(Some(tauri::LogicalSize::new(
                            if standard { 380.0 } else { 280.0 },
                            16.0,
                        )))
                        .map_err(|_| "native-minimum-size")?;
                }
            }
            style(&window, policy.tool, policy.no_activate)?;
            if !strip_owns_order {
                topmost(&window, policy.topmost)?;
            }
            let mut flags = unsafe { GetWindowLongPtrW(hwnd as HWND, GWL_EXSTYLE) as u32 };
            if strip_owns_order {
                flags |= WS_EX_TOPMOST;
            }
            if policy_mismatch(policy, flags) {
                Err("native-window-policy-mismatch")
            } else {
                Ok(())
            }
        })();
        if let Ok(mut policies) = POLICIES.get_or_init(Default::default).lock() {
            if result.is_ok() {
                if let Some(entry) = policies.get_mut(&hwnd) {
                    entry.applying = false;
                }
            } else {
                policies.remove(&hwnd);
            }
        }
        result
    })
}

static CONTROL_RECONCILES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub fn control_reconciles() -> u64 {
    CONTROL_RECONCILES.load(std::sync::atomic::Ordering::SeqCst)
}
pub fn post_control_check() -> Result<u64, &'static str> {
    let hooks = HOOKS
        .get()
        .and_then(|h| h.lock().ok())
        .ok_or("native-control-unavailable")?;
    let hwnd = hooks.control as HWND;
    if !hooks.session_registered
        || unsafe { IsWindow(hwnd) } == 0
        || unsafe { IsWindowVisible(hwnd) } != 0
    {
        return Err("native-control-lifetime");
    }
    let before = control_reconciles();
    if unsafe { PostMessageW(hwnd, WM_TIMECHANGE, 0, 0) } == 0 {
        return Err("native-control-post");
    }
    Ok(before)
}

fn observe(x: f64, y: f64, click: bool) {
    let Some(mut hooks) = HOOKS.get().and_then(|h| h.try_lock().ok()) else {
        return;
    };
    let r = hooks.regions;
    let tray = r.tray.is_some_and(|r| r.contains(x, y));
    let shell = r.shell.is_some_and(|r| r.contains(x, y));
    let source = if tray {
        Surface::Tray
    } else if shell {
        Surface::Shell
    } else {
        r.source
    };
    let trigger = tray || shell;
    let preview = r.preview.is_some_and(|r| r.contains(x, y));
    let corridor = r
        .trigger
        .zip(r.preview)
        .is_some_and(|(a, b)| corridor_contains(a, b, x, y));
    let packet = (r.generation, source, trigger, preview, corridor);
    if hooks.last_pointer != Some(packet)
        && hooks
            .service
            .0
            .try_send(Action::Window(Input::Pointer {
                generation: r.generation,
                source,
                trigger,
                preview,
                corridor,
            }))
            .is_ok()
    {
        hooks.last_pointer = Some(packet);
    }
    let mut info: GUITHREADINFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
    if unsafe { GetGUIThreadInfo(0, &mut info) } != 0 {
        let menu = info.flags & (GUI_INMENUMODE | GUI_POPUPMENUMODE | GUI_SYSTEMMENUMODE) != 0;
        if menu != hooks.last_menu
            && hooks
                .service
                .0
                .try_send(Action::Window(Input::Menu(menu)))
                .is_ok()
        {
            hooks.last_menu = menu;
        }
    }
    if click && r.popup.is_some_and(|r| !r.contains(x, y)) && !trigger && !preview {
        hooks.service.dispatch(Action::Window(Input::Outside));
    }
}

unsafe extern "system" fn mouse_callback(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code >= 0 && data != 0 {
        let packet = &*(data as *const MSLLHOOKSTRUCT);
        if [
            WM_MOUSEMOVE as usize,
            WM_LBUTTONDOWN as usize,
            WM_RBUTTONDOWN as usize,
        ]
        .contains(&message)
        {
            observe(
                packet.pt.x as f64,
                packet.pt.y as f64,
                message != WM_MOUSEMOVE as usize,
            );
        } else if [WM_LBUTTONUP as usize, WM_RBUTTONUP as usize].contains(&message) {
            if let Some(mut hooks) = HOOKS.get().and_then(|h| h.try_lock().ok()) {
                let (x, y) = (packet.pt.x as f64, packet.pt.y as f64);
                let r = hooks.regions;
                if r.taskbar.is_some_and(|tb| tb.contains(x, y))
                    && !r.shell.is_some_and(|s| s.contains(x, y))
                    && !r.popup.is_some_and(|p| p.contains(x, y))
                {
                    hooks.strip_order.failed = None;
                    queue_strip_check(&mut hooks, "taskbar_click", false, true);
                }
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, message, data)
}
unsafe extern "system" fn foreground_callback(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if event == EVENT_SYSTEM_FOREGROUND {
        let mut pid = 0;
        if !hwnd.is_null() {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        if let Some(mut hooks) = HOOKS.get().and_then(|h| h.try_lock().ok()) {
            hooks.fullscreen = None;
            if let Some(watch) = hooks.strip {
                if !watch.dragging && !watch.suppressed {
                    hooks.strip_order.failed = None;
                    let external = !hwnd.is_null() && pid != 0 && pid != std::process::id();
                    if external && hwnd as usize != watch.taskbar {
                        let shell_band = window_band(watch.shell as HWND);
                        if !same_band_values(window_band(hwnd), shell_band)
                            || is_shell_flyout_hwnd(hwnd, pid)
                        {
                            hooks.strip_order.track_flyout(hwnd as usize);
                        }
                    }
                    queue_strip_check(&mut hooks, "foreground", true, false);
                }
            }
            // A competing topmost window can cover us while our style bit stays
            // set. Only external activation requests a one-shot stacking repair;
            // our own popup activation must not raise its anchor over the popup.
            hooks.service.dispatch_reliable(Action::Window(
                if pid != 0 && pid != std::process::id() {
                    Input::ExternalForeground
                } else {
                    Input::Environment
                },
            ));
        }
        return;
    }
    if object != OBJID_WINDOW || child != 0 || hwnd != foreground_handle() {
        return;
    }
    let Ok(rect) = foreground_window_rect(hwnd) else {
        return;
    };
    let Some(mut hooks) = HOOKS.get().and_then(|h| h.try_lock().ok()) else {
        return;
    };
    let Some(monitor) = hooks.regions.monitor else {
        return;
    };
    let full = rect.map_or((false, false, false), |rect| {
        (
            rect.covers_monitor(monitor),
            rect.covers_monitor(hooks.regions.second_monitor.unwrap_or(monitor)),
            monitor_bounds(hwnd).is_none_or(|monitor| rect.covers_monitor(monitor)),
        )
    });
    if hooks.fullscreen != Some(full)
        && hooks
            .service
            .0
            .try_send(Action::Window(Input::Environment))
            .is_ok()
    {
        hooks.fullscreen = Some(full);
    }
}

struct WindowData {
    service: Service,
    surface: Surface,
}
unsafe extern "system" fn subclass(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    let context = &*(data as *const WindowData);
    let event = match message {
        WM_SIZING if context.surface == Surface::Main => Some(Input::MainUserSizing),
        WM_EXITSIZEMOVE if context.surface == Surface::Main => Some(Input::Layout),
        WM_SYSCOMMAND
            if context.surface == Surface::Main
                && matches!(wparam as u32 & 0xfff0, SC_MAXIMIZE | SC_SIZE) =>
        {
            Some(Input::MainUserSizing)
        }
        WM_ENTERSIZEMOVE if context.surface == Surface::Shell => Some(Input::DragStarted),
        WM_EXITSIZEMOVE if context.surface == Surface::Shell => {
            // Capture at release, before the actor queue or pointer can advance.
            let mut rect = RECT::default();
            let mut point = POINT::default();
            let bounds = (GetWindowRect(hwnd, &mut rect) != 0).then_some(Rect {
                x: rect.left as f64,
                y: rect.top as f64,
                width: (rect.right - rect.left) as f64,
                height: (rect.bottom - rect.top) as f64,
            });
            let pointer =
                (GetCursorPos(&mut point) != 0).then_some((point.x as f64, point.y as f64));
            Some(Input::DragFinished {
                window: hwnd as usize,
                bounds,
                pointer,
            })
        }
        WM_DPICHANGED => Some(Input::Layout),
        WM_SIZE if context.surface == Surface::Main => {
            Some(Input::Minimized(wparam == SIZE_MINIMIZED as usize))
        }
        WM_EXITMENULOOP => Some(Input::Menu(false)),
        _ => None,
    };
    if message == WM_ENTERMENULOOP {
        if let Some(mut hooks) = HOOKS.get().and_then(|hooks| hooks.lock().ok()) {
            if hooks.strip.is_some() {
                clear_strip_checks(&mut hooks);
            }
        }
    }
    if message == WM_ENTERSIZEMOVE && context.surface == Surface::Shell {
        if let Some(mut hooks) = HOOKS.get().and_then(|hooks| hooks.lock().ok()) {
            if let Some(mut strip) = hooks.strip {
                strip.dragging = true;
                set_strip_watch(&mut hooks, Some(strip));
            }
        }
    }
    if let Some(event) = event {
        context.service.dispatch_reliable(Action::Window(event));
    }
    let watching_strip = if context.surface == Surface::Shell
        && matches!(
            message,
            WM_STYLECHANGED | WM_WINDOWPOSCHANGED | WM_SHOWWINDOW | WM_SIZE
        ) {
        HOOKS
            .get()
            .and_then(|hooks| hooks.lock().ok())
            .is_some_and(|mut hooks| {
                let watching = hooks
                    .strip
                    .is_some_and(|strip| strip.shell == hwnd as usize);
                if watching {
                    queue_strip_check(&mut hooks, "strip_window", false, false);
                }
                watching
            })
    } else {
        false
    };
    if matches!(message, WM_STYLECHANGED | WM_WINDOWPOSCHANGED) {
        let repair = POLICIES
            .get()
            .and_then(|policies| policies.lock().ok())
            .is_some_and(|mut policies| {
                let Some(entry) = policies.get_mut(&(hwnd as usize)) else {
                    return false;
                };
                let mut flags = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                if watching_strip && entry.policy.topmost {
                    flags |= WS_EX_TOPMOST;
                }
                if entry.applying || entry.repair_queued || !policy_mismatch(entry.policy, flags) {
                    return false;
                }
                entry.repair_queued = true;
                true
            });
        if repair {
            context
                .service
                .dispatch_reliable(Action::Window(Input::Environment));
        }
    }
    if message == WM_NCDESTROY {
        if context.surface == Surface::Shell {
            if let Some(mut hooks) = HOOKS.get().and_then(|hooks| hooks.lock().ok()) {
                if hooks
                    .strip
                    .is_some_and(|strip| strip.shell == hwnd as usize)
                {
                    set_strip_watch(&mut hooks, None);
                }
            }
        }
        if let Some(mut policies) = POLICIES.get().and_then(|p| p.lock().ok()) {
            policies.remove(&(hwnd as usize));
        }
        RemoveWindowSubclass(hwnd, Some(subclass), id);
        drop(Box::from_raw(data as *mut WindowData));
    }
    DefSubclassProc(hwnd, message, wparam, lparam)
}

const CONTROL_CLASS: &str = "CodexUsageWidget.Coordinator";
static TASKBAR_CREATED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
unsafe extern "system" fn control_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == STRIP_CHECK {
        let (follow_up, click_settle, source) = HOOKS
            .get()
            .and_then(|hooks| hooks.lock().ok())
            .map_or((false, false, "check"), |mut hooks| {
                hooks.strip_check_pending = false;
                (
                    std::mem::take(&mut hooks.strip_follow_up_pending),
                    std::mem::take(&mut hooks.strip_click_settle_pending),
                    hooks.strip_check_source.take().unwrap_or("check"),
                )
            });
        run_strip_check(follow_up, click_settle, false, source);
        return 0;
    }
    if message == WM_TIMER {
        let due = HOOKS
            .get()
            .and_then(|hooks| hooks.lock().ok())
            .and_then(|mut hooks| {
                if hooks.strip_timer.is_none_or(|(id, _)| id != wparam) {
                    return None;
                }
                cancel_strip_timer(&mut hooks);
                let now = Instant::now();
                let click_due = hooks.strip_click_deadline.is_some_and(|at| at <= now);
                if click_due {
                    hooks.strip_click_deadline = None;
                }
                let recovery = hooks.strip_recovery.as_mut();
                let retry_due = if let Some(recovery) = recovery {
                    let previous = recovery.next;
                    while recovery.next < STRIP_RECOVERY_DELAYS_MS.len()
                        && recovery.deadline() <= now
                    {
                        recovery.next += 1;
                    }
                    recovery.next != previous
                } else {
                    false
                };
                if hooks
                    .strip_recovery
                    .as_ref()
                    .is_some_and(|r| r.next == STRIP_RECOVERY_DELAYS_MS.len())
                {
                    hooks.strip_recovery = None;
                }
                schedule_strip_timer(&mut hooks);
                (click_due || retry_due).then_some(click_due)
            });
        if let Some(click_due) = due {
            #[cfg(debug_assertions)]
            STRIP_FOLLOW_UPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let source = if click_due {
                "click_settle"
            } else {
                "recovery_timer"
            };
            run_strip_check(click_due, false, true, source);
            return 0;
        }
    }
    let taskbar_created = TASKBAR_CREATED.load(std::sync::atomic::Ordering::Relaxed);
    let event = if taskbar_created != 0 && message == taskbar_created {
        if let Some(hooks) = HOOKS.get().and_then(|h| h.lock().ok()) {
            hooks.service.dispatch(Action::Appearance);
        }
        Some(Input::Layout)
    } else {
        match message {
            WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOMPOSITIONCHANGED => {
                if let Some(hooks) = HOOKS.get().and_then(|h| h.lock().ok()) {
                    hooks.service.dispatch(Action::Appearance);
                }
                Some(Input::Environment)
            }
            WM_DISPLAYCHANGE => Some(Input::Layout),
            WM_TIMECHANGE => {
                CONTROL_RECONCILES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Some(Input::Reconcile)
            }
            WM_POWERBROADCAST if wparam == 0x12 || wparam == 7 => Some(Input::Reconcile),
            WM_POWERBROADCAST => Some(Input::Environment),
            WM_WTSSESSION_CHANGE if wparam == 7 => {
                if let Some(mut hooks) = HOOKS.get().and_then(|hooks| hooks.lock().ok()) {
                    set_strip_watch(&mut hooks, None);
                }
                Some(Input::Lock(true))
            }
            WM_WTSSESSION_CHANGE if wparam == 8 => Some(Input::Lock(false)),
            _ => None,
        }
    };
    if let Some(event) = event {
        if let Some(hooks) = HOOKS.get().and_then(|h| h.lock().ok()) {
            hooks.service.dispatch_reliable(Action::Window(event));
        }
    }
    DefWindowProcW(hwnd, message, wparam, lparam)
}
pub fn initialize(service: Service) -> Result<(), &'static str> {
    let taskbar_msg = "TaskbarCreated\0".encode_utf16().collect::<Vec<_>>();
    TASKBAR_CREATED.store(
        unsafe { RegisterWindowMessageW(taskbar_msg.as_ptr()) },
        std::sync::atomic::Ordering::Relaxed,
    );
    let _ = HOOKS.set(Mutex::new(Hooks {
        service: service.clone(),
        regions: Regions::default(),
        last_pointer: None,
        last_menu: false,
        mouse: 0,
        foreground: 0,
        location: 0,
        reorder: 0,
        visibility: [0; 2],
        strip: None,
        strip_check_pending: false,
        strip_follow_up_pending: false,
        strip_click_settle_pending: false,
        strip_timer: None,
        strip_click_deadline: None,
        strip_recovery: None,
        strip_check_source: None,
        next_strip_timer: 0,
        strip_repairing: false,
        strip_order: StripOrder::default(),
        suppressing_foreground: 0,
        fullscreen: None,
        control: 0,
        session_registered: false,
    }));
    let class = CONTROL_CLASS
        .encode_utf16()
        .chain(Some(0))
        .collect::<Vec<_>>();
    let instance =
        unsafe { windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null()) };
    let description = WNDCLASSW {
        lpfnWndProc: Some(control_proc),
        hInstance: instance,
        lpszClassName: class.as_ptr(),
        ..Default::default()
    };
    if unsafe { RegisterClassW(&description) } == 0 {
        return Err("native-control-class-unavailable");
    }
    // A hidden top-level window receives broadcasts; a message-only HWND does not.
    // It has no WebView2, user controls, taskbar presence, activation or display mode.
    let control = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.as_ptr(),
            class.as_ptr(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        )
    };
    if control.is_null() {
        unsafe {
            UnregisterClassW(class.as_ptr(), instance);
        };
        return Err("native-control-window-unavailable");
    }
    let session_registered = unsafe {
        windows_sys::Win32::System::RemoteDesktop::WTSRegisterSessionNotification(control, 0)
    } != 0;
    let mouse =
        unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_callback), std::ptr::null_mut(), 0) };
    let foreground = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            std::ptr::null_mut(),
            Some(foreground_callback),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    };
    let location = unsafe {
        SetWinEventHook(
            EVENT_OBJECT_LOCATIONCHANGE,
            EVENT_OBJECT_LOCATIONCHANGE,
            std::ptr::null_mut(),
            Some(foreground_callback),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    };
    if let Some(mut hooks) = HOOKS.get().and_then(|h| h.lock().ok()) {
        hooks.mouse = mouse as usize;
        hooks.foreground = foreground as usize;
        hooks.location = location as usize;
        hooks.control = control as usize;
        hooks.session_registered = session_registered;
    }
    if mouse.is_null() || foreground.is_null() || location.is_null() {
        Err("native-pointer-adapter-unavailable")
    } else if !session_registered {
        Err("native-session-events-unavailable")
    } else {
        Ok(())
    }
}

// Must be called on the window's owning Tauri thread (SetWindowSubclass constraint).
pub fn install_subclass(
    window: &WebviewWindow,
    service: Service,
    surface: Surface,
) -> Result<(), &'static str> {
    let hwnd = window.hwnd().map_err(|_| "native-window-handle")?.0 as HWND;
    let context = Box::into_raw(Box::new(WindowData { service, surface }));
    if unsafe { SetWindowSubclass(hwnd, Some(subclass), 0x435557, context as usize) } == 0 {
        unsafe {
            drop(Box::from_raw(context));
        }
        return Err("native-window-events-unavailable");
    }
    Ok(())
}

pub fn regions(regions: Regions) {
    if let Some(mut hooks) = HOOKS.get().and_then(|h| h.lock().ok()) {
        hooks.regions = regions;
    }
    let mut point = POINT::default();
    if unsafe { GetCursorPos(&mut point) } != 0 {
        observe(point.x as f64, point.y as f64, false);
    }
}

fn set_strip_watch(hooks: &mut Hooks, watch: Option<StripWatch>) {
    if hooks.strip != watch {
        hooks.strip = watch;
        hooks.strip_order = StripOrder::default();
        hooks.strip_follow_up_pending = false;
        hooks.strip_click_settle_pending = false;
        hooks.strip_check_source = None;
        clear_strip_checks(hooks);
        crate::diagnostics::event("taskbar_strip_watch", || {
            serde_json::json!({
                "active": watch.is_some(),
                "dragging": watch.is_some_and(|strip| strip.dragging),
                "suppressed": watch.is_some_and(|strip| strip.suppressed),
            })
        });
    }
    let active = watch.is_some_and(|strip| !strip.dragging);
    let suppressed = watch.is_some_and(|strip| strip.suppressed);
    if suppressed {
        let hwnd = foreground_handle();
        if !hwnd.is_null() && unsafe { IsWindow(hwnd) != 0 } {
            hooks.suppressing_foreground = hwnd as usize;
        }
    } else {
        hooks.suppressing_foreground = 0;
    }
    set_strip_hook(
        &mut hooks.reorder,
        active && !suppressed,
        EVENT_OBJECT_REORDER,
        EVENT_OBJECT_REORDER,
    );
    set_strip_hook(
        &mut hooks.visibility[0],
        active,
        EVENT_OBJECT_DESTROY,
        EVENT_OBJECT_HIDE,
    );
    set_strip_hook(
        &mut hooks.visibility[1],
        active,
        EVENT_OBJECT_CLOAKED,
        EVENT_OBJECT_UNCLOAKED,
    );
}

fn set_strip_hook(hook: &mut usize, active: bool, first: u32, last: u32) {
    unsafe {
        if active && *hook == 0 {
            *hook = SetWinEventHook(
                first,
                last,
                std::ptr::null_mut(),
                Some(strip_event_callback),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            ) as usize;
        } else if !active && *hook != 0 {
            UnhookWinEvent(*hook as HWINEVENTHOOK);
            *hook = 0;
        }
    }
}

fn cancel_strip_timer(hooks: &mut Hooks) {
    if let Some((id, _)) = hooks.strip_timer.take() {
        unsafe { KillTimer(hooks.control as HWND, id) };
    }
}

fn clear_strip_checks(hooks: &mut Hooks) {
    hooks.strip_click_deadline = None;
    hooks.strip_recovery = None;
    cancel_strip_timer(hooks);
}

fn schedule_strip_timer(hooks: &mut Hooks) {
    let deadline = hooks
        .strip_click_deadline
        .into_iter()
        .chain(hooks.strip_recovery.as_ref().map(StripRecovery::deadline))
        .min();
    if hooks.strip_timer.map(|(_, at)| at) == deadline {
        return;
    }
    cancel_strip_timer(hooks);
    let Some(deadline) = deadline else { return };
    let delay_ms = (deadline
        .saturating_duration_since(Instant::now())
        .as_millis()
        + 1) as u32;
    // KillTimer can leave an already queued WM_TIMER. A new ID keeps that
    // message from consuming a follow-up for a different dismissal.
    hooks.next_strip_timer = hooks.next_strip_timer.wrapping_add(1).max(1);
    let id = hooks.next_strip_timer;
    if unsafe { SetTimer(hooks.control as HWND, id, delay_ms, None) } != 0 {
        hooks.strip_timer = Some((id, deadline));
    }
}

pub fn watch_strip(
    window: &WebviewWindow,
    taskbar: Option<usize>,
    dragging: bool,
    suppressed: bool,
) -> Result<(), &'static str> {
    on_window_thread(window, move |window| {
        let shell = window.hwnd().map_err(|_| "native-window-handle")?.0 as usize;
        let hook_missing = if let Some(mut hooks) = HOOKS.get().and_then(|hooks| hooks.lock().ok())
        {
            set_strip_watch(
                &mut hooks,
                taskbar.map(|taskbar| StripWatch {
                    shell,
                    taskbar,
                    dragging,
                    suppressed,
                }),
            );
            taskbar.is_some()
                && !dragging
                && ((!suppressed && hooks.reorder == 0) || hooks.visibility.contains(&0))
        } else {
            return Err("native-taskbar-strip-watch");
        };
        if let Err(code) = repair_strip(false, false, false, "watch") {
            if code == "native-taskbar-strip-visibility" {
                return Err(code);
            }
            crate::diagnostics::event(
                "taskbar_strip_repair",
                || serde_json::json!({ "error": code, "source": "watch" }),
            );
        }
        if hook_missing {
            return Err("native-taskbar-strip-event-hook");
        }
        Ok(())
    })
}

#[cfg(debug_assertions)]
static STRIP_WRITES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(debug_assertions)]
static STRIP_FOLLOW_UPS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(debug_assertions)]
static REJECT_STRIP_RELATIVE_MOVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(debug_assertions)]
static SIMULATED_HIGHER_BANDS: [std::sync::atomic::AtomicUsize; 2] =
    [const { std::sync::atomic::AtomicUsize::new(0) }; 2];

#[cfg(debug_assertions)]
pub fn reject_next_strip_relative_move() {
    REJECT_STRIP_RELATIVE_MOVE.store(true, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(debug_assertions)]
pub fn set_simulated_higher_band(slot: usize, hwnd: usize) {
    if let Some(entry) = SIMULATED_HIGHER_BANDS.get(slot) {
        entry.store(hwnd, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(debug_assertions)]
pub fn strip_follow_ups() -> usize {
    STRIP_FOLLOW_UPS.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(debug_assertions)]
pub fn strip_probe_click_settle() {
    run_strip_check(false, true, false, "taskbar_click");
    run_strip_check(false, false, false, "reorder");
}

#[cfg(debug_assertions)]
pub fn strip_observed_cover() -> Option<usize> {
    HOOKS.get()?.lock().ok()?.strip_order.cover
}

#[cfg(debug_assertions)]
pub fn strip_taskbar_elevated() -> bool {
    HOOKS
        .get()
        .and_then(|hooks| hooks.lock().ok())
        .is_some_and(|hooks| hooks.strip_order.taskbar_elevated)
}

#[cfg(debug_assertions)]
pub fn strip_writes() -> usize {
    STRIP_WRITES.load(std::sync::atomic::Ordering::Relaxed)
}

fn count_strip_write() {
    #[cfg(debug_assertions)]
    STRIP_WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

fn run_strip_check(
    follow_up_on_obstructed: bool,
    click_settle: bool,
    is_follow_up: bool,
    trigger: &'static str,
) {
    if let Err(code) = repair_strip(follow_up_on_obstructed, click_settle, is_follow_up, trigger) {
        crate::diagnostics::event(
            "taskbar_strip_repair",
            || serde_json::json!({ "error": code, "source": trigger }),
        );
    }
}

fn widget_menu_active() -> bool {
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        if GetGUIThreadInfo(GetCurrentThreadId(), &mut info) == 0 || info.hwndMenuOwner.is_null() {
            return false;
        }
        let mut owner = 0;
        GetWindowThreadProcessId(info.hwndMenuOwner, &mut owner);
        owner == std::process::id()
            && info.flags & (GUI_INMENUMODE | GUI_POPUPMENUMODE | GUI_SYSTEMMENUMODE) != 0
    }
}

fn repair_strip(
    follow_up_on_obstructed: bool,
    click_settle: bool,
    is_follow_up: bool,
    trigger: &'static str,
) -> Result<(), &'static str> {
    let Some((watch, mut order)) = HOOKS.get().and_then(|hooks| {
        let mut hooks = hooks.lock().ok()?;
        let watch = hooks
            .strip
            .filter(|strip| !strip.dragging && !strip.suppressed && !hooks.strip_repairing)?;
        hooks.strip_repairing = true;
        Some((watch, hooks.strip_order))
    }) else {
        return Ok(());
    };
    // SetWindowPos and ShowWindow can reenter our subclass procedure.
    let menu = widget_menu_active();
    let result = if menu {
        Ok(StripRepairOutcome::Clear)
    } else {
        unsafe { repair_strip_window(watch, &mut order, is_follow_up, trigger) }
    };
    if let Some(mut hooks) = HOOKS.get().and_then(|hooks| hooks.lock().ok()) {
        hooks.strip_repairing = false;
        if hooks.strip == Some(watch) {
            hooks.strip_order = order;
            if menu {
                clear_strip_checks(&mut hooks);
            } else {
                let now = Instant::now();
                if click_settle {
                    // The hook runs before Explorer processes the click. Even
                    // a clear intervening check must leave this deadline armed.
                    hooks.strip_click_deadline =
                        Some(now + Duration::from_millis(STRIP_CLICK_SETTLE_DELAY_MS));
                }
                if result.is_ok_and(StripRepairOutcome::settled) {
                    hooks.strip_recovery = None;
                } else if follow_up_on_obstructed
                    && (hooks.strip_recovery.is_none() || strip_dismissal(trigger))
                {
                    hooks.strip_recovery = Some(StripRecovery {
                        started: now,
                        next: 0,
                    });
                }
                schedule_strip_timer(&mut hooks);
            }
        }
    }
    match result {
        Err(code) => Err(code),
        Ok(StripRepairOutcome::Failed) => Err("native-taskbar-strip-order"),
        Ok(_) => Ok(()),
    }
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmGetWindowAttribute(
        hwnd: HWND,
        attribute: u32,
        value: *mut core::ffi::c_void,
        size: u32,
    ) -> i32;
}

type GetWindowBandFn = unsafe extern "system" fn(HWND, *mut u32) -> i32;

fn same_band_values(candidate: Option<u32>, reference: Option<u32>) -> bool {
    match (candidate, reference) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

unsafe fn window_band(hwnd: HWND) -> Option<u32> {
    if hwnd.is_null() {
        return None;
    }
    #[cfg(debug_assertions)]
    if SIMULATED_HIGHER_BANDS
        .iter()
        .any(|slot| slot.load(std::sync::atomic::Ordering::Relaxed) == hwnd as usize)
    {
        return Some(6);
    }
    static GET_WINDOW_BAND: OnceLock<Option<GetWindowBandFn>> = OnceLock::new();
    let get_band = *GET_WINDOW_BAND.get_or_init(|| {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        let module = GetModuleHandleW(windows_sys::w!("user32.dll"));
        if module.is_null() {
            return None;
        }
        GetProcAddress(module, c"GetWindowBand".as_ptr().cast()).map(|func| {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, GetWindowBandFn>(func)
        })
    });
    let mut band = 0u32;
    (get_band?(hwnd, &mut band) != 0 && band != 0).then_some(band)
}

unsafe fn window_cloaked(window: HWND) -> bool {
    const DWMWA_CLOAKED: u32 = 14;
    let mut cloaked = 0u32;
    DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4) >= 0
        && cloaked != 0
}

unsafe fn window_bounds(window: HWND) -> Option<Rect> {
    let mut rect = RECT::default();
    (GetWindowRect(window, &mut rect) != 0 && rect.right > rect.left && rect.bottom > rect.top)
        .then(|| Rect {
            x: rect.left as f64,
            y: rect.top as f64,
            width: f64::from(rect.right) - f64::from(rect.left),
            height: f64::from(rect.bottom) - f64::from(rect.top),
        })
}

unsafe fn window_overlaps(window: HWND, bounds: Rect) -> bool {
    window_bounds(window).is_some_and(|other| {
        other.x < bounds.right()
            && bounds.x < other.right()
            && other.y < bounds.bottom()
            && bounds.y < other.bottom()
    })
}

unsafe fn topmost_above(window: HWND) -> impl Iterator<Item = HWND> {
    // The Z-order can change underneath GetWindow. Bound the walk.
    std::iter::successors(Some(GetWindow(window, GW_HWNDPREV)), |previous| {
        Some(GetWindow(*previous, GW_HWNDPREV))
    })
    .take(256)
    .take_while(|previous| !previous.is_null())
    .filter(|previous| GetWindowLongPtrW(*previous, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0)
}

unsafe fn composited_window(window: HWND) -> bool {
    IsWindowVisible(window) != 0 && IsIconic(window) == 0 && !window_cloaked(window)
}

unsafe fn is_taskbar_window(window: HWND) -> bool {
    let mut class = [0u16; 32];
    let len = GetClassNameW(window, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
    ["Shell_TrayWnd", "Shell_SecondaryTrayWnd"]
        .iter()
        .any(|name| name.encode_utf16().eq(class[..len].iter().copied()))
}

fn is_shell_flyout_class(class: &str) -> bool {
    matches!(
        class,
        "XamlExplorerHostIslandWindow"
            | "TopLevelWindowForOverflowXamlIsland"
            | "ControlCenterWindow"
            | "NotifyIconOverflowWindow"
    )
}

fn is_shell_flyout_host_process(image_name: &str) -> bool {
    let basename = image_name.rsplit(['\\', '/']).next().unwrap_or(image_name);
    [
        "StartMenuExperienceHost.exe",
        "ShellHost.exe",
        "ShellExperienceHost.exe",
        "SearchHost.exe",
        "SearchApp.exe",
        "explorer.exe",
    ]
    .iter()
    .any(|expected| basename.eq_ignore_ascii_case(expected))
}

unsafe fn process_image_name(pid: u32) -> Option<String> {
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if pid == 0 {
        return None;
    }
    let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if handle.is_null() {
        return None;
    }
    let mut buf = [0u16; 260];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) != 0;
    CloseHandle(handle);
    ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
}

unsafe fn is_shell_flyout_window(class: &str, pid: u32) -> bool {
    is_shell_flyout_class(class)
        || (class == "Windows.UI.Core.CoreWindow"
            && process_image_name(pid).is_some_and(|name| is_shell_flyout_host_process(&name)))
}

unsafe fn is_shell_flyout_hwnd(hwnd: HWND, pid: u32) -> bool {
    let mut class = [0u16; 64];
    let len = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
    let class = String::from_utf16_lossy(&class[..len]);
    is_shell_flyout_window(&class, pid)
}

unsafe fn foreground_kind(hwnd: HWND) -> &'static str {
    if hwnd.is_null() {
        return "none";
    }
    let mut pid = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == std::process::id() {
        return "self";
    }
    let mut class = [0u16; 64];
    let len = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
    let class = String::from_utf16_lossy(&class[..len]);
    match class.as_str() {
        "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" => "taskbar",
        "Progman" | "WorkerW" => "desktop",
        "Windows.UI.Core.CoreWindow" if is_shell_flyout_window(&class, pid) => "shell_core_window",
        "Windows.UI.Core.CoreWindow" => "core_window",
        c if is_shell_flyout_class(c) => "xaml_island",
        _ => "other",
    }
}

unsafe fn strip_cover(
    shell: HWND,
    taskbar: HWND,
    bounds: Rect,
    shell_band: Option<u32>,
) -> Option<HWND> {
    topmost_above(shell).find(|candidate| {
        *candidate != taskbar
            && same_band_values(window_band(*candidate), shell_band)
            && window_overlaps(*candidate, bounds)
            && composited_window(*candidate)
            && !is_taskbar_window(*candidate)
    })
}

unsafe fn restack_strip(shell: HWND, insert_after: HWND) {
    #[cfg(debug_assertions)]
    if insert_after != HWND_TOPMOST
        && REJECT_STRIP_RELATIVE_MOVE.swap(false, std::sync::atomic::Ordering::Relaxed)
    {
        return;
    }
    count_strip_write();
    SetWindowPos(
        shell,
        insert_after,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
    );
}

unsafe fn repair_strip_window(
    watch: StripWatch,
    order: &mut StripOrder,
    follow_up: bool,
    trigger: &'static str,
) -> Result<StripRepairOutcome, &'static str> {
    let shell = watch.shell as HWND;
    let taskbar = watch.taskbar as HWND;
    if IsWindow(shell) == 0 {
        return Ok(StripRepairOutcome::Clear);
    }
    let mut wrote = 0u8;
    let minimized = IsIconic(shell) != 0;
    if minimized || IsWindowVisible(shell) == 0 {
        count_strip_write();
        wrote = wrote.saturating_add(1);
        if minimized {
            ShowWindow(shell, SW_SHOWNOACTIVATE);
        } else {
            SetWindowPos(
                shell,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        if IsWindowVisible(shell) == 0 || IsIconic(shell) != 0 {
            return Err("native-taskbar-strip-visibility");
        }
    }
    let shell_band = window_band(shell);
    let taskbar_band = (!taskbar.is_null()).then(|| window_band(taskbar)).flatten();
    let cover = window_bounds(shell)
        .and_then(|bounds| strip_cover(shell, taskbar, bounds, shell_band))
        .map(|candidate| candidate as usize);
    let cover_changed = cover != order.cover;
    if cover_changed {
        order.cover = cover;
        order.failed = None;
    }
    let topmost = GetWindowLongPtrW(shell, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0;
    let taskbar_covers =
        !taskbar.is_null() && composited_window(taskbar) && !hwnd_above(shell, taskbar);
    let taskbar_elevated = taskbar_covers && !same_band_values(taskbar_band, shell_band);
    let elevated_changed = taskbar_elevated != order.taskbar_elevated;
    order.taskbar_elevated = taskbar_elevated;
    if elevated_changed {
        order.failed = None;
    }
    let fg = foreground_handle();
    let trace_transition = elevated_changed
        || cover_changed
        || matches!(
            trigger,
            "foreground"
                | "taskbar_click"
                | "click_settle"
                | "hide"
                | "cloak"
                | "destroy"
                | "show"
                | "uncloak"
                | "recovery_timer"
        );
    let log_outcome = |outcome, wrote| {
        crate::diagnostics::event("taskbar_strip_order", || {
            let outcome_label = match outcome {
                StripRepairOutcome::Clear => "clear",
                StripRepairOutcome::Covered => "covered",
                StripRepairOutcome::Blocked => "blocked",
                StripRepairOutcome::BandElevated => "band_elevated",
                StripRepairOutcome::Failed => "failed",
            };
            serde_json::json!({
                "trigger": trigger,
                "shell_band": shell_band,
                "taskbar_band": taskbar_band,
                "taskbar_covers": taskbar_covers,
                "taskbar_elevated": taskbar_elevated,
                "taskbar_above_after": !taskbar.is_null()
                    && composited_window(taskbar) && hwnd_above(taskbar, shell),
                "strip_visible": IsWindowVisible(shell) != 0,
                "strip_cloaked": window_cloaked(shell),
                "strip_topmost": GetWindowLongPtrW(shell, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0,
                "strip_suppressed": watch.suppressed,
                "same_band_cover": cover.is_some(),
                "fg_band": window_band(fg),
                "fg_kind": foreground_kind(fg),
                "wrote": wrote,
                "outcome": outcome_label,
            })
        });
    };
    if window_cloaked(shell) {
        if trace_transition {
            log_outcome(StripRepairOutcome::Blocked, wrote);
        }
        return Ok(StripRepairOutcome::Blocked);
    }
    if taskbar_elevated {
        if !fg.is_null() && fg != shell && fg != taskbar {
            let mut pid = 0;
            GetWindowThreadProcessId(fg, &mut pid);
            if pid != 0 && pid != std::process::id() {
                order.track_flyout(fg as usize);
            }
        }
        if trace_transition || wrote > 0 {
            log_outcome(StripRepairOutcome::BandElevated, wrote);
        }
        return Ok(StripRepairOutcome::BandElevated);
    }
    // The slot above the taskbar is usable when it leaves the popup above the strip.
    let taskbar_target =
        taskbar_covers && cover.is_none_or(|cover| hwnd_above(cover as HWND, taskbar));
    let outcome_after_ordering = if taskbar_covers && !taskbar_target {
        StripRepairOutcome::Blocked
    } else if cover.is_some() {
        StripRepairOutcome::Covered
    } else {
        StripRepairOutcome::Clear
    };
    if topmost && !taskbar_target {
        order.failed = None;
        if trace_transition || wrote > 0 {
            log_outcome(outcome_after_ordering, wrote);
        }
        return Ok(outcome_after_ordering);
    }
    let insert_after = if taskbar_target {
        topmost_above(taskbar)
            .find(|candidate| {
                same_band_values(window_band(*candidate), shell_band)
                    && composited_window(*candidate)
            })
            .unwrap_or(HWND_TOPMOST)
    } else {
        cover.map_or(HWND_TOPMOST, |cover| cover as HWND)
    };
    let pre_signature = (
        insert_after as usize,
        GetWindow(shell, GW_HWNDPREV) as usize,
        taskbar_band,
        fg as usize,
    );
    if order.failed == Some(pre_signature) && !follow_up {
        return Ok(StripRepairOutcome::Failed);
    }
    let repaired = || {
        GetWindowLongPtrW(shell, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0
            && (!taskbar_target || hwnd_above(shell, taskbar))
            && cover.is_none_or(|cover| hwnd_above(cover as HWND, shell))
    };
    restack_strip(shell, insert_after);
    wrote = wrote.saturating_add(1);
    if !repaired()
        && taskbar_target
        && insert_after != HWND_TOPMOST
        && window_bounds(shell)
            .is_some_and(|bounds| strip_cover(shell, taskbar, bounds, shell_band).is_none())
    {
        // Explorer can refuse a relative insert against a shell HWND.
        // The topmost band head is safe if no visible same-band cover would be crossed.
        restack_strip(shell, HWND_TOPMOST);
        wrote = wrote.saturating_add(1);
    }
    let outcome = if repaired() {
        order.failed = None;
        outcome_after_ordering
    } else {
        let post_signature = (
            insert_after as usize,
            GetWindow(shell, GW_HWNDPREV) as usize,
            taskbar_band,
            fg as usize,
        );
        order.failed = Some(post_signature);
        StripRepairOutcome::Failed
    };
    log_outcome(outcome, wrote);
    Ok(outcome)
}

pub fn style(window: &WebviewWindow, tool: bool, no_activate: bool) -> Result<(), &'static str> {
    let hwnd = window.hwnd().map_err(|_| "native-window-handle")?.0 as HWND;
    unsafe {
        let old = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let mut flags = old & !(WS_EX_TOOLWINDOW | WS_EX_APPWINDOW | WS_EX_NOACTIVATE);
        flags |= if tool {
            WS_EX_TOOLWINDOW
        } else {
            WS_EX_APPWINDOW
        };
        if no_activate {
            flags |= WS_EX_NOACTIVATE;
        }
        if flags == old {
            return Ok(());
        }
        SetLastError(0);
        let prior = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, flags as isize);
        if prior == 0 && GetLastError() != 0 {
            return Err("native-window-style");
        }
        if SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        ) == 0
        {
            return Err("native-window-frame");
        }
    }
    Ok(())
}

pub fn show_without_activation(window: &WebviewWindow) -> Result<(), &'static str> {
    let hwnd = window.hwnd().map_err(|_| "native-window-handle")?.0 as HWND;
    if unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )
    } == 0
    {
        Err("native-show-preview")
    } else {
        Ok(())
    }
}

pub fn raise_without_activation(window: &WebviewWindow) -> Result<(), &'static str> {
    on_window_thread(window, |window| {
        let hwnd = window.hwnd().map_err(|_| "native-window-handle")?.0 as HWND;
        if unsafe {
            SetWindowPos(
                hwnd,
                HWND_TOP,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
        } == 0
        {
            Err("native-raise-window")
        } else {
            Ok(())
        }
    })
}

pub fn topmost(window: &WebviewWindow, enabled: bool) -> Result<(), &'static str> {
    let hwnd = window.hwnd().map_err(|_| "native-window-handle")?.0 as HWND;
    unsafe {
        let actual = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0;
        if actual == enabled {
            return Ok(());
        }
        // Check the real HWND, not Tao's cached flags. Native style/frame changes
        // can diverge from that cache, and the asynchronous setter then does nothing.
        if SetWindowPos(
            hwnd,
            if enabled {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            },
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        ) == 0
        {
            return Err("native-topmost");
        }
        if (GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0) != enabled {
            return Err("native-topmost-mismatch");
        }
    }
    Ok(())
}

pub fn is_above(window: &WebviewWindow, anchor: &WebviewWindow) -> bool {
    let (Ok(window), Ok(anchor)) = (window.hwnd(), anchor.hwnd()) else {
        return false;
    };
    unsafe { hwnd_above(window.0 as HWND, anchor.0 as HWND) }
}

unsafe fn hwnd_above(window: HWND, anchor: HWND) -> bool {
    let mut previous = GetWindow(anchor, GW_HWNDPREV);
    while !previous.is_null() {
        if previous == window {
            return true;
        }
        previous = GetWindow(previous, GW_HWNDPREV);
    }
    false
}

fn find_taskbar_hwnd(monitor: Rect) -> Option<(HWND, Rect)> {
    let inspect = |hwnd: HWND| -> Option<(HWND, Rect)> {
        if hwnd.is_null() || unsafe { IsWindowVisible(hwnd) } == 0 {
            return None;
        }
        let mut r = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut r) } == 0 {
            return None;
        }
        let bar = Rect {
            x: r.left as f64,
            y: r.top as f64,
            width: (r.right - r.left) as f64,
            height: (r.bottom - r.top) as f64,
        };
        if bar.width <= 0.0 || bar.height <= 0.0 {
            return None;
        }
        if monitor.contains(bar.x + bar.width / 2.0, bar.y + bar.height / 2.0) {
            Some((hwnd, bar))
        } else {
            None
        }
    };
    #[cfg(debug_assertions)]
    if let Some(found) = inspect(crate::native_check::strip_probe_handle(false) as HWND) {
        return Some(found);
    }
    let primary_class = "Shell_TrayWnd\0".encode_utf16().collect::<Vec<_>>();
    let primary = unsafe { FindWindowW(primary_class.as_ptr(), std::ptr::null()) };
    if let Some(found) = inspect(primary) {
        return Some(found);
    }
    let secondary_class = "Shell_SecondaryTrayWnd\0"
        .encode_utf16()
        .collect::<Vec<_>>();
    let mut prev = std::ptr::null_mut();
    for _ in 0..16 {
        let hwnd = unsafe {
            FindWindowExW(
                std::ptr::null_mut(),
                prev,
                secondary_class.as_ptr(),
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            break;
        }
        if let Some(found) = inspect(hwnd) {
            return Some(found);
        }
        prev = hwnd;
    }
    None
}

/// Find the overlay geometry and the taskbar window it was read from, if available.
pub fn taskbar_band(
    monitor: Rect,
    work: Rect,
) -> Option<(crate::geometry::TaskbarBand, Option<usize>)> {
    use windows_sys::Win32::UI::Shell::{SHAppBarMessage, ABM_GETSTATE, ABS_AUTOHIDE, APPBARDATA};
    let mut data = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        ..Default::default()
    };
    let synthetic = {
        #[cfg(debug_assertions)]
        {
            crate::native_check::strip_probe_handle(false) != 0
        }
        #[cfg(not(debug_assertions))]
        {
            false
        }
    };
    if !synthetic
        && unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data) } & ABS_AUTOHIDE as usize != 0
    {
        return None;
    }
    if let Some((hwnd, bar)) = find_taskbar_hwnd(monitor) {
        let notify_class = "TrayNotifyWnd\0".encode_utf16().collect::<Vec<_>>();
        let notify = unsafe {
            FindWindowExW(
                hwnd,
                std::ptr::null_mut(),
                notify_class.as_ptr(),
                std::ptr::null(),
            )
        };
        let tray_notify = if !notify.is_null() && unsafe { IsWindowVisible(notify) } != 0 {
            let mut nr = RECT::default();
            if unsafe { GetWindowRect(notify, &mut nr) } != 0
                && nr.right > nr.left
                && nr.bottom > nr.top
            {
                Some(Rect {
                    x: nr.left as f64,
                    y: nr.top as f64,
                    width: (nr.right - nr.left) as f64,
                    height: (nr.bottom - nr.top) as f64,
                })
            } else {
                None
            }
        } else {
            None
        };
        return Some((
            crate::geometry::TaskbarBand { bar, tray_notify },
            Some(hwnd as usize),
        ));
    }
    let bottom_h = monitor.bottom() - work.bottom();
    let top_h = work.y - monitor.y;
    let bar = if (24.0..=160.0).contains(&bottom_h) {
        Rect {
            x: monitor.x,
            y: work.bottom(),
            width: monitor.width,
            height: bottom_h,
        }
    } else if (24.0..=160.0).contains(&top_h) {
        Rect {
            x: monitor.x,
            y: monitor.y,
            width: monitor.width,
            height: top_h,
        }
    } else {
        return None;
    };
    Some((
        crate::geometry::TaskbarBand {
            bar,
            tray_notify: None,
        },
        None,
    ))
}

pub fn clear_window_region(window: &WebviewWindow) -> Result<(), &'static str> {
    on_window_thread(window, |window| {
        use windows_sys::Win32::Graphics::Gdi::*;
        let hwnd = window.hwnd().map_err(|_| "native-window-handle")?.0 as HWND;
        unsafe {
            let probe = CreateRectRgn(0, 0, 0, 0);
            if probe.is_null() {
                return Ok(());
            }
            let has_region = GetWindowRgn(hwnd, probe) != 0;
            DeleteObject(probe);
            if has_region && SetWindowRgn(hwnd, std::ptr::null_mut(), 1) == 0 {
                return Err("native-rounded-region");
            }
        }
        Ok(())
    })
}

pub fn above(window: &WebviewWindow, anchor: &WebviewWindow) -> Result<(), &'static str> {
    if !is_above(window, anchor) {
        raise_without_activation(window)?;
    }
    Ok(())
}

// Native clipping removes both paint and hit testing outside the rounded card,
// including on Windows 10 and when OS transparency is disabled.
pub fn round_corners(window: &WebviewWindow, radius: f64) -> Result<(), &'static str> {
    use windows_sys::Win32::Graphics::Gdi::*;
    let hwnd = window.hwnd().map_err(|_| "native-window-handle")?.0 as HWND;
    let size = window.outer_size().map_err(|_| "native-outer-size")?;
    let scale = window.scale_factor().map_err(|_| "native-window-scale")?;
    let diameter = (2.0 * radius * scale)
        .round()
        .min(size.width.min(size.height) as f64) as i32;
    unsafe {
        let region = CreateRoundRectRgn(
            0,
            0,
            size.width as i32 + 1,
            size.height as i32 + 1,
            diameter,
            diameter,
        );
        if region.is_null() {
            return Err("native-rounded-region");
        }
        let old = CreateRectRgn(0, 0, 0, 0);
        let unchanged =
            !old.is_null() && GetWindowRgn(hwnd, old) != 0 && EqualRgn(old, region) != 0;
        if !old.is_null() {
            DeleteObject(old);
        }
        if unchanged {
            DeleteObject(region);
        } else if SetWindowRgn(hwnd, region, 1) == 0 {
            // Windows owns the region only after a successful SetWindowRgn.
            DeleteObject(region);
            return Err("native-rounded-region");
        }
    }
    Ok(())
}

/// Query only the shell's appbar metadata; never inspect desktop artwork.
pub fn taskbar_safety(monitor: Rect) -> ([bool; 4], bool) {
    use windows_sys::Win32::UI::Shell::{
        SHAppBarMessage, ABM_GETAUTOHIDEBAREX, ABM_GETSTATE, ABS_AUTOHIDE, APPBARDATA,
    };
    let mut data = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        ..Default::default()
    };
    let tray_class = "Shell_TrayWnd\0".encode_utf16().collect::<Vec<_>>();
    if unsafe { FindWindowW(tray_class.as_ptr(), std::ptr::null()) }.is_null() {
        return ([true; 4], true);
    }
    if unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data) } & ABS_AUTOHIDE as usize == 0 {
        return ([false; 4], false);
    }
    data.rc = windows_sys::Win32::Foundation::RECT {
        left: monitor.x as i32,
        top: monitor.y as i32,
        right: monitor.right() as i32,
        bottom: monitor.bottom() as i32,
    };
    let mut sides = [false; 4];
    for (edge, side) in sides.iter_mut().enumerate() {
        data.uEdge = edge as u32;
        *side = unsafe { SHAppBarMessage(ABM_GETAUTOHIDEBAREX, &mut data) } != 0;
    }
    if sides.iter().any(|s| *s) {
        (sides, false)
    } else {
        ([true; 4], true)
    }
}

pub fn composition_available() -> bool {
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmIsCompositionEnabled(enabled: *mut i32) -> i32;
    }
    let mut enabled = 0;
    unsafe { DwmIsCompositionEnabled(&mut enabled) >= 0 && enabled != 0 }
}

pub fn has_rounded_corners(window: &WebviewWindow) -> bool {
    use windows_sys::Win32::Graphics::Gdi::*;
    let (Ok(hwnd), Ok(size)) = (window.hwnd(), window.outer_size()) else {
        return false;
    };
    unsafe {
        let region = CreateRectRgn(0, 0, 0, 0);
        if region.is_null() {
            return false;
        }
        let rounded = GetWindowRgn(hwnd.0 as HWND, region) != 0
            && PtInRegion(region, 0, 0) == 0
            && PtInRegion(region, size.width as i32 / 2, size.height as i32 / 2) != 0;
        DeleteObject(region);
        rounded
    }
}

pub fn hide(window: &WebviewWindow) {
    if let Ok(hwnd) = window.hwnd() {
        unsafe {
            ShowWindow(hwnd.0 as HWND, SW_HIDE);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivationOutcome {
    Activated,
    Denied,
}

pub fn show_activated(window: &WebviewWindow) -> Result<ActivationOutcome, &'static str> {
    on_window_thread(window, |window| {
        let hwnd = window.hwnd().map_err(|_| "native-window-handle")?.0 as HWND;
        unsafe {
            ShowWindow(
                hwnd,
                if IsIconic(hwnd) != 0 {
                    SW_RESTORE
                } else {
                    SW_SHOWNOACTIVATE
                },
            );
        }
        if unsafe {
            SetWindowPos(
                hwnd,
                HWND_TOP,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW | SWP_NOACTIVATE,
            )
        } == 0
        {
            return Err("native-raise-window");
        }
        // No queued set_focus fallback: Tao uses cached visibility and can synthesize
        // an Alt key on denial. A single native request respects foreground rules.
        let accepted = unsafe { GetForegroundWindow() == hwnd || SetForegroundWindow(hwnd) != 0 };
        Ok(if accepted {
            ActivationOutcome::Activated
        } else {
            ActivationOutcome::Denied
        })
    })
}

pub fn request_attention(window: &WebviewWindow) -> Result<(), &'static str> {
    on_window_thread(window, |window| {
        let hwnd = window.hwnd().map_err(|_| "native-window-handle")?.0 as HWND;
        let info = FLASHWINFO {
            cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
            hwnd,
            dwFlags: FLASHW_TRAY,
            uCount: 3,
            dwTimeout: 0,
        };
        unsafe {
            FlashWindowEx(&info);
        }
        Ok(())
    })
}

pub fn content_outer_size(
    window: &WebviewWindow,
    content: (f64, f64),
    scale: f64,
) -> Result<(f64, f64), &'static str> {
    let outer = window.outer_size().map_err(|_| "native-outer-size")?;
    let client = window.inner_size().map_err(|_| "native-client-size")?;
    Ok(crate::geometry::content_outer_size(
        content,
        scale,
        (
            outer.width.saturating_sub(client.width),
            outer.height.saturating_sub(client.height),
        ),
    ))
}

pub fn place(window: &WebviewWindow, rect: Rect) -> Result<(), &'static str> {
    let hwnd = window.hwnd().map_err(|_| "native-window-handle")?.0 as HWND;
    let mut current = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut current) } == 0 {
        return Err("native-window-bounds");
    }
    let (x, y, width, height) = (
        rect.x.round() as i32,
        rect.y.round() as i32,
        rect.width.round() as i32,
        rect.height.round() as i32,
    );
    if (
        current.left,
        current.top,
        current.right - current.left,
        current.bottom - current.top,
    ) == (x, y, width, height)
    {
        return Ok(());
    }
    // Already-clamped outer bounds: content-sized callers include shadow insets;
    // decorated dashboards keep their existing outer-size policy.
    if unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x,
            y,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
    } == 0
    {
        Err("native-position")
    } else {
        Ok(())
    }
}

pub fn foreground_rect() -> Result<Option<Rect>, &'static str> {
    foreground_window_rect(foreground_handle())
}

fn foreground_handle() -> HWND {
    #[cfg(debug_assertions)]
    {
        let fixture = crate::native_check::strip_probe_handle(true);
        if fixture != 0 {
            return fixture as HWND;
        }
    }
    unsafe { GetForegroundWindow() }
}

fn foreground_window_rect(hwnd: HWND) -> Result<Option<Rect>, &'static str> {
    const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
    unsafe {
        if hwnd.is_null() {
            return Err("fullscreen-state-unavailable");
        }
        let mut process_id = 0;
        GetWindowThreadProcessId(hwnd, &mut process_id);
        let synthetic = {
            #[cfg(debug_assertions)]
            {
                crate::native_check::strip_probe_handle(true) == hwnd as usize
            }
            #[cfg(not(debug_assertions))]
            {
                false
            }
        };
        if (process_id == std::process::id() && !synthetic)
            || hwnd == GetDesktopWindow()
            || hwnd == GetShellWindow()
            || !composited_window(hwnd)
        {
            return Ok(None);
        }
        let mut class = [0u16; 64];
        let count = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
        let class = String::from_utf16_lossy(&class[..count.max(0) as usize]);
        if [
            "Progman",
            "WorkerW",
            "Shell_TrayWnd",
            "Shell_SecondaryTrayWnd",
        ]
        .contains(&class.as_str())
            || is_shell_flyout_window(&class, process_id)
        {
            return Ok(None);
        }
        if IsZoomed(hwnd) != 0
            && GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_CAPTION == WS_CAPTION
        {
            return Ok(None);
        }
        let mut rect = RECT::default();
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut rect as *mut RECT).cast(),
            std::mem::size_of::<RECT>() as u32,
        ) < 0
            || rect.right <= rect.left
            || rect.bottom <= rect.top
        {
            return Err("fullscreen-state-unavailable");
        }
        Ok(Some(Rect {
            x: rect.left as f64,
            y: rect.top as f64,
            width: (rect.right - rect.left) as f64,
            height: (rect.bottom - rect.top) as f64,
        }))
    }
}
fn monitor_bounds(hwnd: HWND) -> Option<Rect> {
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if monitor.is_null() || unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return None;
    }
    let r = info.rcMonitor;
    Some(Rect {
        x: r.left as f64,
        y: r.top as f64,
        width: (r.right - r.left) as f64,
        height: (r.bottom - r.top) as f64,
    })
}
pub fn foreground_fullscreen() -> bool {
    let hwnd = foreground_handle();
    match foreground_window_rect(hwnd) {
        Err(_) => true,
        Ok(None) => false,
        Ok(Some(rect)) => monitor_bounds(hwnd).is_none_or(|monitor| rect.covers_monitor(monitor)),
    }
}

pub fn battery_saver() -> bool {
    let mut power: windows_sys::Win32::System::Power::SYSTEM_POWER_STATUS =
        unsafe { std::mem::zeroed() };
    unsafe {
        windows_sys::Win32::System::Power::GetSystemPowerStatus(&mut power) != 0
            && power.SystemStatusFlag == 1
    }
}
pub fn owned_focus(app: &tauri::AppHandle) -> bool {
    let foreground = unsafe { GetForegroundWindow() };
    app.webview_windows()
        .values()
        .any(|w| w.hwnd().is_ok_and(|h| std::ptr::eq(h.0, foreground)))
}
pub fn shutdown() {
    if let Some(mut hooks) = HOOKS.get().and_then(|h| h.lock().ok()) {
        unsafe {
            set_strip_watch(&mut hooks, None);
            if hooks.mouse != 0 {
                UnhookWindowsHookEx(hooks.mouse as HHOOK);
            }
            if hooks.foreground != 0 {
                UnhookWinEvent(hooks.foreground as HWINEVENTHOOK);
            }
            if hooks.location != 0 {
                UnhookWinEvent(hooks.location as HWINEVENTHOOK);
            }
            if hooks.control != 0 {
                if hooks.session_registered {
                    windows_sys::Win32::System::RemoteDesktop::WTSUnRegisterSessionNotification(
                        hooks.control as HWND,
                    );
                }
                DestroyWindow(hooks.control as HWND);
                let class = CONTROL_CLASS
                    .encode_utf16()
                    .chain(Some(0))
                    .collect::<Vec<_>>();
                UnregisterClassW(
                    class.as_ptr(),
                    windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null()),
                );
            }
        }
        hooks.mouse = 0;
        hooks.foreground = 0;
        hooks.location = 0;
        hooks.control = 0;
        hooks.session_registered = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_policy_checks_topmost_and_nonactivating_styles_independently() {
        let mut policy = WindowPolicy {
            tool: true,
            no_activate: true,
            topmost: true,
            shadow: false,
            standard: None,
        };
        let flags = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
        assert!(!policy_mismatch(policy, flags));
        for flag in [WS_EX_TOOLWINDOW, WS_EX_NOACTIVATE, WS_EX_TOPMOST] {
            assert!(policy_mismatch(policy, flags & !flag));
        }
        policy.topmost = false;
        assert!(policy_mismatch(policy, flags));
        assert!(!policy_mismatch(policy, flags & !WS_EX_TOPMOST));
    }

    #[test]
    fn strip_order_tracks_and_removes_flyouts_in_bounded_ring() {
        let mut order = StripOrder::default();
        order.track_flyout(0);
        assert!(!order.contains_flyout(0));
        for handle in [10usize, 20, 30, 40] {
            order.track_flyout(handle);
        }
        assert!(order.contains_flyout(10));
        assert!(order.contains_flyout(40));
        // Duplicate tracking does not evict existing entries.
        order.track_flyout(20);
        assert!(order.contains_flyout(10));
        // Fifth distinct handle evicts the oldest (10).
        order.track_flyout(50);
        assert!(!order.contains_flyout(10));
        assert!(order.contains_flyout(50));
        assert!(order.remove_flyout(30));
        assert!(!order.contains_flyout(30));
        assert!(!order.remove_flyout(30));
    }

    #[test]
    fn window_band_comparison_detects_same_vs_elevated_band() {
        assert!(same_band_values(Some(1), Some(1)));
        assert!(!same_band_values(Some(6), Some(1)));
        assert!(!same_band_values(Some(16), Some(1)));
        // Missing band info degrades gracefully to same-band behavior.
        assert!(same_band_values(None, Some(1)));
        assert!(same_band_values(Some(1), None));
        assert!(same_band_values(None, None));
    }

    #[test]
    fn shell_flyout_filter_excludes_only_windows_shell_hosts() {
        for class in [
            "XamlExplorerHostIslandWindow",
            "TopLevelWindowForOverflowXamlIsland",
            "ControlCenterWindow",
            "NotifyIconOverflowWindow",
        ] {
            assert!(is_shell_flyout_class(class));
        }
        assert!(!is_shell_flyout_class("Windows.UI.Core.CoreWindow"));
        assert!(!is_shell_flyout_class("ApplicationFrameWindow"));
        for path in [
            r"C:\Windows\SystemApps\Microsoft.Windows.StartMenuExperienceHost_cw5n1h2txyewy\StartMenuExperienceHost.exe",
            r"C:\Windows\SystemApps\MicrosoftWindows.Client.CBS_cw5n1h2txyewy\ShellHost.exe",
            r"C:\Windows\SystemApps\ShellExperienceHost_cw5n1h2txyewy\shellexperiencehost.exe",
            r"C:\Windows\SystemApps\MicrosoftWindows.Client.CBS_cw5n1h2txyewy\SearchHost.exe",
            r"C:\Windows\explorer.exe",
        ] {
            assert!(is_shell_flyout_host_process(path));
        }
        for path in [
            r"C:\Program Files\Game\MyGame.exe",
            r"C:\Program Files\Video\Player.exe",
            r"C:\Windows\System32\notepad.exe",
        ] {
            assert!(!is_shell_flyout_host_process(path));
        }
    }
}
