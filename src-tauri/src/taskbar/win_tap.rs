//! A lone Windows key can open Crest Start or a notch tool. Hold its first key-down until we know whether it starts a chord.

use std::cell::RefCell;
use std::sync::{mpsc, Mutex, atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering}};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayoutList, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_MENU, VK_RCONTROL, VK_RMENU,
    VK_RSHIFT, VK_SHIFT, VK_SPACE, KEYEVENTF_KEYUP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetForegroundWindow, GetMessageW, IsWindowVisible, KillTimer, PeekMessageW, PostThreadMessageW,
    SetForegroundWindow, SetTimer, SetWindowsHookExW, UnhookWindowsHookEx, HHOOK,
    HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED, MSG, PM_NOREMOVE, WH_KEYBOARD_LL,
    WM_APP, WM_HOTKEY, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER,
};

use super::win_activation::Hotkey;
use crate::win_key::{key_down, key_input, pressed, send, Action, Key, Win, WinTap, REPLAY, WIN_KEYS};

static HOOK: Mutex<Option<(u32, JoinHandle<()>)>> = Mutex::new(None);
static TARGET: Mutex<Target> = Mutex::new(Target::Windows);
static INPUT_SWITCHER: AtomicBool = AtomicBool::new(false);
static LANGUAGE_COMBO: AtomicU8 = AtomicU8::new(0);
static LAYOUT_COMBO: AtomicU8 = AtomicU8::new(0);
const ACTIVATE_WIDGET: u32 = WM_APP + 1;
const WIDGET_FOCUS_TIMEOUT: Duration = Duration::from_millis(500);
static WIDGET_SEQUENCE: AtomicUsize = AtomicUsize::new(0);
static WIDGET_REQUEST: Mutex<Option<WidgetActivation>> = Mutex::new(None);

struct WidgetActivation {
    app: AppHandle,
    token: usize,
    source: isize,
    target: isize,
    deadline: Instant,
}

impl WidgetActivation {
    fn is_current(&self) -> bool {
        self.deadline > Instant::now() && WIDGET_SEQUENCE.load(Ordering::Acquire) == self.token
    }

    fn can_focus(&self) -> bool {
        self.is_current() && unsafe { GetForegroundWindow() }.0 as isize == self.source
            && crate::display::window_pid(HWND(self.target as _)) == std::process::id()
            && unsafe { IsWindowVisible(HWND(self.target as _)) }.as_bool()
    }
}

struct WidgetHotkey {
    hotkey: Hotkey,
    request: WidgetActivation,
    timer: usize,
}

impl WidgetHotkey {
    fn arm(request: WidgetActivation) -> Option<Self> {
        if !request.can_focus() {
            return None;
        }
        let hotkey = Hotkey::register(None, request.token)?;
        let timer = unsafe { SetTimer(None, 0, WIDGET_FOCUS_TIMEOUT.as_millis() as u32, None) };
        if timer == 0 {
            return None;
        }
        let pending = Self { hotkey, request, timer };
        (pending.request.can_focus() && pending.hotkey.request()).then_some(pending)
    }

    fn focus(self) {
        if !self.request.can_focus() || !unsafe { SetForegroundWindow(HWND(self.request.target as _)) }.as_bool() {
            return;
        }
        let app = self.request.app.clone();
        let handle = app.clone();
        let (token, target) = (self.request.token, self.request.target);
        let _ = app.run_on_main_thread(move || {
            if WIDGET_SEQUENCE.load(Ordering::Acquire) == token && unsafe { GetForegroundWindow() }.0 as isize == target {
                if let Some(window) = handle.get_webview_window("notch") {
                    let _ = window.as_ref().set_focus();
                }
            }
        });
    }
}

impl Drop for WidgetHotkey {
    fn drop(&mut self) {
        let _ = unsafe { KillTimer(None, self.timer) };
    }
}

pub(crate) fn cancel_widget_activation() {
    WIDGET_SEQUENCE.fetch_add(1, Ordering::AcqRel);
    WIDGET_REQUEST.lock().unwrap().take();
}

#[derive(Clone)]
enum Target {
    Windows,
    CrestStart,
    Tool(AppHandle, String),
}

impl Target {
    fn ready(&self) -> bool {
        match self {
            Self::Windows => false,
            Self::CrestStart => super::bar::ready(),
            Self::Tool(..) => true,
        }
    }
}

#[derive(Default)]
struct Tap {
    win: WinTap,
    input_win: bool,
    space: bool,
    legacy: Option<(Key, i32)>,
    legacy_up: Option<u32>,
    mask_alt_up: bool,
}

impl Tap {
    fn input(&mut self, key: Key, down: bool, enabled: bool, step: Option<i32>) -> InputAction {
        let win = WIN_KEYS.iter().any(|win| u32::from(win.0) == key.vk);
        if win && !down {
            self.input_win = false;
        }
        if self.legacy_up == Some(key.vk) {
            if !down { self.legacy_up = None; }
            return InputAction::Suppress;
        }
        if let Some((held, step)) = self.legacy {
            if key.vk == held.vk {
                if down { return InputAction::Suppress; }
                self.legacy = None;
                return if enabled { InputAction::Cycle(step) } else { InputAction::Suppress };
            }
            if down {
                self.legacy = None;
                return InputAction::Chord(held);
            }
        }
        if key.vk == u32::from(VK_SPACE.0) {
            if !down && std::mem::take(&mut self.space) {
                return InputAction::Suppress;
            }
            if let Some(step) = step.filter(|_| self.win.held != [Win::Up; 2]) {
                if self.win.pending.is_none() && !self.input_win {
                    return InputAction::MaskCycle(step);
                }
                self.win.pending = None;
                self.input_win = true;
                self.space = true;
                return InputAction::Cycle(step);
            }
            if self.space { return InputAction::Suppress; }
        }
        if let Some(step) = step.filter(|_| is_legacy_modifier(key.vk) && self.win.held == [Win::Up; 2]) {
            self.legacy = Some((key, step));
            return InputAction::Suppress;
        }
        InputAction::Pass
    }

}

#[derive(Debug, PartialEq, Eq)]
enum InputAction {
    Pass,
    Suppress,
    Cycle(i32),
    MaskCycle(i32),
    Chord(Key),
}

fn is_ctrl(key: u32) -> bool {
    [VK_CONTROL, VK_LCONTROL, VK_RCONTROL].iter().any(|vk| key == u32::from(vk.0))
}

fn is_shift(key: u32) -> bool {
    [VK_SHIFT, VK_LSHIFT, VK_RSHIFT].iter().any(|vk| key == u32::from(vk.0))
}

fn is_legacy_modifier(key: u32) -> bool {
    key == u32::from(VK_LMENU.0) || is_shift(key) || is_ctrl(key)
}

fn legacy_step(key: Key) -> Option<i32> {
    let (shift, alt, control) = (pressed(VK_SHIFT), pressed(VK_LMENU), pressed(VK_CONTROL));
    if pressed(VK_RMENU) || WIN_KEYS.into_iter().any(pressed) {
        return None;
    }
    let combo = if !control && (is_shift(key.vk) && !shift && alt || key.vk == u32::from(VK_LMENU.0) && !alt && shift) {
        1
    } else if !alt && (is_shift(key.vk) && !shift && control || is_ctrl(key.vk) && !control && shift) {
        2
    } else {
        return None;
    };
    if combo == LANGUAGE_COMBO.load(Ordering::Relaxed) {
        Some(1)
    } else if combo == LAYOUT_COMBO.load(Ordering::Relaxed) {
        Some(2)
    } else {
        None
    }
}

fn legacy_setting(name: PCWSTR) -> Option<u8> {
    let mut value = [0u16; 4];
    let mut size = size_of_val(&value) as u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, w!(r"Keyboard Layout\Toggle"), name, RRF_RT_REG_SZ,
        None, Some(value.as_mut_ptr().cast()), Some(&mut size)) }.ok().ok()?;
    u8::try_from(value[0]).ok()?.checked_sub(b'0')
}

pub(crate) fn configure(app: &AppHandle, shell: bool, tool: String, input: bool) -> bool {
    let has_tool = !tool.is_empty();
    *TARGET.lock().unwrap() = if has_tool {
        Target::Tool(app.clone(), tool)
    } else if shell {
        Target::CrestStart
    } else {
        Target::Windows
    };
    INPUT_SWITCHER.store(input, Ordering::Relaxed);
    super::win_helper::refresh();
    refresh_input_shortcuts();
    set(shell || has_tool || input)
}

pub(super) fn ready() -> bool {
    TARGET.lock().unwrap().ready()
}

pub(super) fn helper_tap() {
    dispatch_tap(None);
}

fn dispatch_tap(close_token: Option<usize>) {
    if let Some(token) = close_token.filter(|&token| token != 0) {
        super::summon_key(token);
        return;
    }
    let target = TARGET.lock().unwrap().clone();
    match target {
        Target::Windows => {}
        Target::CrestStart => super::summon_key(close_token.unwrap_or_else(super::summon::panel_token)),
        Target::Tool(app, tool) => {
            let source = unsafe { GetForegroundWindow() }.0 as isize;
            let deadline = Instant::now() + WIDGET_FOCUS_TIMEOUT;
            let token = WIDGET_SEQUENCE.fetch_add(1, Ordering::AcqRel) + 1;
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || {
                crate::shell::open_tool(&handle, tool);
                focus_widget(handle, source, token, deadline);
            });
        }
    }
}

fn focus_widget(app: AppHandle, source: isize, token: usize, deadline: Instant) {
    let Some(window) = app.get_webview_window("notch") else { return };
    let Ok(target) = window.hwnd() else { return };
    if source == 0 || target.0 as isize == source {
        return;
    }
    let request = WidgetActivation { app, token, source, target: target.0 as isize, deadline };
    if !request.can_focus() {
        return;
    }
    crate::remember_foreground(&window);
    if unsafe { SetForegroundWindow(target) }.as_bool() {
        return;
    }
    if let Some((id, _)) = HOOK.lock().unwrap().as_ref() {
        let mut pending = WIDGET_REQUEST.lock().unwrap();
        *pending = Some(request);
        if unsafe { PostThreadMessageW(*id, ACTIVATE_WIDGET, WPARAM(0), LPARAM(0)) }.is_err() {
            pending.take();
        }
    }
}

pub(super) fn refresh_input_shortcuts() {
    if INPUT_SWITCHER.load(Ordering::Relaxed) {
        LANGUAGE_COMBO.store(legacy_setting(w!("Language Hotkey")).or_else(|| legacy_setting(w!("Hotkey"))).unwrap_or(1), Ordering::Relaxed);
        LAYOUT_COMBO.store(legacy_setting(w!("Layout Hotkey")).unwrap_or(3), Ordering::Relaxed);
    }
}

thread_local! {
    static TAP: RefCell<Tap> = RefCell::default();
}

fn install_hook() -> windows::core::Result<HHOOK> {
    TAP.with_borrow_mut(|tap| tap.win.initialize());
    unsafe {
        // Create the queue before installing the hook. A busy Tauri UI can otherwise time it out.
        let _ = PeekMessageW(&mut MSG::default(), None, 0, 0, PM_NOREMOVE);
        let instance = GetModuleHandleW(None).ok().map(Into::into);
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), instance, 0)
    }
}

pub(crate) fn set(enabled: bool) -> bool {
    let mut slot = HOOK.lock().unwrap_or_else(|e| e.into_inner());
    if !enabled {
        cancel_widget_activation();
        if let Some((id, thread)) = slot.take() {
            if unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok() {
                let _ = thread.join();
            }
        }
        return true;
    }
    if slot.as_ref().is_some_and(|(_, thread)| !thread.is_finished()) {
        return true;
    }
    let (ready, result) = mpsc::channel();
    let Ok(thread) = thread::Builder::new().name("win-tap".into()).spawn(move || {
        let mut msg = MSG::default();
        let mut widget: Option<WidgetHotkey> = None;
        unsafe {
            if let Ok(hook) = install_hook() {
                if ready.send(GetCurrentThreadId()).is_ok() {
                    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                        if msg.message == ACTIVATE_WIDGET {
                            let request = WIDGET_REQUEST.lock().unwrap().take();
                            if let Some(request) = request {
                                widget.take();
                                widget = WidgetHotkey::arm(request);
                            }
                        } else if widget.as_ref().is_some_and(|pending| msg.message == WM_HOTKEY
                            && Hotkey::matches(pending.hotkey.token, msg.wParam.0, msg.lParam.0)) {
                            widget.take().unwrap().focus();
                        } else if widget.as_ref().is_some_and(|pending| msg.message == WM_TIMER && msg.wParam.0 == pending.timer) {
                            widget.take();
                        }
                    }
                }
                let _ = UnhookWindowsHookEx(hook);
            }
        }
    }) else { return false };
    if let Ok(id) = result.recv_timeout(Duration::from_secs(2)) {
        *slot = Some((id, thread));
        true
    } else {
        false
    }
}

unsafe extern "system" fn on_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let event = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let message = wparam.0 as u32;
        let down = matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN);
        let injected = event.flags.contains(LLKHF_INJECTED);
        // Native shell actions may inject Win, and a focus change may inject Alt. Leave those alone.
        let win = WIN_KEYS.iter().any(|key| u32::from(key.0) == event.vkCode);
        let skip = injected && (event.dwExtraInfo == REPLAY || matches!(event.vkCode, 0x10..=0x12 | 0xa0..=0xa5) || win);
        if !skip && (down || matches!(message, WM_KEYUP | WM_SYSKEYUP)) {
            let key = Key { vk: event.vkCode, scan: event.scanCode, extended: event.flags.contains(LLKHF_EXTENDED) };
            // Read the modifiers at the start of this press. This avoids carrying a stale
            // modifier across a foreground change or a missed key-up.
            let modified = win && down && [VK_SHIFT, VK_CONTROL, VK_MENU].into_iter().any(pressed);
            let (tap_ready, close_token) = if win {
                let target = TARGET.lock().unwrap();
                let token = if down && matches!(*target, Target::CrestStart) { super::summon::panel_token() } else { 0 };
                (target.ready(), token)
            } else {
                (false, 0)
            };
            let ready = super::bar::ready();
            if win && down {
                // A release can be missed while a higher-integrity window owns the keyboard.
                TAP.with_borrow_mut(|tap| tap.win.sync_forwarded(pressed));
                // The normal hook can be first after it is reinstalled. Let the elevated hook
                // capture this tap so it can also deliver the activation key if needed.
                if tap_ready && !modified && close_token == 0
                    && TAP.with_borrow(|tap| tap.win.held == [Win::Up; 2]) && super::win_helper::owns_foreground() {
                    return unsafe { CallNextHookEx(None, code, wparam, lparam) };
                }
            }
            if !injected {
                let input = ready && INPUT_SWITCHER.load(Ordering::Relaxed);
                if !down && key.vk == u32::from(VK_LMENU.0) {
                    let mask = TAP.with_borrow_mut(|tap| {
                        let due = std::mem::take(&mut tap.mask_alt_up);
                        due || tap.legacy.is_some_and(|(key, _)| is_shift(key.vk))
                    });
                    if mask { mask_menu(); }
                }
                let step = if !input || !down {
                    None
                } else if key.vk == u32::from(VK_SPACE.0) {
                    (!pressed(VK_CONTROL) && !pressed(VK_MENU)).then(|| if pressed(VK_SHIFT) { -1 } else { 1 })
                } else if is_legacy_modifier(key.vk) {
                    legacy_step(key)
                } else {
                    None
                };
                let action = TAP.with_borrow_mut(|tap| {
                    // The layout count only matters when starting a switch or releasing its held modifier.
                    let releasing_legacy = !down && tap.legacy.is_some_and(|(held, _)| held.vk == key.vk);
                    let enabled = input && (!(step.is_some() || releasing_legacy) || unsafe { GetKeyboardLayoutList(None) } > 1);
                    tap.input(key, down, enabled, step.filter(|_| enabled))
                });
                match action {
                    InputAction::Suppress => return LRESULT(1),
                    InputAction::Cycle(step) => {
                        // Alt may already have reached the app on its own. Keep its menu bar
                        // from activating when Alt is released after the withheld Shift.
                        if is_shift(key.vk) && pressed(VK_LMENU) {
                            TAP.with_borrow_mut(|tap| tap.mask_alt_up = true);
                        }
                        super::input_cycle(step);
                        return LRESULT(1);
                    }
                    InputAction::MaskCycle(step) => {
                        // Win already reached Windows. Neutralize the lone Win tap, or let
                        // the original shortcut through if the focused app rejects SendInput.
                        if mask_menu() {
                            TAP.with_borrow_mut(|tap| {
                                tap.input_win = true;
                                tap.space = true;
                            });
                            super::input_cycle(step);
                            return LRESULT(1);
                        }
                    }
                    InputAction::Chord(first) => {
                        let sent = send(&[key_down(first), key_down(key)]);
                        if sent == 0 { TAP.with_borrow_mut(|tap| tap.legacy_up = Some(first.vk)); }
                        if sent == 2 { return LRESULT(1); }
                    }
                    InputAction::Pass => {}
                }
            }
            let action = TAP.with_borrow_mut(|tap| tap.win.event(key, down, tap_ready, close_token, modified));
            if handle_tap(action, key, |token| dispatch_tap(Some(token))) {
                return LRESULT(1);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn handle_tap(action: Action, key: Key, summon: impl FnOnce(usize)) -> bool {
    match action {
        Action::Pass => false,
        Action::Suppress => true,
        Action::Summon(token) => {
            summon(token);
            true
        }
        Action::Chord(i, first) => {
            // Replay both downs before the physical key-up events. If Windows refuses
            // the Win down, swallow its matching release and pass the other key.
            let inputs = [key_down(first), key_down(key)];
            let sent = send(&inputs);
            if sent > 0 {
                TAP.with_borrow_mut(|tap| tap.win.held[i] = Win::Forwarded);
            }
            sent == inputs.len() as u32
        }
    }
}

fn mask_menu() -> bool {
    let neutral = Key { vk: 0xff, scan: 0, extended: false };
    send(&[key_down(neutral), key_input(neutral, KEYEVENTF_KEYUP)]) == 2
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_LWIN, VK_RWIN};

    const LEFT: Key = Key { vk: VK_LWIN.0 as u32, scan: 0x5b, extended: true };
    const RIGHT: Key = Key { vk: VK_RWIN.0 as u32, scan: 0x5c, extended: true };
    const SPACE: Key = Key { vk: 0x20, scan: 0x39, extended: false };
    const ALT: Key = Key { vk: 0xa4, scan: 0x38, extended: false };
    const SHIFT: Key = Key { vk: 0xa0, scan: 0x2a, extended: false };

    #[test]
    fn a_missed_forwarded_release_does_not_consume_the_next_win_tap() {
        let mut tap = Tap::default();
        assert_eq!(tap.win.event(LEFT, true, false, 0, false), Action::Pass);
        tap.win.sync_forwarded(|_| false);
        assert_eq!(tap.win.event(LEFT, true, true, 0, false), Action::Suppress);
        tap.win.sync_forwarded(|_| false);
        assert_eq!(tap.win.event(LEFT, false, true, 0, false), Action::Summon(0));
    }

    #[test]
    fn win_space_cycles_without_leaking_a_lone_win_tap() {
        let mut tap = Tap::default();
        assert_eq!(tap.win.event(LEFT, true, true, 0, false), Action::Suppress);
        assert_eq!(tap.input(SPACE, true, true, Some(1)), InputAction::Cycle(1));
        assert_eq!(tap.input(SPACE, false, true, None), InputAction::Suppress);
        assert_eq!(tap.input(SPACE, true, true, Some(-1)), InputAction::Cycle(-1));
        assert_eq!(tap.input(LEFT, false, true, None), InputAction::Pass);
        assert_eq!(tap.win.event(LEFT, false, true, 0, false), Action::Suppress);
        assert_eq!(tap.input(SPACE, false, true, None), InputAction::Suppress);
    }

    #[test]
    fn legacy_combo_cycles_on_release_and_replays_if_another_key_is_pressed() {
        let mut tap = Tap::default();
        assert_eq!(tap.input(SHIFT, true, true, Some(2)), InputAction::Suppress);
        assert_eq!(tap.input(SHIFT, false, true, None), InputAction::Cycle(2));
        assert_eq!(tap.input(SHIFT, true, true, Some(1)), InputAction::Suppress);
        assert_eq!(tap.input(SPACE, true, true, None), InputAction::Chord(SHIFT));
        assert_eq!(tap.input(SHIFT, false, true, None), InputAction::Pass);
    }

    #[test]
    fn neither_half_of_a_windows_tap_reaches_start() {
        let mut tap = Tap::default();
        for key in [LEFT, RIGHT] {
            assert_eq!(tap.win.event(key, true, true, 0, false), Action::Suppress);
            assert_eq!(tap.win.event(key, true, true, 0, false), Action::Suppress); // Auto-repeat.
            assert_eq!(tap.win.event(key, false, true, 0, false), Action::Summon(0));
            assert_eq!(tap.win.event(key, false, true, 0, false), Action::Pass);
        }
    }

    #[test]
    fn a_second_tap_is_bound_to_the_open_panel_even_if_readiness_changes() {
        let mut tap = Tap::default();
        assert_eq!(tap.win.event(LEFT, true, true, 0, false), Action::Suppress);
        assert_eq!(tap.win.event(LEFT, false, true, 0, false), Action::Summon(0));
        assert_eq!(tap.win.event(LEFT, true, false, 42, false), Action::Suppress);
        assert_eq!(tap.win.event(LEFT, false, false, 0, false), Action::Summon(42));
    }

    #[test]
    fn chords_forward_the_original_windows_key_and_both_releases() {
        let mut tap = Tap::default();
        for second in [SPACE, ALT, RIGHT] {
            assert_eq!(tap.win.event(LEFT, true, true, 0, false), Action::Suppress);
            assert_eq!(tap.win.event(second, true, true, 0, false), Action::Chord(0, LEFT));
            tap.win.held[0] = Win::Forwarded;
            assert_eq!(tap.win.event(second, false, true, 0, false), Action::Pass);
            assert_eq!(tap.win.event(LEFT, false, true, 0, false), Action::Pass);
        }
        assert_eq!(tap.win.event(RIGHT, true, true, 42, true), Action::Pass);
        assert_eq!(tap.win.event(RIGHT, false, true, 0, false), Action::Pass);
    }

    #[test]
    fn a_failed_chord_replay_or_disappearing_bar_does_not_turn_into_start() {
        let mut tap = Tap::default();
        assert_eq!(tap.win.event(RIGHT, true, true, 0, false), Action::Suppress);
        assert_eq!(tap.win.event(SPACE, true, true, 0, false), Action::Chord(1, RIGHT));
        assert_eq!(tap.win.event(RIGHT, false, true, 0, false), Action::Suppress);
        assert_eq!(tap.win.event(LEFT, true, true, 0, false), Action::Suppress);
        assert_eq!(tap.win.event(LEFT, false, false, 0, false), Action::Suppress);
        assert_eq!(tap.win.event(LEFT, true, false, 0, false), Action::Pass);
        assert_eq!(tap.win.event(LEFT, false, true, 0, false), Action::Pass);
    }
}
