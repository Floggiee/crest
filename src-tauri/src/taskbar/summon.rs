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
    ClipCursor, GetClipCursor, GetCursorPos, GetForegroundWindow, GetSystemMetrics, IsWindowVisible, SetForegroundWindow,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use super::{bar, keys, screens, start, tasks};
use crate::{display, hit_test};
use crate::win_key::{key_down, key_input, pressed, send, Key, WIN_KEYS};

const IDLE: Duration = Duration::from_secs(3);
const PANEL_START: Duration = Duration::from_secs(5);
const PANEL_RETRY: Duration = Duration::from_millis(250);
const START_WAIT: Duration = Duration::from_millis(250);
const FULLSCREEN_FOCUS_SETTLE: Duration = Duration::from_millis(150);
const FOCUS_HANDOFF: Duration = Duration::from_millis(350);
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
    clip: Option<RECT>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FocusPhase {
    NativeStart,
    Direct,
    Hotkey,
}

#[derive(Debug, PartialEq, Eq)]
enum OpeningStep {
    Wait,
    Open { unfocused: Option<FocusTarget> },
    Cancel,
    NativeStartClosed(FocusTarget),
    RequestHotkey,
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
    fn step(&self, now: Instant, front: Option<FocusTarget>, bar_hwnd: isize, button_down: bool, replacement: bool) -> OpeningStep {
        if front.is_some_and(|target| target.frame == bar_hwnd) {
            return OpeningStep::Open { unfocused: None };
        }
        let same_source = front.is_some_and(|front| self.source.is_some_and(|source| source.matches(front.frame, front.pid, replacement)));
        if now >= self.deadline {
            return if self.phase != FocusPhase::NativeStart && same_source {
                OpeningStep::Open { unfocused: front }
            } else {
                OpeningStep::Cancel
            };
        }
        let Some(front) = front else { return OpeningStep::Wait };
        if !same_source {
            // The hotkey thread can grant Crest's UI queue foreground before its bar HWND activates.
            if self.phase == FocusPhase::Hotkey && front.pid == std::process::id() {
                return OpeningStep::Wait;
            }
            return if self.phase == FocusPhase::NativeStart { OpeningStep::NativeStartClosed(front) } else { OpeningStep::Cancel };
        }
        if self.phase == FocusPhase::Direct && self.win_tap && !button_down && self.source == Some(front) {
            return OpeningStep::RequestHotkey;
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

    fn accepts_panel_front(&mut self, front: Option<FocusTarget>) -> bool {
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

    fn matches_win_close(&self, token: usize) -> bool {
        self.panel && self.opening.is_none() && self.token == token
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

fn fullscreen(hwnd: HWND, foreground: bool) -> bool {
    display::fills(hwnd, HMONITOR(tasks::monitor_of(hwnd) as _), foreground && display::exclusive_fullscreen())
}

fn input_time() -> u32 {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, ..Default::default() };
    let _ = unsafe { GetLastInputInfo(&mut info) };
    info.dwTime
}

pub(super) fn bar_active(label: &str) -> bool {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|session| session.label == label)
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
    display::shell_reveal(app, active);
}

pub(crate) fn trigger(app: &AppHandle, panel: bool) {
    trigger_on(app, panel, None, false);
}

fn trigger_on(app: &AppHandle, panel: bool, from: Option<&str>, win_tap: bool) {
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(session) = current.as_ref().filter(|session| session.panel) {
        if !panel || !session.ack {
            return;
        }
        let same_bar = from.is_none_or(|label| label == session.label);
        let session = take_session(&mut current).unwrap();
        drop(current);
        close(app, &session, true, same_bar);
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
        phase: if native_start { FocusPhase::NativeStart } else { FocusPhase::Direct },
        win_tap,
        clip: if !native_start && source.is_some_and(|target| target.pid != std::process::id()) { cursor_clip() } else { None },
    });
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    let token = NEXT.fetch_add(1, Ordering::Relaxed) + 1;
    let old = current.replace(Session {
        label: label.clone(), bar_hwnd, token, panel, ack: false, retry_panel: None, opening, unfocused_source: None,
        expires: now + if panel { PANEL_START } else { IDLE }, foreground: foreground_id, fullscreen, left_since: None, return_to,
        pointer_origin,
        pointer_focus: None,
        down: hit_test::button_down(), last_input: input_time(),
    });
    if panel {
        PANEL_TOKEN.store(PANEL_OPENING, Ordering::Release);
    }
    drop(current);
    // A hotkey's foreground permission can expire on the next input. Ask before restacking the shell and waking WebView2.
    if panel {
        if let Some(window) = bar::prepare_summon(app, &label) {
            if unsafe { GetForegroundWindow() } == foreground && foreground_id != bar_hwnd {
                let _ = bar::focus(&window);
            }
        }
        if native_start && start::still_in_front(foreground) {
            start::dismiss_foreground(foreground);
        }
    }
    sync(app, old.as_ref().map(|old| old.label.as_str()), Some(&label));
    if panel {
        advance_opening(app, token);
    } else if let Some(window) = bar::prepare_summon(app, &label) {
        crate::memory::memory_low(false, window);
    }
}

fn advance_opening(app: &AppHandle, token: usize) {
    let foreground = unsafe { GetForegroundWindow() };
    let front = FocusTarget::of(foreground);
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(session) = current.as_mut().filter(|s| s.token == token) else { return };
    let replacement = session.fullscreen_replacement(session.opening.as_ref().and_then(|opening| opening.source), front);
    let Some(opening) = &mut session.opening else { return };
    let now = Instant::now();
    match opening.step(now, front, session.bar_hwnd, hit_test::button_down(), replacement) {
        OpeningStep::Wait => {}
        OpeningStep::Cancel => {
            let session = take_session(&mut current).unwrap();
            drop(current);
            close(app, &session, false, false);
        }
        OpeningStep::NativeStartClosed(target) => {
            session.foreground = target.frame;
            session.fullscreen |= fullscreen(foreground, true);
            session.return_to = Some(target).filter(|target| target.pid != std::process::id());
            opening.source = Some(target);
            opening.deadline = now + FOCUS_HANDOFF;
            opening.phase = FocusPhase::Direct;
            opening.clip = session.return_to.and_then(|_| cursor_clip());
            let label = session.label.clone();
            drop(current);
            if let Some(window) = app.get_webview_window(&label) {
                if unsafe { GetForegroundWindow() } == foreground {
                    let _ = bar::focus(&window);
                }
            }
            advance_opening(app, token);
        }
        OpeningStep::RequestHotkey => {
            opening.phase = FocusPhase::Hotkey;
            drop(current);
            super::request_summon_hotkey(token);
        }
        OpeningStep::Open { unfocused } => {
            let clip = opening.clip.filter(|_| unfocused.is_none());
            if let Some(target) = unfocused.filter(|_| session.return_to == opening.source) {
                session.return_to = Some(target);
            }
            session.opening = None;
            session.unfocused_source = unfocused;
            session.foreground = unfocused.map_or(session.bar_hwnd, |target| target.frame);
            session.expires = now + PANEL_START;
            session.retry_panel = Some(now + PANEL_RETRY);
            let label = session.label.clone();
            drop(current);
            if clip.is_some_and(|clip| cursor_clip() == Some(clip)) && unsafe { GetForegroundWindow() } == foreground {
                let _ = unsafe { ClipCursor(None) };
            }
            if let Some(window) = app.get_webview_window(&label) {
                bar::expand_for_start(&window, token);
                if unfocused.is_some() {
                    display::raise_topmost(&window);
                }
                crate::memory::memory_low(false, window);
                tell_panel(app, token);
            }
        }
    }
}

fn tell_panel(app: &AppHandle, token: usize) {
    let (label, focus_search) = {
        let front = FocusTarget::of(unsafe { GetForegroundWindow() });
        let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        let Some(session) = current.as_mut().filter(|s| s.token == token && s.retry_panel.is_some()) else { return };
        if !session.accepts_panel_front(front) {
            return;
        }
        PANEL_TOKEN.store(token, Ordering::Release);
        (session.label.clone(), session.unfocused_source.is_none())
    };
    let _ = app.emit_to(label.as_str(), "taskbar://shell", PanelEvent { token, open: true, focus_search });
}

fn hotkey_target(token: usize) -> Option<HWND> {
    let front = FocusTarget::of(unsafe { GetForegroundWindow() });
    let current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    let session = current.as_ref().filter(|s| s.token == token)?;
    session.opening.as_ref()?.accepts_hotkey(Instant::now(), front, hit_test::button_down())
        .then_some(HWND(session.bar_hwnd as _))
}

pub(super) fn arm_hotkey(window: HWND, token: usize) {
    if hotkey_target(token).is_none() || [VK_CONTROL, VK_MENU, VK_SHIFT, VK_F22].into_iter().chain(WIN_KEYS).any(pressed) {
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
                let _ = unsafe { SetForegroundWindow(target) };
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
        close(app, &session, true, true);
    }
}

fn close(app: &AppHandle, session: &Session, dismiss: bool, restore: bool) {
    let foreground = unsafe { GetForegroundWindow() };
    let owns_focus = session.pointer_focus == Some(foreground.0 as isize)
        || app.get_webview_window(&session.label).and_then(|window| window.hwnd().ok()).is_some_and(|hwnd| hwnd.0 == foreground.0);
    if restore && owns_focus {
        if let Some(target) = session.return_to.filter(|target|
            target.can_restore(foreground.0 as isize, display::window_pid(HWND(target.frame as _))))
        {
            let _ = tasks::activate(HWND(target.frame as _));
        } else {
            tasks::release();
        }
    }
    if session.panel && dismiss {
        let _ = app.emit_to(session.label.as_str(), "taskbar://shell", PanelEvent { token: session.token, open: false, focus_search: false });
    }
    // An opening that never rendered has no exit animation to finish.
    if session.panel && !session.ack {
        if let Some(window) = app.get_webview_window(&session.label) {
            bar::finish_start_room(&window, session.token);
        }
    }
    sync(app, Some(&session.label), None);
}

#[tauri::command]
pub fn taskbar_shell_panel(window: WebviewWindow, token: usize, open: bool, restore: Option<bool>, finished: Option<bool>) -> Result<(), String> {
    bar::from_bar(&window)?;
    if !open && finished.unwrap_or(false) {
        bar::finish_start_room(&window, token);
        return Ok(());
    }
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(session) = current.as_mut().filter(|s| s.panel && s.opening.is_none() && s.token == token && s.label == window.label()) else { return Ok(()) };
    if open {
        if !session.ack {
            if !session.accepts_panel_front(FocusTarget::of(unsafe { GetForegroundWindow() })) {
                let session = take_session(&mut current).unwrap();
                drop(current);
                close(window.app_handle(), &session, true, false);
                return Ok(());
            }
            session.ack = true;
            session.retry_panel = None;
            drop(current);
            display::raise_topmost(&window);
            if !display::is_hidden(window.app_handle()) {
                if let Some(notch) = window.app_handle().get_webview_window("notch") {
                    display::raise_topmost(&notch);
                }
            }
        }
    } else if restore.unwrap_or(false) {
        let session = take_session(&mut current).unwrap();
        drop(current);
        close(window.app_handle(), &session, false, true);
    } else {
        // A click can replace the Start panel with another taskbar panel or move to the notch.
        // Keep both surfaces raised for the interaction that closed it.
        session.keep_revealed(Instant::now());
        PANEL_TOKEN.store(0, Ordering::Release);
    }
    Ok(())
}

pub(super) fn clear(app: &AppHandle) {
    let current = take_session(&mut CURRENT.lock().unwrap_or_else(|e| e.into_inner()));
    if let Some(session) = current {
        close(app, &session, true, false);
    }
}

fn expired(panel: bool, ack: bool, now: Instant, deadline: Instant, left: bool, outside_press: bool) -> bool {
    left || outside_press || ((!panel || !ack) && now >= deadline)
}

enum Tick {
    AdvanceOpening,
    RetryPanel,
    End { restore: bool, lost_focus: Option<isize> },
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
        let using_shell = if session.unfocused_source.is_some() { session.accepts_panel_front(front) } else { own };
        let left = session.opening.is_none() && session.foreground_left(now, frame, pid, using_shell);
        let outside_press = clicked && !over;
        if expired(session.panel, session.ack, now, session.expires, left, outside_press) {
            let restore = !left && !outside_press && (session.panel || session.pointer_focus == Some(frame));
            (session.token, Tick::End { restore, lost_focus: (left && !outside_press).then_some(frame) })
        } else if crate::standby::asleep() || app.get_webview_window(&session.label).is_none() {
            (session.token, Tick::End { restore: false, lost_focus: None })
        } else if let Some(opening) = &session.opening {
            let replacement = session.fullscreen_replacement(opening.source, front);
            if opening.step(now, front, session.bar_hwnd, down, replacement) == OpeningStep::Wait { return; }
            (session.token, Tick::AdvanceOpening)
        } else if session.retry_panel.is_some_and(|retry| now >= retry) {
            session.retry_panel = Some(now + PANEL_RETRY);
            (session.token, Tick::RetryPanel)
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
                drop(current);
                tell_panel(&handle, token);
            }
            Tick::End { restore, lost_focus } => {
                if lost_focus.is_some_and(|frame| unsafe { GetForegroundWindow() }.0 as isize != frame) {
                    return;
                }
                let session = take_session(&mut current).unwrap();
                drop(current);
                close(&handle, &session, true, restore);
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
            label: "taskbar".into(), bar_hwnd: BAR.frame, token: 1, panel: true, ack: true, retry_panel: None, opening: None,
            unfocused_source: None, expires: now + PANEL_START, foreground: BAR.frame, fullscreen: false, left_since: None, return_to: Some(GAME),
            pointer_origin: None, pointer_focus: None, down: false, last_input: 0,
        }
    }

    fn opening(now: Instant, phase: FocusPhase) -> Opening {
        Opening { source: Some(GAME), deadline: now + FOCUS_HANDOFF, phase, win_tap: true, clip: None }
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
    fn the_menu_prefers_the_selected_foreground_bar_and_requests_the_hotkey_once() {
        let now = Instant::now();
        let mut opening = opening(now, FocusPhase::Direct);
        assert_eq!(opening.step(now, Some(BAR), BAR.frame, false, false), OpeningStep::Open { unfocused: None });
        assert_eq!(opening.step(now, Some(GAME), BAR.frame, false, false), OpeningStep::RequestHotkey);
        assert_eq!(opening.step(now, Some(GAME), BAR.frame, true, false), OpeningStep::Wait);
        assert_eq!(opening.step(now, None, BAR.frame, false, false), OpeningStep::Wait);
        assert_eq!(opening.step(now, Some(FocusTarget { frame: 4, ..BAR }), BAR.frame, false, false), OpeningStep::Cancel);
        opening.win_tap = false;
        assert_eq!(opening.step(now, Some(GAME), BAR.frame, false, false), OpeningStep::Wait);
    }

    #[test]
    fn refusing_focus_opens_without_activation_if_the_source_stays_foreground() {
        let now = Instant::now();
        let mut opening = opening(now, FocusPhase::Hotkey);
        let other_app = FocusTarget { frame: 2, pid: 40 };
        assert_eq!(opening.step(now, Some(GAME), BAR.frame, false, false), OpeningStep::Wait);
        assert_eq!(opening.step(opening.deadline, Some(GAME), BAR.frame, false, false), OpeningStep::Open { unfocused: Some(GAME) });
        assert_eq!(opening.step(now, Some(other_app), BAR.frame, false, false), OpeningStep::Cancel);
        assert_eq!(opening.step(opening.deadline, Some(other_app), BAR.frame, false, false), OpeningStep::Cancel);
        assert_eq!(opening.step(opening.deadline, None, BAR.frame, false, false), OpeningStep::Cancel);
        let notch = FocusTarget { frame: 4, pid: std::process::id() };
        assert_eq!(opening.step(now, Some(notch), BAR.frame, false, false), OpeningStep::Wait);
        assert_eq!(opening.step(now, Some(BAR), BAR.frame, false, false), OpeningStep::Open { unfocused: None });
        assert!(!opening.accepts_hotkey(now, Some(other_app), false));

        opening.phase = FocusPhase::Direct;
        opening.win_tap = false;
        assert_eq!(opening.step(opening.deadline, Some(GAME), BAR.frame, false, false), OpeningStep::Open { unfocused: Some(GAME) });
    }

    #[test]
    fn a_recreated_fullscreen_window_can_keep_the_request_on_its_monitor() {
        let now = Instant::now();
        let opening = opening(now, FocusPhase::Direct);
        let replacement = FocusTarget { frame: 2, ..GAME };
        assert_eq!(opening.step(now, Some(replacement), BAR.frame, false, true), OpeningStep::Wait);
        assert_eq!(opening.step(opening.deadline, Some(replacement), BAR.frame, false, true), OpeningStep::Open { unfocused: Some(replacement) });
        assert_eq!(opening.step(opening.deadline, Some(replacement), BAR.frame, false, false), OpeningStep::Cancel);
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
        assert!(session.accepts_panel_front(Some(BAR)));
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
        assert_eq!(opening.step(now, Some(native_start), BAR.frame, false, false), OpeningStep::Wait);
        assert_eq!(opening.step(opening.deadline, Some(native_start), BAR.frame, false, false), OpeningStep::Cancel);
        assert_eq!(opening.step(now, Some(GAME), BAR.frame, false, false), OpeningStep::NativeStartClosed(GAME));
        assert_eq!(opening.step(now, Some(BAR), BAR.frame, false, false), OpeningStep::Open { unfocused: None });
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
