//! A lone Windows key goes to the shell panel. Hold its first key-down until we know whether it starts a chord.

use std::cell::RefCell;
use std::mem::size_of;
use std::sync::{mpsc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY,
    VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, PeekMessageW, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
    HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED, MSG, PM_NOREMOVE, WH_KEYBOARD_LL,
    WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

const WIN_KEYS: [VIRTUAL_KEY; 2] = [VK_LWIN, VK_RWIN];
const REPLAY: usize = 0x4352_5354;
static HOOK: Mutex<Option<(u32, JoinHandle<()>)>> = Mutex::new(None);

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
            let close_token = if win && down { super::summon::panel_token() } else { 0 };
            let action = TAP.with_borrow_mut(|tap| tap.event(key, down, super::bar::ready(), close_token, modified));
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
                    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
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
    let flags = if key.extended { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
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
