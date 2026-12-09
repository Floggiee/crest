// No console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    #[cfg(target_os = "linux")]
    crest_lib::prefer_x11();
    // Elevated helper call from "Unlock FPS": grant rights and exit. Must run
    // before run(), otherwise single-instance would hand it to the running app.
    let args: Vec<String> = std::env::args().collect();
    // Older builds used this flag after a session-only UAC prompt. Never start the full app for it.
    #[cfg(windows)]
    if args.get(1).is_some_and(|flag| flag == "--win-key-helper") {
        std::process::exit(2);
    }
    // Run by the uninstaller (src-tauri/windows/hooks.nsh).
    #[cfg(windows)]
    if args.get(1).is_some_and(|a| a == "--restore-banners") {
        crest_lib::restore_banners();
        std::process::exit(0);
    }
    // Run by the installer and the uninstaller before they close Crest (src-tauri/windows/hooks.nsh).
    #[cfg(windows)]
    if args.get(1).is_some_and(|a| a == "--restore-osd") {
        crest_lib::restore_osd();
        std::process::exit(0);
    }
    // Run by the uninstaller before it closes Crest (src-tauri/windows/hooks.nsh).
    #[cfg(windows)]
    if args.get(1).is_some_and(|a| a == "--restore-taskbar") {
        crest_lib::restore_taskbar();
        std::process::exit(0);
    }
    #[cfg(windows)]
    if let [_, flag, value] = args.as_slice() {
        if flag == "--fps-unlock" {
            std::process::exit(crest_lib::fps_elevated_unlock(value));
        }
        // Started by Crest while it hides the Windows volume indicator: restores it once Crest ends (value: its pid).
        if flag == "--osd-guard" {
            std::process::exit(crest_lib::osd_guard(value));
        }
        // Started by Crest while its bar stands in for Windows' taskbar: gives the taskbar back once Crest ends (value: its pid).
        if flag == "--taskbar-guard" {
            std::process::exit(crest_lib::taskbar_guard(value));
        }
    }
    // A portable copy that just updated itself waits for the old process to exit first.
    crest_lib::portable::after_update(&args);
    crest_lib::run()
}
