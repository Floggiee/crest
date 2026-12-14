//! The Win tap and chord logic shared by the normal hook and the standalone privileged helper.

use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CONTROL, VK_F22, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};

pub const WIN_KEYS: [VIRTUAL_KEY; 2] = [VK_LWIN, VK_RWIN];
pub const REPLAY: usize = 0x4352_5354;
pub const ACTIVATION_KEY: VIRTUAL_KEY = VK_F22;

pub fn activation_keys_down() -> bool {
    [ACTIVATION_KEY, VK_CONTROL, VK_MENU, VK_SHIFT].into_iter().chain(WIN_KEYS).any(pressed)
}

/// Send the key Crest temporarily registered with Windows, after the physical tap has ended.
pub fn send_activation_key() -> bool {
    if activation_keys_down() {
        return false;
    }
    let key = Key { vk: u32::from(ACTIVATION_KEY.0), scan: 0, extended: false };
    let up = key_input(key, KEYEVENTF_KEYUP);
    match send(&[key_down(key), up]) {
        2 => true,
        1 => {
            let _ = send(&[up]);
            false
        }
        _ => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Key {
    pub vk: u32,
    pub scan: u32,
    pub extended: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Win {
    #[default]
    Up,
    HeldBack,
    Forwarded,
}

#[derive(Default)]
pub struct WinTap {
    pub pending: Option<Pending>,
    pub held: [Win; 2],
}

pub struct Pending {
    index: usize,
    key: Key,
    close_token: usize,
}

#[derive(PartialEq, Eq, Debug)]
pub enum Action {
    Pass,
    Suppress,
    Summon(usize),
    Chord(usize, Key),
}

impl WinTap {
    pub fn event(&mut self, key: Key, down: bool, ready: bool, close_token: usize, modified: bool) -> Action {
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
        } else if let Some(i) = win {
            let held = std::mem::take(&mut self.held[i]);
            if held == Win::HeldBack {
                return match self.pending.take() {
                    Some(pending) if ready || pending.close_token != 0 => Action::Summon(pending.close_token),
                    _ => Action::Suppress,
                };
            }
        }
        Action::Pass
    }

    pub fn initialize(&mut self) {
        for (i, key) in WIN_KEYS.into_iter().enumerate() {
            if pressed(key) {
                self.held[i] = Win::Forwarded;
            }
        }
    }

    /// Recover after a key-up goes to a different desktop or integrity level.
    pub fn sync_forwarded(&mut self, pressed: impl Fn(VIRTUAL_KEY) -> bool) {
        for (held, key) in self.held.iter_mut().zip(WIN_KEYS) {
            if *held == Win::Forwarded && !pressed(key) {
                *held = Win::Up;
            }
        }
    }
}

pub fn pressed(key: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(i32::from(key.0)) < 0 }
}

pub fn key_down(key: Key) -> INPUT {
    key_input(key, KEYBD_EVENT_FLAGS(0))
}

pub fn key_input(key: Key, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    let flags = if key.extended { flags | KEYEVENTF_EXTENDEDKEY } else { flags };
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT {
        wVk: VIRTUAL_KEY(key.vk as u16), wScan: key.scan as u16, dwFlags: flags, dwExtraInfo: REPLAY,
        ..Default::default()
    } } }
}

pub fn send(inputs: &[INPUT]) -> u32 {
    unsafe { SendInput(inputs, size_of::<INPUT>() as i32) }
}
