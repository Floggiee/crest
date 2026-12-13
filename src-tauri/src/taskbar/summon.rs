//! Temporary visibility for the taskbar. Auto-hide and fullscreen keep their normal state underneath.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetForegroundWindow, SetForegroundWindow};

use super::{bar, keys, screens, tasks};
use crate::{display, hit_test};

const IDLE: Duration = Duration::from_secs(3);
const FULLSCREEN_FOCUS_SETTLE: Duration = Duration::from_millis(150);
static CURRENT: Mutex<Option<Session>> = Mutex::new(None);
static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Session {
    label: String,
    token: usize,
    expires: Instant,
    kind: Reveal,
}

enum Reveal {
    Start { notch: isize, focused: bool },
    Shell(Shell),
}

struct Shell {
    foreground: isize,
    source: isize,
    source_pid: u32,
    fullscreen: bool,
    left_since: Option<Instant>,
    pointer_origin: Option<POINT>,
    pointer_focus: Option<isize>,
    down: bool,
    last_input: u32,
}

impl Shell {
    fn foreground_left(&mut self, now: Instant, frame: isize, pid: u32, own: bool) -> bool {
        let returning = pid != 0 && pid == self.source_pid && (frame == self.source || self.fullscreen);
        if frame == 0 || own || returning {
            if frame != 0 {
                self.foreground = frame;
            }
            if returning {
                self.source = frame;
            }
            self.left_since = None;
            return false;
        }
        let since = *self.left_since.get_or_insert(now);
        !self.fullscreen || now.duration_since(since) >= FULLSCREEN_FOCUS_SETTLE
    }
}

fn cursor() -> Option<POINT> {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point) }.ok().map(|()| point)
}

fn input_time() -> u32 {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, ..Default::default() };
    let _ = unsafe { GetLastInputInfo(&mut info) };
    info.dwTime
}

pub(super) fn bar_active(label: &str) -> bool {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|session| session.label == label)
}

fn sync(app: &AppHandle, old: Option<&str>, active: Option<&str>, shell: bool) {
    if let Some(old) = old.filter(|old| Some(*old) != active) {
        let _ = app.emit_to(old, "taskbar://summon", false);
    }
    if let Some(label) = active {
        let _ = app.emit_to(label, "taskbar://summon", true);
    }
    display::shell_reveal(app, active.filter(|_| shell));
    if let Some(window) = active.and_then(|label| bar::prepare_summon(app, label)) {
        crate::memory::memory_low(false, window.clone());
        display::raise_topmost(&window);
        display::restack(app);
    }
}

fn target(foreground: HWND, from: Option<&str>) -> Option<String> {
    if !bar::ready() {
        return None;
    }
    let bars: Vec<_> = screens::all().into_iter().map(|(label, hwnd)| (label, tasks::monitor_of(HWND(hwnd as _)))).collect();
    from.and_then(|from| bars.iter().find(|(label, _)| label == from).map(|(label, _)| label.clone()))
        .or_else(|| keys::target(tasks::monitor_of(foreground), &bars))
}

fn reveal(app: &AppHandle, label: String, kind: Reveal) {
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    if current.as_ref().is_some_and(|session| matches!(session.kind, Reveal::Start { .. })) {
        return;
    }
    let shell = matches!(kind, Reveal::Shell(_));
    let old = current.replace(Session {
        label: label.clone(), kind, token: NEXT.fetch_add(1, Ordering::Relaxed), expires: Instant::now() + IDLE,
    });
    drop(current);
    sync(app, old.as_ref().map(|old| old.label.as_str()), Some(&label), shell);
}

pub(crate) fn trigger(app: &AppHandle) {
    let foreground = unsafe { GetForegroundWindow() };
    let Some(label) = target(foreground, None) else { return };
    let fullscreen = display::fills(foreground, HMONITOR(tasks::monitor_of(foreground) as _), display::exclusive_fullscreen());
    reveal(app, label, Reveal::Shell(Shell {
        foreground: foreground.0 as isize,
        source: foreground.0 as isize,
        source_pid: display::window_pid(foreground),
        fullscreen,
        left_since: None,
        pointer_origin: if fullscreen { cursor() } else { None },
        pointer_focus: None,
        down: hit_test::button_down(),
        last_input: input_time(),
    }));
}

/// Surface the bar while the notch's normal keyboard path takes focus.
pub(crate) fn start_bar(app: &AppHandle, notch: isize, from: Option<&str>) {
    let foreground = unsafe { GetForegroundWindow() };
    if let Some(label) = target(foreground, from) {
        reveal(app, label, Reveal::Start { notch, focused: false });
    }
}

pub(crate) fn end_start(app: &AppHandle) {
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    if current.as_ref().is_some_and(|session| matches!(session.kind, Reveal::Start { .. })) {
        let old = current.take().unwrap();
        drop(current);
        sync(app, Some(&old.label), None, false);
    }
}

pub(super) fn clear(app: &AppHandle) {
    let old = CURRENT.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(old) = old {
        sync(app, Some(&old.label), None, false);
    }
}

enum Tick {
    End { foreground: isize, idle: bool },
    Focus { target: isize, from: isize },
}

pub(super) fn tick(app: &AppHandle) {
    let (token, action) = {
        let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        let Some(session) = current.as_mut() else { return };
        let now = Instant::now();
        let foreground = unsafe { GetForegroundWindow() };
        let frame = foreground.0 as isize;
        let action = match &mut session.kind {
            Reveal::Start { notch, focused } => {
                if frame == *notch {
                    *focused = true;
                }
                if (frame != *notch && (*focused || now >= session.expires)) || crate::standby::asleep() {
                    Tick::End { foreground: frame, idle: false }
                } else {
                    return;
                }
            }
            Reveal::Shell(shell) => {
                let pid = display::window_pid(foreground);
                let own = pid == std::process::id();
                let down = hit_test::button_down();
                let clicked = down && !shell.down;
                let input = input_time();
                shell.down = down;
                let over = hit_test::over_shell(app, &session.label);
                if over || own && (shell.last_input != input || shell.foreground != frame) {
                    session.expires = now + IDLE;
                }
                shell.last_input = input;
                if own {
                    shell.pointer_origin = None;
                }
                let left = shell.foreground_left(now, frame, pid, own);
                let outside = clicked && !over;
                let idle = now >= session.expires && !left && !outside;
                if left || outside || idle || crate::standby::asleep() {
                    Tick::End { foreground: frame, idle }
                } else if !own && frame == shell.foreground {
                    let point = cursor();
                    if !shell.pointer_origin.zip(point).is_some_and(|(start, now)| start != now) { return; }
                    let Some(target) = hit_test::shell_pointer_target(app, &session.label) else { return };
                    shell.pointer_origin = point;
                    Tick::Focus { target, from: frame }
                } else {
                    return;
                }
            }
        };
        (session.token, action)
    };
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        let Some(session) = current.as_mut().filter(|session| session.token == token) else { return };
        match action {
            Tick::End { foreground, idle } => {
                if idle && Instant::now() < session.expires || unsafe { GetForegroundWindow() }.0 as isize != foreground {
                    return;
                }
                let session = current.take().unwrap();
                drop(current);
                if let Reveal::Shell(shell) = session.kind {
                    if idle && shell.pointer_focus == Some(foreground) {
                        let source = HWND(shell.source as _);
                        if display::window_pid(source) == shell.source_pid && !tasks::cloaked(source) {
                            let _ = tasks::activate(source);
                        } else {
                            tasks::release();
                        }
                    }
                }
                sync(&handle, Some(&session.label), None, false);
            }
            Tick::Focus { target, from } => {
                let label = session.label.clone();
                drop(current);
                if unsafe { GetForegroundWindow() }.0 as isize == from
                    && hit_test::shell_pointer_target(&handle, &label) == Some(target)
                    && unsafe { SetForegroundWindow(HWND(target as _)) }.as_bool()
                {
                    if let Some(Session { kind: Reveal::Shell(shell), .. }) = CURRENT.lock().unwrap_or_else(|e| e.into_inner())
                        .as_mut().filter(|s| s.token == token)
                    {
                        shell.pointer_origin = None;
                        shell.pointer_focus = Some(target);
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fullscreen_swaps_do_not_immediately_end_a_bar_reveal() {
        let now = Instant::now();
        let mut shell = Shell {
            foreground: 1, source: 1, source_pid: 20, fullscreen: true, left_since: None,
            pointer_origin: None, pointer_focus: None, down: false, last_input: 0,
        };
        assert!(!shell.foreground_left(now, 2, 20, false));
        assert_eq!(shell.foreground, 2);
        assert!(!shell.foreground_left(now, 3, 30, false));
        assert!(!shell.foreground_left(now + FULLSCREEN_FOCUS_SETTLE, 2, 20, false));
        assert!(!shell.foreground_left(now + FULLSCREEN_FOCUS_SETTLE, 3, 30, false));
        assert!(shell.foreground_left(now + FULLSCREEN_FOCUS_SETTLE * 2, 3, 30, false));
    }
}
