//! The bar's input language (Windows only): the keyboard layout of the window in front, as Windows' indicator by the tray
//! writes it, with the input method's name from Windows' text services (TSF). Read again when the front changes and on the
//! shell hook's `HSHELL_LANGUAGE` (tasks.rs). Some shell notifications precede the actual change, so the taskbar thread also
//! samples the foreground layout while the indicator is in use.

use std::cell::RefCell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter, WebviewWindow};
use windows::core::{implement, w, BOOL, GUID, HSTRING, Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_SUCCESS, HWND, LPARAM, WPARAM};
use windows::Win32::Globalization::{GetLocaleInfoEx, LCIDToLocaleName, LOCALE_SISO3166CTRYNAME, LOCALE_SISO639LANGNAME2, LOCALE_SLOCALIZEDDISPLAYNAME};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Registry::{RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, RRF_RT_REG_MULTI_SZ, RRF_RT_REG_SZ};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Input::Ime::{ImmGetDefaultIMEWnd, ImmGetProperty, ImmIsIME, IME_CMODE_ROMAN};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardLayout, GetKeyboardLayoutList, HKL};
use windows::Win32::UI::Shell::SHLoadIndirectString;
use windows::Win32::UI::TextServices::{
    CLSID_TF_InputProcessorProfiles, CLSID_TF_ThreadMgr, ITfInputProcessorProfileActivationSink, ITfInputProcessorProfileActivationSink_Impl,
    ITfInputProcessorProfileMgr, ITfInputProcessorProfiles, ITfSource, ITfThreadMgr, GUID_TFCAT_TIP_KEYBOARD, TF_INPUTPROCESSORPROFILE,
    TF_IPP_FLAG_ENABLED, TF_IPP_FLAG_SUBSTITUTEDBYINPUTPROCESSOR, TF_IPPMF_DONTCARECURRENTINPUTLANGUAGE, TF_IPPMF_FORSESSION,
    TF_PROFILETYPE_INPUTPROCESSOR, TF_PROFILETYPE_KEYBOARDLAYOUT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, IsWindow, PostMessageW, SendMessageTimeoutW, SetForegroundWindow, SystemParametersInfoW,
    GA_ROOT, GUITHREADINFO, SMTO_ABORTIFHUNG, SPI_GETTHREADLOCALINPUTSETTINGS, WM_IME_CONTROL, WM_INPUTLANGCHANGEREQUEST,
};

use super::bar;

mod japanese;

/// "ITA" over "IT", and the input method's name where it is more than a keyboard layout: Microsoft Pinyin, WeChat Input, Rime
/// and Sogou all share one zh-CN layout (#99).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct InputLang {
    id: String,
    lang: String,
    region: String,
    method: Option<String>,
    variant: Option<String>,
}

/// The last one the bar has: sent by `changed`, or read by the page itself (`taskbar_input`).
static LAST: Mutex<Option<InputLang>> = Mutex::new(None);
static TARGET: Mutex<Option<Target>> = Mutex::new(None);
static MENU: Mutex<Option<Menu>> = Mutex::new(None);
static TOKEN: AtomicU64 = AtomicU64::new(0);
const LAYOUTS: &str = r"SYSTEM\CurrentControlSet\Control\Keyboard Layouts";
const USER_LANGUAGES: &str = r"Control Panel\International\User Profile";

struct Menu {
    token: u64,
    target: Target,
    bar: isize,
    label: String,
    down: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Target {
    hwnd: isize,
    thread: u32,
    pid: u32,
}

impl Target {
    fn read(hwnd: HWND) -> Option<Self> {
        let mut pid = 0;
        let thread = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        (thread != 0).then_some(Self { hwnd: hwnd.0 as isize, thread, pid })
    }

    fn window(self) -> HWND {
        HWND(self.hwnd as _)
    }

    fn valid(self) -> bool {
        unsafe { IsWindow(Some(self.window())) }.as_bool() && Self::read(self.window()) == Some(self)
    }
}

fn foreground() -> Option<Target> {
    let hwnd = unsafe { GetForegroundWindow() };
    let mut last = TARGET.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(target) = Target::read(hwnd).filter(|target| target.pid != unsafe { GetCurrentProcessId() } && !crate::display::switcher(hwnd)) {
        *last = Some(target);
    }
    last.filter(|target| target.valid())
}

pub(super) fn cycle_picker(app: &AppHandle, step: i32) {
    if !bar::ready() {
        return;
    }
    let foreground = unsafe { GetForegroundWindow() };
    let bars: Vec<_> = super::screens::all().into_iter()
        .map(|(label, hwnd)| (label, super::tasks::monitor_of(HWND(hwnd as _)))).collect();
    let Some(label) = super::keys::target(super::tasks::monitor_of(foreground), &bars) else { return };
    if !bar::shown(&label) {
        super::summon::trigger(app, false);
    }
    let _ = app.emit_to(label.as_str(), "taskbar://input-cycle", step);
}

fn layout_id(hkl: HKL) -> String {
    format!("{:08X}", hkl.0 as usize as u32)
}

fn profile_id(p: &TF_INPUTPROCESSORPROFILE) -> String {
    if p.dwProfileType == TF_PROFILETYPE_INPUTPROCESSOR {
        format!("{:04X}:{:?}:{:?}", p.langid, p.clsid, p.guidProfile)
    } else {
        layout_id(p.hkl)
    }
}

/// The parts as the indicator writes them: upper case, without spaces around.
fn label(iso639_3: &str, iso3166: &str) -> InputLang {
    InputLang { id: String::new(), lang: iso639_3.trim().to_uppercase(), region: iso3166.trim().to_uppercase(), method: None, variant: None }
}

/// One field of locale `name` (NUL ended); empty when Windows has none.
fn info(name: &[u16], kind: u32) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetLocaleInfoEx(PCWSTR(name.as_ptr()), kind, Some(&mut buf)) };
    String::from_utf16_lossy(&buf[..(n.max(1) as usize - 1).min(buf.len())])
}

/// Whether Windows shows its indicator: with more than one keyboard layout, or with a Chinese, Japanese or Korean one, whose
/// input methods all share one layout (Microsoft Pinyin, WeChat and the rest are one zh-CN layout, #99).
fn shown(layouts: i32, langid: u32) -> bool {
    // The primary language: LANG_CHINESE, LANG_JAPANESE, LANG_KOREAN.
    layouts >= 2 || (layouts == 1 && matches!(langid & 0x3ff, 0x04 | 0x11 | 0x12))
}

/// Whether TSF's active profile names the input method of the window in front: an input processor, not a keyboard layout, of the
/// same language. TSF answers for the thread that asks, which follows the user's choice unless each app window keeps its own.
fn names_front(kind: u32, profile_lang: u16, front_lang: u32) -> bool {
    kind == TF_PROFILETYPE_INPUTPROCESSOR && u32::from(profile_lang) == front_lang
}

/// The active input method's name as Windows' switcher lists it ("Microsoft Pinyin", "微信输入法"); None for a plain keyboard
/// layout, or another language than `front_lang`. The thread needs COM, which the hook thread and the main thread have.
fn manager() -> Option<ITfInputProcessorProfileMgr> {
    unsafe { CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER) }.ok()
}

fn description(mgr: &ITfInputProcessorProfileMgr, p: &TF_INPUTPROCESSORPROFILE) -> Option<String> {
    let name = mgr.cast::<ITfInputProcessorProfiles>().ok()
        .and_then(|profiles| unsafe { profiles.GetLanguageProfileDescription(&p.clsid, p.langid, &p.guidProfile) }.ok())
        .map(|name| name.to_string().trim().to_owned()).filter(|name| !name.is_empty());
    name.or_else(|| {
        let key = HSTRING::from(format!(r"SOFTWARE\Microsoft\CTF\TIP\{{{:?}}}\LanguageProfile\0x{:08x}\{{{:?}}}", p.clsid, p.langid, p.guidProfile));
        registry_string(HKEY_LOCAL_MACHINE, &key, &HSTRING::from("Description")).map(|name| localized_name(&name).unwrap_or(name))
    })
}

fn active_method(hkl: HKL) -> Option<(ITfInputProcessorProfileMgr, TF_INPUTPROCESSORPROFILE)> {
    let mgr = manager()?;
    let lang = hkl.0 as usize as u16;
    let mut active = TF_INPUTPROCESSORPROFILE::default();
    let matches = unsafe { mgr.GetActiveProfile(&GUID_TFCAT_TIP_KEYBOARD, &mut active) }.is_ok()
        && names_front(active.dwProfileType, active.langid, u32::from(lang));
    if matches && active.hklSubstitute == hkl {
        return Some((mgr, active));
    }

    let catalog = catalog(&mgr);
    if !catalog.is_ime_layout(hkl) {
        return None;
    }
    if matches {
        return Some((mgr, active));
    }
    let mut methods = catalog.profiles.into_iter().filter(|p| enabled_method(p) && p.langid == lang);
    let only = methods.next()?;
    methods.next().is_none().then_some((mgr, only))
}

fn locale(langid: u32) -> Option<[u16; 85]> {
    let mut name = [0u16; 85];
    (unsafe { LCIDToLocaleName(langid, Some(&mut name), 0) } != 0).then_some(name)
}

#[tauri::command]
pub fn taskbar_input() -> Option<InputLang> {
    LAST.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn active_id(hkl: HKL) -> String {
    active_method(hkl).map_or_else(|| layout_id(hkl), |(_, p)| profile_id(&p))
}

#[derive(Default)]
struct Watch {
    layout: Option<(u32, i32)>,
    ticks: u8,
}

thread_local! {
    static WATCH: RefCell<Watch> = RefCell::default();
}

pub(super) fn tick(app: &AppHandle) {
    if bar::shown(bar::LABEL) {
        refresh(app, false);
    }
}

pub(crate) fn menu_pointer(app: &AppHandle) -> bool {
    let mut slot = MENU.lock().unwrap_or_else(|e| e.into_inner());
    let Some(menu) = slot.as_mut() else { return false };
    let down = crate::hit_test::button_down();
    let pressed = down && !menu.down;
    menu.down = down;
    if pressed && !crate::hit_test::under_pointer().is_some_and(|(wnd, _)| unsafe { GetAncestor(HWND(wnd as _), GA_ROOT) }.0 as isize == menu.bar) {
        let menu = slot.take().unwrap();
        drop(slot);
        let _ = app.emit_to(menu.label.as_str(), "taskbar://input-outside", menu.token);
        return false;
    }
    true
}

pub(super) fn changed(app: &AppHandle) {
    refresh(app, true);
}

fn refresh(app: &AppHandle, force: bool) {
    let hkl = unsafe { GetKeyboardLayout(foreground().map_or(0, |target| target.thread)) };
    let raw = hkl.0 as usize as u32;
    let langid = raw & 0xffff;
    let count = unsafe { GetKeyboardLayoutList(None) };
    // Same-HKL IMEs are refreshed on the TSF callback, with a slower check in case the change was on a different thread.
    let refresh = WATCH.with_borrow_mut(|watch| {
        watch.ticks = (watch.ticks + 1) % 4;
        let before = watch.layout.replace((raw, count));
        force || before != watch.layout || (watch.ticks == 0 && matches!(langid & 0x3ff, 0x04 | 0x11 | 0x12))
    });
    if !refresh {
        return;
    }
    let now = shown(count, langid).then(|| locale(langid)).flatten().and_then(|name| {
        let mut lang = label(&info(&name, LOCALE_SISO639LANGNAME2), &info(&name, LOCALE_SISO3166CTRYNAME));
        let method = active_method(hkl);
        lang.id = method.as_ref().map_or_else(|| layout_id(hkl), |(_, p)| profile_id(p));
        lang.method = method.and_then(|(mgr, p)| description(&mgr, &p));
        if lang.method.is_none() && raw_layouts().into_iter().filter(|layout| layout.0 as usize as u32 & 0xffff == langid).count() > 1 {
            lang.variant = layout_name(hkl);
        }
        (!lang.lang.is_empty()).then_some(lang)
    });
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last != now {
        *last = now.clone();
        let _ = app.emit_to(bar::LABEL, "taskbar://input", now);
    }
}

#[implement(ITfInputProcessorProfileActivationSink)]
struct Sink(isize);

impl ITfInputProcessorProfileActivationSink_Impl for Sink_Impl {
    fn OnActivated(&self, _: u32, _: u16, _: *const GUID, _: *const GUID, _: *const GUID, _: HKL, _: u32) -> windows::core::Result<()> {
        let _ = unsafe { PostMessageW(Some(HWND(self.0 as _)), super::INPUT_CHANGED, WPARAM(0), LPARAM(0)) };
        Ok(())
    }
}

pub(super) struct ProfileWatch(ITfThreadMgr, ITfSource, u32);

impl Drop for ProfileWatch {
    fn drop(&mut self) {
        unsafe {
            let _ = self.1.UnadviseSink(self.2);
            let _ = self.0.Deactivate();
        }
    }
}

pub(super) fn watch_profiles(window: HWND) -> Option<ProfileWatch> {
    unsafe {
        let manager: ITfThreadMgr = CoCreateInstance(&CLSID_TF_ThreadMgr, None, CLSCTX_INPROC_SERVER).ok()?;
        let source: ITfSource = manager.cast().ok()?;
        manager.Activate().ok()?;
        let sink: ITfInputProcessorProfileActivationSink = Sink(window.0 as isize).into();
        match source.AdviseSink(&ITfInputProcessorProfileActivationSink::IID, &sink) {
            Ok(cookie) => Some(ProfileWatch(manager, source, cookie)),
            Err(_) => {
                let _ = manager.Deactivate();
                None
            }
        }
    }
}

fn raw_layouts() -> Vec<HKL> {
    let mut layouts = vec![HKL::default(); unsafe { GetKeyboardLayoutList(None) }.max(0) as usize];
    let found = unsafe { GetKeyboardLayoutList(Some(&mut layouts)) }.max(0) as usize;
    layouts.truncate(found);
    layouts
}

fn registered_profiles(manager: &ITfInputProcessorProfileMgr) -> Vec<TF_INPUTPROCESSORPROFILE> {
    let mut profiles = Vec::new();
    if let Ok(list) = unsafe { manager.EnumProfiles(0) } {
        let mut found = 0;
        let mut buffer = [TF_INPUTPROCESSORPROFILE::default(); 1];
        while unsafe { list.Next(&mut buffer, &mut found) }.is_ok() && found == 1 {
            profiles.push(buffer[0]);
        }
    }
    profiles
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConfiguredInput {
    Keyboard(u32),
    Method(GUID, GUID),
}

fn configured_input(value: &str) -> Option<(u16, ConfiguredInput)> {
    let (language, input) = value.split_once(':')?;
    let lang = u16::from_str_radix(language, 16).ok()?;
    if let Some(method) = input.strip_prefix('{').and_then(|input| input.strip_suffix('}')) {
        let (class, profile) = method.split_once("}{")?;
        Some((lang, ConfiguredInput::Method(GUID::try_from(class).ok()?, GUID::try_from(profile).ok()?)))
    } else {
        Some((lang, ConfiguredInput::Keyboard(u32::from_str_radix(input, 16).ok()?)))
    }
}

fn configured_inputs() -> Vec<(u16, ConfiguredInput)> {
    let languages = HSTRING::from(USER_LANGUAGES);
    let mut buf = [0u16; 2048];
    let mut size = size_of_val(&buf) as u32;
    if unsafe { RegGetValueW(HKEY_CURRENT_USER, &languages, w!("Languages"), RRF_RT_REG_MULTI_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut size)) }.is_err() {
        return Vec::new();
    }
    let mut inputs = Vec::new();
    for language in buf[..size as usize / 2].split(|&word| word == 0).filter(|tag| !tag.is_empty()) {
        let path = HSTRING::from(format!(r"{USER_LANGUAGES}\{}", String::from_utf16_lossy(language)));
        let mut key = HKEY::default();
        if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &path, None, KEY_QUERY_VALUE, &mut key) }.is_err() {
            continue;
        }
        for index in 0.. {
            let mut value = [0u16; 256];
            let mut len = value.len() as u32;
            if unsafe { RegEnumValueW(key, index, Some(PWSTR(value.as_mut_ptr())), &mut len, None, None, None, None) }.is_err() {
                break;
            }
            if let Some(input) = configured_input(&String::from_utf16_lossy(&value[..len as usize])) {
                inputs.push(input);
            }
        }
        let _ = unsafe { RegCloseKey(key) };
    }
    inputs
}

#[derive(Default)]
struct Catalog {
    profiles: Vec<TF_INPUTPROCESSORPROFILE>,
    configured: Vec<(u16, ConfiguredInput)>,
}

impl Catalog {
    fn is_ime_layout(&self, hkl: HKL) -> bool {
        let lang = hkl.0 as usize as u16;
        if !self.profiles.iter().any(|p| enabled_method(p) && p.langid == lang) {
            return false;
        }
        let mut configured = self.configured.iter().filter(|(id, _)| *id == lang).peekable();
        let explicit = configured.peek().is_some().then(|| configured.any(|(_, input)| {
            matches!(input, ConfiguredInput::Keyboard(klid) if layout_klid(hkl) == Some(*klid))
        }));
        ime_layout(hkl, &self.profiles, unsafe { ImmIsIME(hkl) }.as_bool(), explicit)
    }
}

fn catalog(manager: &ITfInputProcessorProfileMgr) -> Catalog {
    let configured = configured_inputs();
    let mut profiles = registered_profiles(manager);
    // The user's Windows language list supplies enabled profiles even before TSF has loaded
    // them on Crest's thread. Resolve each configured service by its IDs.
    for &(langid, setting) in &configured {
        let ConfiguredInput::Method(clsid, guid_profile) = setting else { continue };
        if let Some(profile) = profiles.iter_mut().find(|p| p.langid == langid && p.clsid == clsid && p.guidProfile == guid_profile) {
            profile.dwFlags |= TF_IPP_FLAG_ENABLED;
            profile.catid = GUID_TFCAT_TIP_KEYBOARD;
            continue;
        }
        let mut profile = TF_INPUTPROCESSORPROFILE::default();
        if unsafe { manager.GetProfile(TF_PROFILETYPE_INPUTPROCESSOR, langid, &clsid, &guid_profile, HKL::default(), &mut profile) }.is_err()
            || profile.dwProfileType != TF_PROFILETYPE_INPUTPROCESSOR
        {
            profile = TF_INPUTPROCESSORPROFILE { langid, clsid, guidProfile: guid_profile, catid: GUID_TFCAT_TIP_KEYBOARD,
                dwProfileType: TF_PROFILETYPE_INPUTPROCESSOR, ..Default::default() };
        }
        profile.dwFlags |= TF_IPP_FLAG_ENABLED;
        profile.catid = GUID_TFCAT_TIP_KEYBOARD;
        profiles.push(profile);
    }
    Catalog { profiles, configured }
}

fn enabled_method(p: &TF_INPUTPROCESSORPROFILE) -> bool {
    p.dwProfileType == TF_PROFILETYPE_INPUTPROCESSOR && p.catid == GUID_TFCAT_TIP_KEYBOARD && p.dwFlags & TF_IPP_FLAG_ENABLED != 0
}

fn ime_layout(hkl: HKL, registered: &[TF_INPUTPROCESSORPROFILE], legacy_ime: bool, explicit_keyboard: Option<bool>) -> bool {
    let lang = hkl.0 as usize as u16;
    let mut methods = registered.iter().filter(|p| enabled_method(p) && p.langid == lang).peekable();
    if methods.peek().is_none() {
        return false;
    }
    if legacy_ime || methods.any(|p| p.hklSubstitute == hkl) {
        return true;
    }
    if let Some(explicit) = explicit_keyboard {
        return !explicit;
    }
    // A loaded handle may be a compatibility layout for the IME. Keep an independently
    // enabled keyboard even when a text service uses the same language.
    !registered.iter().any(|p| p.dwProfileType == TF_PROFILETYPE_KEYBOARDLAYOUT && p.hkl == hkl
        && p.dwFlags & TF_IPP_FLAG_ENABLED != 0 && p.dwFlags & TF_IPP_FLAG_SUBSTITUTEDBYINPUTPROCESSOR == 0)
}

fn keyboard_profiles() -> Vec<TF_INPUTPROCESSORPROFILE> {
    let catalog = manager().map_or_else(Catalog::default, |mgr| catalog(&mgr));
    let mut choices: Vec<_> = raw_layouts().into_iter()
        .filter(|&hkl| !catalog.is_ime_layout(hkl))
        .map(|hkl| TF_INPUTPROCESSORPROFILE {
            hkl, langid: hkl.0 as usize as u16, dwProfileType: TF_PROFILETYPE_KEYBOARDLAYOUT, ..Default::default()
        }).collect();
    for profile in catalog.profiles.into_iter().filter(enabled_method) {
        if !choices.iter().any(|p| profile_id(p) == profile_id(&profile)) {
            choices.push(profile);
        }
    }
    choices
}

fn registry_string(root: HKEY, key: &HSTRING, value: &HSTRING) -> Option<String> {
    let mut buf = [0u16; 256];
    let mut size = size_of_val(&buf) as u32;
    unsafe { RegGetValueW(root, key, value, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut size)) }.ok().ok()?;
    Some(String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)]))
}

fn layout_klid(hkl: HKL) -> Option<u32> {
    let raw = hkl.0 as usize as u32;
    let device = raw >> 16;
    if device & 0xf000 == 0xf000 { alternate_layout(device & 0x0fff) } else { Some(device) }
}

fn layout_name(hkl: HKL) -> Option<String> {
    let klid = layout_klid(hkl)?;
    let key = HSTRING::from(format!(r"{LAYOUTS}\{klid:08X}"));
    registry_string(HKEY_LOCAL_MACHINE, &key, &HSTRING::from("Layout Display Name")).and_then(|source| localized_name(&source))
        .or_else(|| registry_string(HKEY_LOCAL_MACHINE, &key, &HSTRING::from("Layout Text")))
}

fn localized_name(source: &str) -> Option<String> {
    let mut localized = [0u16; 256];
    unsafe { SHLoadIndirectString(&HSTRING::from(source), &mut localized, None) }.ok()?;
    let len = localized.iter().position(|&n| n == 0).unwrap_or(localized.len());
    (len > 0).then(|| String::from_utf16_lossy(&localized[..len]))
}

/// Windows puts the installed layout's short Layout Id (not the language ID) in alternate HKLs.
fn alternate_layout(layout: u32) -> Option<u32> {
    let mut root = HKEY::default();
    unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, &HSTRING::from(LAYOUTS), None, KEY_ENUMERATE_SUB_KEYS, &mut root) }.ok().ok()?;
    let found = (0..).map_while(|index| {
        let mut buf = [0u16; 32];
        let mut len = buf.len() as u32;
        (unsafe { RegEnumKeyExW(root, index, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None) } == ERROR_SUCCESS)
            .then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }).find(|klid| {
        registry_string(HKEY_LOCAL_MACHINE, &HSTRING::from(format!(r"{LAYOUTS}\{klid}")), &HSTRING::from("Layout Id"))
            .and_then(|id| u32::from_str_radix(id.trim(), 16).ok()) == Some(layout)
    });
    let _ = unsafe { RegCloseKey(root) };
    u32::from_str_radix(&found?, 16).ok()
}

#[derive(Serialize)]
pub struct InputOption {
    id: String,
    language: String,
    name: String,
}

#[derive(Serialize)]
pub struct InputOptions {
    token: u64,
    current: String,
    choices: Vec<InputOption>,
    mode: Option<ImeMode>,
    feature: Option<InputFeatureState>,
}

#[derive(Serialize)]
struct InputFeatureState {
    id: &'static str,
    state: Value,
}

struct InputFeature {
    id: &'static str,
    supports: fn(Target) -> bool,
    read: fn(Target) -> Value,
    run: fn(Target, &str) -> Result<(), String>,
}

// The first provider for the target owns its mode controls. The webview
// registers the matching controls by id in inputMethods/index.ts.
static INPUT_FEATURES: &[InputFeature] = &[japanese::FEATURE];

fn input_feature(target: Target) -> Option<&'static InputFeature> {
    INPUT_FEATURES.iter().find(|feature| (feature.supports)(target))
}

// Status commands for the app's default IME window. An IME may implement only a subset.
const IMC_GETCONVERSIONMODE: usize = 0x0001;
const IMC_SETCONVERSIONMODE: usize = 0x0002;
const IMC_GETOPENSTATUS: usize = 0x0005;
const IMC_SETOPENSTATUS: usize = 0x0006;
const IGP_CONVERSION: u32 = 0x0008;

#[derive(Serialize)]
struct ImeMode {
    open: Option<bool>,
    roman: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ImeSetting {
    Open,
    Roman,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum InputModeChange {
    Standard { setting: ImeSetting, on: bool },
    Feature { id: String, action: String },
}

struct ImeContext {
    window: HWND,
    roman: bool,
}

impl ImeContext {
    fn read(&self, command: usize) -> Option<usize> {
        let mut result = 0;
        let delivered = unsafe { SendMessageTimeoutW(self.window, WM_IME_CONTROL, WPARAM(command), LPARAM(0), SMTO_ABORTIFHUNG, 50, Some(&mut result)) };
        (delivered.0 != 0).then_some(result)
    }

    fn open(&self) -> Option<bool> {
        match self.read(IMC_GETOPENSTATUS)? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    fn mode(&self) -> Option<ImeMode> {
        let roman = self.roman.then(|| self.read(IMC_GETCONVERSIONMODE)).flatten()
            .map(|flags| flags & IME_CMODE_ROMAN.0 as usize != 0);
        Some(ImeMode { open: Some(self.open()?), roman })
    }

    fn change(&self, setting: &ImeSetting, on: bool) -> Result<(), String> {
        let (command, value) = match setting {
            ImeSetting::Open => (IMC_SETOPENSTATUS, isize::from(on)),
            ImeSetting::Roman if self.roman => {
                let before = self.read(IMC_GETCONVERSIONMODE).ok_or("unavailable")?;
                let bit = IME_CMODE_ROMAN.0 as usize;
                let after = if on { before | bit } else { before & !bit };
                (IMC_SETCONVERSIONMODE, after as isize)
            }
            _ => return Err("unavailable".into()),
        };
        // Let the target's own message loop apply the change.
        unsafe { PostMessageW(Some(self.window), WM_IME_CONTROL, WPARAM(command), LPARAM(value)) }
            .map_err(|_| "refused".into())
    }
}

fn ime_context(target: Target) -> Option<ImeContext> {
    if !target.valid() {
        return None;
    }
    let hkl = unsafe { GetKeyboardLayout(target.thread) };
    if !unsafe { ImmIsIME(hkl) }.as_bool() && active_method(hkl).is_none() {
        return None;
    }
    let window = unsafe { ImmGetDefaultIMEWnd(focused_control(target)) };
    let roman = unsafe { ImmGetProperty(hkl, IGP_CONVERSION) } & IME_CMODE_ROMAN.0 != 0;
    (!window.0.is_null()).then_some(ImeContext { window, roman })
}

#[tauri::command]
pub async fn taskbar_input_options(window: WebviewWindow) -> Result<InputOptions, String> {
    bar::from_bar(&window)?;
    let target = foreground().ok_or("target")?;
    let token = TOKEN.fetch_add(1, Ordering::Relaxed) + 1;
    let bar = window.hwnd().map_err(|_| "target")?.0 as isize;
    *MENU.lock().unwrap_or_else(|e| e.into_inner()) = Some(Menu { token, target, bar, label: window.label().to_owned(), down: crate::hit_test::button_down() });
    let options = tauri::async_runtime::spawn_blocking(move || crate::launcher::on_sta(move || {
        let mgr = manager();
        let choices = keyboard_profiles().into_iter().map(|p| {
            let id = profile_id(&p);
            let language = locale(p.langid.into()).map_or_else(String::new, |name| info(&name, LOCALE_SLOCALIZEDDISPLAYNAME));
            let name = if p.dwProfileType == TF_PROFILETYPE_INPUTPROCESSOR {
                mgr.as_ref().and_then(|mgr| description(mgr, &p))
            } else {
                layout_name(p.hkl)
            }.unwrap_or_else(|| id.clone());
            InputOption { id, language, name }
        }).collect();
        let feature = input_feature(target).map(|feature| InputFeatureState { id: feature.id, state: (feature.read)(target) });
        let mode = if feature.is_none() { ime_context(target).and_then(|context| context.mode()) } else { None };
        let current = active_id(unsafe { GetKeyboardLayout(target.thread) });
        InputOptions { token, current, choices, mode, feature }
    }).ok_or_else(|| "failed".into())).await.unwrap_or_else(|_| Err("failed".into()));
    if options.is_err() {
        taskbar_input_close(window, token)?;
    }
    options
}

#[tauri::command]
pub fn taskbar_input_close(window: WebviewWindow, token: u64) -> Result<(), String> {
    bar::from_bar(&window)?;
    let mut menu = MENU.lock().unwrap_or_else(|e| e.into_inner());
    menu.take_if(|menu| menu.token == token && menu.label == window.label());
    Ok(())
}

fn thread_local_input() -> bool {
    let mut local = BOOL(1);
    let _ = unsafe { SystemParametersInfoW(SPI_GETTHREADLOCALINPUTSETTINGS, 0, Some((&mut local as *mut BOOL).cast()), Default::default()) };
    local.as_bool()
}

fn focused_control(target: Target) -> HWND {
    let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    unsafe { GetGUIThreadInfo(target.thread, &mut info) }.ok()
        .and_then(|_| Target::read(info.hwndFocus))
        .filter(|focus| focus.thread == target.thread && focus.pid == target.pid)
        .map_or_else(|| target.window(), Target::window)
}

fn request_layout(target: Target, hkl: HKL) -> Result<(), String> {
    let focus = focused_control(target);
    unsafe { PostMessageW(Some(focus), WM_INPUTLANGCHANGEREQUEST, WPARAM(0), LPARAM(hkl.0 as isize)) }.map_err(|_| "refused".into())
}

fn profile_layout(profile: &TF_INPUTPROCESSORPROFILE) -> Option<HKL> {
    if !profile.hklSubstitute.0.is_null() {
        return Some(profile.hklSubstitute);
    }
    let catalog = manager().map_or_else(Catalog::default, |mgr| catalog(&mgr));
    let layouts = raw_layouts();
    layouts.iter().copied().find(|&hkl| hkl.0 as usize as u16 == profile.langid && catalog.is_ime_layout(hkl))
        .or_else(|| layouts.into_iter().find(|hkl| hkl.0 as usize as u16 == profile.langid))
}

fn select(target: Target, id: &str) -> Result<(), String> {
    if !target.valid() || Target::read(unsafe { GetForegroundWindow() }) != Some(target) {
        return Err("target".into());
    }
    let profile = keyboard_profiles().into_iter().find(|p| profile_id(p) == id).ok_or("missing")?;
    let hkl = unsafe { GetKeyboardLayout(target.thread) };
    if active_id(hkl) == id {
        return Ok(());
    }
    if profile.dwProfileType == TF_PROFILETYPE_KEYBOARDLAYOUT {
        request_layout(target, profile.hkl)?;
    } else if thread_local_input() {
        let layout = profile_layout(&profile).filter(|layout| *layout != hkl).ok_or("per-window")?;
        request_layout(target, layout)?;
    } else {
        let mgr = manager().ok_or("failed")?;
        let layout = profile_layout(&profile).filter(|layout| *layout != hkl);
        let activated = unsafe { mgr.ActivateProfile(profile.dwProfileType, profile.langid, &profile.clsid, &profile.guidProfile, HKL::default(),
            TF_IPPMF_FORSESSION | TF_IPPMF_DONTCARECURRENTINPUTLANGUAGE) }.is_ok();
        if let Some(layout) = layout {
            request_layout(target, layout)?;
        } else if !activated {
            return Err("refused".into());
        }
    }
    for _ in 0..15 {
        if Target::read(unsafe { GetForegroundWindow() }) != Some(target) {
            return Err("target".into());
        }
        if active_id(unsafe { GetKeyboardLayout(target.thread) }) == id {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    Err("refused".into())
}

async fn restore_menu_target(window: WebviewWindow, token: u64) -> Result<Target, String> {
    bar::from_bar(&window)?;
    let target = MENU.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        .filter(|menu| menu.token == token && menu.label == window.label()).map(|menu| menu.target).ok_or("target")?;
    let (result, focused) = std::sync::mpsc::channel();
    let bar = window.clone();
    window.run_on_main_thread(move || {
        let front = unsafe { GetForegroundWindow() };
        let restored = target.valid() && (front == target.window()
            || (Some(front.0 as isize) == bar.hwnd().ok().map(|hwnd| hwnd.0 as isize)
                && unsafe { SetForegroundWindow(target.window()) }.as_bool()));
        let _ = result.send(restored);
    }).map_err(|_| "target")?;
    if !tauri::async_runtime::spawn_blocking(move || focused.recv_timeout(Duration::from_secs(2)).unwrap_or(false)).await.map_err(|_| "failed")? {
        return Err("target".into());
    }
    Ok(target)
}

#[tauri::command]
pub async fn taskbar_input_select(window: WebviewWindow, token: u64, id: String) -> Result<(), String> {
    let target = restore_menu_target(window, token).await?;
    tauri::async_runtime::spawn_blocking(move || crate::launcher::on_sta(move || select(target, &id)).ok_or("failed")?)
        .await.map_err(|_| "failed")?
}

#[tauri::command]
pub async fn taskbar_input_mode(window: WebviewWindow, token: u64, change: InputModeChange) -> Result<(), String> {
    let target = restore_menu_target(window, token).await?;
    tauri::async_runtime::spawn_blocking(move || crate::launcher::on_sta(move || {
        if Target::read(unsafe { GetForegroundWindow() }) != Some(target) {
            return Err("target".into());
        }
        match (input_feature(target), change) {
            (Some(feature), InputModeChange::Feature { id, action }) if feature.id == id => (feature.run)(target, &action),
            (None, InputModeChange::Standard { setting, on }) => set_standard_mode(target, setting, on),
            _ => Err("unavailable".into()),
        }
    }).ok_or("failed")?).await.map_err(|_| "failed")?
}

fn set_standard_mode(target: Target, setting: ImeSetting, on: bool) -> Result<(), String> {
    let context = ime_context(target).ok_or("unavailable")?;
    context.change(&setting, on)?;
    for _ in 0..10 {
        if Target::read(unsafe { GetForegroundWindow() }) != Some(target) {
            return Err("target".into());
        }
        if let Some(mode) = context.mode() {
            let value = match setting { ImeSetting::Open => mode.open, ImeSetting::Roman => mode.roman };
            if value == Some(on) {
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    Err("refused".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_label_is_upper_case_and_trimmed() {
        assert_eq!(label("ita", "it"), InputLang { id: String::new(), lang: "ITA".into(), region: "IT".into(), method: None, variant: None });
        assert_eq!(label(" eng ", "gb"), InputLang { id: String::new(), lang: "ENG".into(), region: "GB".into(), method: None, variant: None });
    }

    #[test]
    fn shown_with_two_layouts_or_with_a_chinese_japanese_or_korean_one() {
        // Italian alone: Windows shows no indicator; with English as well, it does.
        assert!(!shown(1, 0x0410));
        assert!(shown(2, 0x0410));
        // Every Chinese input method shares one layout (#99): Windows still shows its indicator, as for Japanese and Korean.
        for langid in [0x0804, 0x0404, 0x0c04, 0x0411, 0x0412] {
            assert!(shown(1, langid), "{langid:#06x}");
        }
        assert!(!shown(0, 0x0409));
    }

    #[test]
    fn empty_parts_give_empty_strings() {
        assert_eq!(label("", ""), InputLang { id: String::new(), lang: String::new(), region: String::new(), method: None, variant: None });
    }

    #[test]
    fn a_locale_gives_its_iso_names() {
        let name: Vec<u16> = "it-IT\0".encode_utf16().collect();
        assert_eq!(label(&info(&name, LOCALE_SISO639LANGNAME2), &info(&name, LOCALE_SISO3166CTRYNAME)), label("ita", "it"));
    }

    #[test]
    fn only_an_input_processor_of_the_front_language_is_named() {
        use windows::Win32::UI::TextServices::TF_PROFILETYPE_KEYBOARDLAYOUT;
        assert!(names_front(TF_PROFILETYPE_INPUTPROCESSOR, 0x0804, 0x0804));
        // A plain layout has no input method of its own; a Chinese one while the front types English belongs to another thread.
        assert!(!names_front(TF_PROFILETYPE_KEYBOARDLAYOUT, 0x0809, 0x0809));
        assert!(!names_front(TF_PROFILETYPE_INPUTPROCESSOR, 0x0804, 0x0409));
    }

    #[test]
    fn tsf_answers_on_this_pc() {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let langid = unsafe { GetKeyboardLayout(0) }.0 as usize as u32 & 0xffff;
        // Whatever this PC has: a keyboard layout gives None, an input method its name. It must not fail either way.
        let mut p = TF_INPUTPROCESSORPROFILE::default();
        let active = unsafe { CoCreateInstance::<_, ITfInputProcessorProfileMgr>(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER) }
            .and_then(|mgr| unsafe { mgr.GetActiveProfile(&GUID_TFCAT_TIP_KEYBOARD, &mut p) });
        println!("langid {langid:#06x}: {active:?}, type {} lang {:#06x}", p.dwProfileType, p.langid);
        for choice in keyboard_profiles() {
            println!("input choice: {} type {}", profile_id(&choice), choice.dwProfileType);
        }
    }

    #[test]
    fn layouts_of_the_same_language_have_distinct_ids() {
        assert_ne!(layout_id(HKL(0x0409_0409usize as _)), layout_id(HKL(0xf002_0409usize as _)));
    }

    #[test]
    fn an_ime_replaces_its_fallback_layout_but_keeps_an_independent_keyboard() {
        let layout = HKL(0x04070407usize as _);
        let method = TF_INPUTPROCESSORPROFILE { langid: 0x0407, dwProfileType: TF_PROFILETYPE_INPUTPROCESSOR,
            dwFlags: TF_IPP_FLAG_ENABLED, catid: GUID_TFCAT_TIP_KEYBOARD, ..Default::default() };
        let keyboard = TF_INPUTPROCESSORPROFILE { hkl: layout, langid: 0x0407, dwProfileType: TF_PROFILETYPE_KEYBOARDLAYOUT,
            dwFlags: TF_IPP_FLAG_ENABLED, ..Default::default() };
        assert!(ime_layout(layout, &[method], false, None));
        assert!(!ime_layout(layout, &[method, keyboard], false, None));
        assert!(ime_layout(layout, &[method, keyboard], true, None));
        assert!(ime_layout(layout, &[method, keyboard], false, Some(false)));
        assert!(!ime_layout(layout, &[method], false, Some(true)));
        let substitute = TF_INPUTPROCESSORPROFILE { hklSubstitute: layout, ..method };
        assert!(ime_layout(layout, &[substitute, keyboard], false, None));
        assert!(!ime_layout(layout, &[keyboard], false, None));
    }

    #[test]
    fn windows_language_preferences_distinguish_layouts_from_text_services() {
        assert_eq!(configured_input("0407:00000407"), Some((0x0407, ConfiguredInput::Keyboard(0x0407))));
        assert!(matches!(
            configured_input("0407:{12345678-0000-0000-0000-000000000001}{12345678-0000-0000-0000-000000000002}"),
            Some((0x0407, ConfiguredInput::Method(_, _)))
        ));
        assert_eq!(configured_input("0407:{broken}"), None);
    }

    #[test]
    fn input_mode_changes_accept_standard_switches_and_feature_actions() {
        let standard = serde_json::from_value::<InputModeChange>(serde_json::json!({
            "kind": "standard", "setting": "open", "on": true,
        })).unwrap();
        assert!(matches!(standard, InputModeChange::Standard { setting: ImeSetting::Open, on: true }));

        let feature = serde_json::from_value::<InputModeChange>(serde_json::json!({
            "kind": "feature", "id": "sample", "action": "switch",
        })).unwrap();
        assert!(matches!(feature, InputModeChange::Feature { id, action } if id == "sample" && action == "switch"));
    }
}
