//! Temporary visibility for the shell shortcuts. Auto-hide and fullscreen keep their normal state underneath.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetForegroundWindow, SetForegroundWindow};

use super::{bar, keys, screens, start, tasks};
use crate::{display, hit_test};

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

struct Session {
    label: String,
    bar_hwnd: isize,
    token: usize,
    panel: bool,
    ack: bool,
    retry_panel: Option<Instant>,
    focus_handoff: Option<FocusHandoff>,
    bar_focused: bool,
    expires: Instant,
    foreground: isize,
    fullscreen: bool,
    left_since: Option<Instant>,
    return_to: Option<FocusTarget>,
    waiting_for_start: Option<Instant>,
    pointer_origin: Option<POINT>,
    pointer_focus: Option<isize>,
    down: bool,
    last_input: u32,
}

struct FocusHandoff {
    until: Instant,
    retried: bool,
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
}

impl Session {
    fn keep_revealed(&mut self, now: Instant) {
        self.panel = false;
        self.retry_panel = None;
        self.focus_handoff = None;
        self.expires = now + IDLE;
    }

    fn pointer_moved(&self, point: Option<POINT>) -> bool {
        self.pointer_origin.zip(point).is_some_and(|(start, now)| start != now)
    }

    fn foreground_left(&mut self, now: Instant, frame: isize, pid: u32, using_shell: bool) -> bool {
        if self.waiting_for_start.is_some() || frame == 0 {
            self.left_since = None;
            return false;
        }
        let opening = !self.ack || self.focus_handoff.as_ref().is_some_and(|handoff| now < handoff.until);
        let returning = (!self.panel || !self.bar_focused || opening)
            && self.return_to.is_some_and(|target| target.matches(frame, pid, self.fullscreen));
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
        !self.fullscreen || now.duration_since(since) >= FULLSCREEN_FOCUS_SETTLE
    }

    fn can_retry_focus(&self, now: Instant, frame: isize, pid: u32, button_down: bool) -> bool {
        !button_down && pid != std::process::id()
            && self.focus_handoff.as_ref().is_some_and(|handoff| !handoff.retried && now < handoff.until)
            && self.return_to.is_some_and(|target| target.matches(frame, pid, self.fullscreen))
    }

    fn accepts_pointer_focus(&self, label: &str, token: usize, front: FocusTarget) -> bool {
        self.panel && self.token == token && self.label == label
            && self.return_to.is_some_and(|target| target.matches(front.frame, front.pid, self.fullscreen))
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
    trigger_on(app, panel, None);
}

fn trigger_on(app: &AppHandle, panel: bool, from: Option<&str>) {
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
    let native_start = panel && start::foreground_is_start(foreground);
    let foreground_id = foreground.0 as isize;
    // The notch may still own focus while its close is giving it back to the app.
    let notch_return = if panel { crate::notch_focus_return(app, foreground) } else { None };
    let fullscreen = fullscreen(foreground, true) || notch_return.is_some_and(|target| fullscreen(target, false));
    let pointer_origin = if fullscreen { cursor() } else { None };
    let return_to = if native_start { None } else { FocusTarget::of(notch_return.unwrap_or(foreground)) };
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    let token = NEXT.fetch_add(1, Ordering::Relaxed) + 1;
    let old = current.replace(Session {
        label: label.clone(), bar_hwnd, token, panel, ack: false, retry_panel: None, focus_handoff: None, bar_focused: false,
        expires: now + if panel { PANEL_START } else { IDLE }, foreground: foreground_id, fullscreen, left_since: None, return_to,
        waiting_for_start: native_start.then_some(now + START_WAIT),
        pointer_origin,
        pointer_focus: None,
        down: hit_test::button_down(), last_input: input_time(),
    });
    if panel {
        PANEL_TOKEN.store(PANEL_OPENING, Ordering::Release);
    }
    drop(current);
    // A hotkey's foreground permission can expire on the next input. Ask before restacking the shell and waking WebView2.
    let focused = panel && bar::prepare_summon(app, &label).is_some_and(|window| bar::focus(&window).is_ok());
    sync(app, old.as_ref().map(|old| old.label.as_str()), Some(&label));
    if panel {
        if native_start && start::still_in_front(foreground) {
            if !focused {
                start::dismiss_foreground(foreground);
            }
            return;
        }
        show_panel(app, token);
    } else if let Some(window) = bar::prepare_summon(app, &label) {
        crate::memory::memory_low(false, window);
    }
}

fn show_panel(app: &AppHandle, token: usize) {
    let foreground = unsafe { GetForegroundWindow() };
    let fullscreen = fullscreen(foreground, true);
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(session) = current.as_mut().filter(|s| s.token == token) else { return };
    if session.waiting_for_start.take().is_some() {
        if start::still_in_front(HWND(session.foreground as _)) {
            let session = take_session(&mut current).unwrap();
            drop(current);
            close(app, &session, false, false);
            return;
        }
        session.foreground = foreground.0 as isize;
        session.return_to = FocusTarget::of(foreground).filter(|target| target.pid != std::process::id());
    }
    if fullscreen {
        session.fullscreen = true;
        if session.pointer_origin.is_none() {
            session.pointer_origin = cursor();
        }
    }
    let label = session.label.clone();
    let focused = session.bar_hwnd != 0 && foreground.0 as isize == session.bar_hwnd;
    let focus_search = !session.fullscreen;
    session.retry_panel = Some(Instant::now() + PANEL_RETRY);
    drop(current);
    let Some(window) = bar::prepare_summon(app, &label) else { return };
    // The visibility update or Windows Start's dismissal may have made focus available since the early request.
    let activated = focused || bar::focus(&window).is_ok();
    if !activated && focus_search {
        let _ = window.set_focus();
    }
    crate::memory::memory_low(false, window);
    tell_panel(app, &label, token, focus_search);
}

fn tell_panel(app: &AppHandle, label: &str, token: usize, focus_search: bool) {
    let _ = app.emit_to(label, "taskbar://shell", PanelEvent { token, open: true, focus_search });
}

/// A pointer event in the visible Start panel can carry foreground rights that the shortcut no longer has.
pub(super) fn may_focus_from_pointer(window: &WebviewWindow, token: usize) -> bool {
    let Some(front) = FocusTarget::of(unsafe { GetForegroundWindow() }) else { return false };
    let Some(target) = window.hwnd().ok().map(|hwnd| hwnd.0 as isize) else { return false };
    let allowed = CURRENT.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        .is_some_and(|session| session.accepts_pointer_focus(window.label(), token, front));
    allowed && front.frame != target && !hit_test::button_down()
        && hit_test::shell_pointer_target(window.app_handle(), window.label()) == Some(target)
}

#[tauri::command]
pub fn taskbar_start_panel(window: WebviewWindow) -> Result<(), String> {
    bar::from_bar(&window)?;
    trigger_on(window.app_handle(), true, Some(window.label()));
    Ok(())
}

pub(super) fn win_key(app: &AppHandle, close_token: usize) {
    if close_token == PANEL_OPENING {
        return;
    }
    if close_token == 0 {
        if panel_token() == 0 {
            trigger(app, true);
        }
        return;
    }
    // The tap belongs to the panel that was open at key-down. If it has since
    // closed, the tap is consumed without reopening it.
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    if current.as_ref().is_some_and(|session| session.panel && session.ack && session.token == close_token) {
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
        if let Some(target) = session.return_to.filter(|target| target.frame != foreground.0 as isize
            && display::window_pid(HWND(target.frame as _)) == target.pid)
        {
            let _ = unsafe { SetForegroundWindow(HWND(target.frame as _)) };
        } else {
            tasks::release();
        }
    }
    if session.panel && dismiss {
        let _ = app.emit_to(session.label.as_str(), "taskbar://shell", PanelEvent { token: session.token, open: false, focus_search: false });
    }
    sync(app, Some(&session.label), None);
}

#[tauri::command]
pub fn taskbar_shell_panel(window: WebviewWindow, token: usize, open: bool, restore: Option<bool>) -> Result<(), String> {
    bar::from_bar(&window)?;
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(session) = current.as_mut().filter(|s| s.panel && s.token == token && s.label == window.label()) else { return Ok(()) };
    if open {
        if !session.ack {
            session.ack = true;
            session.retry_panel = None;
            session.bar_focused |= unsafe { GetForegroundWindow() }.0 as isize == session.bar_hwnd;
            session.focus_handoff = Some(FocusHandoff { until: Instant::now() + FOCUS_HANDOFF, retried: false });
            PANEL_TOKEN.store(token, Ordering::Release);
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
    ShowPanel,
    RetryPanel,
    End { restore: bool, lost_focus: Option<isize> },
    FocusPanel,
    Focus { target: isize, from: isize },
}

pub(super) fn tick(app: &AppHandle) {
    let (token, action) = {
        let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        let Some(session) = current.as_mut() else { return };
        let now = Instant::now();
        let foreground = unsafe { GetForegroundWindow() };
        let frame = foreground.0 as isize;
        let pid = display::window_pid(foreground);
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
        let waiting = session.waiting_for_start;
        if own && waiting.is_none() {
            session.bar_focused |= frame == session.bar_hwnd;
            session.pointer_origin = None;
        }
        let left = session.foreground_left(now, frame, pid, own);
        let outside_press = clicked && !over;
        if expired(session.panel, session.ack, now, session.expires, left, outside_press) {
            let restore = !left && !outside_press && (session.panel || session.pointer_focus == Some(frame));
            (session.token, Tick::End { restore, lost_focus: (left && !outside_press).then_some(frame) })
        } else if crate::standby::asleep() || app.get_webview_window(&session.label).is_none() {
            (session.token, Tick::End { restore: false, lost_focus: None })
        } else if waiting.is_some_and(|deadline| now >= deadline || !start::open() || frame != session.foreground) {
            (session.token, Tick::ShowPanel)
        } else if session.retry_panel.is_some_and(|retry| now >= retry) {
            session.retry_panel = Some(now + PANEL_RETRY);
            (session.token, Tick::RetryPanel)
        } else if session.can_retry_focus(now, frame, pid, down) {
            // After drawing, allow one more focus handoff if the original app is back in front.
            (session.token, Tick::FocusPanel)
        } else if !own && waiting.is_none() && frame == session.foreground {
            let point = cursor();
            if !session.pointer_moved(point) { return; }
            let Some(target) = hit_test::shell_pointer_target(app, &session.label) else { return };
            // Start's own pointer events request the bar's focus while the input is being delivered to Crest.
            if session.panel && target == session.bar_hwnd { return; }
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
            Tick::ShowPanel if session.waiting_for_start.is_some() => {
                drop(current);
                show_panel(&handle, token);
            }
            Tick::ShowPanel => {}
            Tick::RetryPanel => {
                if session.retry_panel.is_some() {
                    let label = session.label.clone();
                    let focus_search = !session.fullscreen;
                    drop(current);
                    tell_panel(&handle, &label, token, focus_search);
                }
            }
            Tick::End { restore, lost_focus } => {
                if lost_focus.is_some_and(|frame| unsafe { GetForegroundWindow() }.0 as isize != frame) {
                    return;
                }
                let session = take_session(&mut current).unwrap();
                drop(current);
                close(&handle, &session, true, restore);
            }
            Tick::FocusPanel => {
                let Some(front) = FocusTarget::of(unsafe { GetForegroundWindow() }) else { return };
                if !session.can_retry_focus(Instant::now(), front.frame, front.pid, hit_test::button_down()) {
                    return;
                }
                if let Some(handoff) = &mut session.focus_handoff {
                    handoff.retried = true;
                }
                let label = session.label.clone();
                drop(current);
                if let Some(window) = handle.get_webview_window(&label) {
                    let _ = bar::focus(&window);
                }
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

    fn panel_session(now: Instant) -> Session {
        Session {
            label: "taskbar".into(), bar_hwnd: 3, token: 1, panel: true, ack: true, retry_panel: None, focus_handoff: None, bar_focused: false,
            expires: now + PANEL_START, foreground: 1, fullscreen: false, left_since: None,
            return_to: Some(FocusTarget { frame: 1, pid: 20 }), waiting_for_start: None,
            pointer_origin: None, pointer_focus: None, down: false, last_input: 0,
        }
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
    fn fullscreen_foreground_swaps_do_not_dismiss_an_opening_panel() {
        let now = Instant::now();
        let mut session = panel_session(now);
        session.ack = false;
        session.fullscreen = true;
        assert!(!session.foreground_left(now, 2, 20, false));
        assert_eq!(session.return_to, Some(FocusTarget { frame: 2, pid: 20 }));
        assert!(!session.foreground_left(now, 3, 30, false));
        assert!(!session.foreground_left(now + FULLSCREEN_FOCUS_SETTLE, 2, 20, false));
        assert!(!session.foreground_left(now + FULLSCREEN_FOCUS_SETTLE, 3, 30, false));
        assert!(session.foreground_left(now + FULLSCREEN_FOCUS_SETTLE * 2, 3, 30, false));
    }

    #[test]
    fn a_game_remains_the_focus_target_after_using_crests_windows() {
        let now = Instant::now();
        let mut session = panel_session(now);
        session.fullscreen = true;
        let deadline = now + FOCUS_HANDOFF;
        session.focus_handoff = Some(FocusHandoff { until: deadline, retried: false });

        assert!(!session.foreground_left(now, 2, std::process::id(), true)); // notch
        assert!(!session.foreground_left(now, 3, std::process::id(), true)); // taskbar
        session.bar_focused = true;
        let resumed = now + FOCUS_HANDOFF / 2;
        assert!(!session.foreground_left(resumed, 4, 20, false)); // the game recreated its window
        assert_eq!(session.return_to, Some(FocusTarget { frame: 4, pid: 20 }));
        assert!(session.can_retry_focus(resumed, 4, 20, false));
        // Once the handoff is over, returning to the same game dismisses Start.
        assert!(!session.foreground_left(deadline, 4, 20, false));
        assert!(session.foreground_left(deadline + FULLSCREEN_FOCUS_SETTLE, 4, 20, false));
    }

    #[test]
    fn a_pointer_focus_request_belongs_to_the_visible_start_on_its_own_bar() {
        let now = Instant::now();
        let mut session = panel_session(now);
        let original = session.return_to.unwrap();
        assert!(session.accepts_pointer_focus("taskbar", session.token, original));
        assert!(!session.accepts_pointer_focus("taskbar-1", session.token, original));
        assert!(!session.accepts_pointer_focus("taskbar", session.token + 1, original));
        assert!(!session.accepts_pointer_focus("taskbar", session.token, FocusTarget { pid: 30, ..original }));
        session.keep_revealed(now);
        assert!(!session.accepts_pointer_focus("taskbar", session.token, original));
    }

    #[test]
    fn focus_retry_respects_the_original_app_clicks_and_deadline() {
        let now = Instant::now();
        let mut session = panel_session(now);
        let deadline = now + FOCUS_HANDOFF;
        session.focus_handoff = Some(FocusHandoff { until: deadline, retried: false });

        assert!(!session.can_retry_focus(now, 1, 30, false));
        assert!(!session.can_retry_focus(now, 2, 20, false));
        assert!(!session.can_retry_focus(now, 1, 20, true));
        assert!(!session.can_retry_focus(deadline, 1, 20, false));
        assert!(session.can_retry_focus(now, 1, 20, false));
        session.focus_handoff.as_mut().unwrap().retried = true;
        assert!(!session.can_retry_focus(now, 1, 20, false));
        session.keep_revealed(now);
        assert!(session.focus_handoff.is_none());
    }
}
