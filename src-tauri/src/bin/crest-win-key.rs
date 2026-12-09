//! Standalone installer and listener for Crest's optional elevated Win-key task.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
#[path = "../win_key.rs"]
mod win_key;
#[cfg(windows)]
#[path = "../win_key_task.rs"]
mod win_key_task;
#[cfg(windows)]
#[path = "../win_key_setup.rs"]
mod setup;
#[cfg(windows)]
#[path = "../win_key_listener.rs"]
mod listener;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    let args: Vec<_> = std::env::args_os().collect();
    setup::run(&args)
}

#[cfg(not(windows))]
fn main() {}
