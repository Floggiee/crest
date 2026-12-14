//! A transient global hotkey for the foreground handoff after a captured Win tap.

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, MOD_NOREPEAT};

use crate::win_key::{activation_keys_down, send_activation_key, ACTIVATION_KEY};

pub(super) struct Hotkey {
    window: Option<HWND>,
    pub token: usize,
}

impl Hotkey {
    pub fn register(window: Option<HWND>, token: usize) -> Option<Self> {
        if activation_keys_down() {
            return None;
        }
        unsafe { RegisterHotKey(window, Self::id(token), MOD_NOREPEAT, u32::from(ACTIVATION_KEY.0)) }.ok()?;
        Some(Self { window, token })
    }

    pub fn request(&self) -> bool {
        !activation_keys_down() && (send_activation_key() || super::win_helper::request_activation())
    }

    pub fn id(token: usize) -> i32 {
        // A queued WM_HOTKEY must not activate a later request.
        (token % 0xbfff) as i32 + 1
    }

    pub fn matches(token: usize, id: usize, key: isize) -> bool {
        let expected_key = (ACTIVATION_KEY.0 as isize) << 16;
        id == Self::id(token) as usize && (key & !(MOD_NOREPEAT.0 as isize)) == expected_key
    }
}

impl Drop for Hotkey {
    fn drop(&mut self) {
        let _ = unsafe { UnregisterHotKey(self.window, Self::id(self.token)) };
    }
}
