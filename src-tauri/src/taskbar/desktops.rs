//! Windows' ordered virtual desktops. The public COM manager can keep our windows on the current
//! desktop. Explorer records the order and current ID and can switch directly to a desktop.

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use windows::core::{w, BOOL, GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, HWND, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::Com::{CoCreateInstance, IServiceProvider, CLSCTX_ALL, CLSCTX_LOCAL_SERVER};
use windows::Win32::System::Registry::{
    RegCloseKey, RegGetValueW, RegNotifyChangeKeyValue, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_NOTIFY,
    REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{CreateEventW, GetCurrentProcessId, SetEvent, WaitForMultipleObjects, WaitForSingleObject};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, SendInput, INPUT, VK_CONTROL, VK_LEFT, VK_LWIN, VK_MENU, VK_RIGHT, VK_RWIN, VK_SHIFT};
use windows::Win32::UI::Shell::Common::IObjectArray;
use windows::Win32::UI::Shell::{IVirtualDesktopManager, VirtualDesktopManager};
use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION};

const EXPLORER: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer");
const DESKTOPS: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops");
static WATCH: Mutex<Option<(isize, JoinHandle<()>)>> = Mutex::new(None);
static SWITCHING: Mutex<()> = Mutex::new(());
static ANIMATE: AtomicBool = AtomicBool::new(true);

pub(super) fn set_animation(on: bool) {
    ANIMATE.store(on, Ordering::Relaxed);
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Desktop {
    id: String,
    name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Desktops {
    items: Vec<Desktop>,
    current: String,
}

fn session_key() -> Option<HSTRING> {
    let mut session = 0;
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) }.ok()?;
    Some(HSTRING::from(format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\SessionInfo\{session}\VirtualDesktops")))
}

fn binary(key: PCWSTR, value: PCWSTR) -> Option<Vec<u8>> {
    let mut size = 0;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, key, value, RRF_RT_REG_BINARY, None, None, Some(&mut size)) }.ok().ok()?;
    if size == 0 || size > 16 * 1024 {
        return None;
    }
    let mut bytes = vec![0; size as usize];
    unsafe { RegGetValueW(HKEY_CURRENT_USER, key, value, RRF_RT_REG_BINARY, None, Some(bytes.as_mut_ptr().cast()), Some(&mut size)) }.ok().ok()?;
    bytes.truncate(size as usize);
    Some(bytes)
}

fn guids(bytes: &[u8]) -> Option<Vec<GUID>> {
    if bytes.is_empty() || bytes.len() % 16 != 0 {
        return None;
    }
    // The GUID's first three fields are stored little-endian. Its final eight bytes stay in wire order.
    let ids: Vec<_> = bytes.chunks_exact(16).map(|bytes| GUID {
        data1: u32::from_le_bytes(bytes[..4].try_into().unwrap()),
        data2: u16::from_le_bytes(bytes[4..6].try_into().unwrap()),
        data3: u16::from_le_bytes(bytes[6..8].try_into().unwrap()),
        data4: bytes[8..16].try_into().unwrap(),
    }).collect();
    ids.iter().enumerate().all(|(i, id)| *id != GUID::zeroed() && !ids[..i].contains(id)).then_some(ids)
}

fn id(guid: &GUID) -> String {
    format!("{guid:?}")
}

fn name(guid: &GUID) -> Option<String> {
    let key = HSTRING::from(format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops\Desktops\{{{}}}", id(guid)));
    let mut buf = [0u16; 256];
    let mut bytes = size_of_val(&buf) as u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, &key, w!("Name"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut bytes)) }.ok().ok()?;
    let name = String::from_utf16_lossy(&buf[..(bytes as usize / 2).saturating_sub(1)]);
    (!name.is_empty()).then_some(name)
}

fn read_ids() -> Option<(Vec<GUID>, GUID)> {
    let session = session_key();
    let session = session.as_ref().map(|path| PCWSTR(path.as_ptr()));
    let ids = guids(&binary(DESKTOPS, w!("VirtualDesktopIDs"))
        .or_else(|| session.and_then(|key| binary(key, w!("VirtualDesktopIDs"))))?)?;
    let current = binary(DESKTOPS, w!("CurrentVirtualDesktop"))
        .or_else(|| session.and_then(|key| binary(key, w!("CurrentVirtualDesktop"))));
    let current = match current {
        Some(bytes) => {
            let found = guids(&bytes)?;
            *found.first().filter(|current| found.len() == 1 && ids.contains(current))?
        }
        // Explorer writes this value on the first desktop switch.
        None => ids[0],
    };
    Some((ids, current))
}

fn snapshot() -> Option<(Desktops, GUID)> {
    let (ids, current) = read_ids()?;
    let items = ids.iter().map(|guid| Desktop { id: id(guid), name: name(guid) }).collect();
    Some((Desktops { items, current: id(&current) }, current))
}

pub(super) fn current_id() -> Option<GUID> {
    read_ids().map(|(_, current)| current)
}

#[tauri::command]
pub fn taskbar_desktops(window: WebviewWindow) -> Result<Option<Desktops>, String> {
    super::bar::from_bar(&window)?;
    Ok(snapshot().map(|(desktops, _)| desktops))
}

fn adjacent_key(ids: &[GUID], current: GUID, target: GUID) -> Option<windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY> {
    let from = ids.iter().position(|id| *id == current)?;
    let to = ids.iter().position(|id| *id == target)?;
    if to == from + 1 { Some(VK_RIGHT) }
    else if from == to + 1 { Some(VK_LEFT) }
    else { None }
}

// Explorer's private COM interfaces change with Windows releases. The common slots below are
// used only with recognized IIDs. See Ciantic/VirtualDesktopAccessor and Windhawk's
// virtual-desktop-helper for the interface layouts and the animated switch on 24H2 and later.
const IMMERSIVE_SHELL: GUID = GUID::from_u128(0xc2f03a33_21f5_47fa_b4bb_156362a2f239);
const DESKTOP_SERVICE: GUID = GUID::from_u128(0xc5e0cdca_7b6e_41b2_9fc4_d93975cc467b);
const WIN10_MANAGER: GUID = GUID::from_u128(0xf31574d6_b682_4cdc_bd56_1827860abec6);
const WIN11_FIRST_MANAGER: GUID = GUID::from_u128(0xb2f925b9_5a0f_4d2e_9f4d_2b1507593c10);
const WIN11_DESKTOP: GUID = GUID::from_u128(0x3f07f4be_b107_441a_af0f_39d82529072c);
const WIN11_MANAGER: GUID = GUID::from_u128(0x53f5ca0b_158f_4124_900c_057158060b27);
const WIN11_OLDER_MANAGER: GUID = GUID::from_u128(0xa3175f2d_239c_4bd2_8aa0_eeba8b0b138e);

struct DesktopApi {
    managers: &'static [GUID],
    desktop: GUID,
    monitor_arg: bool,
    animated: bool,
}

fn desktop_api(build: u32) -> Option<DesktopApi> {
    let (managers, desktop, monitor_arg, animated): (&[GUID], _, _, _) = match build {
        10240..=19045 => (&[WIN10_MANAGER], GUID::from_u128(0xff72ffdd_be7e_43fc_9c03_ad81681e88e4), false, false),
        22000 => (&[WIN11_FIRST_MANAGER], GUID::from_u128(0x536d3495_b208_4cc9_ae26_de8111275bf8), true, false),
        22621 | 22631 => (&[WIN11_MANAGER, WIN11_OLDER_MANAGER], WIN11_DESKTOP, false, false),
        26100..=26999 => (&[WIN11_MANAGER], WIN11_DESKTOP, false, true),
        _ => return None,
    };
    Some(DesktopApi { managers, desktop, monitor_arg, animated })
}

fn animation_enabled() -> bool {
    let mut enabled = BOOL(0);
    unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&mut enabled as *mut BOOL).cast()), Default::default()) }.is_ok()
        && enabled.as_bool()
}

fn service(provider: &IServiceProvider, iid: &GUID) -> Option<IUnknown> {
    let mut out = std::ptr::null_mut();
    unsafe { (provider.vtable().QueryService)(provider.as_raw(), &DESKTOP_SERVICE, iid, &mut out) }.ok().ok()?;
    (!out.is_null()).then(|| unsafe { IUnknown::from_raw(out) })
}

fn manager(api: &DesktopApi) -> Option<IUnknown> {
    let provider: IServiceProvider = unsafe { CoCreateInstance(&IMMERSIVE_SHELL, None, CLSCTX_LOCAL_SERVER) }.ok()?;
    api.managers.iter().find_map(|iid| service(&provider, iid))
}

/// Returns None before a switch can be attempted, so only that case can use a shortcut fallback.
fn switch_direct(target: GUID, animated: bool) -> Option<Result<(), String>> {
    let api = desktop_api(crate::terminal::windows_build())?;
    let manager = manager(&api)?;
    let desktop = desktop_object(&manager, &api, target)?;
    let slot = if api.animated && animated { 22 } else { 9 };
    let raw = manager.as_raw();
    let result = unsafe {
        let address = vtable_slot(&manager, slot);
        if api.monitor_arg {
            let switch: unsafe extern "system" fn(*mut c_void, HMONITOR, *mut c_void) -> HRESULT = std::mem::transmute(address);
            switch(raw, HMONITOR::default(), desktop.as_raw())
        } else {
            let switch: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT = std::mem::transmute(address);
            switch(raw, desktop.as_raw())
        }
    };
    Some(result.ok().map_err(|_| "refused".into()))
}

unsafe fn vtable_slot(object: &IUnknown, index: usize) -> *const c_void {
    unsafe { *(*(object.as_raw() as *const *const *const c_void)).add(index) }
}

fn desktop_object(manager: &IUnknown, api: &DesktopApi, target: GUID) -> Option<IUnknown> {
    let mut array: Option<IObjectArray> = None;
    unsafe {
        let get = vtable_slot(manager, 7);
        let result = if api.monitor_arg {
            let get: unsafe extern "system" fn(*mut c_void, HMONITOR, *mut Option<IObjectArray>) -> HRESULT = std::mem::transmute(get);
            get(manager.as_raw(), HMONITOR::default(), &mut array)
        } else {
            let get: unsafe extern "system" fn(*mut c_void, *mut Option<IObjectArray>) -> HRESULT = std::mem::transmute(get);
            get(manager.as_raw(), &mut array)
        };
        result.ok().ok()?;
        let array = array?;
        for i in 0..array.GetCount().ok()? {
            let mut out = std::ptr::null_mut();
            if (array.vtable().GetAt)(array.as_raw(), i, &api.desktop, &mut out).is_err() || out.is_null() {
                continue;
            }
            let desktop = IUnknown::from_raw(out);
            let mut guid = GUID::zeroed();
            let get_id: unsafe extern "system" fn(*mut c_void, *mut GUID) -> HRESULT = std::mem::transmute(vtable_slot(&desktop, 4));
            if get_id(desktop.as_raw(), &mut guid).is_ok() && guid == target {
                return Some(desktop);
            }
        }
    }
    None
}

fn switch_to(target: String) -> Result<(), String> {
    let _guard = SWITCHING.try_lock().map_err(|_| "busy")?;
    let (ids, current) = read_ids().ok_or("unavailable")?;
    let target = *ids.iter().find(|guid| id(guid) == target).ok_or("missing")?;
    if target == current {
        return Ok(());
    }
    let animated = ANIMATE.load(Ordering::Relaxed);
    let system_animates = animation_enabled();
    if let Some(result) = crate::launcher::on_sta(move || switch_direct(target, animated && system_animates)).flatten() {
        result?;
    } else {
        if !animated && system_animates {
            return Err("unavailable".into());
        }
        let (latest, active) = read_ids().ok_or("unavailable")?;
        if active == target {
            return Ok(());
        }
        if active != current {
            return Err("changed".into());
        }
        let direction = adjacent_key(&latest, active, target).ok_or("unavailable")?;
        // Never release a modifier physically held by the user.
        if [VK_LWIN, VK_RWIN, VK_CONTROL, VK_MENU, VK_SHIFT].iter().any(|key| unsafe { GetAsyncKeyState(i32::from(key.0)) } < 0) {
            return Err("busy".into());
        }
        let keys = super::start::keys(&[VK_LWIN, VK_CONTROL, direction]);
        if unsafe { SendInput(&keys, size_of::<INPUT>() as i32) } as usize != keys.len() {
            return Err("refused".into());
        }
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if let Some((ids, active)) = read_ids() {
            if active == target {
                return Ok(());
            }
            if !ids.contains(&target) || active != current {
                return Err("changed".into());
            }
        }
        thread::sleep(Duration::from_millis(32));
    }
    Err("refused".into())
}

/// Windows can foreground a window on another desktop by itself. Use the same
/// animated switch as the widget first, on builds with that COM entry point.
pub(super) fn animate_to_window(hwnd: HWND) {
    if !ANIMATE.load(Ordering::Relaxed) || !animation_enabled()
        || !desktop_api(crate::terminal::windows_build()).is_some_and(|api| api.animated)
    {
        return;
    }
    let hwnd = hwnd.0 as isize;
    let target = crate::launcher::on_sta(move || {
        let manager: IVirtualDesktopManager = unsafe { CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_ALL) }.ok()?;
        let hwnd = HWND(hwnd as _);
        if unsafe { manager.IsWindowOnCurrentVirtualDesktop(hwnd) }.ok()?.as_bool() {
            return None;
        }
        unsafe { manager.GetWindowDesktopId(hwnd) }.ok()
    }).flatten();
    if let Some(target) = target {
        let _ = switch_to(id(&target));
    }
}

#[tauri::command]
pub async fn taskbar_switch_desktop(window: WebviewWindow, id: String) -> Result<(), String> {
    super::bar::from_bar(&window)?;
    tauri::async_runtime::spawn_blocking(move || switch_to(id)).await.map_err(|_| "failed")?
}

pub(super) fn watch(app: &AppHandle) {
    let mut slot = WATCH.lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_some() {
        return;
    }
    let Ok(stop) = (unsafe { CreateEventW(None, true, false, None) }) else { return };
    let app = app.clone();
    let stop = stop.0 as isize;
    *slot = Some((stop, thread::spawn(move || run(app, HANDLE(stop as _)))));
}

pub(super) fn unwatch() {
    let Some((stop, handle)) = WATCH.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
    let stop = HANDLE(stop as _);
    let _ = unsafe { SetEvent(stop) };
    let _ = handle.join();
    let _ = unsafe { CloseHandle(stop) };
}

fn run(app: AppHandle, stop: HANDLE) {
    let Ok(changed) = (unsafe { CreateEventW(None, false, false, None) }) else { return };
    let mut previous = None;
    let session = session_key();
    let session = session.as_ref().map(|path| PCWSTR(path.as_ptr()));
    let mut key = HKEY::default();
    while unsafe { WaitForSingleObject(stop, 0) } == WAIT_TIMEOUT {
        // Watch both desktop locations. When Explorer has yet to create them or recreates them,
        // watch its parent key and refresh again after a short wait.
        let paths = [Some(DESKTOPS), session];
        let mut keys = Vec::new();
        for path in paths.into_iter().flatten() {
            if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path, None, KEY_NOTIFY, &mut key) } == ERROR_SUCCESS {
                keys.push((key, true));
            }
        }
        if keys.len() < paths.into_iter().flatten().count()
            && unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, EXPLORER, None, KEY_NOTIFY, &mut key) } == ERROR_SUCCESS
        {
            keys.push((key, false));
        }
        let armed = keys.iter().fold(false, |armed, &(key, subtree)| {
            let result = unsafe { RegNotifyChangeKeyValue(key, subtree, REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET, Some(changed), true) };
            armed || result == ERROR_SUCCESS
        });
        if let Some((state, current)) = snapshot() {
            if previous.as_ref() != Some(&state) {
                if previous.as_ref().is_none_or(|old: &Desktops| old.current != state.current) {
                    let handle = app.clone();
                    let _ = app.run_on_main_thread(move || follow(&handle, current));
                    super::relist();
                }
                for (label, _) in super::screens::all() {
                    let _ = app.emit_to(label.as_str(), "taskbar://desktops", &state);
                }
                previous = Some(state);
            }
        }
        let wake = if armed { unsafe { WaitForMultipleObjects(&[stop, changed], false, 750) } }
            else { unsafe { WaitForSingleObject(stop, 750) } };
        for (key, _) in keys {
            let _ = unsafe { RegCloseKey(key) };
        }
        if wake == WAIT_OBJECT_0 {
            break;
        }
        // Closing the watched keys also signals the shared event.
        let _ = unsafe { WaitForSingleObject(changed, 0) };
    }
    let _ = unsafe { CloseHandle(changed) };
}

fn follow(app: &AppHandle, current: GUID) {
    if read_ids().is_none_or(|(_, latest)| latest != current) {
        return;
    }
    super::summon::desktop_changed(app, current);
    let Ok(manager): windows::core::Result<IVirtualDesktopManager> = (unsafe { CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_ALL) }) else { return };
    for (label, window) in app.webview_windows() {
        if label == "notch" || super::bar::is_bar_label(&label) {
            if let Ok(hwnd) = window.hwnd() {
                let hwnd = HWND(hwnd.0);
                if unsafe { manager.IsWindowOnCurrentVirtualDesktop(hwnd) }.is_ok_and(|on| !on.as_bool()) {
                    let _ = unsafe { manager.MoveWindowToDesktop(hwnd, &current) };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_ids_keep_the_registry_guid_field_order() {
        let bytes = [0x33, 0x22, 0x11, 0x00, 0x55, 0x44, 0x77, 0x66, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff];
        assert_eq!(guids(&bytes), Some(vec![GUID::from_u128(0x00112233_4455_6677_8899_aabbccddeeff)]));
        assert_eq!(guids(&bytes[..15]), None);
        assert_eq!(guids(&bytes.repeat(2)), None);
    }

    #[test]
    fn shortcut_fallback_uses_at_most_one_adjacent_switch() {
        let [a, b, c] = [1, 2, 3].map(GUID::from_u128);
        assert_eq!(adjacent_key(&[a, b, c], a, c), None);
        assert_eq!(adjacent_key(&[a, c, b], a, c), Some(VK_RIGHT));
        assert_eq!(adjacent_key(&[a, b, c], c, b), Some(VK_LEFT));
        assert_eq!(adjacent_key(&[a, b], a, c), None);
        assert!(desktop_api(26300).unwrap().animated);
        assert!(desktop_api(27000).is_none());
    }

    #[test]
    #[ignore = "queries the local Explorer session"]
    fn explorer_resolves_the_current_desktop_by_id() {
        let (_, current) = read_ids().expect("Explorer desktop IDs");
        let build = crate::terminal::windows_build();
        let api = desktop_api(build).expect("known Explorer interface");
        let found = crate::launcher::on_sta(move || {
            let manager = manager(&api).expect("Explorer desktop service");
            desktop_object(&manager, &api, current).is_some()
        });
        assert_eq!(found, Some(true), "Windows build {build}");
    }
}
