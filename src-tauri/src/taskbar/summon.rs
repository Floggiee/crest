//! Temporary visibility for the shell shortcuts. Auto-hide and fullscreen keep their normal state underneath.

use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetLastInputInfo, RegisterHotKey, UnregisterHotKey, KEYEVENTF_KEYUP, LASTINPUTINFO, MOD_NOREPEAT, VK_CONTROL, VK_F22, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ClipCursor, GetClipCursor, GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetSystemMetrics, GetWindowThreadProcessId, IsChild, IsWindowVisible, SetForegroundWindow,
    GUITHREADINFO,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use super::{bar, desktops, keys, screens, start, tasks};
use crate::{display, hit_test};
use crate::win_key::{key_down, key_input, pressed, send, Key, WIN_KEYS};

const IDLE: Duration = Duration::from_secs(3);
const PANEL_START: Duration = Duration::from_secs(5);
const PANEL_RETRY: Duration = Duration::from_millis(250);
const START_WAIT: Duration = Duration::from_millis(250);
const FULLSCREEN_FOCUS_SETTLE: Duration = Duration::from_millis(150);
const FOCUS_HANDOFF: Duration = Duration::from_millis(500);
const FOCUS_STEP: Duration = Duration::from_millis(100);
const PANEL_OPENING: usize = usize::MAX;
static CURRENT: Mutex<Option<Session>> = Mutex::new(None);
static NEXT: AtomicUsize = AtomicUsize::new(0);
static PANEL_TOKEN: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    // Must register and unregister on the taskbar message thread.
    static HOTKEY: RefCell<Option<Hotkey>> = const { RefCell::new(None) };
}

struct Session {
    label: String,
    bar_hwnd: isize,
    token: usize,
    panel: bool,
    ack: bool,
    search_focused: bool,
    desktop: Option<windows::core::GUID>,
    retry_panel: Option<Instant>,
    opening: Option<Opening>,
    unfocused_source: Option<FocusTarget>,
    expires: Instant,
    foreground: isize,
    fullscreen: bool,
    left_since: Option<Instant>,
    return_to: Option<FocusTarget>,
    pointer_origin: Option<POINT>,
    pointer_focus: Option<isize>,
    down: bool,
    last_input: u32,
}

struct Opening {
    source: Option<FocusTarget>,
    deadline: Instant,
    phase: FocusPhase,
    win_tap: bool,
    settle: bool,
    clip: Option<RECT>,
    retry_at: Instant,
    webview_requested: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FocusPhase {
    NativeStart,
    ActivateBar,
    WindowFocus,
    Hotkey,
    Retried,
}

#[derive(Debug, PartialEq, Eq)]
enum OpeningStep {
    Wait,
    Finish { unfocused: Option<FocusTarget> },
    Cancel,
    NativeStartClosed(FocusTarget),
    RequestHotkey,
    RequestWindowFocus,
    RetryWindowFocus,
    RequestWebviewFocus,
}

#[derive(Clone, Copy, Default, Debug)]
struct InputCheck {
    webview: bool,
    game_capture: bool,
}

impl InputCheck {
    fn ready(self) -> bool {
        self.webview && !self.game_capture
    }
}

struct Hotkey {
    window: HWND,
    token: usize,
}

impl Hotkey {
    fn id(token: usize) -> i32 {
        // Keep successive attempts distinct even if a WM_HOTKEY outlives its registration.
        (token % 0xbfff) as i32 + 1
    }

    fn matches(token: usize, id: usize, key: isize) -> bool {
        let expected_key = (VK_F22.0 as isize) << 16;
        id == Self::id(token) as usize && (key & !(MOD_NOREPEAT.0 as isize)) == expected_key
    }
}

impl Drop for Hotkey {
    fn drop(&mut self) {
        let _ = unsafe { UnregisterHotKey(Some(self.window), Self::id(self.token)) };
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct FocusTarget {
    frame: isize,
    pid: u32,
}

impl FocusTarget {
    fn of(window: HWND) -> Option<Self> {
        let pid = display::window_pid(window);
        (pid != 0).then_some(Self { frame: window.0 as isize, pid })
    }

    fn matches(self, frame: isize, pid: u32, fullscreen: bool) -> bool {
        frame != 0 && pid == self.pid && (self.frame == frame || fullscreen)
    }

    fn can_restore(self, foreground: isize, pid: u32) -> bool {
        self.frame != foreground && self.pid == pid
    }
}

impl Opening {
    fn step(&self, now: Instant, front: Option<FocusTarget>, bar: isize, busy: bool, input: InputCheck) -> OpeningStep {
        let on_bar = front.is_some_and(|target| target.frame == bar);
        let same_source = front.is_some() && self.source == front;
        if self.phase == FocusPhase::NativeStart {
            if now >= self.deadline {
                return OpeningStep::Cancel;
            }
            return front.filter(|_| !same_source).map_or(OpeningStep::Wait, OpeningStep::NativeStartClosed);
        }
        if !on_bar && !same_source {
            return if front.is_none() && now < self.deadline { OpeningStep::Wait } else { OpeningStep::Cancel };
        }
        if on_bar && self.webview_requested && input.ready() && (!self.settle || now >= self.deadline) {
            return OpeningStep::Finish { unfocused: None };
        }
        if now >= self.deadline {
            return OpeningStep::Finish { unfocused: front };
        }
        if busy {
            return OpeningStep::Wait;
        }
        if self.phase == FocusPhase::ActivateBar {
            return OpeningStep::RequestWindowFocus;
        }
        if on_bar && !self.webview_requested {
            return OpeningStep::RequestWebviewFocus;
        }
        if self.phase == FocusPhase::WindowFocus && !on_bar && same_source && now >= self.retry_at {
            return if self.win_tap { OpeningStep::RequestHotkey } else { OpeningStep::RetryWindowFocus };
        }
        OpeningStep::Wait
    }

    fn accepts_hotkey(&self, now: Instant, front: Option<FocusTarget>, button_down: bool) -> bool {
        self.phase == FocusPhase::Hotkey && now < self.deadline && !button_down && front.is_some() && self.source == front
    }
}

impl Session {
    fn keep_revealed(&mut self, now: Instant) {
        self.panel = false;
        self.retry_panel = None;
        self.opening = None;
        self.unfocused_source = None;
        self.expires = now + IDLE;
    }

    fn fullscreen_replacement(&self, source: Option<FocusTarget>, front: Option<FocusTarget>) -> bool {
        let (Some(source), Some(front)) = (source, front) else { return false };
        if !self.fullscreen || source.frame == front.frame || source.pid != front.pid || front.pid == std::process::id() {
            return false;
        }
        let monitor = tasks::monitor_of(HWND(self.bar_hwnd as _));
        monitor != 0 && monitor == tasks::monitor_of(HWND(front.frame as _))
    }

    fn track_source(&mut self, front: FocusTarget) {
        let Some(opening) = &mut self.opening else { return };
        if self.return_to == opening.source {
            self.return_to = Some(front);
        }
        opening.source = Some(front);
    }

    fn accepts_panel_front(&mut self, front: Option<FocusTarget>) -> bool {
        if front.is_some_and(|target| target.frame == self.bar_hwnd)
            && !input_check(HWND(self.bar_hwnd as _), self.return_to).ready() {
            // The bar may briefly be foreground while the game still holds capture.
            return true;
        }
        let replacement = self.fullscreen_replacement(self.unfocused_source, front);
        front.is_some_and(|front| self.track_panel_front(front, replacement))
    }

    fn track_panel_front(&mut self, front: FocusTarget, replacement: bool) -> bool {
        if front.frame == self.bar_hwnd {
            self.unfocused_source = None;
            return true;
        }
        let Some(source) = self.unfocused_source.filter(|source| source.matches(front.frame, front.pid, replacement)) else { return false };
        self.unfocused_source = Some(front);
        if self.return_to == Some(source) {
            self.return_to = Some(front);
        }
        true
    }

    fn matches_layout(&self, label: &str, token: usize, hwnd: isize) -> bool {
        self.panel && self.token == token && self.label == label && self.bar_hwnd == hwnd
    }

    fn search_pending(&self) -> bool {
        self.panel && self.ack && !self.search_focused
    }

    fn left_desktop(&self, current: windows::core::GUID) -> bool {
        self.panel && self.desktop.is_some_and(|desktop| desktop != current)
    }

    fn matches_win_close(&self, token: usize) -> bool {
        self.panel && self.token == token
    }

    fn pointer_moved(&self, point: Option<POINT>) -> bool {
        self.pointer_origin.zip(point).is_some_and(|(start, now)| start != now)
    }

    fn foreground_left(&mut self, now: Instant, frame: isize, pid: u32, using_shell: bool) -> bool {
        if frame == 0 {
            self.left_since = None;
            return false;
        }
        let returning = !self.panel && self.return_to.is_some_and(|target| target.matches(frame, pid, self.fullscreen));
        if using_shell || returning {
            if returning {
                self.return_to = Some(FocusTarget { frame, pid });
            }
            self.foreground = frame;
            self.left_since = None;
            return false;
        }
        // Fullscreen swaps and launchers can briefly put a different window in front.
        let since = *self.left_since.get_or_insert(now);
        self.panel || !self.fullscreen || now.duration_since(since) >= FULLSCREEN_FOCUS_SETTLE
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
struct PanelEvent {
    token: usize,
    open: bool,
    focus_search: bool,
}

fn cursor() -> Option<POINT> {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point) }.ok().map(|()| point)
}

fn cursor_clip() -> Option<RECT> {
    let mut clip = RECT::default();
    unsafe { GetClipCursor(&mut clip) }.ok()?;
    let desktop = unsafe {
        let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
        RECT { left, top, right: left + GetSystemMetrics(SM_CXVIRTUALSCREEN), bottom: top + GetSystemMetrics(SM_CYVIRTUALSCREEN) }
    };
    (clip != desktop).then_some(clip)
}

fn focus_info(thread: u32) -> Option<GUITHREADINFO> {
    let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    unsafe { GetGUIThreadInfo(thread, &mut info) }.ok().map(|()| info)
}

fn source_capture(source: FocusTarget) -> Option<HWND> {
    let hwnd = HWND(source.frame as _);
    if source.pid == std::process::id() || display::window_pid(hwnd) != source.pid {
        return None;
    }
    let thread = unsafe { GetWindowThreadProcessId(hwnd, None) };
    if thread == 0 { return None; }
    focus_info(thread).map(|info| info.hwndCapture)
}

fn webview_focused(bar: HWND) -> bool {
    focus_info(0).is_some_and(|info| {
        info.hwndActive == bar && unsafe { IsChild(bar, info.hwndFocus) }.as_bool()
    })
}

fn input_check(bar: HWND, source: Option<FocusTarget>) -> InputCheck {
    let game_capture = source.is_some_and(|target| {
        source_capture(target).is_some_and(|captured| display::window_pid(captured) == target.pid)
    });
    InputCheck { webview: webview_focused(bar), game_capture }
}

fn input_busy() -> bool {
    hit_test::button_down() || [VK_CONTROL, VK_MENU, VK_SHIFT].into_iter().chain(WIN_KEYS).any(pressed)
}

#[cfg(debug_assertions)]
fn trace_input(stage: impl std::fmt::Display, window: HWND, source: Option<FocusTarget>) {
    let front = unsafe { GetForegroundWindow() };
    eprintln!(
        "{stage}: target={window:?}, source={source:?}, foreground={front:?}, webview={}, source_capture_hwnd={:?}, clip={:?}, pointer_root={:?}",
        webview_focused(window), source.and_then(source_capture), cursor_clip(), hit_test::pointer_root(),
    );
}

#[cfg(debug_assertions)]
pub(crate) fn trace_start(stage: &str, window: HWND) {
    let session = CURRENT.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        .filter(|s| s.panel && s.bar_hwnd == window.0 as isize).map(|s| (s.token, s.return_to));
    if let Some((token, source)) = session {
        trace_input(format_args!("Start #{token} {stage}"), window, source);
    }
}

#[cfg(debug_assertions)]
static LAUNCHER_SOURCE: Mutex<Option<FocusTarget>> = Mutex::new(None);

#[cfg(debug_assertions)]
pub(crate) fn trace_launcher_open(window: HWND) {
    let source = FocusTarget::of(unsafe { GetForegroundWindow() });
    *LAUNCHER_SOURCE.lock().unwrap_or_else(|e| e.into_inner()) = source;
    trace_input("Launcher before reveal", window, source);
}

#[cfg(debug_assertions)]
pub(crate) fn trace_launcher(stage: &str, window: HWND) {
    if let Some(source) = *LAUNCHER_SOURCE.lock().unwrap_or_else(|e| e.into_inner()) {
        trace_input(stage, window, Some(source));
    }
}

#[cfg(debug_assertions)]
pub(crate) fn end_launcher_trace() {
    *LAUNCHER_SOURCE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn release_source_clip(foreground: HWND, clip: Option<RECT>) {
    if clip.is_some_and(|clip| cursor_clip() == Some(clip)) && unsafe { GetForegroundWindow() } == foreground {
        let _ = unsafe { ClipCursor(None) };
    }
}

fn fullscreen(hwnd: HWND, foreground: bool) -> bool {
    display::fills(hwnd, HMONITOR(tasks::monitor_of(hwnd) as _), foreground && display::exclusive_fullscreen())
}

fn input_time() -> u32 {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, ..Default::default() };
    let _ = unsafe { GetLastInputInfo(&mut info) };
    info.dwTime
}

pub(super) fn bar_active(label: &str) -> bool {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|session| {
        session.label == label && session.opening.as_ref().is_none_or(|opening| opening.phase != FocusPhase::NativeStart)
    })
}

pub(super) fn start_active(label: &str) -> bool {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|session| session.label == label && session.panel)
}

pub(super) fn start_may_activate(label: &str) -> bool {
    let front = FocusTarget::of(unsafe { GetForegroundWindow() });
    let current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    current.as_ref().is_some_and(|session| {
        session.label == label && session.opening.as_ref().is_some_and(|opening| {
            front.is_some() && (opening.source == front || session.fullscreen_replacement(opening.source, front))
        })
    })
}

pub(super) fn panel_token() -> usize {
    PANEL_TOKEN.load(Ordering::Acquire)
}

fn take_session(current: &mut Option<Session>) -> Option<Session> {
    let session = current.take();
    PANEL_TOKEN.store(0, Ordering::Release);
    session
}

fn sync(app: &AppHandle, old: Option<&str>, active: Option<&str>) {
    // Tell the page to unslide before it receives the panel request.
    if let Some(label) = old.filter(|old| Some(*old) != active) {
        let _ = app.emit_to(label, "taskbar://summon", false);
    }
    if let Some(label) = active {
        let _ = app.emit_to(label, "taskbar://summon", true);
    }
    display::shell_reveal(app, active, active.is_some_and(start_active));
}

pub(crate) fn trigger(app: &AppHandle, panel: bool) {
    trigger_on(app, panel, None, false);
}

fn trigger_on(app: &AppHandle, panel: bool, from: Option<&str>, win_tap: bool) {
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(session) = current.as_ref().filter(|session| session.panel) {
        if !panel {
            return;
        }
        let same_bar = from.is_none_or(|label| label == session.label);
        let session = take_session(&mut current).unwrap();
        drop(current);
        close(app, &session, true, same_bar, "Start toggled");
        if same_bar {
            return;
        }
    } else {
        drop(current);
    }
    if !bar::ready() {
        return;
    }
    let foreground = unsafe { GetForegroundWindow() };
    let label = if let Some(from) = from {
        from.to_owned()
    } else {
        let bars: Vec<_> = screens::all().into_iter().map(|(label, hwnd)| (label, tasks::monitor_of(HWND(hwnd as _)))).collect();
        let Some(label) = keys::target(tasks::monitor_of(foreground), &bars) else { return };
        label
    };
    let now = Instant::now();
    let bar_hwnd = app.get_webview_window(&label).and_then(|window| window.hwnd().ok()).map_or(0, |hwnd| hwnd.0 as isize);
    if bar_hwnd == 0 {
        return;
    }
    let native_start = panel && start::foreground_is_start(foreground);
    let foreground_id = foreground.0 as isize;
    // The notch may still own focus while its close is giving it back to the app.
    let notch_return = if panel { crate::notch_focus_return(app, foreground) } else { None };
    let fullscreen = fullscreen(foreground, true) || notch_return.is_some_and(|target| fullscreen(target, false));
    let pointer_origin = if fullscreen && !panel { cursor() } else { None };
    let source = FocusTarget::of(foreground);
    let return_to = if native_start { None } else { FocusTarget::of(notch_return.unwrap_or(foreground)) };
    let opening = panel.then(|| Opening {
        source,
        deadline: now + if native_start { START_WAIT } else { FOCUS_HANDOFF },
        phase: if native_start { FocusPhase::NativeStart } else { FocusPhase::ActivateBar },
        retry_at: now,
        webview_requested: false,
        win_tap,
        settle: fullscreen,
        clip: if !native_start && source.is_some_and(|target| target.pid != std::process::id()) { cursor_clip() } else { None },
    });
    let desktop = if panel { desktops::current_id() } else { None };
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    let token = NEXT.fetch_add(1, Ordering::Relaxed) + 1;
    let old = current.replace(Session {
        label: label.clone(), bar_hwnd, token, panel, ack: false, search_focused: false, desktop, retry_panel: None, opening, unfocused_source: None,
        expires: now + if panel { PANEL_START } else { IDLE }, foreground: foreground_id, fullscreen, left_since: None, return_to,
        pointer_origin,
        pointer_focus: None,
        down: hit_test::button_down(), last_input: input_time(),
    });
    if panel {
        PANEL_TOKEN.store(PANEL_OPENING, Ordering::Release);
    }
    drop(current);
    #[cfg(debug_assertions)]
    if panel {
        let trigger = if win_tap { "Win tap" } else if from.is_some() { "Start button" } else { "Start shortcut" };
        eprintln!("Start #{token} via {trigger} on {label}: source={source:?}, fullscreen={fullscreen}");
    }
    if native_start && start::still_in_front(foreground) {
        start::dismiss_foreground(foreground);
    }
    if native_start {
        if let Some(old) = &old {
            sync(app, Some(&old.label), None);
        }
        advance_opening(app, token);
    } else if panel {
        reveal_start(app, &label, old.as_ref().map(|old| old.label.as_str()), token);
    } else {
        sync(app, old.as_ref().map(|old| old.label.as_str()), Some(&label));
        if let Some(window) = bar::prepare_summon(app, &label) {
            crate::memory::memory_low(false, window);
        }
    }
}

fn reveal_start(app: &AppHandle, label: &str, old: Option<&str>, token: usize) {
    if !CURRENT.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|session| session.token == token) {
        return;
    }
    let Some(window) = app.get_webview_window(label) else { return };
    #[cfg(debug_assertions)]
    if let Ok(hwnd) = window.hwnd() {
        trace_start("before reveal", hwnd);
    }
    bar::show_start(&window);
    crate::memory::memory_low(false, window);
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(session) = current.as_mut().filter(|session| session.token == token) else { return };
    session.retry_panel = Some(Instant::now() + PANEL_RETRY);
    if let Some(opening) = &mut session.opening {
        opening.deadline = Instant::now() + FOCUS_HANDOFF;
    }
    PANEL_TOKEN.store(token, Ordering::Release);
    drop(current);
    advance_opening(app, token);
    if panel_token() == token {
        sync(app, old, Some(label));
        emit_panel(app, label, token, true, false);
    }
}

fn emit_panel(app: &AppHandle, label: &str, token: usize, open: bool, focus_search: bool) {
    let _ = app.emit_to(label, "taskbar://shell", PanelEvent { token, open, focus_search });
}

pub(super) fn report_layout(window: &WebviewWindow, state: &hit_test::HitState, rects: Vec<hit_test::HitRect>, start: Option<hit_test::StartHit>) -> usize {
    let Some(start) = start else { return hit_test::set_zones(state, window.label(), rects, None) };
    let hwnd = window.hwnd().ok().map_or(0, |hwnd| hwnd.0 as isize);
    let current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    if !current.as_ref().is_some_and(|session| session.matches_layout(window.label(), start.token, hwnd)) {
        return 0;
    }
    hit_test::set_zones(state, window.label(), rects, Some(start))
}

/// The pointer poll applied the click-through rule to the first layout for this Start request.
pub(crate) fn hit_ready(app: &AppHandle, label: &str, hwnd: isize, token: usize) {
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(session) = current.as_mut().filter(|session| session.matches_layout(label, token, hwnd)) else { return };
    session.ack = true;
    session.retry_panel = None;
    drop(current);
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || focus_search_if_ready(&handle, token));
}

fn focus_search_if_ready(app: &AppHandle, token: usize) {
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = current.as_mut().filter(|s| s.token == token && s.search_pending()) else { return };
    let bar = HWND(s.bar_hwnd as _);
    if unsafe { GetForegroundWindow() } != bar || !input_check(bar, s.return_to).ready() {
        return;
    }
    s.search_focused = true;
    let label = s.label.clone();
    drop(current);
    emit_panel(app, &label, token, true, true);
}

fn advance_opening(app: &AppHandle, token: usize) {
    let foreground = unsafe { GetForegroundWindow() };
    let front = FocusTarget::of(foreground);
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(session) = current.as_mut().filter(|s| s.token == token) else { return };
    if let Some(target) = front.filter(|_| session.fullscreen_replacement(session.opening.as_ref().and_then(|opening| opening.source), front)) {
        session.track_source(target);
    }
    let Some(opening) = &mut session.opening else { return };
    let now = Instant::now();
    let on_bar = foreground.0 as isize == session.bar_hwnd;
    if !on_bar {
        opening.webview_requested = false;
    }
    let input = if on_bar { input_check(foreground, session.return_to) } else { InputCheck::default() };
    // The real Launcher shortcut takes focus while its modifiers are still held. Only
    // the synthesized hotkey needs a completely unmodified keyboard.
    let busy = if opening.win_tap && opening.phase == FocusPhase::WindowFocus && !on_bar { input_busy() } else { hit_test::button_down() };
    // Explorer's desktop or taskbar can briefly take foreground as exclusive presentation ends.
    // Wait for that transition without trying to activate over it. A deliberate outside press
    // or a virtual desktop switch still dismisses the session independently.
    let shell_transition = opening.settle && opening.phase != FocusPhase::NativeStart && !on_bar
        && front.is_some() && front != opening.source && display::is_desktop(foreground);
    let step = opening.step(now, if shell_transition { None } else { front }, session.bar_hwnd, busy, input);
    match step {
        OpeningStep::Wait => {
            if on_bar && input.ready() && opening.webview_requested && session.search_pending() {
                drop(current);
                focus_search_if_ready(app, token);
            }
        }
        OpeningStep::Cancel => {
            let reason = if opening.phase == FocusPhase::NativeStart {
                "Windows Start dismissal timed out"
            } else if shell_transition {
                "Explorer stayed in foreground"
            } else if front.is_none() {
                "foreground unavailable"
            } else {
                "another window took foreground while opening"
            };
            let session = take_session(&mut current).unwrap();
            drop(current);
            close(app, &session, true, false, reason);
        }
        OpeningStep::NativeStartClosed(target) => {
            session.foreground = target.frame;
            session.fullscreen |= fullscreen(foreground, true);
            session.return_to = Some(target).filter(|target| target.pid != std::process::id());
            opening.source = Some(target);
            opening.clip = session.return_to.and_then(|_| cursor_clip());
            opening.settle = session.fullscreen;
            opening.phase = FocusPhase::ActivateBar;
            let label = session.label.clone();
            drop(current);
            reveal_start(app, &label, None, token);
        }
        OpeningStep::RequestHotkey => {
            opening.phase = FocusPhase::Hotkey;
            drop(current);
            super::request_summon_hotkey(token);
        }
        OpeningStep::RequestWindowFocus | OpeningStep::RetryWindowFocus | OpeningStep::RequestWebviewFocus => {
            let label = session.label.clone();
            let hwnd = HWND(session.bar_hwnd as _);
            let clip = opening.clip;
            drop(current);
            let Some(window) = app.get_webview_window(&label).filter(|window| focus_target_valid(window, hwnd, foreground, token)) else { return };
            {
                let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
                let Some(opening) = current.as_mut().filter(|s| s.token == token).and_then(|s| s.opening.as_mut()) else { return };
                match step {
                    OpeningStep::RequestWebviewFocus => opening.webview_requested = true,
                    OpeningStep::RetryWindowFocus => opening.phase = FocusPhase::Retried,
                    _ => {
                        opening.phase = FocusPhase::WindowFocus;
                        opening.retry_at = now + FOCUS_STEP;
                    }
                }
            }
            if step == OpeningStep::RequestWebviewFocus {
                release_source_clip(foreground, clip);
                let _ = window.as_ref().set_focus();
            } else {
                let _ = window.set_focus();
            }
            advance_opening(app, token);
        }
        OpeningStep::Finish { unfocused } => {
            let clip = opening.clip;
            let focused = unfocused.is_none();
            session.unfocused_source = if focused { None } else { opening.source.filter(|s| s.frame != session.bar_hwnd) };
            session.opening = None;
            session.foreground = foreground.0 as isize;
            #[cfg(debug_assertions)]
            let hwnd = HWND(session.bar_hwnd as _);
            drop(current);
            if on_bar {
                release_source_clip(foreground, clip);
            }
            #[cfg(debug_assertions)]
            trace_start(if focused { "focused" } else { "click fallback" }, hwnd);
            if focused {
                focus_search_if_ready(app, token);
            }
        }
    }
}

fn focus_target_valid(window: &WebviewWindow, hwnd: HWND, from: HWND, token: usize) -> bool {
    window.hwnd().ok() == Some(hwnd)
        && unsafe { IsWindowVisible(hwnd) }.as_bool()
        && !tasks::cloaked(hwnd)
        && !hit_test::button_down()
        && panel_token() == token
        && unsafe { GetForegroundWindow() } == from
}

fn hotkey_target(token: usize) -> Option<HWND> {
    let front = FocusTarget::of(unsafe { GetForegroundWindow() });
    let current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    let session = current.as_ref().filter(|s| s.token == token)?;
    let bar = HWND(session.bar_hwnd as _);
    (session.opening.as_ref()?.accepts_hotkey(Instant::now(), front, input_busy()) && !tasks::cloaked(bar)).then_some(bar)
}

pub(super) fn arm_hotkey(window: HWND, token: usize) {
    if pressed(VK_F22) || hotkey_target(token).is_none() {
        return;
    }
    clear_hotkey();
    if unsafe { RegisterHotKey(Some(window), Hotkey::id(token), MOD_NOREPEAT, u32::from(VK_F22.0)) }.is_err() {
        return;
    }
    HOTKEY.with_borrow_mut(|pending| *pending = Some(Hotkey { window, token }));
    // A real WM_HOTKEY gives the receiver foreground permission. The tagged key bypasses our input hook.
    let key = Key { vk: u32::from(VK_F22.0), scan: 0, extended: false };
    let up = key_input(key, KEYEVENTF_KEYUP);
    if hotkey_target(token).is_some() {
        match send(&[key_down(key), up]) {
            2 => return,
            1 => { let _ = send(&[up]); }
            _ => {}
        }
    }
    clear_hotkey();
}

pub(super) fn on_hotkey(id: usize, key: isize) {
    let pending = HOTKEY.with_borrow_mut(|pending| {
        if pending.as_ref().is_some_and(|hotkey| Hotkey::matches(hotkey.token, id, key)) { pending.take() } else { None }
    });
    if let Some(hotkey) = pending {
        if let Some(target) = hotkey_target(hotkey.token) {
            if display::window_pid(target) == std::process::id() && unsafe { IsWindowVisible(target) }.as_bool() {
                let _activated = unsafe { SetForegroundWindow(target) }.as_bool();
                #[cfg(debug_assertions)]
                eprintln!("Start #{} hotkey activation returned {_activated}", hotkey.token);
            }
        }
    }
}

pub(super) fn clear_hotkey() {
    HOTKEY.with_borrow_mut(|pending| { pending.take(); });
}

fn prune_hotkey() {
    let stale = HOTKEY.with_borrow(|pending| pending.as_ref().is_some_and(|hotkey| hotkey_target(hotkey.token).is_none()));
    if stale {
        clear_hotkey();
    }
}

#[tauri::command]
pub fn taskbar_start_panel(window: WebviewWindow) -> Result<(), String> {
    bar::from_bar(&window)?;
    trigger_on(window.app_handle(), true, Some(window.label()), false);
    Ok(())
}

pub(super) fn win_key(app: &AppHandle, close_token: usize, from: isize) {
    if close_token == PANEL_OPENING {
        return;
    }
    if close_token == 0 {
        if panel_token() == 0 && unsafe { GetForegroundWindow() }.0 as isize == from {
            trigger_on(app, true, None, true);
        }
        return;
    }
    // The tap belongs to the panel that was open at key-down. If it has since
    // closed, the tap is consumed without reopening it.
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    if current.as_ref().is_some_and(|session| session.matches_win_close(close_token)) {
        let session = take_session(&mut current).unwrap();
        drop(current);
        close(app, &session, true, true, "Win toggled Start");
    }
}

fn restore_target(foreground: HWND, target: Option<FocusTarget>) -> bool {
    let Some(target) = target else { return false };
    let hwnd = HWND(target.frame as _);
    if target.can_restore(foreground.0 as isize, display::window_pid(hwnd))
        && !tasks::cloaked(hwnd)
        && unsafe { GetForegroundWindow() } == foreground
    {
        let _ = tasks::activate(hwnd);
        return true;
    }
    false
}

fn close(app: &AppHandle, session: &Session, dismiss: bool, restore: bool, _reason: &str) {
    #[cfg(debug_assertions)]
    if session.panel {
        trace_input(format_args!("Start #{} closed ({_reason})", session.token), HWND(session.bar_hwnd as _), session.return_to);
    }
    let foreground = unsafe { GetForegroundWindow() };
    let owns_focus = session.pointer_focus == Some(foreground.0 as isize)
        || app.get_webview_window(&session.label).and_then(|window| window.hwnd().ok()).is_some_and(|hwnd| hwnd.0 == foreground.0);
    if restore && owns_focus && !restore_target(foreground, session.return_to)
        && unsafe { GetForegroundWindow() } == foreground
    {
        tasks::release();
    }
    if session.panel {
        hit_test::clear_start_zone(&app.state::<hit_test::HitState>(), &session.label, session.token);
        if dismiss {
            emit_panel(app, &session.label, session.token, false, false);
        }
    }
    sync(app, Some(&session.label), None);
}

#[tauri::command]
pub fn taskbar_shell_panel(window: WebviewWindow, token: usize, restore: Option<bool>) -> Result<(), String> {
    bar::from_bar(&window)?;
    let handle = window.app_handle();
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(session) = current.as_mut().filter(|session| session.panel && session.token == token && session.label == window.label()) else { return Ok(()) };
    if restore.unwrap_or(false) {
        let session = take_session(&mut current).unwrap();
        drop(current);
        close(handle, &session, false, true, "Escape");
    } else {
        #[cfg(debug_assertions)]
        eprintln!("Start #{token} dismissed by the taskbar page");
        hit_test::clear_start_zone(&handle.state::<hit_test::HitState>(), &session.label, token);
        // A click can replace Start with another taskbar panel. Keep its bar up for the interaction.
        session.keep_revealed(Instant::now());
        PANEL_TOKEN.store(0, Ordering::Release);
        drop(current);
        display::shell_reveal(handle, None, false);
    }
    Ok(())
}

pub(super) fn clear(app: &AppHandle) {
    let current = take_session(&mut CURRENT.lock().unwrap_or_else(|e| e.into_inner()));
    if let Some(session) = current {
        close(app, &session, true, false, "shell cleared");
    }
}

pub(super) fn desktop_changed(app: &AppHandle, desktop: windows::core::GUID) {
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    if current.as_ref().is_some_and(|s| s.left_desktop(desktop)) {
        let session = take_session(&mut current).unwrap();
        drop(current);
        close(app, &session, true, false, "virtual desktop switched");
    }
}

fn expired(panel: bool, ack: bool, now: Instant, deadline: Instant, left: bool, outside_press: bool) -> bool {
    left || outside_press || ((!panel || !ack) && now >= deadline)
}

enum Tick {
    AdvanceOpening,
    RetryPanel,
    End { restore: bool, lost_focus: Option<isize>, timeout: bool, reason: &'static str },
    Focus { target: isize, from: isize },
}

pub(super) fn tick(app: &AppHandle) {
    prune_hotkey();
    let (token, action) = {
        let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        let Some(session) = current.as_mut() else { return };
        let now = Instant::now();
        let foreground = unsafe { GetForegroundWindow() };
        let frame = foreground.0 as isize;
        let pid = display::window_pid(foreground);
        let front = (pid != 0).then_some(FocusTarget { frame, pid });
        if session.panel && session.foreground != frame {
            #[cfg(debug_assertions)]
            trace_input(format_args!("Start #{} foreground changed", session.token), HWND(session.bar_hwnd as _), session.return_to);
            session.foreground = frame;
        }
        let own = pid == std::process::id();
        let down = hit_test::button_down();
        let clicked = down && !session.down;
        let input = input_time();
        session.down = down;
        let over = (!session.panel || clicked) && hit_test::over_shell(app, &session.label);
        if !session.panel && (over || own && (session.last_input != input || session.foreground != frame)) {
            session.expires = now + IDLE;
        }
        session.last_input = input;
        if own {
            session.pointer_origin = None;
        }
        let using_shell = if session.unfocused_source.is_some() { session.accepts_panel_front(front) }
            else if session.panel { frame == session.bar_hwnd } else { own };
        let left = session.opening.is_none() && session.foreground_left(now, frame, pid, using_shell);
        let outside_press = clicked && !over;
        if expired(session.panel, session.ack, now, session.expires, left, outside_press) {
            let restore = !left && !outside_press && (session.panel || session.pointer_focus == Some(frame));
            let reason = if outside_press { "outside click" } else if left { "foreground switched" } else if session.panel { "layout timed out" } else { "reveal expired" };
            (session.token, Tick::End { restore, lost_focus: (left && !outside_press).then_some(frame), timeout: !left && !outside_press, reason })
        } else if crate::standby::asleep() || app.get_webview_window(&session.label).is_none() {
            (session.token, Tick::End { restore: false, lost_focus: None, timeout: false, reason: "standby or taskbar window gone" })
        } else if session.retry_panel.is_some_and(|retry| now >= retry) {
            session.retry_panel = Some(now + PANEL_RETRY);
            (session.token, Tick::RetryPanel)
        } else if session.opening.is_some() {
            (session.token, Tick::AdvanceOpening)
        } else if !session.panel && !own && frame == session.foreground {
            let point = cursor();
            if !session.pointer_moved(point) { return; }
            let Some(target) = hit_test::shell_pointer_target(app, &session.label) else { return };
            // If activation fails, another pointer movement can try again.
            session.pointer_origin = point;
            (session.token, Tick::Focus { target, from: frame })
        } else {
            return;
        }
    };
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        let Some(session) = current.as_mut().filter(|session| session.token == token) else { return };
        match action {
            Tick::AdvanceOpening => {
                drop(current);
                advance_opening(&handle, token);
            }
            Tick::RetryPanel => {
                let label = session.label.clone();
                let waiting = session.retry_panel.is_some();
                drop(current);
                if waiting { emit_panel(&handle, &label, token, true, false); }
                advance_opening(&handle, token);
            }
            Tick::End { restore, lost_focus, timeout, reason } => {
                if (timeout && !expired(session.panel, session.ack, Instant::now(), session.expires, false, false))
                    || lost_focus.is_some_and(|frame| unsafe { GetForegroundWindow() }.0 as isize != frame) {
                    return;
                }
                let session = take_session(&mut current).unwrap();
                drop(current);
                close(&handle, &session, true, restore, reason);
            }
            Tick::Focus { target, from } => {
                let label = session.label.clone();
                drop(current);
                if unsafe { GetForegroundWindow() }.0 as isize == from
                    && hit_test::shell_pointer_target(&handle, &label) == Some(target)
                    && unsafe { SetForegroundWindow(HWND(target as _)) }.as_bool()
                {
                    if let Some(session) = CURRENT.lock().unwrap_or_else(|e| e.into_inner()).as_mut().filter(|s| s.token == token) {
                        session.pointer_origin = None;
                        session.pointer_focus = Some(target);
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAME: FocusTarget = FocusTarget { frame: 1, pid: 20 };
    const BAR: FocusTarget = FocusTarget { frame: 3, pid: 30 };

    fn panel_session(now: Instant) -> Session {
        Session {
            label: "taskbar".into(), bar_hwnd: BAR.frame, token: 1, panel: true, ack: true, search_focused: false, desktop: None, retry_panel: None, opening: None,
            unfocused_source: None, expires: now + PANEL_START, foreground: BAR.frame, fullscreen: false, left_since: None, return_to: Some(GAME),
            pointer_origin: None, pointer_focus: None, down: false, last_input: 0,
        }
    }

    fn opening(now: Instant, phase: FocusPhase) -> Opening {
        Opening { source: Some(GAME), deadline: now + FOCUS_HANDOFF, phase, win_tap: true, settle: false, clip: None,
            retry_at: now, webview_requested: false }
    }

    #[test]
    fn reveal_expires_when_idle_and_panel_stays_until_dismissed() {
        let now = Instant::now();
        assert!(expired(false, false, now, now, false, false));
        assert!(!expired(true, true, now, now, false, false));
        assert!(expired(true, false, now, now, false, false));
        assert!(expired(false, false, now, now + IDLE, true, false));
        assert!(expired(false, false, now, now + IDLE, false, true));
    }

    #[test]
    fn replacing_the_start_panel_keeps_the_shell_up_for_a_fresh_idle_period() {
        let now = Instant::now();
        let mut session = panel_session(now);
        session.expires = now;
        session.keep_revealed(now);
        assert!(!session.panel);
        assert!(!expired(session.panel, session.ack, now, session.expires, false, false));
        assert!(expired(session.panel, session.ack, now, session.expires, false, true));
        assert!(expired(session.panel, session.ack, now + IDLE, session.expires, false, false));
    }

    #[test]
    fn pointer_focus_waits_for_movement_after_the_reveal() {
        let position = POINT { x: 100, y: 200 };
        let moved = POINT { x: 101, ..position };
        let mut session = panel_session(Instant::now());
        session.pointer_origin = Some(position);
        assert!(!session.pointer_moved(Some(position)));
        assert!(!session.pointer_moved(None));
        assert!(session.pointer_moved(Some(moved)));
        session.pointer_origin = None;
        assert!(!session.pointer_moved(Some(moved)));
    }

    #[test]
    fn a_fullscreen_foreground_swap_does_not_immediately_end_a_bar_reveal() {
        let now = Instant::now();
        let mut session = panel_session(now);
        session.keep_revealed(now);
        session.fullscreen = true;
        assert!(!session.foreground_left(now, 2, 20, false));
        assert_eq!(session.return_to, Some(FocusTarget { frame: 2, pid: 20 }));
        assert!(!session.foreground_left(now, 3, 30, false));
        assert!(!session.foreground_left(now + FULLSCREEN_FOCUS_SETTLE, 2, 20, false));
        assert!(!session.foreground_left(now + FULLSCREEN_FOCUS_SETTLE, 3, 30, false));
        assert!(session.foreground_left(now + FULLSCREEN_FOCUS_SETTLE * 2, 3, 30, false));
    }

    #[test]
    fn start_can_take_focus_before_the_matching_taskbar_layout() {
        let now = Instant::now();
        let mut session = panel_session(now);
        session.ack = false;
        assert!(!session.search_pending());
        assert!(session.matches_layout("taskbar", session.token, BAR.frame));
        assert!(!session.matches_layout("taskbar-1", session.token, BAR.frame));
        assert!(!session.matches_layout("taskbar", session.token + 1, BAR.frame));
        assert!(!session.matches_layout("taskbar", session.token, BAR.frame + 1));
        let waiting = opening(now, FocusPhase::ActivateBar);
        let input = InputCheck { webview: true, game_capture: false };
        assert_eq!(waiting.step(now, Some(BAR), BAR.frame, false, input), OpeningStep::RequestWindowFocus);
        assert_eq!(waiting.step(now, Some(GAME), BAR.frame, false, input), OpeningStep::RequestWindowFocus);
        let other_app = FocusTarget { frame: 2, pid: 40 };
        assert_eq!(waiting.step(now, Some(other_app), BAR.frame, false, input), OpeningStep::Cancel);
        session.ack = true;
        assert!(session.search_pending());
        session.search_focused = true;
        assert!(!session.search_pending());
        session.keep_revealed(now);
        assert!(!session.matches_layout("taskbar", session.token, BAR.frame));
    }

    #[test]
    fn a_recreated_fullscreen_window_can_keep_the_request_on_its_monitor() {
        let now = Instant::now();
        let mut session = panel_session(now);
        session.opening = Some(opening(now, FocusPhase::ActivateBar));
        let replacement = FocusTarget { frame: 2, ..GAME };
        let unready = InputCheck::default();
        assert_eq!(session.opening.as_ref().unwrap().step(now, Some(replacement), BAR.frame, false, unready), OpeningStep::Cancel);
        session.track_source(replacement);
        assert_eq!(session.return_to, Some(replacement));
        assert_eq!(session.opening.unwrap().step(now, Some(replacement), BAR.frame, false, unready), OpeningStep::RequestWindowFocus);
    }

    #[test]
    fn the_unfocused_panel_accepts_rendering_and_the_second_win_tap_for_its_token() {
        let now = Instant::now();
        let mut session = panel_session(now);
        session.unfocused_source = Some(GAME);
        session.ack = false;
        assert!(session.accepts_panel_front(Some(GAME)));
        assert_eq!(session.unfocused_source, Some(GAME));
        assert!(session.matches_win_close(session.token));
        assert!(!session.matches_win_close(session.token + 1));
        let replacement = FocusTarget { frame: 2, ..GAME };
        assert!(session.track_panel_front(replacement, true));
        assert_eq!(session.return_to, Some(replacement));
        let other_app = FocusTarget { frame: 4, pid: 40 };
        assert!(!session.accepts_panel_front(Some(other_app)));
        assert!(session.foreground_left(now, other_app.frame, other_app.pid, false));
    }

    #[test]
    fn taking_focus_ends_the_unfocused_panel_exception() {
        let now = Instant::now();
        let mut session = panel_session(now);
        session.unfocused_source = Some(GAME);
        let using_shell = session.accepts_panel_front(Some(GAME));
        assert!(!session.foreground_left(now, GAME.frame, GAME.pid, using_shell));
        assert!(session.track_panel_front(BAR, false));
        assert_eq!(session.unfocused_source, None);
        assert!(session.return_to.unwrap().can_restore(BAR.frame, GAME.pid));
        assert!(!session.accepts_panel_front(Some(GAME)));
        assert!(session.foreground_left(now, GAME.frame, GAME.pid, false));
    }

    #[test]
    fn fallback_only_uses_the_current_hotkey_with_the_original_foreground_window() {
        let now = Instant::now();
        let opening = opening(now, FocusPhase::Hotkey);
        let key = (VK_F22.0 as isize) << 16;
        assert!(Hotkey::matches(5, Hotkey::id(5) as usize, key));
        assert!(!Hotkey::matches(6, Hotkey::id(5) as usize, key));
        assert!(!Hotkey::matches(5, Hotkey::id(5) as usize, key + 1));
        assert!(opening.accepts_hotkey(now, Some(GAME), false));
        assert!(!opening.accepts_hotkey(now, Some(FocusTarget { frame: 5, ..GAME }), false));
        assert!(!opening.accepts_hotkey(now, Some(GAME), true));
        assert!(!opening.accepts_hotkey(opening.deadline, Some(GAME), false));
    }

    #[test]
    fn windows_start_can_return_focus_to_the_game_before_the_handoff() {
        let now = Instant::now();
        let mut opening = opening(now, FocusPhase::NativeStart);
        let native_start = FocusTarget { frame: 7, pid: 70 };
        opening.source = Some(native_start);
        let input = InputCheck::default();
        assert_eq!(opening.step(now, Some(native_start), BAR.frame, false, input), OpeningStep::Wait);
        assert_eq!(opening.step(opening.deadline, Some(native_start), BAR.frame, false, input), OpeningStep::Cancel);
        assert_eq!(opening.step(now, Some(GAME), BAR.frame, false, input), OpeningStep::NativeStartClosed(GAME));
    }

    #[test]
    fn start_requests_focus_then_selects_search_only_with_a_focused_webview_and_released_capture() {
        let now = Instant::now();
        let mut opening = opening(now, FocusPhase::ActivateBar);
        let unready = InputCheck::default();
        let ready = InputCheck { webview: true, game_capture: false };
        assert_eq!(opening.step(now, Some(GAME), BAR.frame, false, unready), OpeningStep::RequestWindowFocus);
        assert_eq!(opening.step(now, Some(GAME), BAR.frame, true, unready), OpeningStep::Wait);
        opening.phase = FocusPhase::WindowFocus;
        opening.retry_at = now + FOCUS_STEP;
        assert_eq!(opening.step(now, Some(BAR), BAR.frame, false, ready), OpeningStep::RequestWebviewFocus);
        opening.webview_requested = true;
        assert_eq!(opening.step(now, Some(BAR), BAR.frame, false, ready), OpeningStep::Finish { unfocused: None });

        let after = now + FOCUS_STEP;
        let captured = InputCheck { game_capture: true, ..ready };
        assert_eq!(opening.step(after, Some(BAR), BAR.frame, false, captured), OpeningStep::Wait);
        assert_eq!(opening.step(after, Some(GAME), BAR.frame, false, unready), OpeningStep::RequestHotkey);
        opening.phase = FocusPhase::Hotkey;
        assert_eq!(opening.step(after, Some(GAME), BAR.frame, false, unready), OpeningStep::Wait);
        assert_eq!(opening.step(opening.deadline, Some(GAME), BAR.frame, false, unready), OpeningStep::Finish { unfocused: Some(GAME) });
        assert_eq!(opening.step(opening.deadline, Some(BAR), BAR.frame, false, captured), OpeningStep::Finish { unfocused: Some(BAR) });
    }

    #[test]
    fn fullscreen_handoff_survives_the_game_reclaiming_focus_and_retries_once() {
        let now = Instant::now();
        let mut opening = opening(now, FocusPhase::WindowFocus);
        opening.settle = true;
        opening.webview_requested = true;
        let ready = InputCheck { webview: true, game_capture: false };
        assert_eq!(opening.step(now, Some(BAR), BAR.frame, false, ready), OpeningStep::Wait);
        assert_eq!(opening.step(now, None, BAR.frame, false, ready), OpeningStep::Wait);
        let other = FocusTarget { frame: 9, pid: 90 };
        assert_eq!(opening.step(now, Some(other), BAR.frame, false, ready), OpeningStep::Cancel);
        let again = now + FOCUS_STEP;
        assert_eq!(opening.step(again, Some(GAME), BAR.frame, false, ready), OpeningStep::RequestHotkey);
        opening.win_tap = false;
        assert_eq!(opening.step(again, Some(GAME), BAR.frame, false, ready), OpeningStep::RetryWindowFocus);
        opening.phase = FocusPhase::Retried;
        assert_eq!(opening.step(again, Some(GAME), BAR.frame, false, ready), OpeningStep::Wait);
        assert_eq!(opening.step(opening.deadline, Some(GAME), BAR.frame, false, ready), OpeningStep::Finish { unfocused: Some(GAME) });
        assert_eq!(opening.step(opening.deadline, Some(BAR), BAR.frame, false, ready), OpeningStep::Finish { unfocused: None });
    }

    #[test]
    fn a_desktop_notification_only_ends_start_if_it_left_its_original_desktop() {
        let first = windows::core::GUID::from_u128(1);
        let next = windows::core::GUID::from_u128(2);
        let mut session = panel_session(Instant::now());
        session.desktop = Some(first);
        assert!(!session.left_desktop(first));
        assert!(session.left_desktop(next));
        session.keep_revealed(Instant::now());
        assert!(!session.left_desktop(next));
    }

    #[test]
    fn closing_start_restores_only_the_saved_window_and_switching_away_dismisses_start() {
        let now = Instant::now();
        let mut session = panel_session(now);
        session.fullscreen = true;
        assert!(!session.foreground_left(now, BAR.frame, BAR.pid, true));
        let target = session.return_to.unwrap();
        assert!(target.can_restore(BAR.frame, GAME.pid));
        assert!(!target.can_restore(GAME.frame, GAME.pid));
        assert!(!target.can_restore(BAR.frame, BAR.pid));
        assert!(session.foreground_left(now, GAME.frame, GAME.pid, false));
        assert_eq!(session.return_to, Some(GAME));
    }
}
