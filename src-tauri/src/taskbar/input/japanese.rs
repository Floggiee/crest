//! Microsoft Japanese IME input modes and keyboard style.

use serde::Serialize;
use serde_json::{json, Value};
use windows::core::{w, GUID, PCWSTR};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::Input::Ime::{IME_CMODE_KATAKANA, IME_CMODE_NATIVE, IME_CMODE_ROMAN};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, SendInput, INPUT, VIRTUAL_KEY,
    VK_CONTROL, VK_IME_OFF, VK_IME_ON, VK_LMENU, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

use super::{active_method, ime_context, ImeContext, InputFeature, Target, IMC_GETCONVERSIONMODE};

pub(super) const FEATURE: InputFeature = InputFeature {
    id: "microsoftJapanese",
    supports,
    read,
    run,
};

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Script {
    Hiragana,
    Alphanumeric,
}

fn supports(target: Target) -> bool {
    // The extra keyboard shortcuts are part of Microsoft's Japanese IME, not of IMM.
    const MICROSOFT_JAPANESE_IME: GUID = GUID::from_u128(0x03b5835f_f03c_411b_9ce2_aa23e1171e36);
    let hkl = unsafe { GetKeyboardLayout(target.thread) };
    hkl.0 as usize as u16 & 0x03ff == 0x11
        && active_method(hkl).is_some_and(|(_, p)| p.clsid == MICROSOFT_JAPANESE_IME)
}

fn registry_dword(path: PCWSTR, name: PCWSTR) -> Option<u32> {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, path, name, RRF_RT_REG_DWORD,
        None, Some((&mut value as *mut u32).cast()), Some(&mut size)) }.is_ok().then_some(value)
}

fn kana_shortcut_enabled() -> bool {
    // Microsoft IME's opt-in for Alt+ImeOn. Leave the user's setting alone.
    registry_dword(w!(r"SOFTWARE\Microsoft\IME\15.0\IMEJP\MSIME"), w!("IsKanaInputToggleKeyEnabled")) == Some(1)
}

fn script(open: Option<bool>, flags: Option<usize>) -> Option<Script> {
    if !open? {
        return Some(Script::Alphanumeric);
    }
    let flags = flags?;
    if flags & IME_CMODE_NATIVE.0 as usize == 0 {
        Some(Script::Alphanumeric)
    } else if flags & IME_CMODE_KATAKANA.0 as usize == 0 {
        Some(Script::Hiragana)
    } else {
        None
    }
}

fn read(target: Target) -> Value {
    let context = ime_context(target);
    let open = context.as_ref().and_then(ImeContext::open);
    let flags = context.as_ref().and_then(|ime| ime.read(IMC_GETCONVERSIONMODE));
    // Microsoft IME stores the keyboard style separately from the writing mode.
    // Read its known values without assuming a default when Windows hasn't stored either.
    let kana = match registry_dword(w!(r"SOFTWARE\AppDataLow\Software\Microsoft\IME\15.0\IMEJP\MSIME"), w!("kanaMd")) {
        Some(1) => Some(true),
        Some(2) => Some(false),
        _ => context.filter(|ime| ime.roman).and(flags).map(|flags| flags & IME_CMODE_ROMAN.0 as usize == 0),
    };
    json!({ "script": script(open, flags), "kana": kana, "kana_shortcut": kana_shortcut_enabled() })
}

fn run(target: Target, action: &str) -> Result<(), String> {
    // These are Windows' dedicated Japanese mode keys. They pass through the foreground editor and the active TSF IME.
    let kana_shortcut = action == "kanaRomaji" && kana_shortcut_enabled();
    let keys = action_keys(action, kana_shortcut).ok_or("unavailable")?;
    if Target::read(unsafe { GetForegroundWindow() }) != Some(target)
        || [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN].into_iter().any(|key| unsafe { GetAsyncKeyState(i32::from(key.0)) } < 0)
    {
        return Err("target".into());
    }
    let inputs = super::super::start::keys(keys);
    if unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) } as usize != inputs.len() {
        return Err("refused".into());
    }
    Ok(())
}

fn action_keys(action: &str, kana_shortcut: bool) -> Option<&'static [VIRTUAL_KEY]> {
    match action {
        "hiragana" => Some(&[VK_IME_ON]),
        "alphanumeric" => Some(&[VK_IME_OFF]),
        "kanaRomaji" if kana_shortcut => Some(&[VK_LMENU, VK_IME_ON]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn japanese_script_and_keyboard_style_use_separate_keys() {
        assert_eq!(action_keys("hiragana", false), Some([VK_IME_ON].as_slice()));
        assert_eq!(action_keys("alphanumeric", true), Some([VK_IME_OFF].as_slice()));
        assert_eq!(action_keys("kanaRomaji", true), Some([VK_LMENU, VK_IME_ON].as_slice()));
        assert_eq!(action_keys("kanaRomaji", false), None);
        assert_eq!(action_keys("unknown", true), None);
    }

    #[test]
    fn japanese_script_reports_the_editor_mode_without_guessing() {
        let native = IME_CMODE_NATIVE.0 as usize;
        let katakana = IME_CMODE_KATAKANA.0 as usize;
        assert_eq!(script(Some(false), Some(native)), Some(Script::Alphanumeric));
        assert_eq!(script(Some(true), Some(0)), Some(Script::Alphanumeric));
        assert_eq!(script(Some(true), Some(native)), Some(Script::Hiragana));
        assert_eq!(script(Some(true), Some(native | katakana)), None);
        assert_eq!(script(Some(true), None), None);
        assert_eq!(script(None, Some(native)), None);
    }
}
