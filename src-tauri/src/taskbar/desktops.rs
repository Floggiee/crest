//! Windows' virtual desktop pager for Crest's taskbar.
//!
//! Windows has no documented API to enumerate or switch virtual desktops. The pager reads the ordered desktop IDs Explorer stores
//! for the current user, asks the documented IVirtualDesktopManager which desktop the foreground window belongs to, and switches
//! with the same Win+Ctrl+Arrow shortcut Windows provides.

use serde::Serialize;
use windows::core::GUID;
use windows::Win32::Foundation::{HWND, ERROR_SUCCESS};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_BINARY};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CONTROL, VK_LEFT, VK_LWIN, VK_RIGHT,
};
use windows::Win32::UI::Shell::{IVirtualDesktopManager, VirtualDesktopManager};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

const DESKTOPS_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops";

#[derive(Clone, Copy, Debug, Serialize)]
pub struct DesktopPosition {
    current: usize,
    total: usize,
}

fn desktop_ids() -> Vec<[u8; 16]> {
    let mut bytes = [0u8; 16 * 64];
    let mut size = bytes.len() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &windows::core::HSTRING::from(DESKTOPS_KEY),
            windows::core::w!("VirtualDesktopIDs"),
            RRF_RT_REG_BINARY,
            None,
            Some(bytes.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status != ERROR_SUCCESS || size < 16 || size as usize > bytes.len() {
        return vec![[0; 16]];
    }
    bytes[..size as usize].chunks_exact(16).map(|chunk| chunk.try_into().unwrap()).collect()
}

fn guid_bytes(guid: &GUID) -> [u8; 16] {
    unsafe { *(guid as *const GUID).cast::<[u8; 16]>() }
}

fn position() -> DesktopPosition {
    let desktops = desktop_ids();
    let foreground = unsafe { GetForegroundWindow() };
    let target = if super::tasks::is_crest_window(foreground) { super::tasks::last_foreground_window().unwrap_or(foreground) } else { foreground };
    let mut current = 0;
    if target != HWND::default() {
        let manager: Result<IVirtualDesktopManager, _> = unsafe { CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_ALL) };
        if let Ok(manager) = manager {
            let mut id = GUID::zeroed();
            if unsafe { manager.GetWindowDesktopId(target) }.is_ok() {
                if let Some(index) = desktops.iter().position(|candidate| *candidate == guid_bytes(&id)) {
                    current = index;
                }
            }
        }
    }
    DesktopPosition { current, total: desktops.len() }
}

#[tauri::command]
pub fn taskbar_desktops() -> DesktopPosition {
    position()
}

fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() }, ..Default::default() } },
    }
}

fn step(right: bool) -> Result<(), String> {
    let arrow = if right { VK_RIGHT } else { VK_LEFT };
    let events = [key(VK_LWIN, false), key(VK_CONTROL, false), key(arrow, false), key(arrow, true), key(VK_CONTROL, true), key(VK_LWIN, true)];
    let sent = unsafe { SendInput(&events, std::mem::size_of::<INPUT>() as i32) };
    (sent == events.len() as u32).then_some(()).ok_or_else(|| "Windows did not accept the desktop shortcut".to_owned())
}

#[tauri::command]
pub fn taskbar_desktop_step(direction: String) -> Result<DesktopPosition, String> {
    if direction != "next" && direction != "previous" {
        return Err("unknown desktop direction".into());
    }
    let before = position();
    if before.total < 2 { return Ok(before); }
    step(direction == "next")?;
    Ok(DesktopPosition {
        current: if direction == "next" { (before.current + 1).min(before.total - 1) } else { before.current.saturating_sub(1) },
        total: before.total,
    })
}
