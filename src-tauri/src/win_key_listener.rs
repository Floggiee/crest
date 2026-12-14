//! The elevated process handles physical Win taps over elevated windows in this desktop session.

use std::cell::RefCell;
use std::os::windows::io::OwnedHandle;
use std::time::{Duration, Instant};

use windows::core::{Error, Result};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM, E_ACCESSDENIED, E_INVALIDARG, WAIT_EVENT, WAIT_OBJECT_0};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, SetEvent, EVENT_MODIFY_STATE, INFINITE, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_MENU, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CallNextHookEx, GetForegroundWindow, MsgWaitForMultipleObjectsEx,
    PeekMessageW, SetWindowsHookExW, UnhookWindowsHookEx, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED,
    MSG, MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use crate::win_key::{key_down, pressed, send, send_activation_key, Action, Key, Win, WinTap, WIN_KEYS};
use crate::win_key_task::{elevated_window, handle, open, owned, parse_session, protected_dir, signalled, user_sid, EXE};

thread_local! {
    static LISTENER: RefCell<Option<Listener>> = const { RefCell::new(None) };
}

struct Listener {
    parent: u32,
    armed: OwnedHandle,
    signal: OwnedHandle,
    foreground: HWND,
    tap: WinTap,
    activation: Option<(HWND, Instant)>,
}

pub fn run(arg: &str) -> Result<()> {
    let (parent, nonce) = parse_session(arg).ok_or_else(|| Error::from_hresult(E_INVALIDARG))?;
    let sid = user_sid(unsafe { GetCurrentProcess() })?;
    let installed = protected_dir(&sid)?.join(EXE);
    if !crate::setup::elevated()? || !std::env::current_exe()?.to_string_lossy().eq_ignore_ascii_case(&installed.to_string_lossy()) {
        return Err(Error::from_hresult(E_ACCESSDENIED));
    }

    let owner = owned(unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, parent) }?);
    let (mut owner_session, mut helper_session) = (0, 0);
    unsafe {
        ProcessIdToSessionId(parent, &mut owner_session)?;
        ProcessIdToSessionId(std::process::id(), &mut helper_session)?;
    }
    if owner_session != helper_session || user_sid(handle(&owner))? != sid || signalled(&owner) {
        return Err(Error::from_hresult(E_ACCESSDENIED));
    }
    let stop = open(nonce, "stop", SYNCHRONIZATION_SYNCHRONIZE)?;
    let armed = open(nonce, "armed", SYNCHRONIZATION_SYNCHRONIZE)?;
    let ready = open(nonce, "ready", EVENT_MODIFY_STATE)?;
    let signal = open(nonce, "tap", EVENT_MODIFY_STATE)?;
    let activation = open(nonce, "activate", SYNCHRONIZATION_SYNCHRONIZE).ok();
    let activation_supported = open(nonce, "activation-supported", EVENT_MODIFY_STATE).ok();

    let mut tap = WinTap::default();
    tap.initialize();
    LISTENER.with_borrow_mut(|state| *state = Some(Listener { parent, armed, signal, foreground: HWND::default(), tap, activation: None }));
    let mut message = MSG::default();
    let _ = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) };
    let module = unsafe { GetModuleHandleW(None) }?;
    let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), Some(module.into()), 0) }?;
    if let (Some(_), Some(supported)) = (&activation, &activation_supported) {
        let _ = unsafe { SetEvent(handle(supported)) };
    }
    let result = unsafe { SetEvent(handle(&ready)) };
    if result.is_ok() {
        let mut events = vec![handle(&owner), handle(&stop)];
        if let Some(activation) = &activation {
            events.push(handle(activation));
        }
        'wait: loop {
            let result = unsafe { MsgWaitForMultipleObjectsEx(Some(&events), INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
            if events.len() == 3 && result == WAIT_EVENT(WAIT_OBJECT_0.0 + 2) {
                activate();
                continue;
            }
            if result != WAIT_EVENT(WAIT_OBJECT_0.0 + events.len() as u32) {
                break;
            }
            while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                if message.message == WM_QUIT {
                    break 'wait;
                }
            }
        }
    }
    let _ = unsafe { UnhookWindowsHookEx(hook) };
    result
}

fn activate() {
    let allowed = LISTENER.with_borrow_mut(|slot| {
        let Some(state) = slot.as_mut() else { return false };
        state.activation.take().is_some_and(|(foreground, time)| {
            time.elapsed() < Duration::from_millis(500) && signalled(&state.armed)
                && unsafe { GetForegroundWindow() } == foreground
        })
    });
    if allowed {
        send_activation_key();
    }
}

unsafe extern "system" fn on_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let event = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let message = wparam.0 as u32;
        if !event.flags.contains(LLKHF_INJECTED) && matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP) {
            let key = Key { vk: event.vkCode, scan: event.scanCode, extended: event.flags.contains(LLKHF_EXTENDED) };
            if on_physical_key(key, matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN)) {
                return LRESULT(1);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn on_physical_key(key: Key, down: bool) -> bool {
    let action = LISTENER.with_borrow_mut(|slot| {
        let Some(state) = slot.as_mut() else { return Action::Pass };
        let win = WIN_KEYS.iter().any(|win| u32::from(win.0) == key.vk);
        if win && down {
            state.activation = None;
            state.tap.sync_forwarded(pressed);
        }
        let modified = win && down && [VK_SHIFT, VK_CONTROL, VK_MENU].into_iter().any(pressed);
        let starting = win && down && !modified && state.tap.held == [Win::Up; 2];
        let ready = if starting && signalled(&state.armed) {
            state.foreground = unsafe { GetForegroundWindow() };
            elevated_window(state.foreground)
        } else {
            state.tap.pending.is_some() && signalled(&state.armed)
        };
        state.tap.event(key, down, ready, 0, modified)
    });
    match action {
        Action::Pass => false,
        Action::Suppress => true,
        Action::Summon(_) => LISTENER.with_borrow_mut(|slot| slot.as_mut().is_some_and(|state| unsafe {
            if GetForegroundWindow() != state.foreground {
                return true;
            }
            state.activation = Some((state.foreground, Instant::now()));
            let _ = AllowSetForegroundWindow(state.parent);
            SetEvent(handle(&state.signal)).is_ok()
        })),
        Action::Chord(index, first) => {
            // Replayed physical chords never go to a different foreground window.
            if !LISTENER.with_borrow(|slot| slot.as_ref().is_some_and(|s| (unsafe { GetForegroundWindow() }) == s.foreground)) {
                return false;
            }
            let sent = send(&[key_down(first), key_down(key)]);
            if sent > 0 {
                LISTENER.with_borrow_mut(|slot| {
                    if let Some(state) = slot.as_mut() {
                        state.tap.held[index] = Win::Forwarded;
                    }
                });
            }
            sent == 2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_listener_accepts_only_pid_and_nonce() {
        let nonce = "34ac0012666643221234567800000000";
        assert_eq!(parse_session(&format!("123-{nonce}")), Some((123, nonce)));
        assert_eq!(parse_session(&format!("0-{nonce}")), None);
        assert_eq!(parse_session(&format!("123-{nonce} --install")), None);
        assert_eq!(parse_session(r"123-Global\Crest.WinKey"), None);
    }
}
