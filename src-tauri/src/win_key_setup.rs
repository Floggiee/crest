//! One-time, same-user approval from the desktop installer.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::Duration;

use windows::core::{w, BSTR, Error, HSTRING, PCWSTR, Result};
use windows::Win32::Foundation::{HLOCAL, HWND, LocalFree, E_ACCESSDENIED, E_INVALIDARG, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{
    GetTokenInformation, TokenElevation, TokenElevationType, TokenElevationTypeLimited, PSECURITY_DESCRIPTOR,
    SECURITY_ATTRIBUTES, TOKEN_ELEVATION, TOKEN_ELEVATION_TYPE,
};
use windows::Win32::Storage::FileSystem::CreateDirectoryW;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
use windows::Win32::System::LibraryLoader::{SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::System::TaskScheduler::{TASK_CREATE, TASK_DONT_ADD_PRINCIPAL_ACE, TASK_LOGON_INTERACTIVE_TOKEN};
use windows::Win32::System::Threading::{GetCurrentProcess, GetExitCodeProcess, WaitForSingleObject, INFINITE};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO, SW_HIDE,
};

use crate::win_key_task::{handle, installed_task, owned, process_token, protected_dir, task_name, user_sid, with_com, with_folder, ARGUMENTS, EXE};

// Administrators own the directory and task, including when setup runs as the same user who runs Crest.
const DIRECTORY_ACL: &str = "O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;GRGX;;;BU)";

pub fn run(args: &[OsString]) -> ExitCode {
    // The local setup copy lives in a per-user directory. Resolve any runtime DLL loads from Windows.
    if unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) }.is_err() {
        return ExitCode::FAILURE;
    }
    let verb = args.get(1).and_then(|arg| arg.to_str());
    let value = args.get(2).and_then(|arg| arg.to_str());
    let result = match (verb, value, args.len()) {
        (Some("--listen"), Some(value), 3) => crate::listener::run(value),
        (Some("--supports-activation"), None, 2) => Ok(()),
        (Some("--offer-install"), None, 2) => offer(true),
        (Some("--offer-remove"), None, 2) => offer(false),
        (Some("--install"), Some(expected), 3) => approved(expected, install),
        (Some("--remove"), Some(expected), 3) => approved(expected, remove),
        _ => Err(Error::from_hresult(E_INVALIDARG)),
    };
    if result.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

pub fn elevated() -> Result<bool> {
    let token = process_token(unsafe { GetCurrentProcess() })?;
    let mut value = TOKEN_ELEVATION::default();
    unsafe {
        GetTokenInformation(handle(&token), TokenElevation, Some((&mut value as *mut TOKEN_ELEVATION).cast()),
            size_of::<TOKEN_ELEVATION>() as u32, &mut 0)?;
    }
    Ok(value.TokenIsElevated != 0)
}

fn can_approve() -> Result<bool> {
    if elevated()? {
        return Ok(true);
    }
    let token = process_token(unsafe { GetCurrentProcess() })?;
    let mut kind = TOKEN_ELEVATION_TYPE::default();
    unsafe {
        GetTokenInformation(handle(&token), TokenElevationType, Some((&mut kind as *mut TOKEN_ELEVATION_TYPE).cast()),
            size_of::<TOKEN_ELEVATION_TYPE>() as u32, &mut 0)?;
    }
    Ok(kind == TokenElevationTypeLimited)
}

fn offer(installing: bool) -> Result<()> {
    let sid = user_sid(unsafe { GetCurrentProcess() })?;
    let installed = with_folder(|folder| Ok(installed_task(&folder, &sid).is_ok()))?;
    let update = installing && installed && !supports_activation(&protected_dir(&sid)?.join(EXE));
    if (installed == installing && !update) || !can_approve()? {
        return Ok(());
    }
    if installing && unsafe {
        let message = if update {
            w!("Update Crest's Win-key helper to improve focus in apps running as administrator? Windows will ask for approval. Crest itself will still run with standard privileges.")
        } else {
            w!("Enable the Win key in apps running as administrator? Windows asks for approval once. Crest itself will still run with standard privileges.")
        };
        MessageBoxW(None, message,
            w!("Crest Win Key"), MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2)
    } != IDYES {
        return Ok(());
    }
    if elevated()? {
        return if installing { install(&sid) } else { remove(&sid) };
    }
    let result = request_approval(if installing { "--install" } else { "--remove" }, &sid);
    if installing && result.as_ref().is_err_and(|error| error.code() != ERROR_CANCELLED.to_hresult()) {
        let _ = unsafe {
            MessageBoxW(None, w!("The Win-key helper was not installed. Crest can still run with its normal shortcuts."),
                w!("Crest Win Key"), MB_OK | MB_ICONINFORMATION)
        };
    }
    result
}

fn supports_activation(exe: &Path) -> bool {
    Command::new(exe).arg("--supports-activation").status().is_ok_and(|status| status.success())
}

fn request_approval(verb: &str, sid: &str) -> Result<()> {
    let source = HSTRING::from(std::env::current_exe()?.as_os_str());
    let args = HSTRING::from(format!("{verb} {sid}"));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        hwnd: HWND::default(),
        lpVerb: w!("runas"),
        lpFile: PCWSTR(source.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // ShellExecuteEx can run shell extensions in COM.
    with_com(COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE, || {
        unsafe { ShellExecuteExW(&mut info) }?;
        if info.hProcess.is_invalid() {
            return Err(Error::from_hresult(E_ACCESSDENIED));
        }
        let child = owned(info.hProcess);
        unsafe { WaitForSingleObject(handle(&child), INFINITE) };
        let mut code = 1;
        unsafe { GetExitCodeProcess(handle(&child), &mut code) }?;
        if code == 0 { Ok(()) } else { Err(Error::from_hresult(E_ACCESSDENIED)) }
    })
}

fn approved(expected: &str, f: impl FnOnce(&str) -> Result<()>) -> Result<()> {
    let sid = user_sid(unsafe { GetCurrentProcess() })?;
    if sid != expected || !elevated()? {
        return Err(Error::from_hresult(E_ACCESSDENIED));
    }
    f(&sid)
}

fn protect_new_dir(dir: &Path) -> Result<()> {
    let name = HSTRING::from(dir.as_os_str());
    let acl = HSTRING::from(DIRECTORY_ACL);
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&acl, SDDL_REVISION_1, &mut descriptor, None)?;
        let attributes = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor.0, ..Default::default() };
        // A pre-existing path, including a reparse point, is never used as an installation destination.
        let result = CreateDirectoryW(&name, Some(&attributes));
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        result
    }
}

fn xml(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn definition(sid: &str, exe: &Path, dir: &Path) -> String {
    let program = xml(&exe.to_string_lossy());
    let work = xml(&dir.to_string_lossy());
    format!(r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
<RegistrationInfo><Description>Crest Win-key handler for elevated foreground apps.</Description></RegistrationInfo>
<Principals><Principal id="CrestUser"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
<Settings>
  <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
  <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
  <AllowStartOnDemand>true</AllowStartOnDemand><ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
</Settings>
<Actions Context="CrestUser"><Exec><Command>{program}</Command><Arguments>{ARGUMENTS}</Arguments><WorkingDirectory>{work}</WorkingDirectory></Exec></Actions>
</Task>"#)
}

fn install(sid: &str) -> Result<()> {
    with_folder(|folder| {
        let dir = protected_dir(sid)?;
        let exe = dir.join(EXE);
        if let Ok(task) = installed_task(&folder, sid) {
            if supports_activation(&exe) {
                return Ok(());
            }
            let _ = unsafe { task.Stop(0) };
            return replace_helper(&exe);
        }
        let image = fs::read(std::env::current_exe()?)?;
        protect_new_dir(&dir)?;
        let result = (|| {
            OpenOptions::new().write(true).create_new(true).open(&exe)?.write_all(&image)?;
            let user = VARIANT::from(BSTR::from(sid));
            let acl = VARIANT::from(BSTR::from(format!("O:BAG:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGX;;;{sid})")));
            unsafe {
                folder.RegisterTask(&task_name(sid), &BSTR::from(definition(sid, &exe, &dir)),
                    TASK_CREATE.0 | TASK_DONT_ADD_PRINCIPAL_ACE.0, &user, &VARIANT::default(), TASK_LOGON_INTERACTIVE_TOKEN, &acl)?;
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(exe);
            let _ = fs::remove_dir(dir);
        }
        result
    })
}

fn replace_helper(exe: &Path) -> Result<()> {
    let image = fs::read(std::env::current_exe()?)?;
    let staged = exe.with_extension("exe.update");
    let mut file = OpenOptions::new().write(true).create_new(true).open(&staged)?;
    let result = (|| {
        file.write_all(&image)?;
        file.sync_all()?;
        drop(file);
        for _ in 0..20 {
            match fs::rename(&staged, exe) {
                Ok(()) => return Ok(()),
                Err(error) if matches!(error.raw_os_error(), Some(5 | 32)) => std::thread::sleep(Duration::from_millis(100)),
                Err(error) => return Err(error),
            }
        }
        fs::rename(&staged, exe)
    })();
    if result.is_err() {
        let _ = fs::remove_file(staged);
    }
    Ok(result?)
}

fn remove(sid: &str) -> Result<()> {
    with_folder(|folder| {
        let task = match installed_task(&folder, sid) {
            Ok(task) => task,
            Err(error) if error.code() == ERROR_FILE_NOT_FOUND.to_hresult() => return Ok(()),
            Err(error) => return Err(error),
        };
        let _ = unsafe { task.Stop(0) };
        unsafe { folder.DeleteTask(&task_name(sid), 0) }?;
        let dir = protected_dir(sid)?;
        let exe = dir.join(EXE);
        for _ in 0..20 {
            match fs::remove_file(&exe) {
                Ok(()) => break,
                Err(error) if error.raw_os_error() == Some(32) => std::thread::sleep(Duration::from_millis(100)),
                Err(error) => return Err(error.into()),
            }
        }
        fs::remove_dir(dir)?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_has_one_fixed_protected_action_and_no_logon_trigger() {
        let dir = Path::new(r"C:\Program Files\Crest & Win Key");
        let task = definition("S-1-5-21-1", &dir.join(EXE), dir);
        assert!(task.contains("<Command>C:\\Program Files\\Crest &amp; Win Key\\crest-win-key.exe</Command>"));
        assert!(task.contains("<Arguments>--listen $(Arg0)</Arguments>"));
        assert!(task.contains("<LogonType>InteractiveToken</LogonType>"));
        assert!(task.contains("<RunLevel>HighestAvailable</RunLevel>"));
        assert!(!task.contains("<Triggers>"));
    }
}
