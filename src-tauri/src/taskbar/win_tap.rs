//! A lone Windows key goes to the shell panel. Hold its first key-down until we know whether it starts a chord.

use std::cell::RefCell;
use std::mem::size_of;
use std::sync::{mpsc, Mutex, atomic::{AtomicBool, AtomicU8, Ordering}};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayoutList, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RMENU,
    VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, PeekMessageW, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
    HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED, MSG, PM_NOREMOVE, WH_KEYBOARD_LL,
    WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

const WIN_KEYS: [VIRTUAL_KEY; 2] = [VK_LWIN, VK_RWIN];
const REPLAY: usize = 0x4352_5354;
static HOOK: Mutex<Option<(u32, JoinHandle<()>)>> = Mutex::new(None);
static SHELL_TAP: AtomicBool = AtomicBool::new(false);
static INPUT_SWITCHER: AtomicBool = AtomicBool::new(false);
static LANGUAGE_COMBO: AtomicU8 = AtomicU8::new(0);
static LAYOUT_COMBO: AtomicU8 = AtomicU8::new(0);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Key {
    vk: u32,
    scan: u32,
    extended: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Win {
    #[default]
    Up,
    HeldBack,
    Forwarded,
}

#[derive(Default)]
struct Tap {
    pending: Option<Pending>,
    held: [Win; 2],
    input_win: bool,
    space: bool,
    legacy: Option<(Key, i32)>,
    legacy_up: Option<u32>,
    mask_alt_up: bool,
}

struct Pending {
    index: usize,
    key: Key,
    close_token: usize,
}

#[derive(PartialEq, Eq, Debug)]
enum Action {
    Pass,
    Suppress,
    Summon(usize),
    Chord(usize, Key),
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
            if let Some(step) = step.filter(|_| self.held != [Win::Up; 2]) {
                if self.pending.is_none() && !self.input_win {
                    return InputAction::MaskCycle(step);
                }
                self.pending = None;
                self.input_win = true;
                self.space = true;
                return InputAction::Cycle(step);
            }
            if self.space { return InputAction::Suppress; }
        }
        if let Some(step) = step.filter(|_| is_legacy_modifier(key.vk) && self.held == [Win::Up; 2]) {
            self.legacy = Some((key, step));
            return InputAction::Suppress;
        }
        InputAction::Pass
    }

    fn event(&mut self, key: Key, down: bool, ready: bool, close_token: usize, modified: bool) -> Action {
        let win = WIN_KEYS.iter().position(|vk| u32::from(vk.0) == key.vk);
        if down {
            if win.is_some_and(|i| self.held[i] == Win::HeldBack) {
                return Action::Suppress;
            }
            if let Some(Pending { index, key: first, .. }) = self.pending.take() {
                if let Some(i) = win {
                    self.held[i] = Win::Forwarded;
                }
                return Action::Chord(index, first);
            }
            if let Some(i) = win {
                if (ready || close_token != 0) && !modified && self.held == [Win::Up; 2] {
                    self.held[i] = Win::HeldBack;
                    self.pending = Some(Pending { index: i, key, close_token });
                    return Action::Suppress;
                }
                self.held[i] = Win::Forwarded;
            }
        } else {
            if let Some(i) = win {
                let held = std::mem::take(&mut self.held[i]);
                if held == Win::HeldBack {
                    return match self.pending.take() {
                        Some(pending) if ready || pending.close_token != 0 => Action::Summon(pending.close_token),
                        _ => Action::Suppress,
                    };
                }
            }
        }
        Action::Pass
    }

    fn initialize(&mut self) {
        for (i, key) in WIN_KEYS.into_iter().enumerate() {
            if unsafe { GetAsyncKeyState(i32::from(key.0)) } < 0 {
                self.held[i] = Win::Forwarded;
            }
        }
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

fn pressed(key: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(i32::from(key.0)) < 0 }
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
    if pressed(VK_RMENU) || pressed(VK_LWIN) || pressed(VK_RWIN) {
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

pub(crate) fn configure(shell: bool, input: bool) -> bool {
    SHELL_TAP.store(shell, Ordering::Relaxed);
    INPUT_SWITCHER.store(input, Ordering::Relaxed);
    refresh_input_shortcuts();
    set(shell || input)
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

pub(crate) fn set(enabled: bool) -> bool {
    let mut slot = HOOK.lock().unwrap_or_else(|e| e.into_inner());
    if !enabled {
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
        TAP.with_borrow_mut(Tap::initialize);
        let mut msg = MSG::default();
        unsafe {
            // Create the queue before publishing its ID. A busy Tauri UI can otherwise time out the hook.
            let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
            let instance = GetModuleHandleW(None).ok().map(Into::into);
            if let Ok(hook) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), instance, 0) {
                if ready.send(GetCurrentThreadId()).is_ok() {
                    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {}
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
            let modified = win && down && [VK_SHIFT, VK_CONTROL, VK_MENU].iter()
                .any(|key| unsafe { GetAsyncKeyState(i32::from(key.0)) } < 0);
            let shell = SHELL_TAP.load(Ordering::Relaxed);
            let close_token = if shell && win && down { super::summon::panel_token() } else { 0 };
            let ready = super::bar::ready();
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
            let action = TAP.with_borrow_mut(|tap| tap.event(key, down, ready && shell, close_token, modified));
            match action {
                Action::Suppress => return LRESULT(1),
                Action::Summon(token) => {
                    super::summon_key(token);
                    return LRESULT(1);
                }
                Action::Chord(i, first) => {
                    // Send the pair together, ahead of any subsequent physical key-up. If Windows refuses
                    // injection, pass the other key and swallow the matching release of the unseen Win key.
                    let inputs = [key_down(first), key_down(key)];
                    let sent = send(&inputs);
                    if sent > 0 {
                        TAP.with_borrow_mut(|tap| tap.held[i] = Win::Forwarded);
                    }
                    if sent == inputs.len() as u32 {
                        return LRESULT(1);
                    }
                }
                Action::Pass => {}
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn key_down(key: Key) -> INPUT {
    key_input(key, KEYBD_EVENT_FLAGS(0))
}

fn send(inputs: &[INPUT]) -> u32 {
    unsafe { SendInput(inputs, size_of::<INPUT>() as i32) }
}

fn mask_menu() -> bool {
    let neutral = Key { vk: 0xff, scan: 0, extended: false };
    send(&[key_down(neutral), key_input(neutral, KEYEVENTF_KEYUP)]) == 2
}

fn key_input(key: Key, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    let flags = if key.extended { flags | KEYEVENTF_EXTENDEDKEY } else { flags };
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT {
        wVk: VIRTUAL_KEY(key.vk as u16), wScan: key.scan as u16, dwFlags: flags, dwExtraInfo: REPLAY,
        ..Default::default()
    } } }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: Key = Key { vk: VK_LWIN.0 as u32, scan: 0x5b, extended: true };
    const RIGHT: Key = Key { vk: VK_RWIN.0 as u32, scan: 0x5c, extended: true };
    const SPACE: Key = Key { vk: 0x20, scan: 0x39, extended: false };
    const ALT: Key = Key { vk: 0xa4, scan: 0x38, extended: false };
    const SHIFT: Key = Key { vk: 0xa0, scan: 0x2a, extended: false };

    #[test]
    fn win_space_cycles_without_leaking_a_lone_win_tap() {
        let mut tap = Tap::default();
        assert_eq!(tap.event(LEFT, true, true, 0, false), Action::Suppress);
        assert_eq!(tap.input(SPACE, true, true, Some(1)), InputAction::Cycle(1));
        assert_eq!(tap.input(SPACE, false, true, None), InputAction::Suppress);
        assert_eq!(tap.input(SPACE, true, true, Some(-1)), InputAction::Cycle(-1));
        assert_eq!(tap.input(LEFT, false, true, None), InputAction::Pass);
        assert_eq!(tap.event(LEFT, false, true, 0, false), Action::Suppress);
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
            assert_eq!(tap.event(key, true, true, 0, false), Action::Suppress);
            assert_eq!(tap.event(key, true, true, 0, false), Action::Suppress); // Auto-repeat.
            assert_eq!(tap.event(key, false, true, 0, false), Action::Summon(0));
            assert_eq!(tap.event(key, false, true, 0, false), Action::Pass);
        }
    }

    #[test]
    fn a_second_tap_is_bound_to_the_open_panel_even_if_readiness_changes() {
        let mut tap = Tap::default();
        assert_eq!(tap.event(LEFT, true, true, 0, false), Action::Suppress);
        assert_eq!(tap.event(LEFT, false, true, 0, false), Action::Summon(0));
        assert_eq!(tap.event(LEFT, true, false, 42, false), Action::Suppress);
        assert_eq!(tap.event(LEFT, false, false, 0, false), Action::Summon(42));
    }

    #[test]
    fn chords_forward_the_original_windows_key_and_both_releases() {
        let mut tap = Tap::default();
        for second in [SPACE, ALT, RIGHT] {
            assert_eq!(tap.event(LEFT, true, true, 0, false), Action::Suppress);
            assert_eq!(tap.event(second, true, true, 0, false), Action::Chord(0, LEFT));
            tap.held[0] = Win::Forwarded;
            assert_eq!(tap.event(second, false, true, 0, false), Action::Pass);
            assert_eq!(tap.event(LEFT, false, true, 0, false), Action::Pass);
        }
        assert_eq!(tap.event(RIGHT, true, true, 42, true), Action::Pass);
        assert_eq!(tap.event(RIGHT, false, true, 0, false), Action::Pass);
    }

    #[test]
    fn a_failed_chord_replay_or_disappearing_bar_does_not_turn_into_start() {
        let mut tap = Tap::default();
        assert_eq!(tap.event(RIGHT, true, true, 0, false), Action::Suppress);
        assert_eq!(tap.event(SPACE, true, true, 0, false), Action::Chord(1, RIGHT));
        assert_eq!(tap.event(RIGHT, false, true, 0, false), Action::Suppress);
        assert_eq!(tap.event(LEFT, true, true, 0, false), Action::Suppress);
        assert_eq!(tap.event(LEFT, false, false, 0, false), Action::Suppress);
        assert_eq!(tap.event(LEFT, true, false, 0, false), Action::Pass);
        assert_eq!(tap.event(LEFT, false, true, 0, false), Action::Pass);
    }
}
