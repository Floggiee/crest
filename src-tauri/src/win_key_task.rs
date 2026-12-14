//! Task identity and session signals shared by Crest and the isolated Win-key executable.

use std::fs;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;

use quick_xml::{events::Event, Reader};
use windows::core::{BSTR, Error, HSTRING, Interface, PWSTR, Result};
use windows::Win32::Foundation::{HANDLE, HLOCAL, LocalFree, E_INVALIDARG, WAIT_OBJECT_0};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT, COINIT_MULTITHREADED,
};
use windows::Win32::System::TaskScheduler::{
    IExecAction, IRegisteredTask, ITaskFolder, ITaskService, TaskScheduler, TASK_LOGON_INTERACTIVE_TOKEN, TASK_RUNLEVEL_HIGHEST,
};
use windows::Win32::System::Threading::{
    CreateEventW, OpenEventW, OpenProcessToken, WaitForSingleObject, SYNCHRONIZATION_ACCESS_RIGHTS,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{SHGetKnownFolderPath, FOLDERID_ProgramFiles, KF_FLAG_DEFAULT};
use windows::Win32::Foundation::HWND;
use windows::Win32::Security::{TokenElevation, TOKEN_ELEVATION};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

pub const ARGUMENTS: &str = "--listen $(Arg0)";
pub const EXE: &str = "crest-win-key.exe";

pub fn handle(owned: &OwnedHandle) -> HANDLE {
    HANDLE(owned.as_raw_handle())
}

/// Takes ownership of a valid kernel handle returned by a Win32 creation or open call.
pub fn owned(handle: HANDLE) -> OwnedHandle {
    unsafe { OwnedHandle::from_raw_handle(handle.0) }
}

pub fn process_token(process: HANDLE) -> Result<OwnedHandle> {
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }?;
    Ok(owned(token))
}

pub fn elevated_window(window: HWND) -> bool {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }).map(owned) else { return false };
    let Ok(token) = process_token(handle(&process)) else { return false };
    let mut elevation = TOKEN_ELEVATION::default();
    unsafe {
        GetTokenInformation(handle(&token), TokenElevation, Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            size_of::<TOKEN_ELEVATION>() as u32, &mut 0)
    }.is_ok() && elevation.TokenIsElevated != 0
}

pub fn user_sid(process: HANDLE) -> Result<String> {
    let token = process_token(process)?;
    let mut size = 0;
    let _ = unsafe { GetTokenInformation(handle(&token), TokenUser, None, 0, &mut size) };
    if size == 0 {
        return Err(Error::from_thread());
    }
    let mut storage = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
    unsafe { GetTokenInformation(handle(&token), TokenUser, Some(storage.as_mut_ptr().cast()), size, &mut size) }?;
    let user = unsafe { &*storage.as_ptr().cast::<TOKEN_USER>() };
    let mut text = PWSTR::null();
    unsafe { ConvertSidToStringSidW(user.User.Sid, &mut text) }?;
    let sid = unsafe { text.to_string() }.map_err(|_| Error::from_hresult(E_INVALIDARG));
    let _ = unsafe { LocalFree(Some(HLOCAL(text.0.cast()))) };
    sid
}

pub fn task_name(sid: &str) -> BSTR {
    BSTR::from(format!("Crest Win Key ({sid})"))
}

/// The per-user copy lives outside the user-writable Crest installation and portable folder.
pub fn protected_dir(sid: &str) -> Result<PathBuf> {
    let path = unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None) }?;
    let text = unsafe { path.to_string() }.map_err(|_| Error::from_hresult(E_INVALIDARG));
    unsafe { CoTaskMemFree(Some(path.0.cast())) };
    Ok(PathBuf::from(text?).join(format!("Crest Win Key ({sid})")))
}

pub fn with_com<T>(apartment: COINIT, f: impl FnOnce() -> Result<T>) -> Result<T> {
    struct Com;
    impl Drop for Com {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    unsafe { CoInitializeEx(None, apartment) }.ok()?;
    let _com = Com;
    f()
}

pub fn with_folder<T>(f: impl FnOnce(ITaskFolder) -> Result<T>) -> Result<T> {
    with_com(COINIT_MULTITHREADED, || {
        let service: ITaskService = unsafe { CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER) }?;
        let empty = VARIANT::default();
        unsafe { service.Connect(&empty, &empty, &empty, &empty) }?;
        f(unsafe { service.GetFolder(&BSTR::from("\\")) }?)
    })
}

fn principal_is(xml: &str, sid: &str) -> bool {
    let mut reader = Reader::from_str(xml);
    let mut path = Vec::new();
    while let Ok(event) = reader.read_event() {
        match event {
            Event::Start(tag) => {
                path.push(tag.local_name().as_ref().to_owned());
                if path == ["Task", "Principals", "Principal", "UserId"] {
                    return reader.read_text(tag.name()).is_ok_and(|user| user.trim() == sid);
                }
            }
            Event::End(_) => { path.pop(); }
            Event::Eof => break,
            _ => {}
        }
    }
    false
}

/// Verify that the task is for this user and runs just the protected helper and its fixed listener verb.
pub fn installed_task(folder: &ITaskFolder, sid: &str) -> Result<IRegisteredTask> {
    let task = unsafe { folder.GetTask(&task_name(sid)) }?;
    let dir = protected_dir(sid)?;
    let exe = dir.join(EXE);
    let dir_meta = fs::symlink_metadata(&dir)?;
    let exe_meta = fs::symlink_metadata(&exe)?;
    if !dir_meta.is_dir() || !exe_meta.is_file()
        || (dir_meta.file_attributes() | exe_meta.file_attributes()) & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
    {
        return Err(Error::from_hresult(E_INVALIDARG));
    }
    let definition = unsafe { task.Definition() }?;
    let principal = unsafe { definition.Principal() }?;
    let (mut logon, mut level) = (Default::default(), Default::default());
    unsafe {
        principal.LogonType(&mut logon)?;
        principal.RunLevel(&mut level)?;
    }
    let actions = unsafe { definition.Actions() }?;
    let mut count = 0;
    unsafe { actions.Count(&mut count) }?;
    if count != 1 || logon != TASK_LOGON_INTERACTIVE_TOKEN || level != TASK_RUNLEVEL_HIGHEST
        // The COM principal exposes a display name. The definition XML preserves the account SID.
        || !principal_is(&unsafe { task.Xml() }?.to_string(), sid)
    {
        return Err(Error::from_hresult(E_INVALIDARG));
    }
    let action: IExecAction = unsafe { actions.get_Item(1) }?.cast()?;
    let (mut path, mut args, mut work) = (BSTR::new(), BSTR::new(), BSTR::new());
    unsafe {
        action.Path(&mut path)?;
        action.Arguments(&mut args)?;
        action.WorkingDirectory(&mut work)?;
    }
    if !path.to_string().eq_ignore_ascii_case(&exe.to_string_lossy()) || args.to_string() != ARGUMENTS
        || !work.to_string().eq_ignore_ascii_case(&dir.to_string_lossy())
    {
        return Err(Error::from_hresult(E_INVALIDARG));
    }
    Ok(task)
}

fn name(nonce: &str, action: &str) -> HSTRING {
    HSTRING::from(format!(r"Local\Crest.WinKey.{nonce}.{action}"))
}

#[allow(dead_code)] // Only Crest creates the signals.
pub fn create(nonce: &str, action: &str, manual: bool) -> Result<OwnedHandle> {
    unsafe { CreateEventW(None, manual, false, &name(nonce, action)) }.map(owned)
}

#[allow(dead_code)] // Only the helper opens the signals.
pub fn open(nonce: &str, action: &str, access: SYNCHRONIZATION_ACCESS_RIGHTS) -> Result<OwnedHandle> {
    unsafe { OpenEventW(access, false, &name(nonce, action)) }.map(owned)
}

pub fn signalled(event: &OwnedHandle) -> bool {
    (unsafe { WaitForSingleObject(handle(event), 0) }) == WAIT_OBJECT_0
}

/// The scheduler passes a single substituted argument. No other flags or paths are accepted.
#[allow(dead_code)] // Only the helper parses the session argument.
pub fn parse_session(value: &str) -> Option<(u32, &str)> {
    let (pid, nonce) = value.split_once('-')?;
    let pid: u32 = pid.parse().ok()?;
    (pid != 0 && nonce.len() == 32 && nonce.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some((pid, nonce))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_identity_uses_the_principal_sid() {
        let task = "<Task><Triggers><LogonTrigger><UserId>S-1-5-21-2</UserId></LogonTrigger></Triggers>\
                    <Principals><Principal><UserId>S-1-5-21-1</UserId></Principal></Principals></Task>";
        assert!(principal_is(task, "S-1-5-21-1"));
        assert!(!principal_is(task, "S-1-5-21-2"));
    }
}
