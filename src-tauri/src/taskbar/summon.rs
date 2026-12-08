//! Temporary visibility for the shell shortcuts. Auto-hide and fullscreen keep their normal state underneath.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetLastInputInfo, LASTINPUTINFO, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetForegroundWindow, IsWindow, SetForegroundWindow};

use super::{bar, keys, screens, tasks};

const IDLE: Duration = Duration::from_secs(3);
static CURRENT: Mutex<Option<Session>> = Mutex::new(None);
static NEXT: AtomicUsize = AtomicUsize::new(0);
static PANEL_TOKEN: AtomicUsize = AtomicUsize::new(0);

struct Session {
    label: String,
    token: usize,
    panel: bool,
    ack: bool,
    expires: Instant,
    foreground: isize,
    return_to: isize,
    cursor: POINT,
    down: bool,
    last_input: u32,
}

#[derive(Clone, Copy, Serialize)]
struct PanelEvent {
    token: usize,
    open: bool,
}

fn cursor() -> POINT {
    let mut point = POINT::default();
    let _ = unsafe { GetCursorPos(&mut point) };
    point
}

fn button_down() -> bool {
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].iter().any(|key| unsafe { GetAsyncKeyState(i32::from(key.0)) } < 0)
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
    crate::display::shell_reveal(app, active.is_some());
}

pub(crate) fn trigger(app: &AppHandle, panel: bool) {
    trigger_on(app, panel, None);
}

fn trigger_on(app: &AppHandle, panel: bool, from: Option<&str>) {
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(session) = current.as_ref().filter(|session| session.panel) {
        if !panel {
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
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    let token = NEXT.fetch_add(1, Ordering::Relaxed) + 1;
    let old = current.replace(Session {
        label: label.clone(), token, panel, ack: false, expires: now + IDLE, foreground: foreground.0 as isize,
        return_to: foreground.0 as isize, cursor: cursor(), down: button_down(), last_input: input_time(),
    });
    if panel {
        PANEL_TOKEN.store(token, Ordering::Release);
    }
    drop(current);
    sync(app, old.as_ref().map(|old| old.label.as_str()), Some(&label));
    if panel {
        if let Some(window) = app.get_webview_window(&label) {
            if bar::taskbar_focus(window.clone()).is_err() {
                let _ = window.set_focus();
            }
        }
        let _ = app.emit_to(label.as_str(), "taskbar://shell", PanelEvent { token, open: true });
    }
}

#[tauri::command]
pub fn taskbar_start_panel(window: WebviewWindow) -> Result<(), String> {
    bar::from_bar(&window)?;
    trigger_on(window.app_handle(), true, Some(window.label()));
    Ok(())
}

pub(super) fn win_key(app: &AppHandle, close_token: usize) {
    if close_token == 0 {
        trigger(app, true);
        return;
    }
    // The tap belongs to the panel that was open at key-down. If it has since
    // closed, the tap is consumed without reopening it.
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    if current.as_ref().is_some_and(|session| session.panel && session.token == close_token) {
        let session = take_session(&mut current).unwrap();
        drop(current);
        close(app, &session, true, true);
    }
}

fn close(app: &AppHandle, session: &Session, dismiss: bool, restore: bool) {
    if restore && app.get_webview_window(&session.label).and_then(|window| window.hwnd().ok())
        .is_some_and(|hwnd| hwnd.0 == unsafe { GetForegroundWindow() }.0)
    {
        let target = HWND(session.return_to as _);
        if target == unsafe { GetForegroundWindow() } {
            tasks::release();
        } else if unsafe { IsWindow(Some(target)) }.as_bool() {
            let _ = unsafe { SetForegroundWindow(target) };
        }
    }
    if session.panel && dismiss {
        let _ = app.emit_to(session.label.as_str(), "taskbar://shell", PanelEvent { token: session.token, open: false });
    }
    sync(app, Some(&session.label), None);
}

#[tauri::command]
pub fn taskbar_shell_panel(window: WebviewWindow, token: usize, open: bool, restore: Option<bool>) -> Result<(), String> {
    bar::from_bar(&window)?;
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(session) = current.as_mut().filter(|s| s.panel && s.token == token && s.label == window.label()) else { return Ok(()) };
    if open {
        session.ack = true;
    } else {
        let session = take_session(&mut current).unwrap();
        drop(current);
        close(window.app_handle(), &session, false, restore.unwrap_or(false));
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

pub(super) fn tick(app: &AppHandle) {
    let token = {
        let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        let Some(session) = current.as_mut() else { return };
        let now = Instant::now();
        let foreground = unsafe { GetForegroundWindow() };
        let own = crate::display::window_pid(foreground) == std::process::id();
        let down = button_down();
        let point = cursor();
        let moved = point != session.cursor;
        let clicked = down && !session.down;
        let input = input_time();
        session.cursor = point;
        session.down = down;
        let over = (moved || clicked) && crate::hit_test::under_pointer().is_some_and(|(_, own)| own);
        if !session.panel && (over || own && (session.last_input != input || session.foreground != foreground.0 as isize)) {
            session.expires = now + IDLE;
        }
        session.last_input = input;
        let left = !foreground.0.is_null() && !own && session.foreground != foreground.0 as isize;
        // After the bar takes focus, returning to the same app is also a foreground change.
        if own {
            session.foreground = foreground.0 as isize;
        }
        if expired(session.panel, session.ack, now, session.expires, left, clicked && !over)
            || crate::standby::asleep() || app.get_webview_window(&session.label).is_none()
        {
            session.token
        } else {
            return;
        }
    };
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        if current.as_ref().is_some_and(|session| session.token == token) {
            let session = take_session(&mut current).unwrap();
            drop(current);
            close(&handle, &session, true, false);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_expires_when_idle_and_panel_stays_until_dismissed() {
        let now = Instant::now();
        assert!(expired(false, false, now, now, false, false));
        assert!(!expired(true, true, now, now, false, false));
        assert!(expired(true, false, now, now, false, false));
        assert!(expired(false, false, now, now + IDLE, true, false));
        assert!(expired(false, false, now, now + IDLE, false, true));
    }
}
