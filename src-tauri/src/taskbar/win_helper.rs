//! Starts the installer-provisioned helper on demand. Only the helper runs elevated.

use std::os::windows::io::OwnedHandle;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use windows::core::BSTR;
use windows::Win32::Foundation::{WAIT_EVENT, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Com::CoCreateGuid;
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::TaskScheduler::{TASK_RUN_USE_SESSION_ID, TASK_STATE_QUEUED, TASK_STATE_RUNNING};
use windows::Win32::System::Threading::{GetCurrentProcess, ResetEvent, SetEvent, WaitForMultipleObjects};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

use super::win_tap;
use crate::win_key_task::{create, elevated_window, handle, installed_task, signalled, user_sid, with_folder};

static SESSION: Mutex<Option<Arc<Session>>> = Mutex::new(None);
static ATTEMPTED: AtomicBool = AtomicBool::new(false);
static STOPPING: AtomicBool = AtomicBool::new(false);

struct Session {
    stop: OwnedHandle,
    armed: OwnedHandle,
    ready: OwnedHandle,
    tap: OwnedHandle,
    activation_supported: OwnedHandle,
    activate: OwnedHandle,
}

fn enabled() -> bool {
    win_tap::ready() && !STOPPING.load(Ordering::Acquire)
}

fn update_armed(session: &Session) {
    let event = handle(&session.armed);
    let _ = unsafe { if enabled() && !signalled(&session.stop) { SetEvent(event) } else { ResetEvent(event) } };
}

pub(super) fn refresh() {
    if cfg!(feature = "store") || crate::portable::is_portable() {
        return;
    }
    if let Some(session) = SESSION.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        update_armed(session);
        return;
    }
    if !enabled() || ATTEMPTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = std::thread::Builder::new().name("win-key-helper".into()).spawn(|| {
        let _ = run();
    });
}

pub(crate) fn stop() {
    STOPPING.store(true, Ordering::Release);
    if let Some(session) = SESSION.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = unsafe { SetEvent(handle(&session.stop)) };
        update_armed(session);
    }
}

pub(super) fn request_activation() -> bool {
    SESSION.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|session| {
        enabled() && signalled(&session.activation_supported) && unsafe { SetEvent(handle(&session.activate)) }.is_ok()
    })
}

pub(super) fn owns_foreground() -> bool {
    let armed = SESSION.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|session| {
        signalled(&session.armed) && signalled(&session.activation_supported) && !signalled(&session.stop)
    });
    armed && elevated_window(unsafe { GetForegroundWindow() })
}

fn run() -> windows::core::Result<()> {
    let owner = std::process::id();
    let mut desktop_session = 0;
    unsafe { ProcessIdToSessionId(owner, &mut desktop_session) }?;
    let sid = user_sid(unsafe { GetCurrentProcess() })?;
    with_folder(|folder| {
        let task = installed_task(&folder, &sid)?;
        let nonce = format!("{:032x}", unsafe { CoCreateGuid() }?.to_u128());
        let session = Arc::new(Session {
            stop: create(&nonce, "stop", true)?,
            armed: create(&nonce, "armed", true)?,
            ready: create(&nonce, "ready", true)?,
            tap: create(&nonce, "tap", false)?,
            activation_supported: create(&nonce, "activation-supported", true)?,
            activate: create(&nonce, "activate", false)?,
        });
        {
            let mut active = SESSION.lock().unwrap_or_else(|e| e.into_inner());
            if !enabled() {
                ATTEMPTED.store(false, Ordering::Release);
                return Ok(());
            }
            *active = Some(Arc::clone(&session));
        }

        let result = (|| {
            let args = VARIANT::from(BSTR::from(format!("{owner}-{nonce}")));
            let running = unsafe { task.RunEx(&args, TASK_RUN_USE_SESSION_ID.0, desktop_session as i32, &BSTR::new()) }?;
            let startup = [handle(&session.stop), handle(&session.ready)];
            if unsafe { WaitForMultipleObjects(&startup, false, 5000) } != WAIT_EVENT(WAIT_OBJECT_0.0 + 1) {
                return Ok(());
            }
            refresh();
            let events = [handle(&session.stop), handle(&session.tap)];
            loop {
                let event = unsafe { WaitForMultipleObjects(&events, false, 5000) };
                if event == WAIT_EVENT(WAIT_OBJECT_0.0 + 1) {
                    if enabled() && !signalled(&session.stop) {
                        win_tap::helper_tap();
                    }
                } else if event == WAIT_TIMEOUT {
                    if !unsafe { running.Refresh().and_then(|_| running.State()) }
                        .is_ok_and(|state| state == TASK_STATE_RUNNING || state == TASK_STATE_QUEUED)
                    {
                        break;
                    }
                } else {
                    break;
                }
            }
            Ok(())
        })();
        let _ = unsafe { SetEvent(handle(&session.stop)) };
        *SESSION.lock().unwrap_or_else(|e| e.into_inner()) = None;
        result
    })
}
