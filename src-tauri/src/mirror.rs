//! More monitors (Settings, Display, Monitor): "Follow the cursor" and "All monitors".
//!
//! There is still one notch window with the whole app. A thread here reads which monitor the pointer is on, ten times a
//! second while either mode is on, and tells the frontend (`notch://cursor-monitor`):
//! - follow: the monitor the pointer has stayed on for `DWELL`, so crossing a screen edge does not move the notch;
//! - all: the monitor whose mirror the pointer is over, None elsewhere.
//!
//! The frontend moves the notch there while it is closed and nothing holds it (src/notch/monitor.ts) by sending that
//! monitor to `display_apply`, so the placement keeps one source.
//!
//! With "all", every other monitor gets a mirror: a click-through window (`mirror-<n>`, page mirror.html) that draws a
//! copy of the closed notch. The notch window sends that copy (`mirror_picture_set`, src/notch/mirror.ts) while it is
//! closed; it is kept here for mirrors that start later and passed on as `mirror://picture`. Hovering a mirror moves the
//! notch onto it, where it opens as usual, and the mirror moves to the monitor the notch left. The mirrors hide with the
//! hide hotkey, and each one on its own where a window on its monitor calls for a hiding or line rule.
//! The shell shortcut can temporarily raise the mirror on the bar's monitor.
//!
//! The thread also notices monitors being added, removed, rescaled or getting another taskbar (once a second): it places
//! the notch and Crest's bars again, emits `notch://monitors`, which makes the frontend read them again, then gives every
//! monitor its bar (taskbar/screens.rs). Once such changes have been quiet for `SCREENS_SETTLE` it compares the monitors with
//! the ones before and tells each that came or went (`status://display`, the status alert).

use std::collections::BTreeMap;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, EventTarget, Manager, State, WebviewWindow, WebviewWindowBuilder};
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_MODE_INFO,
    DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_TARGET_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS,
};
use windows::Win32::Foundation::{ERROR_SUCCESS, POINT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetForegroundWindow};

use crate::display::{self, DisplayState, Spot};
use crate::hit_test::HitRect;

/// How long the pointer stays on another monitor before the notch follows it.
const DWELL: Duration = Duration::from_millis(350);
/// The pointer is read this often while a mode is on; otherwise only the monitors are checked, once a second.
const TICK: Duration = Duration::from_millis(100);
const IDLE: Duration = Duration::from_secs(1);
/// A dock or a cable changes the monitors in a burst: they are compared once nothing has changed for this long.
const SCREENS_SETTLE: Duration = Duration::from_secs(2);
/// Template of the mirror windows in tauri.conf.json (never created itself; each mirror is `mirror-<n>`).
const TEMPLATE: &str = "mirror";

/// The closed notch as the notch window draws it: its markup, the page's theme variables and the images it shows.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Picture {
    #[serde(default)]
    revision: u64,
    /// The latest motion sample included here, so a delayed sample cannot move a mirror backwards.
    #[serde(default)]
    sequence: u64,
    html: String,
    root: String,
    theme: String,
    /// The page's style, `crest` or `material` (its `data-design`); a notch from before the Style setting sends none.
    #[serde(default)]
    design: String,
    /// The page's `lang` and `dir`, which pick the CJK glyphs and the direction of what is drawn.
    lang: String,
    dir: String,
    #[serde(default)]
    still: bool,
    #[serde(default)]
    image_revision: u64,
    /// The pictures' `data:` sources by index; None = as last sent.
    images: Option<Vec<String>>,
    #[serde(default)]
    motion: MotionSamples,
}

type MotionSamples = BTreeMap<u32, [String; 4]>;

#[derive(Clone, Serialize, Deserialize)]
pub struct Motion {
    revision: u64,
    sequence: u64,
    samples: MotionSamples,
}

impl Picture {
    fn update_motion(&mut self, update: &Motion) -> bool {
        if self.revision != update.revision || self.sequence >= update.sequence {
            return false;
        }
        self.sequence = update.sequence;
        self.motion.extend(update.samples.clone());
        true
    }
}

#[derive(Default)]
struct Content {
    picture: Picture,
    visible: Vec<String>,
}

fn visible_target(visible: &[String], target: &EventTarget) -> bool {
    matches!(target, EventTarget::WebviewWindow { label } if visible.contains(label))
}

#[derive(Default)]
pub struct MirrorState {
    content: Mutex<Content>,
    /// The closed notch's hit zone in the window, CSS px: over this spot on a mirror, the notch moves there.
    rect: Mutex<HitRect>,
    /// What the frontend was last told, for its start.
    cursor: Mutex<Option<String>>,
    wake: Mutex<Option<Sender<()>>>,
}

#[tauri::command]
pub fn mirror_picture_set(picture: Picture, rect: HitRect, app: AppHandle, state: State<'_, MirrorState>) {
    let visible = {
        let mut content = state.content.lock().unwrap();
        if content.picture.revision >= picture.revision {
            return;
        }
        let images = picture.images.clone().or_else(|| content.picture.images.take());
        content.picture = Picture { images, ..picture.clone() };
        *state.rect.lock().unwrap() = rect;
        content.visible.clone()
    };
    if !visible.is_empty() {
        let _ = app.emit_filter("mirror://picture", &picture, |target| visible_target(&visible, target));
    }
}

#[tauri::command]
pub fn mirror_motion_set(update: Motion, app: AppHandle, state: State<'_, MirrorState>) {
    let visible = {
        let mut content = state.content.lock().unwrap();
        if content.visible.is_empty() || !content.picture.update_motion(&update) {
            return;
        }
        content.visible.clone()
    };
    let _ = app.emit_filter("mirror://motion", &update, |target| visible_target(&visible, target));
}

#[derive(Serialize)]
pub struct MirrorView {
    picture: Picture,
    visible: bool,
}

/// A new or unhidden mirror starts with the latest complete markup, images and motion values.
#[tauri::command]
pub fn mirror_picture(window: WebviewWindow, state: State<'_, MirrorState>) -> MirrorView {
    let content = state.content.lock().unwrap();
    MirrorView { picture: content.picture.clone(), visible: content.visible.iter().any(|label| label == window.label()) }
}

#[tauri::command]
pub fn mirror_active(state: State<'_, MirrorState>) -> bool {
    !state.content.lock().unwrap().visible.is_empty()
}

#[tauri::command]
pub fn display_cursor_monitor(state: State<'_, MirrorState>) -> Option<String> {
    state.cursor.lock().unwrap().clone()
}

/// Something the mirrors depend on changed (display_apply, the hotkey, a rule): sync them now instead of on the next tick.
pub fn wake(app: &AppHandle) {
    if let Some(tx) = app.state::<MirrorState>().wake.lock().unwrap().as_ref() {
        let _ = tx.send(());
    }
}

/// The monitor (HMONITOR) of every mirror window, shown or not.
pub fn monitors(app: &AppHandle) -> Vec<isize> {
    let windows = app.webview_windows();
    let hwnds = windows.iter().filter(|(label, _)| label.starts_with("mirror-")).filter_map(|(_, w)| w.hwnd().ok());
    hwnds.map(|h| unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) }.0 as isize).collect()
}

/// "Raise now" and a change of Behind: the shown mirrors go back on top of the topmost windows, or under every window (display.rs `stack`).
pub fn restack(app: &AppHandle) {
    let target = app.state::<DisplayState>().shell_monitor();
    for (label, window) in app.webview_windows() {
        if label.starts_with("mirror-") && window.is_visible().unwrap_or(false) {
            display::stack(&window, on_summoned_monitor(&window, target));
        }
    }
}

pub fn spawn(app: AppHandle) {
    let (tx, rx) = channel();
    *app.state::<MirrorState>().wake.lock().unwrap() = Some(tx);
    thread::spawn(move || run(app, rx));
}

/// A mirror window and what was last done to it.
struct Mirror {
    window: WebviewWindow,
    monitor: String,
    shown: bool,
    zoom: f64,
}

fn run(app: AppHandle, rx: Receiver<()>) {
    let mut mirrors: Vec<Mirror> = Vec::new();
    let mut dwell = Dwell::default();
    let mut over: Option<String> = None;
    let mut screens = String::new();
    let mut checked = Instant::now();
    let mut foreground = 0isize;
    let mut dirty = false;
    // The monitors the status alert compares with, and since when the last change waits to settle.
    let mut known = screens_now();
    let mut settle: Option<Instant> = None;
    loop {
        let mode = app.state::<DisplayState>().config().mode;
        let active = mode == "follow" || mode == "all";
        match rx.recv_timeout(if active { TICK } else { IDLE }) {
            Ok(()) => dirty = true,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        while rx.try_recv().is_ok() {}
        // Screen off or suspending (standby.rs): no monitor, window or pointer reads until it is back; a change that came meanwhile waits.
        if crate::standby::asleep() {
            continue;
        }

        if checked.elapsed() >= IDLE || screens.is_empty() {
            checked = Instant::now();
            let now = signature(&app);
            // No monitor at all is Windows not answering, not every monitor gone: it changes nothing, and the next reading is
            // compared with the last good one.
            if !screens.is_empty() && !now.is_empty() && now != screens {
                if let Some(window) = app.get_webview_window("notch") {
                    let _ = display::place(&window, &app.state::<DisplayState>());
                }
                crate::taskbar::bar::place(&app);
                let _ = app.emit("notch://monitors", ());
                // After the emit: building a bar, or waiting while an Off holds SYNC, can take seconds the notch need not wait.
                crate::taskbar::screens::sync(&app);
                dirty = true;
                settle = Some(Instant::now());
            }
            if !now.is_empty() {
                screens = now;
            }
        }
        if settle.is_some_and(|t| t.elapsed() >= SCREENS_SETTLE) {
            settle = None;
            // No monitor at all is Windows not answering, not every monitor gone.
            if let Some(now) = screens_now().filter(|s| !s.is_empty()) {
                for change in known.as_deref().map(|before| screen_changes(before, &now)).unwrap_or_default() {
                    let _ = app.emit("status://display", change);
                }
                known = Some(now);
            }
        }
        // Another app came to the front: the mirrors go back on top, like the notch (display.rs), or stay under with Behind on.
        let front = unsafe { GetForegroundWindow() }.0 as isize;
        if front != foreground {
            foreground = front;
            let target = app.state::<DisplayState>().shell_monitor();
            for m in mirrors.iter().filter(|m| m.shown) {
                display::stack(&m.window, on_summoned_monitor(&m.window, target));
            }
        }
        if std::mem::take(&mut dirty) {
            sync(&app, &mut mirrors);
        }

        let told = match mode.as_str() {
            "follow" => cursor().and_then(|(name, _)| dwell.step(Some(name), Instant::now())).map(Some),
            "all" => {
                let rect = *app.state::<MirrorState>().rect.lock().unwrap();
                let zoom = app.state::<DisplayState>().config().zoom;
                let now = cursor().and_then(|(_, at)| mirrors.iter().find(|m| m.shown && over_spot(&m.window, at, &rect, zoom)).map(|m| m.monitor.clone()));
                (now != over).then(|| {
                    over = now.clone();
                    now
                })
            }
            _ => None,
        };
        if mode != "follow" {
            dwell = Dwell::default();
        }
        if mode != "all" {
            over = None;
        }
        if let Some(name) = told {
            *app.state::<MirrorState>().cursor.lock().unwrap() = name.clone();
            let _ = app.emit("notch://cursor-monitor", name);
        }
    }
}

/// Makes the mirror windows match the settings: one on every monitor but the notch's, placed, scaled and shown or hidden.
fn sync(app: &AppHandle, mirrors: &mut Vec<Mirror>) {
    let display = app.state::<DisplayState>();
    let config = display.config();
    let available = app.available_monitors().unwrap_or_default();
    let present: Vec<String> = available.iter().filter_map(|m| m.name().cloned()).collect();
    let primary = app.primary_monitor().ok().flatten().and_then(|m| m.name().cloned());
    let spots: Vec<Spot> = if config.mode == "all" { mirrored(&config.spots, config.monitor.as_deref(), primary.as_deref(), &present) } else { Vec::new() };
    while mirrors.len() > spots.len() {
        if let Some(m) = mirrors.pop() {
            let _ = m.window.destroy();
        }
    }
    let hidden = display::user_hidden(app);
    let blocked = display.mirror_block.lock().unwrap().clone();
    let target = display.shell_monitor();
    for (i, spot) in spots.iter().enumerate() {
        if i == mirrors.len() {
            match create(app, &format!("{TEMPLATE}-{i}")) {
                Ok(window) => mirrors.push(Mirror { window, monitor: String::new(), shown: false, zoom: 1.0 }),
                Err(e) => {
                    eprintln!("mirror window: {e}");
                    break;
                }
            }
        }
        let m = &mut mirrors[i];
        if m.zoom != config.zoom {
            let _ = m.window.set_zoom(config.zoom);
            m.zoom = config.zoom;
        }
        m.monitor = spot.monitor.clone();
        let _ = display::put(&m.window, Some(&spot.monitor), &config, spot.line, spot.y);
        let on = window_monitor(&m.window);
        let summoned = on.is_some() && on == target;
        let show = mirror_visible(summoned, hidden, on.is_some_and(|on| blocked.contains(&on)));
        if show != m.shown {
            m.shown = show;
            if show {
                // A mirror is click-through. Showing it as part of the shell must leave the game focused.
                display::show_summoned(&m.window);
                display::stack(&m.window, summoned);
                // Only after show(): it fails on a window that was never shown. Clicks always go through; hover is read here.
                let _ = m.window.set_ignore_cursor_events(true);
            } else {
                let _ = m.window.hide();
            }
        }
    }
    tell_visible(app, mirrors.iter().filter(|m| m.shown).map(|m| m.window.label().to_owned()).collect());
}

fn tell_visible(app: &AppHandle, now: Vec<String>) {
    let previous = {
        let state = app.state::<MirrorState>();
        let mut content = state.content.lock().unwrap();
        if content.visible == now {
            return;
        }
        std::mem::replace(&mut content.visible, now.clone())
    };
    for label in previous.iter().filter(|label| !now.contains(label)) {
        let _ = app.emit_to(label.as_str(), "mirror://visible", false);
    }
    for label in now.iter().filter(|label| !previous.contains(label)) {
        let _ = app.emit_to(label.as_str(), "mirror://visible", true);
    }
    if now.is_empty() != previous.is_empty() {
        let _ = app.emit_to("notch", "notch://mirror-active", !now.is_empty());
    }
}

fn window_monitor(window: &WebviewWindow) -> Option<isize> {
    let hwnd = window.hwnd().ok()?;
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }.0 as isize;
    (monitor != 0).then_some(monitor)
}

fn on_summoned_monitor(window: &WebviewWindow, target: Option<isize>) -> bool {
    target.is_some() && window_monitor(window) == target
}

fn mirror_visible(summoned: bool, hidden: bool, blocked: bool) -> bool {
    summoned || (!hidden && !blocked)
}

fn create(app: &AppHandle, label: &str) -> tauri::Result<WebviewWindow> {
    let mut config = app.config().app.windows.iter().find(|w| w.label == TEMPLATE).cloned().ok_or(tauri::Error::WindowNotFound)?;
    config.label = label.to_string();
    // The same WebView2 folder and arguments as the notch, so the mirror joins its browser process (portable.rs).
    let mut builder = WebviewWindowBuilder::from_config(app, &config)?.on_navigation(crate::own_page);
    if let Some(dir) = crate::portable::data_dir() {
        builder = builder.data_directory(dir);
    }
    let window = builder.build()?;
    crate::capture::exclude_if_capturing(app);
    // Queued ahead of sync's show(), which comes from this same mirror thread.
    crate::display::keep_out_of_alt_tab(&window);
    Ok(window)
}

/// The monitors that get a mirror, in order: every present one with a spot, except the notch's (`placed`, else the primary).
fn mirrored(spots: &[Spot], placed: Option<&str>, primary: Option<&str>, present: &[String]) -> Vec<Spot> {
    let placed = placed.filter(|p| present.iter().any(|n| n == p)).or(primary);
    spots.iter().filter(|s| Some(s.monitor.as_str()) != placed && present.contains(&s.monitor)).cloned().collect()
}

/// Is the pointer (physical px) over the closed notch's hit zone on this mirror?
fn over_spot(window: &WebviewWindow, at: (i32, i32), rect: &HitRect, zoom: f64) -> bool {
    let (Ok(origin), Ok(scale)) = (window.outer_position(), window.scale_factor()) else { return false };
    in_rect(at, (origin.x, origin.y), scale * zoom * crate::text_scale::get(), rect)
}

fn in_rect((x, y): (i32, i32), (ox, oy): (i32, i32), scale: f64, rect: &HitRect) -> bool {
    rect.contains((x - ox) as f64 / scale, (y - oy) as f64 / scale)
}

/// The monitor under the pointer ("\\.\DISPLAY2", as Tauri names it) and the pointer in physical px.
fn cursor() -> Option<(String, (i32, i32))> {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p) }.ok()?;
    let monitor = unsafe { MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFOEXW { monitorInfo: MONITORINFO { cbSize: std::mem::size_of::<MONITORINFOEXW>() as u32, ..Default::default() }, ..Default::default() };
    if !unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) }.as_bool() {
        return None;
    }
    let len = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
    Some((String::from_utf16_lossy(&info.szDevice[..len]), (p.x, p.y)))
}

/// What a change of monitors shows in: names, places, sizes, scales and work areas.
fn signature(app: &AppHandle) -> String {
    app.available_monitors()
        .unwrap_or_default()
        .iter()
        .map(|m| {
            let (p, s, w) = (m.position(), m.size(), m.work_area());
            format!("{:?}@{},{} {}x{} {} {},{} {}x{}", m.name(), p.x, p.y, s.width, s.height, m.scale_factor(), w.position.x, w.position.y, w.size.width, w.size.height)
        })
        .collect::<Vec<_>>()
        .join("|")
}

/// A monitor for the status alert: its device path (the same monitor on the same port), the name it gives itself, its refresh rate,
/// and whether it is the laptop's own screen.
#[derive(Clone, PartialEq, Debug)]
struct Screen {
    id: String,
    name: String,
    hz: Option<u32>,
    builtin: bool,
}

/// One monitor that came, went or changed its refresh rate, for the page (status.ts displayAlert).
#[derive(Serialize, Clone, PartialEq, Debug)]
struct ScreenChange {
    name: String,
    hz: Option<u32>,
    connected: bool,
    builtin: bool,
}

/// The monitors on now; None when Windows could not tell.
fn screens_now() -> Option<Vec<Screen>> {
    let wide = |w: &[u16]| String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())]).trim().to_string();
    unsafe {
        let (mut path_count, mut mode_count) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count) != ERROR_SUCCESS {
            return None;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut path_count, paths.as_mut_ptr(), &mut mode_count, modes.as_mut_ptr(), None) != ERROR_SUCCESS {
            return None;
        }
        let mut screens: Vec<Screen> = Vec::new();
        for path in &paths[..path_count as usize] {
            let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            target.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
            target.header.size = std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
            target.header.adapterId = path.targetInfo.adapterId;
            target.header.id = path.targetInfo.id;
            if DisplayConfigGetDeviceInfo(&mut target.header) != 0 {
                continue;
            }
            // A monitor duplicated onto two outputs is one monitor.
            let id = wide(&target.monitorDevicePath);
            if id.is_empty() || screens.iter().any(|s| s.id == id) {
                continue;
            }
            let rate = path.targetInfo.refreshRate;
            let hz = (rate.Denominator != 0).then(|| (f64::from(rate.Numerator) / f64::from(rate.Denominator)).round() as u32).filter(|&hz| hz > 0);
            screens.push(Screen { id, name: wide(&target.monitorFriendlyDeviceName), hz, builtin: crate::brightness::embedded(target.outputTechnology) });
        }
        Some(screens)
    }
}

/// What changed between two readings: the monitors that came (with their refresh rate), the ones that went, and the ones that stayed
/// at another refresh rate.
fn screen_changes(before: &[Screen], now: &[Screen]) -> Vec<ScreenChange> {
    let came = now.iter().filter(|s| before.iter().all(|b| b.id != s.id || (b.hz != s.hz && s.hz.is_some())));
    let went = before.iter().filter(|b| now.iter().all(|s| s.id != b.id));
    came.map(|s| ScreenChange { name: s.name.clone(), hz: s.hz, connected: true, builtin: s.builtin })
        .chain(went.map(|b| ScreenChange { name: b.name.clone(), hz: None, connected: false, builtin: b.builtin }))
        .collect()
}

/// The monitor the pointer has stayed on for `DWELL`, told once each time it changes.
#[derive(Default)]
struct Dwell {
    seen: Option<String>,
    since: Option<Instant>,
    told: Option<String>,
}

impl Dwell {
    fn step(&mut self, seen: Option<String>, now: Instant) -> Option<String> {
        if seen != self.seen || self.since.is_none() {
            self.seen = seen;
            self.since = Some(now);
        }
        let stayed = self.since.is_some_and(|t| now.duration_since(t) >= DWELL);
        if stayed && self.seen.is_some() && self.seen != self.told {
            self.told = self.seen.clone();
            return self.told.clone();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(id: &str, hz: Option<u32>) -> Screen {
        Screen { id: id.into(), name: id.to_uppercase(), hz, builtin: id == "panel" }
    }

    #[test]
    fn screens_that_came_went_or_changed_their_rate() {
        let before = [screen("panel", Some(120)), screen("dell", Some(60))];
        assert!(screen_changes(&before, &before).is_empty());
        let docked = [screen("panel", Some(120)), screen("dell", Some(60)), screen("lg", Some(144))];
        assert_eq!(screen_changes(&before, &docked), vec![ScreenChange { name: "LG".into(), hz: Some(144), connected: true, builtin: false }]);
        let lid_closed = [screen("dell", Some(60))];
        assert_eq!(screen_changes(&before, &lid_closed), vec![ScreenChange { name: "PANEL".into(), hz: None, connected: false, builtin: true }]);
        // Another refresh rate on the same monitor is told; one Windows cannot read is not.
        assert_eq!(screen_changes(&before, &[screen("panel", Some(120)), screen("dell", Some(30))])[0].hz, Some(30));
        assert!(screen_changes(&before, &[screen("panel", Some(120)), screen("dell", None)]).is_empty());
    }

    fn spot(name: &str) -> Spot {
        Spot { monitor: name.into(), line: 0.0, y: 0.0 }
    }

    #[test]
    fn the_notch_follows_only_once_the_pointer_has_stayed() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut d = Dwell::default();
        assert_eq!(d.step(Some("A".into()), at(0)), None);
        assert_eq!(d.step(Some("A".into()), at(350)), Some("A".into()));
        // Told once.
        assert_eq!(d.step(Some("A".into()), at(500)), None);
        // Crossing B on the way back to A moves nothing.
        assert_eq!(d.step(Some("B".into()), at(600)), None);
        assert_eq!(d.step(Some("B".into()), at(900)), None);
        assert_eq!(d.step(Some("A".into()), at(1000)), None);
        assert_eq!(d.step(Some("A".into()), at(1400)), None);
        // Staying on B does.
        assert_eq!(d.step(Some("B".into()), at(1500)), None);
        assert_eq!(d.step(Some("B".into()), at(1849)), None);
        assert_eq!(d.step(Some("B".into()), at(1850)), Some("B".into()));
        // No monitor read: nothing to tell.
        assert_eq!(d.step(None, at(3000)), None);
        assert_eq!(d.step(None, at(4000)), None);
    }

    #[test]
    fn every_present_monitor_but_the_notchs_gets_a_mirror() {
        let spots = [spot("A"), spot("B"), spot("C")];
        let present: Vec<String> = ["A", "B", "C"].map(String::from).to_vec();
        let names = |v: Vec<Spot>| v.into_iter().map(|s| s.monitor).collect::<Vec<_>>();
        assert_eq!(names(mirrored(&spots, Some("B"), Some("A"), &present)), ["A", "C"]);
        // None = the primary.
        assert_eq!(names(mirrored(&spots, None, Some("A"), &present)), ["B", "C"]);
        // C unplugged: no mirror there; the notch's monitor unplugged: the notch is on the primary, which gets none.
        let two: Vec<String> = ["A", "B"].map(String::from).to_vec();
        assert_eq!(names(mirrored(&spots, Some("C"), Some("A"), &two)), ["B"]);
        // A new monitor without a spot yet waits for the frontend's.
        assert_eq!(names(mirrored(&spots[..1], Some("B"), Some("A"), &present)), ["A"]);
        assert!(mirrored(&[], Some("B"), Some("A"), &present).is_empty());
    }

    #[test]
    fn a_shell_reveal_overrides_hiding_only_for_the_summoned_mirror() {
        assert!(mirror_visible(true, false, true));
        assert!(mirror_visible(true, true, true));
        assert!(!mirror_visible(false, false, true));
        assert!(!mirror_visible(false, true, false));
        assert!(mirror_visible(false, false, false));
    }

    #[test]
    fn a_picture_without_a_design_still_reads() {
        // As a notch from before the Style setting sends it; the mirror page draws an empty design as Crest.
        let picture: Picture = serde_json::from_str(r#"{"html":"<div></div>","root":"","theme":"dark","lang":"en","dir":"ltr","images":null}"#).unwrap();
        assert_eq!(picture.design, "");
    }

    #[test]
    fn a_new_mirror_gets_the_current_motion_and_stale_updates_are_ignored() {
        let mut picture = Picture { revision: 10, sequence: 10, ..Picture::default() };
        let newest: Motion = serde_json::from_str(r#"{"revision":10,"sequence":12,"samples":{"5":["scaleY(0.4)","","",""]}}"#).unwrap();
        assert!(picture.update_motion(&newest));
        assert!(!picture.update_motion(&Motion { sequence: 11, ..newest.clone() }));
        assert!(!picture.update_motion(&Motion { revision: 9, sequence: 13, ..newest.clone() }));
        assert!(!picture.update_motion(&Motion { revision: 20, sequence: 21, ..newest }));
        assert_eq!(picture.sequence, 12);
        assert_eq!(picture.motion[&5][0], "scaleY(0.4)");
    }

    #[test]
    fn visual_updates_target_only_visible_mirror_webviews() {
        let visible = vec!["mirror-1".to_owned()];
        assert!(visible_target(&visible, &EventTarget::webview_window("mirror-1")));
        assert!(!visible_target(&visible, &EventTarget::webview_window("mirror-0")));
        assert!(!visible_target(&visible, &EventTarget::webview_window("notch")));
    }

    #[test]
    fn the_hit_zone_scales_with_each_mirrors_monitor() {
        let rect: HitRect = serde_json::from_str(r#"{"x":300,"y":0,"w":160,"h":40}"#).unwrap();
        // A mirror at (1920, 0) on a 150 % monitor at panel scale 1: CSS (300..460, 0..40) is physical 2370..2610, 0..60.
        assert!(in_rect((2400, 30), (1920, 0), 1.5, &rect));
        assert!(!in_rect((2400, 70), (1920, 0), 1.5, &rect));
        assert!(!in_rect((2300, 30), (1920, 0), 1.5, &rect));
        // A monitor left of the primary has negative coordinates.
        assert!(in_rect((-2560 + 450, 10), (-2560, 0), 1.0, &rect));
    }
}
