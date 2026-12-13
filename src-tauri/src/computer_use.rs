//! Windows Computer Use primitives behind the desktop tool bridge.
//!
//! Everything here is a leaf of the existing dispatcher: `desktop_tools`
//! resolves arguments, applies the permission policy and approval broker, and
//! only then calls into this module. Nothing in this file decides whether an
//! action may run â€” it only performs an already-approved action and reports
//! what actually happened.
//!
//! Window enumeration and input go through Win32 (`windows-sys`); screenshots
//! and UI Automation inspection go through bounded PowerShell scripts, the
//! same pattern `desktop_exec` already uses for process listing. No new
//! crates beyond the Win32 feature flags in Cargo.toml.

#![cfg(windows)]

use serde_json::{json, Value};
use std::{
    io::Read,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{GlobalFree, HWND, LPARAM, RECT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEEVENTF_HWHEEL, MOUSEINPUT,
};
use windows_sys::Win32::System::Threading::AttachThreadInput;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumChildWindows, EnumWindows, GetClassNameW,
    GetForegroundWindow, GetSystemMetrics, GetWindowPlacement, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW,
    SetForegroundWindow, ShowWindow, SYSTEM_METRICS_INDEX, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE,
    WINDOWPLACEMENT, WM_CLOSE,
};

#[derive(Debug)]
pub struct CuError {
    pub code: &'static str,
    pub message: String,
}

impl CuError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

type CuResult<T> = Result<T, CuError>;

#[derive(Clone, Debug)]
pub struct WindowInfo {
    pub hwnd: usize,
    pub title: String,
    pub class_name: String,
    pub pid: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub foreground: bool,
    pub minimized: bool,
    pub maximized: bool,
}

impl WindowInfo {
    pub fn to_json(&self) -> Value {
        json!({
            "hwnd": self.hwnd,
            "title": self.title,
            "className": self.class_name,
            "pid": self.pid,
            "x": self.x,
            "y": self.y,
            "width": self.width,
            "height": self.height,
            "foreground": self.foreground,
            "minimized": self.minimized,
            "maximized": self.maximized,
        })
    }
}

fn window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let copied = GetWindowTextW(hwnd, buf.as_mut_ptr(), (len + 1) as i32);
        if copied <= 0 {
            return String::new();
        }
        buf.truncate(copied as usize);
        String::from_utf16_lossy(&buf)
    }
}

fn window_rect(hwnd: HWND) -> (i32, i32, i32, i32) {
    let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let ok = unsafe { GetWindowRect(hwnd, &mut rect) };
    if ok == 0 {
        return (0, 0, 0, 0);
    }
    (rect.left, rect.top, (rect.right - rect.left).max(0), (rect.bottom - rect.top).max(0))
}

fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    pid
}

fn window_class(hwnd: HWND) -> String {
    let mut buf = vec![0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        return String::new();
    }
    buf.truncate(len as usize);
    String::from_utf16_lossy(&buf)
}

pub fn info_for(hwnd: HWND) -> WindowInfo {
    let foreground_hwnd = unsafe { GetForegroundWindow() };
    let (x, y, width, height) = window_rect(hwnd);
    // SW_SHOWMINIMIZED = 2, SW_SHOWMAXIMIZED = 3 (WINDOWPLACEMENT.showCmd).
    let mut placement = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    let placed = unsafe { GetWindowPlacement(hwnd, &mut placement) };
    WindowInfo {
        hwnd: hwnd as usize,
        title: window_title(hwnd),
        class_name: window_class(hwnd),
        pid: window_pid(hwnd),
        x,
        y,
        width,
        height,
        foreground: hwnd == foreground_hwnd && !foreground_hwnd.is_null(),
        minimized: placed != 0 && placement.showCmd == 2,
        maximized: placed != 0 && placement.showCmd == 3,
    }
}

struct CollectState {
    windows: Vec<WindowInfo>,
    limit: usize,
}

unsafe extern "system" fn collect_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let state = &mut *(lparam as *mut CollectState);
    if state.windows.len() >= state.limit {
        return 0;
    }
    if unsafe { IsWindowVisible(hwnd) } == 0 {
        return 1;
    }
    let title = window_title(hwnd);
    if title.trim().is_empty() {
        return 1;
    }
    let mut info = info_for(hwnd);
    info.title = title;
    state.windows.push(info);
    1
}

pub fn list_windows(limit: usize) -> Vec<WindowInfo> {
    let mut state = CollectState { windows: Vec::new(), limit: limit.max(1).min(300) };
    unsafe {
        EnumWindows(Some(collect_window), &mut state as *mut CollectState as LPARAM);
    }
    // Foreground information was captured per window during enumeration, which
    // is when GetForegroundWindow is stable for this snapshot.
    state.windows
}

pub fn list_windows_value(limit: usize) -> Value {
    let windows = list_windows(limit);
    json!({
        "windows": windows.iter().map(WindowInfo::to_json).collect::<Vec<_>>(),
        "count": windows.len(),
    })
}

pub fn active_window() -> CuResult<WindowInfo> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        return Err(CuError::new("no_active_window", "Windows reports no foreground window right now."));
    }
    Ok(info_for(hwnd))
}

pub fn active_window_value() -> CuResult<Value> {
    Ok(active_window()?.to_json())
}

/// First visible window whose title contains `needle` (case-insensitive).
/// Pure matching lives in `title_matches` so it is unit-testable without a
/// desktop.
pub fn title_matches(title: &str, needle: &str) -> bool {
    let needle = needle.trim();
    !needle.is_empty() && title.to_ascii_lowercase().contains(&needle.to_ascii_lowercase())
}

pub fn find_window(title_contains: &str) -> CuResult<WindowInfo> {
    let windows = list_windows(300);
    let exact: Vec<&WindowInfo> = windows
        .iter()
        .filter(|w| w.title.trim().eq_ignore_ascii_case(title_contains.trim()))
        .collect();
    let found: Vec<&WindowInfo> = if exact.len() == 1 {
        exact
    } else {
        windows.iter().filter(|w| title_matches(&w.title, title_contains)).collect()
    };
    match found.len() {
        1 => Ok((*found[0]).clone()),
        0 => Err(CuError::new(
            "window_not_found",
            format!("No open window title contains \"{}\". Nothing was focused or changed.", truncate(title_contains, 80)),
        )),
        n => {
            let candidates: Vec<String> = found
                .iter()
                .take(5)
                .map(|window| truncate(&window.title, 60))
                .collect();
            Err(CuError::new(
                "window_ambiguous",
                format!(
                    "{} windows match \"{}\": {}. Title more of the window, ask the user which one, or close the extras first. Nothing was changed.",
                    n,
                    truncate(title_contains, 80),
                    candidates.join("; ")
                ),
            ))
        }
    }
}

/// Identify the dedicated window a launch just produced, against a
/// before-launch snapshot of (hwnd, title) pairs. A brand-new HWND is
/// preferred; failing that, an existing HWND whose title changed (packaged
/// apps open a new tab in the running instance instead of a new window).
/// Returns the window and whether it pre-existed. Pure and unit-tested;
/// never selects a window by title alone.
pub fn select_dedicated_window(
    before: &[(usize, String)],
    after: &[WindowInfo],
    needle: &str,
) -> Option<(WindowInfo, bool)> {
    if let Some(fresh) = after
        .iter()
        .find(|w| title_matches(&w.title, needle) && !before.iter().any(|(hwnd, _)| *hwnd == w.hwnd))
    {
        return Some((fresh.clone(), false));
    }
    after
        .iter()
        .find(|w| {
            title_matches(&w.title, needle)
                && before
                    .iter()
                    .any(|(hwnd, title)| *hwnd == w.hwnd && title != &w.title)
        })
        .map(|changed| (changed.clone(), true))
}

pub fn focus_window(title_contains: &str) -> CuResult<Value> {
    let info = focus_window_info(title_contains)?;
    Ok(json!({
        "focused": true,
        "window": info.to_json(),
        "note": "The window is now in the foreground. Re-observe before acting on it.",
    }))
}

/// Focus one exact window by handle. Several windows can share a title
/// (three "New Tab - Google Chrome" windows); a handle from
/// list_open_windows is the only unambiguous target then.
pub fn focus_window_hwnd(hwnd: usize) -> CuResult<Value> {
    if hwnd == 0 {
        return Err(CuError::new("invalid_arguments", "focus_window needs a window title or a nonzero hwnd from list_open_windows."));
    }
    let info = info_for(hwnd as HWND);
    if info.pid == 0 || info.title.is_empty() {
        return Err(CuError::new(
            "window_not_found",
            format!("No open window with handle {hwnd} exists. List open windows and retry with a current handle."),
        ));
    }
    if !focus_window_handle(info.hwnd) {
        return Err(CuError::new(
            "focus_failed",
            format!(
                "Windows did not bring \"{}\" (handle {hwnd}) to the foreground, so nothing was sent to it.",
                truncate(&info.title, 80)
            ),
        ));
    }
    let refreshed = info_for(hwnd as HWND);
    Ok(json!({
        "focused": true,
        "window": refreshed.to_json(),
        "note": "The window is now in the foreground. Re-observe before acting on it.",
    }))
}

pub fn focus_window_info(title_contains: &str) -> CuResult<WindowInfo> {
    let info = find_window(title_contains)?;
    if !focus_window_handle(info.hwnd) {
        return Err(CuError::new(
            "focus_failed",
            format!(
                "Windows did not bring \"{}\" to the foreground, so nothing was sent to it.",
                truncate(&info.title, 80)
            ),
        ));
    }
    Ok(info_for(info.hwnd as HWND))
}

pub fn window_action(title_contains: &str, action: &str) -> CuResult<Value> {
    let info = find_window(title_contains)?;
    let hwnd = info.hwnd as HWND;
    let cmd = match action {
        "minimize" => SW_MINIMIZE as i32,
        "maximize" => SW_MAXIMIZE as i32,
        "restore" => SW_RESTORE as i32,
        _ => {
            return Err(CuError::new(
                "invalid_arguments",
                format!("Unknown window action \"{}\".", truncate(action, 40)),
            ))
        }
    };
    unsafe {
        ShowWindow(hwnd, cmd);
    }
    thread::sleep(Duration::from_millis(120));
    Ok(json!({
        "done": true,
        "action": action,
        "window": info_for(hwnd).to_json(),
    }))
}

pub fn close_window(title_contains: &str) -> CuResult<Value> {
    let info = find_window(title_contains)?;
    close_window_handle(info.hwnd)
}

pub fn close_window_handle(hwnd: usize) -> CuResult<Value> {
    let info = info_for(hwnd as HWND);
    let hwnd = info.hwnd as HWND;
    // WM_CLOSE asks the window to close; an app with unsaved work may show its
    // own save prompt instead. The result therefore says only that the close
    // was requested â€” callers must re-list windows to confirm it is gone.
    let ok = unsafe { PostMessageW(hwnd, WM_CLOSE as u32, 0, 0) };
    if ok == 0 {
        return Err(CuError::new(
            "close_failed",
            format!("Windows refused the close request for \"{}\".", truncate(&info.title, 80)),
        ));
    }
    thread::sleep(Duration::from_millis(250));
    Ok(json!({
        "closeRequested": true,
        "window": info.to_json(),
        "note": "The close was requested, not confirmed. List windows again to check whether it closed or is asking to save.",
    }))
}

pub fn application_status(name: &str) -> Value {
    let windows = list_windows(300);
    let matches: Vec<&WindowInfo> = windows.iter().filter(|w| title_matches(&w.title, name)).collect();
    json!({
        "name": name,
        "running": !matches.is_empty(),
        "windows": matches.iter().map(|w| w.to_json()).collect::<Vec<_>>(),
    })
}

// â”€â”€â”€ Screen geometry and input â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€

const SM_XVIRTUALSCREEN: SYSTEM_METRICS_INDEX = 76;
const SM_YVIRTUALSCREEN: SYSTEM_METRICS_INDEX = 77;
const SM_CXVIRTUALSCREEN: SYSTEM_METRICS_INDEX = 78;
const SM_CYVIRTUALSCREEN: SYSTEM_METRICS_INDEX = 79;

pub fn virtual_screen() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        )
    }
}

/// Map absolute screen pixels onto SendInput's normalized 0..=65535 space.
/// Pure so the math is testable without touching the desktop.
pub fn normalized_point(x: i32, y: i32, vx: i32, vy: i32, vw: i32, vh: i32) -> Option<(i32, i32)> {
    if x < vx || y < vy || x >= vx + vw || y >= vy + vh {
        return None;
    }
    let nx = if vw <= 1 { 0 } else { ((x - vx) as i64 * 65535 / (vw - 1) as i64) as i32 };
    let ny = if vh <= 1 { 0 } else { ((y - vy) as i64 * 65535 / (vh - 1) as i64) as i32 };
    Some((nx, ny))
}

fn checked_point(x: i32, y: i32) -> CuResult<(i32, i32)> {
    let (vx, vy, vw, vh) = virtual_screen();
    normalized_point(x, y, vx, vy, vw, vh).ok_or_else(|| {
        CuError::new(
            "outside_screen",
            format!(
                "Point ({x}, {y}) is outside the virtual screen ({vx}, {vy}, {vw}x{vh}). Nothing was clicked; re-observe the screen and retry with current coordinates."
            ),
        )
    })
}

fn send_inputs(inputs: &[INPUT]) -> CuResult<()> {
    if inputs.is_empty() {
        return Ok(());
    }
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr() as *mut INPUT,
            std::mem::size_of::<INPUT>() as i32,
        )
    };
    if sent as usize != inputs.len() {
        return Err(CuError::new(
            "input_failed",
            format!(
                "Windows accepted {sent} of {} input events, so the action was not completed as requested.",
                inputs.len()
            ),
        ));
    }
    Ok(())
}

fn mouse_input(dx: i32, dy: i32, flags: u32, data: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn absolute_move(x: i32, y: i32) -> CuResult<INPUT> {
    let (nx, ny) = checked_point(x, y)?;
    Ok(mouse_input(nx, ny, MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_MOVE, 0))
}

pub fn mouse_move(x: i32, y: i32) -> CuResult<Value> {
    send_inputs(&[absolute_move(x, y)?])?;
    Ok(json!({ "moved": true, "x": x, "y": y }))
}

fn button_flags(button: &str) -> CuResult<(u32, u32)> {
    match button.trim().to_ascii_lowercase().as_str() {
        "left" | "" => Ok((MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)),
        "right" => Ok((MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)),
        "middle" => Ok((MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP)),
        other => Err(CuError::new(
            "invalid_arguments",
            format!("Unknown mouse button \"{}\". Use left, right, or middle.", truncate(other, 40)),
        )),
    }
}

pub fn mouse_click(x: i32, y: i32, button: &str, double: bool) -> CuResult<Value> {
    let (down, up) = button_flags(button)?;
    let (nx, ny) = checked_point(x, y)?;
    let mut inputs = vec![mouse_input(nx, ny, MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_MOVE, 0)];
    let click = |list: &mut Vec<INPUT>| {
        list.push(mouse_input(nx, ny, down, 0));
        list.push(mouse_input(nx, ny, up, 0));
    };
    click(&mut inputs);
    if double {
        click(&mut inputs);
    }
    send_inputs(&inputs)?;
    Ok(json!({ "clicked": true, "x": x, "y": y, "button": button, "double": double }))
}

pub fn mouse_drag(x1: i32, y1: i32, x2: i32, y2: i32) -> CuResult<Value> {
    let start = absolute_move(x1, y1)?;
    let (down, up) = button_flags("left")?;
    let mut inputs = vec![start, mouse_input(0, 0, down, 0)];
    // Interpolated absolute moves so the drag follows a path a human would.
    let steps = 12;
    for i in 1..=steps {
        let x = x1 + (x2 - x1) * i as i32 / steps as i32;
        let y = y1 + (y2 - y1) * i as i32 / steps as i32;
        inputs.push(absolute_move(x, y)?);
    }
    inputs.push(mouse_input(0, 0, up, 0));
    send_inputs(&inputs)?;
    Ok(json!({ "dragged": true, "fromX": x1, "fromY": y1, "toX": x2, "toY": y2 }))
}

pub fn mouse_scroll(x: i32, y: i32, delta_x: i32, delta_y: i32) -> CuResult<Value> {
    if delta_y.abs() > 2400 || delta_x.abs() > 2400 {
        return Err(CuError::new(
            "invalid_arguments",
            "Scroll deltas are bounded to 2400 units (20 notches) per call.",
        ));
    }
    let mut inputs = vec![absolute_move(x, y)?];
    if delta_y != 0 {
        inputs.push(mouse_input(0, 0, MOUSEEVENTF_WHEEL, delta_y as u32));
    }
    if delta_x != 0 {
        inputs.push(mouse_input(0, 0, MOUSEEVENTF_HWHEEL, delta_x as u32));
    }
    send_inputs(&inputs)?;
    Ok(json!({ "scrolled": true, "x": x, "y": y, "deltaX": delta_x, "deltaY": delta_y }))
}

/// Virtual-key codes for the names a model is offered. Pure and unit-tested.
pub fn virtual_key(name: &str) -> Option<u16> {
    let key = name.trim().to_ascii_lowercase();
    let named = match key.as_str() {
        "enter" | "return" => Some(0x0D),
        "tab" => Some(0x09),
        "escape" | "esc" => Some(0x1B),
        "backspace" => Some(0x08),
        "delete" | "del" => Some(0x2E),
        "insert" => Some(0x2D),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" => Some(0x21),
        "pagedown" => Some(0x22),
        "up" | "arrowup" => Some(0x26),
        "down" | "arrowdown" => Some(0x28),
        "left" | "arrowleft" => Some(0x25),
        "right" | "arrowright" => Some(0x27),
        "space" | "spacebar" | " " => Some(0x20),
        "ctrl" | "control" => Some(0x11),
        "alt" => Some(0x12),
        "shift" => Some(0x10),
        "win" | "meta" | "lwin" => Some(0x5B),
        "capslock" => Some(0x14),
        "printscreen" => Some(0x2C),
        "scrolllock" => Some(0x91),
        "numlock" => Some(0x90),
        "pause" => Some(0x13),
        "plus" => Some(0xBB),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    if key.starts_with('f') {
        if let Ok(n) = key[1..].parse::<u16>() {
            if (1..=12).contains(&n) {
                return Some(0x70 + n - 1);
            }
        }
        return None;
    }
    let bytes = key.as_bytes();
    if bytes.len() == 1 {
        let c = bytes[0];
        if c.is_ascii_alphanumeric() {
            return Some(c.to_ascii_uppercase() as u16);
        }
        // OEM punctuation virtual-key codes, so a model naming "." or "-"
        // gets the key it meant instead of an invalid_arguments rejection.
        return match c {
            b'.' => Some(0xBE),
            b',' => Some(0xBC),
            b'-' => Some(0xBD),
            b'=' => Some(0xBB),
            b'[' => Some(0xDB),
            b']' => Some(0xDD),
            b';' => Some(0xBA),
            b'\'' => Some(0xDE),
            b'`' => Some(0xC0),
            b'\\' => Some(0xDC),
            b'/' => Some(0xBF),
            _ => None,
        };
    }
    None
}

/// Split a combination written as one string ("ctrl+s") into validated key
/// names. Returns Err with the offending part so the caller can reject the
/// whole call before any key is sent.
pub fn split_key_combination(key: &str) -> Result<Vec<String>, String> {
    let parts: Vec<String> = key
        .split('+')
        .map(|part| part.trim().to_string())
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() {
        return Err("keyboard_press needs a key name such as Enter, Tab, Escape, an arrow, F5, or a single letter or digit (for example \"ctrl+s\" is a hotkey, use keyboard_hotkey).".to_string());
    }
    for part in &parts {
        if virtual_key(part).is_none() {
            return Err(format!(
                "Unknown key \"{}\". Use Enter, Tab, Escape, Backspace, Delete, arrows, Home, End, PageUp, PageDown, F1-F12, Space, or a single letter, digit or punctuation name.",
                truncate(part, 40)
            ));
        }
    }
    Ok(parts)
}

fn key_input(vk: u16, down: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if down { 0 } else { KEYEVENTF_KEYUP },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn focus_for_keys(window_title_contains: Option<&str>) -> CuResult<()> {
    if let Some(title) = window_title_contains.map(str::trim).filter(|t| !t.is_empty()) {
        focus_window_info(title)?;
    }
    Ok(())
}

pub fn keyboard_type(text: &str, window_title_contains: Option<&str>) -> CuResult<Value> {
    if text.chars().count() > 5000 {
        return Err(CuError::new(
            "invalid_arguments",
            "Keyboard text is bounded to 5000 characters per call; split it into several calls.",
        ));
    }
    // Typing is chunked with a foreground re-check before every chunk: on a
    // live desktop the user (or another app) can steal focus between the
    // focus call and the keystrokes, and text must never keep flowing into
    // the wrong window. A mismatch stops the type mid-way and says so.
    let target_hwnd = if let Some(title) = window_title_contains.map(str::trim).filter(|t| !t.is_empty()) {
        focus_window_info(title)?.hwnd
    } else {
        active_window()?.hwnd
    };
    let foreground_ok = |hwnd: usize| unsafe { GetForegroundWindow() as usize == hwnd };
    if !foreground_ok(target_hwnd) {
        return Err(CuError::new(
            "window_not_foreground",
            "The target window is not in the foreground, so nothing was typed.",
        ));
    }
    // Long text goes through the clipboard: WinUI/RichEdit editors coalesce
    // rapid KEYEVENTF_UNICODE batches into composition repeats of the final
    // character (observed live in Windows 11 Notepad), while a paste lands
    // the exact string. The previous clipboard text is restored afterwards.
    if text.chars().count() > 20 {
        let previous = clipboard_read().ok().and_then(|v| v.get("text").and_then(Value::as_str).map(str::to_string));
        clipboard_write(text)?;
        if !foreground_ok(target_hwnd) {
            if let Some(old) = previous {
                let _ = clipboard_write(&old);
            }
            return Err(CuError::new(
                "window_changed",
                "The foreground window changed before the paste, so nothing was pasted.",
            ));
        }
        let hotkey = keyboard_hotkey(&["ctrl".to_string(), "v".to_string()], None);
        if let Some(old) = previous {
            let _ = clipboard_write(&old);
        }
        hotkey?;
        return Ok(json!({
            "typed": true,
            "characters": text.chars().count(),
            "window": window_title_contains.unwrap_or(""),
            "via": "clipboard_paste",
        }));
    }
    let chars: Vec<char> = text.chars().collect();
    let total_chars = chars.len();
    let mut typed_chars = 0usize;
    for chunk in chars.chunks(25) {
        if !foreground_ok(target_hwnd) {
            return Err(CuError::new(
                "window_changed",
                format!(
                    "The foreground window changed while typing after {typed_chars} of {total_chars} characters, so typing stopped there. Re-observe and retry the remainder."
                ),
            ));
        }
        let chunk_text: String = chunk.iter().collect();
        // One SendInput batch per character with a small pause: RichEdit and
        // Chromium editors coalesce back-to-back KEYEVENTF_UNICODE events
        // into composition repeats of the final character when they arrive
        // in a single large batch.
        for unit in chunk_text.encode_utf16() {
            let pair = [
                INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: 0,
                            wScan: unit,
                            dwFlags: KEYEVENTF_UNICODE,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                },
                INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: 0,
                            wScan: unit,
                            dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                },
            ];
            send_keyboard(&pair)?;
            thread::sleep(Duration::from_millis(2));
        }
        typed_chars += chunk.len();
    }
    Ok(json!({
        "typed": true,
        "characters": typed_chars,
        "window": window_title_contains.unwrap_or(""),
    }))
}

fn send_keyboard(inputs: &[INPUT]) -> CuResult<()> {
    // SendInput for keyboard events must not be interrupted by the mouse
    // events a stale-bounds check might expect; a plain call is the contract.
    let _ = inputs.len();
    send_inputs(inputs)
}

pub fn keyboard_press(key: &str, window_title_contains: Option<&str>) -> CuResult<Value> {
    // Validate the whole key (or combination) before anything is focused or
    // sent: a malformed call must fail cleanly, never half-press a chord.
    // A combination written as one string ("ctrl+s") is a hotkey in
    // everything but name, so it is routed to the hotkey path.
    let parts = split_key_combination(key).map_err(|message| CuError::new("invalid_arguments", message))?;
    focus_for_keys(window_title_contains)?;
    if parts.len() > 1 {
        let mut inputs = Vec::new();
        let vks: Vec<u16> = parts.iter().filter_map(|part| virtual_key(part)).collect();
        for vk in &vks {
            inputs.push(key_input(*vk, true));
        }
        for vk in vks.iter().rev() {
            inputs.push(key_input(*vk, false));
        }
        send_inputs(&inputs)?;
        return Ok(json!({ "pressed": true, "keys": parts, "via": "hotkey" }));
    }
    let vk = virtual_key(&parts[0]).expect("split_key_combination validated the key");
    send_inputs(&[key_input(vk, true), key_input(vk, false)])?;
    Ok(json!({ "pressed": true, "key": key.trim() }))
}

pub fn keyboard_hotkey(keys: &[String], window_title_contains: Option<&str>) -> CuResult<Value> {
    if keys.is_empty() || keys.len() > 6 {
        return Err(CuError::new("invalid_arguments", "A hotkey needs between 1 and 6 keys."));
    }
    let mut vks = Vec::new();
    for key in keys {
        vks.push(virtual_key(key).ok_or_else(|| {
            CuError::new(
                "invalid_arguments",
                format!("Unknown key \"{}\".", truncate(key, 40)),
            )
        })?);
    }
    focus_for_keys(window_title_contains)?;
    let mut inputs = Vec::new();
    for vk in &vks {
        inputs.push(key_input(*vk, true));
    }
    for vk in vks.iter().rev() {
        inputs.push(key_input(*vk, false));
    }
    send_inputs(&inputs)?;
    Ok(json!({ "pressed": true, "keys": keys }))
}

// â”€â”€â”€ Clipboard â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€

use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

/// CF_UNICODETEXT clipboard format (Windows clipboard-format constant).
const CF_UNICODETEXT: u32 = 13;

fn open_clipboard() -> CuResult<()> {
    for _ in 0..10 {
        if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err(CuError::new("clipboard_busy", "The clipboard is busy in another application. Retry shortly."))
}

pub fn clipboard_read() -> CuResult<Value> {
    open_clipboard()?;
    let text = unsafe {
        let handle = GetClipboardData(CF_UNICODETEXT as u32);
        if handle.is_null() {
            CloseClipboard();
            return Err(CuError::new("clipboard_empty", "The clipboard holds no Unicode text right now."));
        }
        let ptr = GlobalLock(handle) as *const u16;
        if ptr.is_null() {
            CloseClipboard();
            return Err(CuError::new("clipboard_failed", "Windows refused to lock the clipboard contents."));
        }
        let mut units: Vec<u16> = Vec::new();
        let mut i = 0usize;
        while i < 20000 {
            let unit = *ptr.add(i);
            if unit == 0 {
                break;
            }
            units.push(unit);
            i += 1;
        }
        GlobalUnlock(handle);
        CloseClipboard();
        String::from_utf16_lossy(&units)
    };
    Ok(json!({ "text": text, "characters": text.chars().count() }))
}

pub fn clipboard_write(text: &str) -> CuResult<Value> {
    if text.chars().count() > 50000 {
        return Err(CuError::new("invalid_arguments", "Clipboard text is bounded to 50000 characters per call."));
    }
    open_clipboard()?;
    unsafe {
        EmptyClipboard();
        let mut units: Vec<u16> = text.encode_utf16().collect();
        units.push(0);
        let bytes = (units.len() * 2) as usize;
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if handle.is_null() {
            CloseClipboard();
            return Err(CuError::new("clipboard_failed", "Windows could not allocate clipboard memory."));
        }
        let ptr = GlobalLock(handle) as *mut u16;
        if ptr.is_null() {
            GlobalFree(handle);
            CloseClipboard();
            return Err(CuError::new("clipboard_failed", "Windows refused to lock the new clipboard contents."));
        }
        std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len());
        GlobalUnlock(handle);
        let placed = SetClipboardData(CF_UNICODETEXT as u32, handle);
        CloseClipboard();
        if placed.is_null() {
            GlobalFree(handle);
            return Err(CuError::new("clipboard_failed", "Windows refused the new clipboard contents."));
        }
    }
    Ok(json!({ "written": true, "characters": text.chars().count() }))
}

// â”€â”€â”€ PowerShell-backed screenshot and UI Automation â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€â”€

fn run_powershell_bounded(script: &str, timeout: Duration) -> CuResult<String> {
    let mut child = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| CuError::new("powershell_unavailable", format!("Could not start PowerShell: {e}")))?;
    let mut stdout_handle = child.stdout.take();
    let reader = thread::spawn(move || {
        let mut buf = String::new();
        if let Some(mut handle) = stdout_handle.take() {
            let _ = handle.read_to_string(&mut buf);
        }
        buf
    });
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => break,
            Ok(None) => {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(CuError::new("powershell_timeout", "The desktop inspection timed out; nothing was changed."));
                }
                thread::sleep(Duration::from_millis(60));
            }
            Err(e) => {
                return Err(CuError::new(
                    "powershell_failed",
                    format!("Waiting for PowerShell failed: {e}"),
                ))
            }
        }
    }
    let out = reader.join().unwrap_or_default();
    Ok(out.trim().to_string())
}

/// Native GDI screen capture. (A PowerShell/System.Drawing version was tried
/// first; antivirus script-content heuristics block that pattern outright, so
/// capture goes through BitBlt + GetDIBits and a small PNG encoder instead.)
/// Per-user screenshot store: %APPDATA%\VupsRouter\screenshots on Windows
/// (dirs::data_dir), never a hardcoded personal directory.
pub fn screenshots_dir() -> std::path::PathBuf {
    dirs::data_dir()
        .map(|d| d.join("VupsRouter").join("screenshots"))
        .unwrap_or_else(|| std::env::temp_dir().join("vupsrouter-screenshots"))
}

pub fn capture_screen(scope: &str, max_width: i32) -> CuResult<Value> {
    capture_screen_scoped(scope, max_width, None)
}

pub fn capture_screen_scoped(scope: &str, max_width: i32, title_contains: Option<&str>) -> CuResult<Value> {
    let max_width = max_width.clamp(320, 2560);
    let requested_title = title_contains.map(str::trim).filter(|title| !title.is_empty());
    let previous_foreground = active_window().ok();
    // A named-window capture must prove the pixels are that window's: bring
    // it to the foreground first (restoring it if minimized) and re-read its
    // bounds, instead of BitBlt-ing whatever happens to cover its rectangle.
    // A full-desktop or active-window capture makes no such claim.
    let target_window = if let Some(title) = requested_title {
        let info = find_window(title)?;
        if !focus_window_handle(info.hwnd) {
            return Err(CuError::new(
                "window_focus_failed",
                format!(
                    "The window \"{}\" could not be brought to the foreground, so a screenshot of it was not captured. Nothing was reported as captured.",
                    truncate(&info.title, 80)
                ),
            ));
        }
        Some(info_for(info.hwnd as HWND))
    } else if scope.trim().eq_ignore_ascii_case("active_window") {
        active_window().ok()
    } else {
        None
    };
    let effective_scope = if title_contains.map(str::trim).is_some_and(|title| !title.is_empty()) {
        "window"
    } else {
        scope
    };
    let (x, y, w, h) = match &target_window {
        Some(info) if info.width > 0 && info.height > 0 => (info.x, info.y, info.width, info.height),
        _ => virtual_screen(),
    };
    if w <= 0 || h <= 0 {
        return Err(CuError::new("capture_failed", "The screen area to capture has no size; nothing was captured."));
    }
    let (png_path, width, height) = capture_png(x, y, w, h, max_width)?;
    // The foreground must still be the requested window at capture time; if
    // it changed underneath us the pixels cannot be claimed as that window's.
    let mut verified_target = false;
    if requested_title.is_some() {
        let still_target = matches!(
            (&target_window, active_window()),
            (Some(info), Ok(active)) if active.hwnd == info.hwnd
        );
        if !still_target {
            let _ = std::fs::remove_file(&png_path);
            return Err(CuError::new(
                "verification_failed",
                "The foreground window changed while the screenshot was being captured, so the image cannot be verified as the requested window. Nothing was reported as captured; try again.",
            ));
        }
        verified_target = true;
    }
    // Hand the foreground back to whatever the user was doing before.
    if requested_title.is_some() {
        if let Some(previous) = &previous_foreground {
            let target_hwnd_now = target_window.as_ref().map(|info| info.hwnd).unwrap_or(0);
            if previous.hwnd != target_hwnd_now {
                let _ = focus_window_handle(previous.hwnd);
            }
        }
    }
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let target_hwnd = target_window.as_ref().map(|info| info.hwnd).unwrap_or(0);
    let screenshot_id = format!("shot-{millis}-{target_hwnd:x}");
    let active = active_window().map(|w| w.title).unwrap_or_default();
    let mut result = json!({
        "screenshotId": screenshot_id,
        "path": png_path,
        "width": width,
        "height": height,
        "scope": effective_scope,
        "activeWindow": active,
        "captureStatus": "captured",
        "note": "Screenshot saved as PNG at path. Coordinates for mouse tools are in original screen pixels, not scaled image pixels.",
    });
    result["captureKind"] = json!(match effective_scope {
        "window" => "target_window",
        "active_window" => "active_window",
        _ => "desktop",
    });
    if let Some(info) = &target_window {
        result["targetHwnd"] = json!(info.hwnd);
        result["targetPid"] = json!(info.pid);
        result["targetTitle"] = json!(info.title);
        result["verifiedTarget"] = json!(verified_target);
    }
    // Deliverable copy: JPEG in the per-user screenshots directory plus its
    // data URL for direct chat rendering. Conversion only (load PNG, save
    // JPEG) — no screen capture inside PowerShell.
    let shots_dir = screenshots_dir();
    if std::fs::create_dir_all(&shots_dir).is_ok() {
        let jpg_path = shots_dir.join(format!("{screenshot_id}.jpg"));
        let script = format!(
            "$ErrorActionPreference='Stop'; \
             Add-Type -AssemblyName System.Drawing; \
             $img=[System.Drawing.Image]::FromFile('{png}'); \
             $codec=[System.Drawing.Imaging.ImageCodecInfo]::GetImageEncoders()|Where-Object{{$_.MimeType -eq 'image/jpeg'}}; \
             $enc=New-Object System.Drawing.Imaging.EncoderParameters(1); \
             $enc.Param[0]=New-Object System.Drawing.Imaging.EncoderParameter([System.Drawing.Imaging.Encoder]::Quality,[long]72); \
             $img.Save('{jpg}',$codec,$enc); $img.Dispose(); \
             Write-Output ([Convert]::ToBase64String([IO.File]::ReadAllBytes('{jpg}'))); \
             Write-Output ([DateTime]::UtcNow.ToString('o')); \
             Write-Output ((Get-FileHash -Algorithm SHA256 -LiteralPath '{jpg}').Hash.ToLowerInvariant())",
            png = png_path.replace('\'', "''"),
            jpg = jpg_path.to_string_lossy().replace('\'', "''"),
        );
        if let Ok(output) = run_powershell_with_env(&script, Duration::from_secs(25), &[]) {
            let mut lines = output.lines();
            let b64 = lines.next().unwrap_or("").trim();
            let iso = lines.next().unwrap_or("").trim();
            let hash = lines.next().unwrap_or("").trim();
            if b64.len() > 100 && b64.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '=') {
                result["path"] = json!(jpg_path.to_string_lossy());
                result["pngPath"] = json!(png_path);
                result["mimeType"] = json!("image/jpeg");
                result["dataUrl"] = json!(format!("data:image/jpeg;base64,{b64}"));
                result["capturedAt"] = json!(iso);
                if hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
                    result["sha256"] = json!(hash);
                }
                result["note"] = json!("Screenshot delivered inline as dataUrl and saved under the per-user VupsRouter screenshots folder. Coordinates for mouse tools are in original screen pixels, not scaled image pixels.");
            }
        }
    }
    Ok(result)
}

fn capture_png(x: i32, y: i32, w: i32, h: i32, max_width: i32) -> CuResult<(String, i32, i32)> {
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, SRCCOPY,
    };
    let (pixels, lines) = unsafe {
        let screen_dc = GetDC(std::ptr::null_mut());
        if screen_dc.is_null() {
            return Err(CuError::new("capture_failed", "Windows would not provide a screen device context."));
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        let bitmap = CreateCompatibleBitmap(screen_dc, w, h);
        if mem_dc.is_null() || bitmap.is_null() {
            if !bitmap.is_null() {
                DeleteObject(bitmap);
            }
            if !mem_dc.is_null() {
                DeleteDC(mem_dc);
            }
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            return Err(CuError::new("capture_failed", "Windows would not allocate the capture bitmap."));
        }
        let old = SelectObject(mem_dc, bitmap);
        BitBlt(mem_dc, 0, 0, w, h, screen_dc, x, y, SRCCOPY);
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0,
                biSizeImage: (w as u64 * h as u64 * 4) as u32,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [Default::default()],
        };
        let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
        let lines = GetDIBits(
            mem_dc,
            bitmap,
            0,
            h as u32,
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            &mut info,
            DIB_RGB_COLORS,
        );
        SelectObject(mem_dc, old);
        DeleteObject(bitmap);
        DeleteDC(mem_dc);
        ReleaseDC(std::ptr::null_mut(), screen_dc);
        (buf, lines)
    };
    if lines == 0 {
        return Err(CuError::new("capture_failed", "Windows returned no screenshot pixels."));
    }
    let step = if w > max_width { ((w + max_width - 1) / max_width).max(1) } else { 1 };
    let out_w = w / step;
    let out_h = h / step;
    let png = encode_png_rgb(&pixels, w, h, step);
    let dir = std::env::temp_dir().join("vupsrouter-computer-use");
    std::fs::create_dir_all(&dir)
        .map_err(|e| CuError::new("capture_failed", format!("Could not create the screenshot folder: {e}")))?;
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let path = dir.join(format!("capture-{millis}.png"));
    std::fs::write(&path, &png)
        .map_err(|e| CuError::new("capture_failed", format!("Could not save the screenshot: {e}")))?;
    Ok((path.to_string_lossy().into_owned(), out_w, out_h))
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, entry) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB88320 ^ (c >> 1) } else { c >> 1 };
        }
        *entry = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_data = Vec::with_capacity(4 + data.len());
    crc_data.extend_from_slice(kind);
    crc_data.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_data).to_be_bytes());
}

/// Encode BGRA pixels as PNG RGB. `step` subsamples columns/rows for width
/// bounding. PNG IDAT uses zlib stored blocks (valid PNG, no compression
/// library needed); screenshots are saved files, not wire payloads.
fn encode_png_rgb(bgra: &[u8], w: i32, h: i32, step: i32) -> Vec<u8> {
    let out_w = (w / step).max(1);
    let out_h = (h / step).max(1);
    let mut raw: Vec<u8> = Vec::with_capacity((out_w as usize * 3 + 1) * out_h as usize);
    for row in 0..out_h {
        raw.push(0);
        let src_y = (row * step) as usize;
        for col in 0..out_w {
            let src_x = (col * step) as usize;
            let idx = (src_y * w as usize + src_x) * 4;
            raw.push(bgra[idx + 2]);
            raw.push(bgra[idx + 1]);
            raw.push(bgra[idx]);
        }
    }
    let mut zlib: Vec<u8> = vec![0x78, 0x01];
    let mut offset = 0usize;
    loop {
        let remaining = raw.len() - offset;
        let take = remaining.min(65535);
        let last = offset + take >= raw.len();
        zlib.push(if last { 1 } else { 0 });
        zlib.extend_from_slice(&(take as u16).to_le_bytes());
        zlib.extend_from_slice(&(!(take as u16)).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + take]);
        offset += take;
        if last {
            break;
        }
    }
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in &raw {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let mut png: Vec<u8> = vec![137, 80, 78, 71, 13, 10, 26, 10];
    let mut ihdr: Vec<u8> = Vec::with_capacity(13);
    ihdr.extend_from_slice(&out_w.to_be_bytes());
    ihdr.extend_from_slice(&out_h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    png_chunk(&mut png, b"IHDR", &ihdr);
    png_chunk(&mut png, b"IDAT", &zlib);
    png_chunk(&mut png, b"IEND", &[]);
    png
}

#[allow(dead_code)]
fn capture_screen_powershell_unused(scope: &str, max_width: i32) -> CuResult<Value> {
    let max_width = max_width.clamp(320, 2560);
    let (x, y, w, h) = if scope.trim().eq_ignore_ascii_case("active_window") {
        match active_window() {
            Ok(info) if info.width > 0 && info.height > 0 => (info.x, info.y, info.width, info.height),
            _ => virtual_screen(),
        }
    } else {
        virtual_screen()
    };
    let script = format!(
        "$ErrorActionPreference='Stop'; \
         Add-Type -AssemblyName System.Windows.Forms,System.Drawing; \
         $bmp=New-Object System.Drawing.Bitmap {w},{h}; \
         $g=[System.Drawing.Graphics]::FromImage($bmp); \
         $g.CopyFromScreen({x},{y},0,0,$bmp.Size); $g.Dispose(); \
         $maxW={max_width}; $scale=[Math]::Min(1.0,$maxW/[double]$bmp.Width); \
         $nw=[Math]::Max(1,[int]($bmp.Width*$scale)); $nh=[Math]::Max(1,[int]($bmp.Height*$scale)); \
         if($scale -lt 1.0){{ $small=New-Object System.Drawing.Bitmap $nw,$nh; $g2=[System.Drawing.Graphics]::FromImage($small); $g2.DrawImage($bmp,0,0,$nw,$nh); $g2.Dispose(); $bmp.Dispose(); $bmp=$small; }} \
         $dir=Join-Path $env:TEMP 'vupsrouter-computer-use'; New-Item -ItemType Directory -Force $dir | Out-Null; \
         $out=Join-Path $dir ('capture-'+[DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()+'.jpg'); \
         $codec=[System.Drawing.Imaging.ImageCodecInfo]::GetImageEncoders()|Where-Object{{$_.MimeType -eq 'image/jpeg'}}; \
         $enc=New-Object System.Drawing.Imaging.EncoderParameters(1); \
         $enc.Param[0]=New-Object System.Drawing.Imaging.EncoderParameter([System.Drawing.Imaging.Encoder]::Quality,[long]72); \
         $bmp.Save($out,$codec,$enc); $bmp.Dispose(); \
         Write-Output ($out+'|'+$nw+'|'+$nh)",
        w = w,
        h = h,
        x = x,
        y = y,
        max_width = max_width,
    );
    let output = run_powershell_bounded(&script, Duration::from_secs(25))?;
    let mut parts = output.rsplitn(3, '|');
    let height_s = parts.next().unwrap_or("").trim();
    let width_s = parts.next().unwrap_or("").trim();
    let path = parts.next().unwrap_or("").trim();
    if path.is_empty() {
        return Err(CuError::new("capture_failed", "The screenshot was not produced; nothing was changed."));
    }
    let active = active_window().map(|w| w.title).unwrap_or_default();
    Ok(json!({
        "path": path,
        "width": width_s.parse::<i32>().unwrap_or(0),
        "height": height_s.parse::<i32>().unwrap_or(0),
        "scope": scope,
        "activeWindow": active,
        "note": "Screenshot saved as a JPEG file at path. Read it back with read_file or open it with open_path to view it; coordinates for mouse tools are in original screen pixels, not scaled image pixels.",
    }))
}

pub fn inspect_accessibility_tree(window: &WindowInfo, max_depth: i32, max_elements: i32) -> CuResult<Value> {
    let max_depth = max_depth.clamp(0, 8);
    let max_elements = max_elements.clamp(1, 300);
    let script = format!(
        "$ErrorActionPreference='Stop'; \
         Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes; \
         $root=[System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]{hwnd}); \
         $walker=[System.Windows.Automation.TreeWalker]::RawViewWalker; \
         $items=New-Object System.Collections.ArrayList; \
         $queue=New-Object System.Collections.Queue; \
         $queue.Enqueue(@($root,0)); $truncated=$false; \
         while($queue.Count -gt 0){{ \
           if($items.Count -ge {max_elements}){{ $truncated=$true; break }} \
           $pair=$queue.Dequeue(); $el=$pair[0]; $depth=[int]$pair[1]; \
           $r=$el.Current.BoundingRectangle; \
           $rec=@{{}}; \
           $rec.name=$el.Current.Name; $rec.controlType=$el.Current.ControlType.ProgrammaticName; \
           $rec.enabled=$el.Current.IsEnabled; $rec.depth=$depth; \
           if($r.IsEmpty -eq $false -and [double]::IsInfinity($r.X) -eq $false){{ $rec.x=[int]$r.X; $rec.y=[int]$r.Y; $rec.width=[int]$r.Width; $rec.height=[int]$r.Height }} \
           [void]$items.Add($rec); \
           if($depth -lt {max_depth}){{ $child=$walker.GetFirstChild($el); while($child -ne $null){{ $queue.Enqueue(@($child,$depth+1)); $child=$walker.GetNextSibling($child) }} }} \
         }} \
         $obj=@{{ window=$root.Current.Name; elements=@($items); truncated=$truncated }}; \
         $obj | ConvertTo-Json -Compress -Depth 4",
        hwnd = window.hwnd,
        max_elements = max_elements,
        max_depth = max_depth,
    );
    let output = run_powershell_bounded(&script, Duration::from_secs(20))?;
    let parsed: Value = serde_json::from_str(&output).map_err(|_| {
        CuError::new(
            "inspect_failed",
            "Windows UI Automation inspection returned no readable tree for that window.",
        )
    })?;
    Ok(parsed)
}

pub fn find_element_bounds(window: &WindowInfo, name: &str) -> CuResult<Option<(i32, i32, i32, i32)>> {
    let needle = name.replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference='Stop'; \
         Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes; \
         $root=[System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]{hwnd}); \
         $walker=[System.Windows.Automation.TreeWalker]::RawViewWalker; \
         $queue=New-Object System.Collections.Queue; $queue.Enqueue($root); $seen=0; $found=$null; $foundVisible=$null; \
         while($queue.Count -gt 0 -and $seen -lt 600){{ \
           $el=$queue.Dequeue(); $seen++; \
           if($el.Current.Name -and $el.Current.Name.Trim().ToLower().Contains('{needle_l}')){{ \
             if($null -eq $found){{ $found=$el }} \
             $r=$el.Current.BoundingRectangle; \
             if($r.IsEmpty -eq $false -and $r.Width -gt 0 -and $r.Height -gt 0){{ $foundVisible=$el; break }} \
           }} \
           $child=$walker.GetFirstChild($el); while($child -ne $null){{ $queue.Enqueue($child); $child=$walker.GetNextSibling($child) }} \
         }} \
         if($null -ne $foundVisible){{ $found=$foundVisible }} \
         if($found -ne $null){{ $r=$found.Current.BoundingRectangle; if($r.IsEmpty -eq $false){{ Write-Output (([int]$r.X).ToString()+'|'+([int]$r.Y).ToString()+'|'+([int]$r.Width).ToString()+'|'+([int]$r.Height).ToString()) }} }}",
        hwnd = window.hwnd,
        needle_l = needle.to_ascii_lowercase(),
    );
    let output = run_powershell_bounded(&script, Duration::from_secs(20))?;
    let parts: Vec<&str> = output.trim().split('|').collect();
    if parts.len() != 4 {
        return Ok(None);
    }
    let nums: Vec<i32> = parts.iter().filter_map(|p| p.trim().parse::<i32>().ok()).collect();
    if nums.len() != 4 {
        return Ok(None);
    }
    Ok(Some((nums[0], nums[1], nums[2], nums[3])))
}

/// Whether an enumerated window is the one a launch just created. A classic
/// app matches by owning the spawned PID; a packaged app is spawned by the
/// shell, so its window is matched by title instead. Pure and unit-tested.
pub fn launch_window_matches(info: &WindowInfo, pid: Option<u32>, title: &str, packaged: bool) -> bool {
    launch_window_matches_with_before(info, pid, title, packaged, &[])
}

/// A launch is ready when a usable top-level window exists for it. Besides
/// the spawned PID (fresh process) and packaged title matching, a NEW
/// window handle that was not there before the spawn counts when its title
/// matches the app: single-instance apps (Chrome, Edge) hand the launch to
/// the already-running process, whose PID the spawn never owned.
pub fn launch_window_matches_with_before(
    info: &WindowInfo,
    pid: Option<u32>,
    title: &str,
    packaged: bool,
    before_hwnds: &[usize],
) -> bool {
    if let Some(pid) = pid {
        if info.pid == pid {
            return true;
        }
    }
    if packaged && title_matches(&info.title, title) {
        return true;
    }
    !before_hwnds.is_empty() && !before_hwnds.contains(&info.hwnd) && title_matches(&info.title, title)
}

/// Poll for the launched app's top-level window (bounded). A running process
/// is not proof of a usable window, so launch reports this separately.
pub fn wait_for_window_for_launch(
    pid: Option<u32>,
    title: &str,
    packaged: bool,
    timeout: Duration,
) -> Option<WindowInfo> {
    wait_for_launched_window(pid, title, packaged, &[], timeout)
}

pub fn wait_for_launched_window(
    pid: Option<u32>,
    title: &str,
    packaged: bool,
    before_hwnds: &[usize],
    timeout: Duration,
) -> Option<WindowInfo> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(found) = list_windows(300)
            .into_iter()
            .find(|info| launch_window_matches_with_before(info, pid, title, packaged, before_hwnds))
        {
            return Some(found);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(150));
    }
}

/// Bring a window (by handle) to the foreground and verify it took focus.
/// Plain SetForegroundWindow is rejected by Windows foreground-lock when the
/// caller is a background process, so this uses the standard
/// AttachThreadInput technique (sharing input queues with the current
/// foreground thread and the target's thread) and restores minimized
/// windows first. Returns true only when the target is actually foreground.
pub fn focus_window_handle(hwnd: usize) -> bool {
    let handle = hwnd as HWND;
    unsafe {
        if IsIconic(handle) != 0 {
            ShowWindow(handle, SW_RESTORE as i32);
        }
        let foreground = GetForegroundWindow();
        let current_thread = windows_sys::Win32::System::Threading::GetCurrentThreadId();
        let foreground_thread = if foreground.is_null() {
            0
        } else {
            GetWindowThreadProcessId(foreground, std::ptr::null_mut())
        };
        let target_thread = GetWindowThreadProcessId(handle, std::ptr::null_mut());
        let attached_fg = foreground_thread != 0
            && foreground_thread != current_thread
            && AttachThreadInput(current_thread, foreground_thread, 1) != 0;
        let attached_target = target_thread != 0
            && target_thread != current_thread
            && target_thread != foreground_thread
            && AttachThreadInput(current_thread, target_thread, 1) != 0;
        BringWindowToTop(handle);
        SetForegroundWindow(handle);
        if attached_target {
            AttachThreadInput(current_thread, target_thread, 0);
        }
        if attached_fg {
            AttachThreadInput(current_thread, foreground_thread, 0);
        }
    }
    thread::sleep(Duration::from_millis(120));
    let now = unsafe { GetForegroundWindow() };
    now as usize == hwnd
}

/// Child windows of one top-level window (bounded). Many apps host their
/// document/control surface in a child (RichEdit, browser content), so the
/// top-level title alone is not always enough to identify the target.
pub fn child_windows(window: &WindowInfo, limit: usize) -> Vec<Value> {
    struct Collect {
        items: Vec<Value>,
        limit: usize,
    }
    unsafe extern "system" fn collect_child(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let state = &mut *(lparam as *mut Collect);
        if state.items.len() >= state.limit {
            return 0;
        }
        let info = info_for(hwnd);
        state.items.push(info.to_json());
        1
    }
    let mut state = Collect { items: Vec::new(), limit: limit.clamp(1, 100) };
    unsafe {
        EnumChildWindows(window.hwnd as HWND, Some(collect_child), &mut state as *mut Collect as LPARAM);
    }
    state.items
}

pub fn inspect_window_value(window: &WindowInfo) -> Value {
    json!({
        "window": window.to_json(),
        "children": child_windows(window, 50),
    })
}

/// Real monitors with bounds and effective DPI (multi-monitor safe:
/// coordinates are absolute virtual-screen pixels, origin may be negative).
pub fn list_monitors_value() -> Value {
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, MONITORINFOEXW, MONITOR_DEFAULTTONULL,
    };
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    struct Collect {
        items: Vec<Value>,
    }
    unsafe extern "system" fn collect_monitor(
        hmonitor: windows_sys::Win32::Graphics::Gdi::HMONITOR,
        _dc: windows_sys::Win32::Graphics::Gdi::HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let state = &mut *(lparam as *mut Collect);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(hmonitor, &mut info.monitorInfo as *mut _) } == 0 {
            return 1;
        }
        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        unsafe {
            let _ = GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        }
        let device: Vec<u16> = info.szDevice.iter().copied().take_while(|&c| c != 0).collect();
        state.items.push(json!({
            "device": String::from_utf16_lossy(&device),
            "x": info.monitorInfo.rcMonitor.left,
            "y": info.monitorInfo.rcMonitor.top,
            "width": info.monitorInfo.rcMonitor.right - info.monitorInfo.rcMonitor.left,
            "height": info.monitorInfo.rcMonitor.bottom - info.monitorInfo.rcMonitor.top,
            "workX": info.monitorInfo.rcWork.left,
            "workY": info.monitorInfo.rcWork.top,
            "workWidth": info.monitorInfo.rcWork.right - info.monitorInfo.rcWork.left,
            "workHeight": info.monitorInfo.rcWork.bottom - info.monitorInfo.rcWork.top,
            "primary": info.monitorInfo.dwFlags & 1 != 0,
            "dpiX": dpi_x,
            "dpiY": dpi_y,
        }));
        1
    }
    let mut state = Collect { items: Vec::new() };
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            Some(collect_monitor),
            &mut state as *mut Collect as LPARAM,
        );
        let _ = MONITOR_DEFAULTTONULL;
    }
    json!({ "monitors": state.items, "count": state.items.len() })
}

pub fn mouse_button_at(x: i32, y: i32, button: &str, down: bool) -> CuResult<Value> {
    let (down_flag, up_flag) = button_flags(button)?;
    let (nx, ny) = checked_point(x, y)?;
    send_inputs(&[mouse_input(nx, ny, if down { down_flag } else { up_flag }, 0)])?;
    Ok(json!({ "button": button, "down": down, "x": x, "y": y }))
}

pub fn keyboard_key_down(key: &str, window_title_contains: Option<&str>) -> CuResult<Value> {
    let vk = virtual_key(key).ok_or_else(|| {
        CuError::new("invalid_arguments", format!("Unknown key \"{}\".", truncate(key, 40)))
    })?;
    focus_for_keys(window_title_contains)?;
    send_inputs(&[key_input(vk, true)])?;
    Ok(json!({ "keyDown": true, "key": key }))
}

pub fn keyboard_key_up(key: &str) -> CuResult<Value> {
    let vk = virtual_key(key).ok_or_else(|| {
        CuError::new("invalid_arguments", format!("Unknown key \"{}\".", truncate(key, 40)))
    })?;
    // Key-up is always sent: releasing a held key in the wrong window is
    // harmless, leaving it stuck down anywhere is not.
    send_inputs(&[key_input(vk, false)])?;
    Ok(json!({ "keyUp": true, "key": key }))
}

fn run_powershell_with_env(
    script: &str,
    timeout: Duration,
    envs: &[(&str, &str)],
) -> CuResult<String> {
    let mut child = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .envs(envs.iter().copied())
        .spawn()
        .map_err(|e| CuError::new("powershell_unavailable", format!("Could not start PowerShell: {e}")))?;
    let mut stdout_handle = child.stdout.take();
    let reader = thread::spawn(move || {
        let mut buf = String::new();
        if let Some(mut handle) = stdout_handle.take() {
            let _ = handle.read_to_string(&mut buf);
        }
        buf
    });
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => break,
            Ok(None) => {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(CuError::new("powershell_timeout", "The desktop inspection timed out; nothing was changed."));
                }
                thread::sleep(Duration::from_millis(60));
            }
            Err(e) => return Err(CuError::new("powershell_failed", format!("Waiting for PowerShell failed: {e}"))),
        }
    }
    Ok(reader.join().unwrap_or_default().trim().to_string())
}

/// Shared UIA walk: find the first element (BFS, bounded) whose name contains
/// the needle (case-insensitive). Emits `name|controlType|x|y|width|height`.
fn uia_find_script(hwnd: usize, needle_lower: &str) -> String {
    format!(
        "$ErrorActionPreference='Stop'; \
         Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes; \
         $root=[System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]{hwnd}); \
         $walker=[System.Windows.Automation.TreeWalker]::RawViewWalker; \
         $queue=New-Object System.Collections.Queue; $queue.Enqueue($root); $seen=0; $found=$null; \
         while($queue.Count -gt 0 -and $seen -lt 600){{ \
           $el=$queue.Dequeue(); $seen++; \
           if($el.Current.Name -and $el.Current.Name.Trim().ToLower().Contains('{needle_l}')){{ $found=$el; break }} \
           $child=$walker.GetFirstChild($el); while($child -ne $null){{ $queue.Enqueue($child); $child=$walker.GetNextSibling($child) }} \
         }} \
         if($found -ne $null){{ $r=$found.Current.BoundingRectangle; Write-Output ($found.Current.Name.Trim()+'|'+$found.Current.ControlType.ProgrammaticName+'|'+[int]$r.X+'|'+[int]$r.Y+'|'+[int]$r.Width+'|'+[int]$r.Height) }}",
        hwnd = hwnd,
        needle_l = needle_lower.replace('\'', "''"),
    )
}

fn uia_locate(title_contains: Option<&str>, element_name: &str) -> CuResult<(WindowInfo, String)> {
    let window = match title_contains.map(str::trim).filter(|t| !t.is_empty()) {
        Some(title) => focus_window_info(title)?,
        None => active_window()?,
    };
    let script = uia_find_script(window.hwnd, &element_name.trim().to_ascii_lowercase());
    let output = run_powershell_with_env(&script, Duration::from_secs(20), &[])?;
    if output.is_empty() {
        return Err(CuError::new(
            "element_not_found",
            format!(
                "No accessibility element matching \"{}\" was found in \"{}\". Nothing was invoked; inspect the window and retry.",
                truncate(element_name, 80),
                truncate(&window.title, 80)
            ),
        ));
    }
    Ok((window, output))
}

pub fn ui_automation_invoke(title_contains: Option<&str>, element_name: &str) -> CuResult<Value> {
    let (window, found) = uia_locate(title_contains, element_name)?;
    let needle = element_name.trim().to_ascii_lowercase().replace('\'', "''");
    // Inspect the supported patterns first (TryGetCurrentPattern never
    // throws): Invoke, then Toggle (checkboxes), then SelectionItem.
    let script = format!(
        "$ErrorActionPreference='Stop'; \
         Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes; \
         $root=[System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]{hwnd}); \
         $walker=[System.Windows.Automation.TreeWalker]::RawViewWalker; \
         $queue=New-Object System.Collections.Queue; $queue.Enqueue($root); $seen=0; $found=$null; \
         while($queue.Count -gt 0 -and $seen -lt 600){{ \
           $el=$queue.Dequeue(); $seen++; \
           if($el.Current.Name -and $el.Current.Name.Trim().ToLower().Contains('{needle_l}')){{ $found=$el; break }} \
           $child=$walker.GetFirstChild($el); while($child -ne $null){{ $queue.Enqueue($child); $child=$walker.GetNextSibling($child) }} \
         }} \
         if($null -eq $found){{ Write-Output 'NOT_FOUND'; exit 0 }} \
         $inv=$null; if($found.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern,[ref]$inv)){{ $inv.Invoke(); Write-Output 'INVOKED'; exit 0 }} \
         $tog=$null; if($found.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern,[ref]$tog)){{ $tog.Toggle(); Write-Output 'TOGGLED'; exit 0 }} \
         $sel=$null; if($found.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern,[ref]$sel)){{ $sel.Select(); Write-Output 'SELECTED'; exit 0 }} \
         Write-Output 'NO_PATTERN'",
        hwnd = window.hwnd,
        needle_l = needle,
    );
    let output = run_powershell_with_env(&script, Duration::from_secs(20), &[])?;
    let verdict = output.trim();
    let via = match verdict {
        "INVOKED" => Some("invoke_pattern"),
        "TOGGLED" => Some("toggle_pattern"),
        "SELECTED" => Some("selection_pattern"),
        _ => None,
    };
    if let Some(via) = via {
        return Ok(json!({ "invoked": true, "verified": true, "via": via, "element": found, "window": window.to_json() }));
    }
    if verdict == "NOT_FOUND" {
        return Err(CuError::new("element_not_found", format!("No element matching \"{}\" was found in \"{}\".", truncate(element_name, 80), truncate(&window.title, 80))));
    }
    // No activation pattern: focus the element and press Enter, still
    // verifying the window stayed foreground. Activation by keyboard is
    // reported as unverified because its effect is app-defined.
    if ui_focus_element(&window, element_name).is_ok() {
        if matches!(active_window(), Ok(active) if active.hwnd == window.hwnd) {
            if keyboard_press("Enter", None).is_ok() {
                return Ok(json!({
                    "invoked": true,
                    "verified": false,
                    "via": "keyboard_enter",
                    "element": found,
                    "window": window.to_json(),
                    "note": "The element exposes no Invoke, Toggle or Selection pattern, so it was focused and Enter was pressed. Verify the result by inspecting the window."
                }));
            }
        }
    }
    Err(CuError::new(
        "pattern_unavailable",
        format!(
            "The element \"{}\" does not support Invoke, Toggle or Selection patterns, and keyboard activation was not possible. This is not a permission denial; inspect the window and use a coordinate click or another element instead.",
            truncate(element_name, 80)
        ),
    ))
}

pub fn ui_automation_set_text(title_contains: Option<&str>, element_name: &str, text: &str) -> CuResult<Value> {
    let (window, found) = uia_locate(title_contains, element_name)?;
    let needle = element_name.trim().to_ascii_lowercase().replace('\'', "''");
    // Inspect first: only a writable ValuePattern is used, and its result is
    // read back in the same script before anything is reported as set.
    let script = format!(
        "$ErrorActionPreference='Stop'; \
         Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes; \
         $root=[System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]{hwnd}); \
         $walker=[System.Windows.Automation.TreeWalker]::RawViewWalker; \
         $queue=New-Object System.Collections.Queue; $queue.Enqueue($root); $seen=0; $found=$null; \
         while($queue.Count -gt 0 -and $seen -lt 600){{ \
           $el=$queue.Dequeue(); $seen++; \
           if($el.Current.Name -and $el.Current.Name.Trim().ToLower().Contains('{needle_l}')){{ $found=$el; break }} \
           $child=$walker.GetFirstChild($el); while($child -ne $null){{ $queue.Enqueue($child); $child=$walker.GetNextSibling($child) }} \
         }} \
         if($null -eq $found){{ Write-Output 'NOT_FOUND'; exit 0 }} \
         $vp=$null; $has=$found.TryGetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern,[ref]$vp); \
         if($has -and -not $vp.Current.IsReadOnly){{ \
           try {{ $vp.SetValue($env:VUPS_UIA_TEXT); if($vp.Current.Value -eq $env:VUPS_UIA_TEXT){{ Write-Output 'SET_VERIFIED' }} else {{ Write-Output 'SET_UNVERIFIED' }} }} \
           catch {{ Write-Output 'SET_FAILED' }} \
           exit 0 \
         }} \
         Write-Output 'NO_VALUE_PATTERN'",
        hwnd = window.hwnd,
        needle_l = needle,
    );
    let output = run_powershell_with_env(&script, Duration::from_secs(20), &[("VUPS_UIA_TEXT", text)])?;
    let verdict = output.trim();
    match verdict {
        "SET_VERIFIED" => {
            return Ok(json!({
                "set": true,
                "verified": true,
                "via": "value_pattern",
                "element": found,
                "window": window.to_json(),
                "characters": text.chars().count()
            }));
        }
        "SET_UNVERIFIED" => {
            return Err(CuError::new(
                "verification_failed",
                format!(
                    "The element \"{}\" accepted text but reading it back does not match what was set. Nothing is reported as set; inspect the window before retrying.",
                    truncate(element_name, 80)
                ),
            ));
        }
        "NOT_FOUND" => {
            return Err(CuError::new("element_not_found", format!("No element matching \"{}\" was found in \"{}\".", truncate(element_name, 80), truncate(&window.title, 80))));
        }
        _ => {}
    }

    // No writable ValuePattern (or SetValue failed): focus the element,
    // replace its contents by keyboard, then read the result back. The
    // fallback only runs while this exact window stays in the foreground.
    let pattern_error = || {
        CuError::new(
            "pattern_unavailable",
            format!(
                "The element \"{}\" does not support a writable Value pattern, and keyboard entry was not possible. This is not a permission denial; inspect the window and type into the focused field instead.",
                truncate(element_name, 80)
            ),
        )
    };
    ui_focus_element(&window, element_name).map_err(|_| pattern_error())?;
    if !matches!(active_window(), Ok(active) if active.hwnd == window.hwnd) {
        return Err(pattern_error());
    }
    keyboard_hotkey(&["ctrl".to_string(), "a".to_string()], None).map_err(|_| pattern_error())?;
    keyboard_type(text, None).map_err(|_| pattern_error())?;
    let readback = read_text_in_window(&window, element_name).map_err(|_| pattern_error())?;
    let actual = readback["element"]["text"].as_str().unwrap_or("");
    let normalize = |value: &str| value.replace("\r\n", "\n").trim_end_matches(['\r', '\n']).to_string();
    if normalize(actual) == normalize(text) {
        Ok(json!({
            "set": true,
            "verified": true,
            "via": "keyboard_fallback",
            "element": found,
            "window": window.to_json(),
            "characters": text.chars().count()
        }))
    } else {
        Err(CuError::new(
            "verification_failed",
            format!(
                "Keyboard entry into \"{}\" finished but the element now reads \"{}\", not the requested text. Nothing is reported as set.",
                truncate(element_name, 80),
                truncate(actual, 120)
            ),
        ))
    }
}

pub fn ui_automation_read_text(title_contains: Option<&str>, element_name: &str) -> CuResult<Value> {
    let (window, _found) = uia_locate(title_contains, element_name)?;
    read_text_in_window(&window, element_name)
}

fn read_text_in_window(window: &WindowInfo, element_name: &str) -> CuResult<Value> {
    let needle = element_name.trim().to_ascii_lowercase().replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference='Stop'; \
         Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes; \
         $root=[System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]{hwnd}); \
         $walker=[System.Windows.Automation.TreeWalker]::RawViewWalker; \
         $queue=New-Object System.Collections.Queue; $queue.Enqueue($root); $seen=0; $found=$null; $foundVisible=$null; \
         while($queue.Count -gt 0 -and $seen -lt 600){{ \
           $el=$queue.Dequeue(); $seen++; \
           if($el.Current.Name -and $el.Current.Name.Trim().ToLower().Contains('{needle_l}')){{ \
             if($null -eq $found){{ $found=$el }} \
             $r=$el.Current.BoundingRectangle; \
             if($r.IsEmpty -eq $false -and $r.Width -gt 0 -and $r.Height -gt 0){{ $foundVisible=$el; break }} \
           }} \
           $child=$walker.GetFirstChild($el); while($child -ne $null){{ $queue.Enqueue($child); $child=$walker.GetNextSibling($child) }} \
         }} \
         if($null -ne $foundVisible){{ $found=$foundVisible }} \
         if($null -eq $found){{ Write-Output 'NOT_FOUND'; exit 0 }} \
         $valueText=$null; $textText=$null; \
         try {{ $valueText=$found.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).Value }} catch {{}} \
         try {{ $textText=$found.GetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern).DocumentRange.GetText(-1) }} catch {{}} \
         $text=''; \
         if($valueText){{ $text=$valueText }} elseif($textText){{ $text=$textText }} else {{ $text=$found.Current.Name }} \
         $r=$found.Current.BoundingRectangle; \
         $obj=@{{ name=$found.Current.Name; controlType=$found.Current.ControlType.ProgrammaticName; text=$text; valueText=$valueText; textText=$textText; x=[int]$r.X; y=[int]$r.Y; width=[int]$r.Width; height=[int]$r.Height }}; \
         $obj | ConvertTo-Json -Compress",
        hwnd = window.hwnd,
        needle_l = needle,
    );
    let output = run_powershell_with_env(&script, Duration::from_secs(20), &[])?;
    if output.trim() == "NOT_FOUND" {
        return Err(CuError::new("element_not_found", format!("No element matching \"{}\" was found in \"{}\".", truncate(element_name, 80), truncate(&window.title, 80))));
    }
    let parsed: Value = serde_json::from_str(&output).map_err(|_| {
        CuError::new("inspect_failed", "Windows UI Automation returned no readable element text.")
    })?;
    // The Rust-side choice is authoritative: an empty ValuePattern must
    // never mask a useful TextPattern (the original Stage-8 failure).
    let chosen = choose_document_text(
        parsed.get("valueText").and_then(Value::as_str),
        parsed.get("textText").and_then(Value::as_str),
        parsed.get("name").and_then(Value::as_str).unwrap_or(""),
    );
    let mut element = parsed;
    element["text"] = json!(chosen);
    Ok(json!({ "element": element, "window": window.to_json() }))
}

/// First non-empty of ValuePattern text, TextPattern text, then the element
/// name. Pure so the fallback order is unit-tested.
pub fn choose_document_text(value: Option<&str>, text: Option<&str>, name: &str) -> String {
    for candidate in [value, text] {
        if let Some(v) = candidate {
            if !v.trim().is_empty() {
                return v.to_string();
            }
        }
    }
    name.to_string()
}

#[derive(Clone, Debug, PartialEq)]
pub struct TabInfo {
    pub name: String,
    pub automation_id: String,
    pub selected: bool,
}

/// List TabItems of a window via UI Automation (bounded walk).
pub fn list_tabs(window: &WindowInfo) -> CuResult<Vec<TabInfo>> {
    let script = format!(
        "$ErrorActionPreference='Stop'; \
         Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes; \
         $root=[System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]{hwnd}); \
         $walker=[System.Windows.Automation.TreeWalker]::RawViewWalker; \
         $queue=New-Object System.Collections.Queue; $queue.Enqueue($root); $seen=0; $items=New-Object System.Collections.ArrayList; \
         while($queue.Count -gt 0 -and $seen -lt 600){{ \
           $el=$queue.Dequeue(); $seen++; \
           if($el.Current.ControlType.ProgrammaticName -eq 'ControlType.TabItem'){{ \
             $sel=$false; try {{ $sel=$el.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Current.IsSelected }} catch {{}} \
             [void]$items.Add(@{{ name=$el.Current.Name; automationId=$el.Current.AutomationId; selected=[bool]$sel }}) \
           }} \
           $child=$walker.GetFirstChild($el); while($child -ne $null){{ $queue.Enqueue($child); $child=$walker.GetNextSibling($child) }} \
         }} \
         @($items) | ConvertTo-Json -Compress",
        hwnd = window.hwnd
    );
    let output = run_powershell_with_env(&script, Duration::from_secs(20), &[])?;
    let parsed: Value = serde_json::from_str(&output).unwrap_or(Value::Null);
    let items = match &parsed {
        Value::Array(a) => a.clone(),
        Value::Object(_) => vec![parsed.clone()],
        _ => Vec::new(),
    };
    Ok(items
        .iter()
        .map(|item| TabInfo {
            name: item.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
            automation_id: item.get("automationId").and_then(Value::as_str).unwrap_or("").to_string(),
            selected: item.get("selected").and_then(Value::as_bool).unwrap_or(false),
        })
        .collect())
}

/// Select a tab by automation id (preferred) or name, then verify via a
/// fresh listing that it is the selected one.
pub fn select_tab(window: &WindowInfo, tab: &TabInfo) -> CuResult<()> {
    let by_id = if tab.automation_id.is_empty() {
        "''".to_string()
    } else {
        format!("'{}'", tab.automation_id.replace('\'', "''"))
    };
    let name_needle = tab.name.trim().to_ascii_lowercase().replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference='Stop'; \
         Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes; \
         $root=[System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]{hwnd}); \
         $walker=[System.Windows.Automation.TreeWalker]::RawViewWalker; \
         $queue=New-Object System.Collections.Queue; $queue.Enqueue($root); $seen=0; $found=$null; \
         while($queue.Count -gt 0 -and $seen -lt 600){{ \
           $el=$queue.Dequeue(); $seen++; \
           $isTab=$el.Current.ControlType.ProgrammaticName -eq 'ControlType.TabItem'; \
           if($isTab -and (({by_id} -ne '' -and $el.Current.AutomationId -eq {by_id}) -or ($el.Current.Name -and $el.Current.Name.Trim().ToLower().Contains('{name_l}')))){{ $found=$el; break }} \
           $child=$walker.GetFirstChild($el); while($child -ne $null){{ $queue.Enqueue($child); $child=$walker.GetNextSibling($child) }} \
         }} \
         if($null -eq $found){{ Write-Output 'NOT_FOUND'; exit 0 }} \
         try {{ $found.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Select(); Write-Output 'SELECTED' }} \
         catch {{ Write-Output ('PATTERN_ERROR '+$_.Exception.Message) }}",
        hwnd = window.hwnd,
        by_id = by_id,
        name_l = name_needle,
    );
    let output = run_powershell_with_env(&script, Duration::from_secs(20), &[])?;
    if output.trim() != "SELECTED" {
        return Err(CuError::new(
            "tab_select_failed",
            format!("Could not select tab \"{}\": {}", truncate(&tab.name, 60), truncate(&output, 160)),
        ));
    }
    thread::sleep(Duration::from_millis(250));
    let after = list_tabs(window)?;
    let verified = after.iter().any(|t| t.automation_id == tab.automation_id && t.name == tab.name && t.selected);
    if verified {
        Ok(())
    } else {
        Err(CuError::new(
            "tab_select_unverified",
            format!("Tab \"{}\" did not report itself selected after selection.", truncate(&tab.name, 60)),
        ))
    }
}

/// Pick the newly created tab from a before/after listing. A tab counts as
/// new when its (automationId, name) pair was not present before; among new
/// tabs the selected "Untitled" one wins. Pure and unit-tested.
pub fn select_new_tab(before: &[TabInfo], after: &[TabInfo]) -> Option<TabInfo> {
    let known: Vec<(&str, &str)> = before.iter().map(|t| (t.automation_id.as_str(), t.name.as_str())).collect();
    let fresh: Vec<&TabInfo> = after
        .iter()
        .filter(|t| !known.contains(&(t.automation_id.as_str(), t.name.as_str())))
        .collect();
    if let Some(untitled) = fresh.iter().find(|t| t.name.trim().eq_ignore_ascii_case("Untitled") && t.selected) {
        return Some((*untitled).clone());
    }
    if fresh.len() == 1 {
        return Some(fresh[0].clone());
    }
    fresh.iter().find(|t| t.selected).map(|t| (*t).clone())
}

#[derive(Clone, Debug, PartialEq)]
pub struct EditCandidate {
    pub automation_id: String,
    pub control_type: String,
    pub name: String,
    pub enabled: bool,
    pub has_value_pattern: bool,
}

/// Tiered filename-edit selection for a Save dialog. Tier 0: AutomationId
/// 1148 edit. Tier 1: enabled Edit named like "File name". Tier 2: enabled
/// ComboBox named like "File name". Tier 3: the dialog's sole enabled Edit.
/// Pure and unit-tested; never assumes 1148 is universal.
pub fn select_filename_edit(candidates: &[EditCandidate]) -> Option<usize> {
    let named_file = |c: &EditCandidate| c.name.to_ascii_lowercase().contains("file name");
    let enabled_edit = |c: &EditCandidate| c.enabled && c.control_type.contains("Edit");
    candidates
        .iter()
        .position(|c| c.automation_id == "1148" && enabled_edit(c))
        .or_else(|| candidates.iter().position(|c| enabled_edit(c) && named_file(c)))
        .or_else(|| {
            candidates
                .iter()
                .position(|c| c.enabled && c.control_type.contains("ComboBox") && named_file(c))
        })
        .or_else(|| {
            let edits: Vec<usize> = candidates
                .iter()
                .enumerate()
                .filter(|(_, c)| enabled_edit(c))
                .map(|(i, _)| i)
                .collect();
            if edits.len() == 1 {
                Some(edits[0])
            } else {
                None
            }
        })
}

fn enumerate_filename_edits(dialog: &WindowInfo) -> CuResult<Vec<EditCandidate>> {
    let mut all = enumerate_filename_edits_from(dialog)?;
    if select_filename_edit(&all).is_none() {
        if let Some(child) = directui_child(dialog) {
            let mut extra = enumerate_filename_edits_from(&child)?;
            all.append(&mut extra);
        }
    }
    Ok(all)
}

fn enumerate_filename_edits_from(root: &WindowInfo) -> CuResult<Vec<EditCandidate>> {
    // Direct AutomationId lookup first (server-side search, no walk cap —
    // a BFS walk over the file list exhausts its budget before ever reaching
    // the filename bar at the bottom of the dialog). The dialog UI is hosted
    // cross-process (explorer frame), so the tree is resolved through the
    // desktop RootElement by NativeWindowHandle when the frame root exposes
    // no descendants.
    let script = format!(
        "$ErrorActionPreference='Stop'; \
         Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes; \
         $root=[System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]{hwnd}); \
         $probe=$root.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition); \
         if($probe.Count -eq 0){{ $cond=New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.NativeWindowHandleProperty]::NativeWindowHandleProperty,[IntPtr]{hwnd}); $resolved=[System.Windows.Automation.AutomationElement]::RootElement.FindFirst([System.Windows.Automation.TreeScope]::Children,$cond); if($resolved -ne $null){{ $root=$resolved }} }} \
         $items=New-Object System.Collections.ArrayList; \
         $cond=New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationIdProperty]::AutomationIdProperty,'1148'); \
         $byId=$root.FindFirst([System.Windows.Automation.TreeScope]::Descendants,$cond); \
         if($byId -ne $null){{ \
           $has=$false; try {{ $null=$byId.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern); $has=$true }} catch {{}} \
           [void]$items.Add(@{{ automationId=$byId.Current.AutomationId; controlType=$byId.Current.ControlType.ProgrammaticName; name=$byId.Current.Name; enabled=[bool]$byId.Current.IsEnabled; hasValuePattern=$has }}) \
         }} \
         $all=$root.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition); \
         $seen=0; \
         foreach($el in $all){{ \
           if($seen -ge 3000){{ break }}; $seen++; \
           $ct=$el.Current.ControlType.ProgrammaticName; \
           if($ct -eq 'ControlType.Edit' -or $ct -eq 'ControlType.ComboBox'){{ \
             $has=$false; try {{ $null=$el.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern); $has=$true }} catch {{}} \
             [void]$items.Add(@{{ automationId=$el.Current.AutomationId; controlType=$ct; name=$el.Current.Name; enabled=[bool]$el.Current.IsEnabled; hasValuePattern=$has }}) \
           }} \
         }} \
         @($items) | ConvertTo-Json -Compress",
        hwnd = root.hwnd
    );
    let output = run_powershell_with_env(&script, Duration::from_secs(20), &[])?;
    let parsed: Value = serde_json::from_str(&output).unwrap_or(Value::Null);
    let items = match &parsed {
        Value::Array(a) => a.clone(),
        Value::Object(_) => vec![parsed.clone()],
        _ => Vec::new(),
    };
    Ok(items
        .iter()
        .map(|item| EditCandidate {
            automation_id: item.get("automationId").and_then(Value::as_str).unwrap_or("").to_string(),
            control_type: item.get("controlType").and_then(Value::as_str).unwrap_or("").to_string(),
            name: item.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
            enabled: item.get("enabled").and_then(Value::as_bool).unwrap_or(false),
            has_value_pattern: item.get("hasValuePattern").and_then(Value::as_bool).unwrap_or(false),
        })
        .collect())
}

fn normalize_path_for_compare(value: &str) -> String {
    value.trim().replace('/', "\\").to_ascii_lowercase()
}

/// Set the Save As filename with verification before any submit:
/// UIA ValuePattern when the selected edit genuinely supports it, else a
/// verified Alt+N focus + paste, then read the field back and compare.
/// Returns a structured error (and sets nothing submittable) on mismatch.
pub fn set_save_filename(dialog: &WindowInfo, dest_path: &str) -> CuResult<Value> {
    // Native pathway first: the real filename ComboBox/Edit child windows.
    // This reaches controls the frame-root UIA walk cannot see.
    if let Some(edit_hwnd) = filename_edit_hwnd(dialog) {
        let edit_info = info_for(edit_hwnd as HWND);
        if let Ok(value) = uia_set_value_on_root(&edit_info, dest_path) {
            if normalize_path_for_compare(&value) == normalize_path_for_compare(dest_path) {
                return Ok(json!({
                    "method": "uia_value_native_edit",
                    "automationId": "",
                    "hwnd": edit_hwnd,
                    "fieldVerified": true,
                }));
            }
        }
        // Verified keyboard fallback on the native edit handle itself.
        if focus_window_handle(edit_hwnd) {
            keyboard_hotkey(&["ctrl".to_string(), "a".to_string()], None)?;
            keyboard_type(dest_path, None)?;
            if let Ok(value) = uia_read_value_on_root(&edit_info) {
                if normalize_path_for_compare(&value) == normalize_path_for_compare(dest_path) {
                    return Ok(json!({
                        "method": "keyboard_native_edit",
                        "automationId": "",
                        "hwnd": edit_hwnd,
                        "fieldVerified": true,
                    }));
                }
            }
        }
        return Err(CuError::new(
            "filename_verify_failed",
            "The native filename field did not hold the intended destination after setting. Nothing was submitted.",
        ));
    }
    let candidates = enumerate_filename_edits(dialog)?;
    let index = select_filename_edit(&candidates).ok_or_else(|| {
        CuError::new(
            "filename_edit_not_found",
            format!(
                "No filename edit could be identified in the Save dialog \"{}\". Candidates: {}",
                truncate(&dialog.title, 60),
                candidates
                    .iter()
                    .map(|c| format!("{}:{}:{:?}", c.control_type, c.automation_id, c.name))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
        )
    })?;
    let chosen = candidates[index].clone();
    if chosen.has_value_pattern {
        let by_id = chosen.automation_id.replace('\'', "''");
        let name_needle = chosen.name.trim().to_ascii_lowercase().replace('\'', "''");
        let script = format!(
            "$ErrorActionPreference='Stop'; \
             Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes; \
             $root=[System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]{hwnd}); \
             $walker=[System.Windows.Automation.TreeWalker]::RawViewWalker; \
             $queue=New-Object System.Collections.Queue; $queue.Enqueue($root); $seen=0; $found=$null; \
             while($queue.Count -gt 0 -and $seen -lt 600){{ \
               $el=$queue.Dequeue(); $seen++; \
               $match=$false; \
               if('{by_id}' -ne ''){{ $match=$el.Current.AutomationId -eq '{by_id}' }} else {{ $match=$el.Current.Name -and $el.Current.Name.Trim().ToLower().Contains('{name_l}') }} \
               if($match){{ $found=$el; break }} \
               $child=$walker.GetFirstChild($el); while($child -ne $null){{ $queue.Enqueue($child); $child=$walker.GetNextSibling($child) }} \
             }} \
             if($null -eq $found){{ Write-Output 'NOT_FOUND'; exit 0 }} \
             if($found.Current.ControlType.ProgrammaticName -eq 'ControlType.ComboBox'){{ $editCond=New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.ControlTypeProperty]::ControlTypeProperty,[System.Windows.Automation.ControlType]::Edit); $childEdit=$found.FindFirst([System.Windows.Automation.TreeScope]::Descendants,$editCond); if($childEdit -ne $null){{ $found=$childEdit }} }} \
             try {{ $p=$found.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern); $p.SetValue($env:VUPS_UIA_TEXT); Write-Output ('VALUE:'+$p.Current.Value) }} \
             catch {{ Write-Output ('PATTERN_ERROR '+$_.Exception.Message) }}",
            hwnd = dialog.hwnd,
            by_id = by_id,
            name_l = name_needle,
        );
        let output = run_powershell_with_env(&script, Duration::from_secs(20), &[("VUPS_UIA_TEXT", dest_path)])?;
        if let Some(value) = output.trim().strip_prefix("VALUE:") {
            if normalize_path_for_compare(value) == normalize_path_for_compare(dest_path) {
                return Ok(json!({
                    "method": "uia_value",
                    "automationId": chosen.automation_id,
                    "fieldVerified": true,
                }));
            }
            return Err(CuError::new(
                "filename_verify_failed",
                format!("The filename field holds \"{}\" after setting, not the intended destination. Nothing was submitted.", truncate(value, 160)),
            ));
        }
        return Err(CuError::new(
            "pattern_unavailable",
            format!("Could not set the filename field via UI Automation: {}", truncate(&output, 160)),
        ));
    }
    // Verified keyboard fallback: Alt+N focuses the filename field in the
    // common dialog; confirm focus is an edit/combo before typing anything.
    if !focus_window_handle(dialog.hwnd) {
        return Err(CuError::new("focus_failed", "The Save dialog could not be brought to the foreground."));
    }
    keyboard_hotkey(&["alt".to_string(), "n".to_string()], None)?;
    thread::sleep(Duration::from_millis(250));
    let focus_script = concat!(
        "$ErrorActionPreference='Stop'; ",
        "Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes; ",
        "$f=[System.Windows.Automation.AutomationElement]::FocusedElement; ",
        "if($null -eq $f){ Write-Output 'NONE' } else { Write-Output ($f.Current.ControlType.ProgrammaticName+'|'+$f.Current.AutomationId+'|'+$f.Current.Name) }"
    );
    let focus_out = run_powershell_with_env(&focus_script, Duration::from_secs(15), &[])?;
    let focus_ok = focus_out.contains("ControlType.Edit") || focus_out.contains("ControlType.ComboBox");
    if !focus_ok {
        return Err(CuError::new(
            "filename_focus_failed",
            format!("Alt+N did not focus a filename field (focused: {}). Nothing was typed or submitted.", truncate(&focus_out, 120)),
        ));
    }
    keyboard_type(dest_path, None)?;
    // Read the field back through the selected candidate's automation id.
    let read_script = format!(
        "$ErrorActionPreference='Stop'; \
         Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes; \
         $root=[System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]{hwnd}); \
         $cond=New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationIdProperty]::AutomationIdProperty,'{by_id}'); \
         $el=$root.FindFirst([System.Windows.Automation.TreeScope]::Descendants,$cond); \
         if($null -eq $el){{ Write-Output 'NOT_FOUND'; exit 0 }} \
         try {{ Write-Output ('VALUE:'+$el.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).Current.Value) }} \
         catch {{ Write-Output ('NAME:'+$el.Current.Name) }}",
        hwnd = dialog.hwnd,
        by_id = chosen.automation_id.replace('\'', "''"),
    );
    let read_out = run_powershell_with_env(&read_script, Duration::from_secs(15), &[])?;
    let field_value = read_out
        .trim()
        .strip_prefix("VALUE:")
        .or_else(|| read_out.trim().strip_prefix("NAME:"))
        .unwrap_or("");
    if normalize_path_for_compare(field_value) == normalize_path_for_compare(dest_path) {
        Ok(json!({
            "method": "keyboard_alt_n",
            "automationId": chosen.automation_id,
            "fieldVerified": true,
        }))
    } else {
        Err(CuError::new(
            "filename_verify_failed",
            format!("The filename field holds \"{}\" after entry, not the intended destination. Nothing was submitted.", truncate(field_value, 160)),
        ))
    }
}

/// Invoke the Save button of a Save As dialog by element name.
pub fn invoke_save_button(dialog: &WindowInfo) -> CuResult<Value> {
    let script = format!(
        "$ErrorActionPreference='Stop'; \
         Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes; \
         $root=[System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]{hwnd}); \
         $walker=[System.Windows.Automation.TreeWalker]::RawViewWalker; \
         $queue=New-Object System.Collections.Queue; $queue.Enqueue($root); $seen=0; $found=$null; \
         while($queue.Count -gt 0 -and $seen -lt 600){{ \
           $el=$queue.Dequeue(); $seen++; \
           if($el.Current.ControlType.ProgrammaticName -eq 'ControlType.Button' -and $el.Current.Name -and $el.Current.Name.Trim().ToLower().Contains('save')){{ $found=$el; break }} \
           $child=$walker.GetFirstChild($el); while($child -ne $null){{ $queue.Enqueue($child); $child=$walker.GetNextSibling($child) }} \
         }} \
         if($null -eq $found){{ Write-Output 'NOT_FOUND'; exit 0 }} \
         try {{ $found.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke(); Write-Output 'INVOKED' }} \
         catch {{ Write-Output ('PATTERN_ERROR '+$_.Exception.Message) }}",
        hwnd = dialog.hwnd
    );
    let output = run_powershell_with_env(&script, Duration::from_secs(20), &[])?;
    if output.trim() == "INVOKED" {
        return Ok(json!({ "invoked": true, "dialogHwnd": dialog.hwnd, "via": "uia_invoke" }));
    }
    // Native fallback: the real Save button is a child Button window.
    let button = child_infos(dialog, 200)
        .into_iter()
        .find(|w| w.class_name == "Button" && w.title.trim().eq_ignore_ascii_case("Save"));
    match button {
        Some(button) => {
            mouse_click(
                button.x + button.width / 2,
                button.y + button.height / 2,
                "left",
                false,
            )?;
            Ok(json!({ "invoked": true, "dialogHwnd": dialog.hwnd, "via": "native_click", "buttonHwnd": button.hwnd }))
        }
        None => Err(CuError::new(
            "save_invoke_failed",
            format!("The Save button could not be invoked: {}", truncate(&output, 160)),
        )),
    }
}

/// Dump every reachable UIA root for a dialog: the frame handle itself, its
/// DIRECTUIHWND child handle, and the desktop-root element resolved by
/// NativeWindowHandle. Used to learn where the filename control actually
/// lives on modern (IFileDialog) save dialogs before targeting it.
pub fn dump_dialog_tree(dialog: &WindowInfo) -> CuResult<Value> {
    let mut roots: Vec<(String, usize)> = vec![("handle".to_string(), dialog.hwnd)];
    if let Some(child) = directui_child(dialog) {
        roots.push(("directui".to_string(), child.hwnd));
    }
    roots.push(("desktop".to_string(), dialog.hwnd));
    let mut roots_out = Vec::new();
    for (via, hwnd) in &roots {
        let mode = if via == "desktop" { "desktop" } else { "handle" };
        let script = format!(
            "$ErrorActionPreference='Stop'; \
             Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes; \
             $root=$null; \
             if('{mode}' -eq 'desktop'){{ $cond=New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.NativeWindowHandleProperty]::NativeWindowHandleProperty,[IntPtr]{hwnd}); $root=[System.Windows.Automation.AutomationElement]::RootElement.FindFirst([System.Windows.Automation.TreeScope]::Descendants,$cond) }} \
             else {{ $root=[System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]{hwnd}) }} \
             if($null -eq $root){{ Write-Output 'ROOT_NULL'; exit 0 }} \
             $walker=[System.Windows.Automation.TreeWalker]::RawViewWalker; \
             $queue=New-Object System.Collections.Queue; $queue.Enqueue($root); $seen=0; $items=New-Object System.Collections.ArrayList; \
             while($queue.Count -gt 0 -and $seen -lt 3000){{ \
               $el=$queue.Dequeue(); $seen++; \
               $ct=$el.Current.ControlType.ProgrammaticName; \
               if($ct -eq 'ControlType.Edit' -or $ct -eq 'ControlType.ComboBox' -or $ct -eq 'ControlType.Button'){{ \
                 $hasValue=$false; try {{ $null=$el.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern); $hasValue=$true }} catch {{}} \
                 $hasInvoke=$false; try {{ $null=$el.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern); $hasInvoke=$true }} catch {{}} \
                 [void]$items.Add(@{{ automationId=$el.Current.AutomationId; controlType=$ct; className=$el.Current.ClassName; name=$el.Current.Name; enabled=[bool]$el.Current.IsEnabled; keyboardFocusable=[bool]$el.Current.IsKeyboardFocusable; nativeHandle=[int64]$el.Current.NativeWindowHandle; hasValuePattern=$hasValue; hasInvokePattern=$hasInvoke }}) \
               }} \
               $child=$walker.GetFirstChild($el); while($child -ne $null){{ $queue.Enqueue($child); $child=$walker.GetNextSibling($child) }} \
             }} \
             $obj=@{{ via='{via}'; hwnd={hwnd}; seen=$seen; elements=@($items) }}; \
             $obj | ConvertTo-Json -Compress -Depth 4",
            hwnd = hwnd,
            mode = mode,
            via = via,
        );
        let output = run_powershell_with_env(&script, Duration::from_secs(25), &[])?;
        let parsed: Value = serde_json::from_str(&output).unwrap_or(Value::Null);
        roots_out.push(json!({ "via": via, "hwnd": hwnd, "tree": parsed }));
    }
    Ok(json!({
        "dialog": dialog.to_json(),
        "children": child_windows(dialog, 50),
        "roots": roots_out,
    }))
}

fn child_infos(parent: &WindowInfo, limit: usize) -> Vec<WindowInfo> {
    struct Collect {
        found: Vec<WindowInfo>,
        limit: usize,
    }
    unsafe extern "system" fn collect_child(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let state = &mut *(lparam as *mut Collect);
        if state.found.len() >= state.limit {
            return 0;
        }
        state.found.push(info_for(hwnd));
        1
    }
    let mut state = Collect { found: Vec::new(), limit: limit.clamp(1, 300) };
    unsafe {
        EnumChildWindows(
            parent.hwnd as HWND,
            Some(collect_child),
            &mut state as *mut Collect as LPARAM,
        );
    }
    state.found
}

/// Pick the filename combo among a dialog's ComboBox children: the lowest
/// (greatest y) combo that actually hosts an Edit child. Pure and tested.
pub fn pick_filename_combo(combos: &[(usize, i32, bool)]) -> Option<usize> {
    combos
        .iter()
        .filter(|(_, _, has_edit)| *has_edit)
        .max_by_key(|(_, y, _)| *y)
        .map(|(hwnd, _, _)| *hwnd)
}

/// The filename Edit HWND of a common Save dialog, found through real child
/// windows: ComboBox children of the dialog, lowest first, then its Edit
/// child. This reaches controls the frame-root UIA walk cannot see (they
/// live under the DIRECTUIHWND sibling subtree).
pub fn filename_edit_hwnd(dialog: &WindowInfo) -> Option<usize> {
    let combos: Vec<(usize, i32, bool)> = child_infos(dialog, 200)
        .iter()
        .filter(|w| w.class_name == "ComboBox")
        .map(|w| {
            let has_edit = child_infos(w, 20).iter().any(|c| c.class_name == "Edit");
            (w.hwnd, w.y, has_edit)
        })
        .collect();
    let combo_hwnd = pick_filename_combo(&combos)?;
    let combo_info = info_for(combo_hwnd as HWND);
    child_infos(&combo_info, 20)
        .iter()
        .find(|c| c.class_name == "Edit")
        .map(|c| c.hwnd)
        .or(Some(combo_hwnd))
}

fn uia_descend_combo_to_edit_ps() -> &'static str {
    "if($root.Current.ControlType.ProgrammaticName -eq 'ControlType.ComboBox'){ $ec=New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.ControlTypeProperty]::ControlTypeProperty,[System.Windows.Automation.ControlType]::Edit); $ce=$root.FindFirst([System.Windows.Automation.TreeScope]::Descendants,$ec); if($ce -ne $null){ $root=$ce } } "
}

/// Set text on the element rooted at `root` (descending ComboBox→Edit when
/// needed) and return the field's resulting value.
fn uia_set_value_on_root(root: &WindowInfo, text: &str) -> CuResult<String> {
    let script = format!(
        "$ErrorActionPreference='Stop'; \
         Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes; \
         $root=[System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]{hwnd}); \
         {descend} \
         try {{ $p=$root.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern); $p.SetValue($env:VUPS_UIA_TEXT); Write-Output ('VALUE:'+$p.Current.Value) }} \
         catch {{ Write-Output ('PATTERN_ERROR '+$_.Exception.Message) }}",
        hwnd = root.hwnd,
        descend = uia_descend_combo_to_edit_ps(),
    );
    let output = run_powershell_with_env(&script, Duration::from_secs(20), &[("VUPS_UIA_TEXT", text)])?;
    match output.trim().strip_prefix("VALUE:") {
        Some(value) => Ok(value.to_string()),
        None => Err(CuError::new("pattern_unavailable", truncate(&output, 160))),
    }
}

fn uia_read_value_on_root(root: &WindowInfo) -> CuResult<String> {
    let script = format!(
        "$ErrorActionPreference='Stop'; \
         Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes; \
         $root=[System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]{hwnd}); \
         {descend} \
         try {{ Write-Output ('VALUE:'+$root.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).Current.Value) }} \
         catch {{ Write-Output ('NAME:'+$root.Current.Name) }}",
        hwnd = root.hwnd,
        descend = uia_descend_combo_to_edit_ps(),
    );
    let output = run_powershell_with_env(&script, Duration::from_secs(20), &[])?;
    let trimmed = output.trim();
    if let Some(value) = trimmed.strip_prefix("VALUE:") {
        Ok(value.to_string())
    } else if let Some(name) = trimmed.strip_prefix("NAME:") {
        Ok(name.to_string())
    } else {
        Err(CuError::new("inspect_failed", truncate(trimmed, 160)))
    }
}

fn truncate(text: &str, max: usize) -> String {
    let flat: String = text.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect();
    if flat.chars().count() <= max {
        flat
    } else {
        format!("{}…", flat.chars().take(max).collect::<String>())
    }
}

/// Give keyboard focus to a named accessibility element (UIA SetFocus).
/// Window foreground alone leaves focus on tab strips/toolbars; the document
/// editor must receive focus itself before typing lands in it.
pub fn ui_focus_element(window: &WindowInfo, element_name: &str) -> CuResult<()> {
    let needle = element_name.trim().to_ascii_lowercase().replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference='Stop'; \
         Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes; \
         $root=[System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]{hwnd}); \
         $walker=[System.Windows.Automation.TreeWalker]::RawViewWalker; \
         $queue=New-Object System.Collections.Queue; $queue.Enqueue($root); $seen=0; $found=$null; $foundVisible=$null; \
         while($queue.Count -gt 0 -and $seen -lt 600){{ \
           $el=$queue.Dequeue(); $seen++; \
           if($el.Current.Name -and $el.Current.Name.Trim().ToLower().Contains('{needle_l}')){{ \
             if($null -eq $found){{ $found=$el }} \
             $r=$el.Current.BoundingRectangle; \
             if($r.IsEmpty -eq $false -and $r.Width -gt 0 -and $r.Height -gt 0){{ $foundVisible=$el; break }} \
           }} \
           $child=$walker.GetFirstChild($el); while($child -ne $null){{ $queue.Enqueue($child); $child=$walker.GetNextSibling($child) }} \
         }} \
         if($null -ne $foundVisible){{ $found=$foundVisible }} \
         if($null -eq $found){{ Write-Output 'NOT_FOUND'; exit 0 }} \
         $found.SetFocus(); Write-Output 'FOCUSED'",
        hwnd = window.hwnd,
        needle_l = needle,
    );
    let output = run_powershell_with_env(&script, Duration::from_secs(20), &[])?;
    if output.trim() == "FOCUSED" {
        Ok(())
    } else {
        Err(CuError::new(
            "element_not_found",
            format!("No element matching \"{}\" could be focused in \"{}\".", truncate(element_name, 60), truncate(&window.title, 60)),
        ))
    }
}

/// The DIRECTUIHWND child hosting a modern common dialog's actual controls.
/// Enumerating from the #32770 frame root alone can miss them entirely.
pub fn directui_child(dialog: &WindowInfo) -> Option<WindowInfo> {
    struct Collect {
        found: Option<HWND>,
    }
    unsafe extern "system" fn collect_child(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let state = &mut *(lparam as *mut Collect);
        if window_class(hwnd) == "DIRECTUIHWND" {
            state.found = Some(hwnd);
            return 0;
        }
        1
    }
    let mut state = Collect { found: None };
    unsafe {
        EnumChildWindows(
            dialog.hwnd as HWND,
            Some(collect_child),
            &mut state as *mut Collect as LPARAM,
        );
    }
    state.found.map(|hwnd| info_for(hwnd))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_keys_cover_names_and_single_characters() {
        assert_eq!(virtual_key("Enter"), Some(0x0D));
        assert_eq!(virtual_key("escape"), Some(0x1B));
        assert_eq!(virtual_key("F5"), Some(0x74));
        assert_eq!(virtual_key("a"), Some(b'A' as u16));
        assert_eq!(virtual_key("ctrl"), Some(0x11));
        assert_eq!(virtual_key("nonsense-key"), None);
        assert_eq!(virtual_key("F13"), None);
        // Names and punctuation a model commonly sends.
        assert_eq!(virtual_key("Spacebar"), Some(0x20));
        assert_eq!(virtual_key("CapsLock"), Some(0x14));
        assert_eq!(virtual_key("."), Some(0xBE));
        assert_eq!(virtual_key("-"), Some(0xBD));
        assert_eq!(virtual_key("/"), Some(0xBF));
        assert_eq!(virtual_key("["), Some(0xDB));
    }

    #[test]
    fn key_combinations_split_and_validate_before_any_key_is_sent() {
        assert_eq!(
            split_key_combination("ctrl+s").expect("ctrl+s splits"),
            vec!["ctrl".to_string(), "s".to_string()]
        );
        assert_eq!(
            split_key_combination(" Enter ").expect("single key"),
            vec!["Enter".to_string()]
        );
        assert!(split_key_combination("ctrl+nonsense").is_err());
        assert!(split_key_combination("").is_err());
        assert!(split_key_combination("+").is_err());
    }

    #[test]
    fn normalized_points_map_the_virtual_screen_and_reject_outside() {
        assert_eq!(normalized_point(0, 0, 0, 0, 1921, 1081), Some((0, 0)));
        assert_eq!(normalized_point(1920, 1080, 0, 0, 1921, 1081), Some((65535, 65535)));
        assert_eq!(normalized_point(960, 540, 0, 0, 1921, 1081), Some((32767, 32767)));
        assert_eq!(normalized_point(-1, 0, 0, 0, 1920, 1080), None);
        assert_eq!(normalized_point(0, 1080, 0, 0, 1920, 1080), None);
        // A secondary monitor left of the primary has negative origin.
        assert_eq!(normalized_point(-1920, 0, -1920, 0, 1920, 1080), Some((0, 0)));
    }

    #[test]
    fn title_matching_is_case_insensitive_substring() {
        assert!(title_matches("Notepad — notes.txt", "notepad"));
        assert!(title_matches("Visual Studio Code", "code"));
        assert!(!title_matches("Calculator", "notepad"));
        assert!(!title_matches("Anything", ""));
    }

    #[test]
    fn launch_window_matching_requires_pid_or_packaged_title() {
        let info = WindowInfo {
            hwnd: 42,
            title: "Untitled - Notepad".into(),
            class_name: String::new(),
            pid: 777,
            x: 0,
            y: 0,
            width: 800,
            height: 600,
            foreground: false,
            minimized: false,
            maximized: false,
        };
        assert!(launch_window_matches(&info, Some(777), "Notepad", false));
        assert!(!launch_window_matches(&info, Some(999), "Notepad", false));
        assert!(!launch_window_matches(&info, None, "Notepad", false));
        assert!(launch_window_matches(&info, None, "Notepad", true));
        assert!(!launch_window_matches(&info, None, "Calculator", true));
    }

    #[test]
    fn single_instance_launch_matches_a_new_window_from_the_existing_process() {
        let mut info = WindowInfo {
            hwnd: 42,
            title: "OpenRouter - Google Chrome".into(),
            class_name: String::new(),
            pid: 9648,
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
            foreground: false,
            minimized: false,
            maximized: true,
        };
        // The pre-launch snapshot already had this Chrome window: a second
        // launch that merely reuses it must not count as the new window…
        assert!(!launch_window_matches_with_before(&info, Some(14956), "Google Chrome", false, &[42]));
        // …but the same window arriving after the snapshot (single-instance
        // handoff to the running Chrome process) is the launched window.
        assert!(launch_window_matches_with_before(&info, Some(14956), "Google Chrome", false, &[7, 9]));
        // A new window with an unrelated title is not the launched app.
        info.title = "Settings - Google Chrome".into();
        assert!(launch_window_matches_with_before(&info, Some(14956), "Google Chrome", false, &[7, 9]));
        info.title = "Untitled - Notepad".into();
        assert!(!launch_window_matches_with_before(&info, Some(14956), "Google Chrome", false, &[7, 9]));
        // No before-snapshot means no single-instance credit.
        assert!(!launch_window_matches_with_before(&info, None, "Notepad", false, &[]));
    }

    #[test]
    fn dedicated_window_selection_prefers_new_hwnd_then_changed_title() {
        let mk = |hwnd: usize, title: &str| WindowInfo {
            hwnd,
            title: title.into(),
            class_name: String::new(),
            pid: 42,
            x: 0,
            y: 0,
            width: 800,
            height: 600,
            foreground: false,
            minimized: false,
            maximized: false,
        };
        let before = vec![(10usize, "User doc - Notepad".to_string())];
        assert!(select_dedicated_window(&before, &[mk(10, "User doc - Notepad")], "Notepad").is_none());
        let (found, pre) = select_dedicated_window(
            &before,
            &[mk(10, "User doc - Notepad"), mk(20, "Untitled - Notepad")],
            "Notepad",
        )
        .expect("new window");
        assert_eq!((found.hwnd, pre), (20, false));
        let (found, pre) = select_dedicated_window(&before, &[mk(10, "*Untitled - Notepad")], "Notepad")
            .expect("changed title");
        assert_eq!((found.hwnd, pre), (10, true));
    }

    #[test]
    fn document_text_choice_never_lets_empty_value_mask_text_pattern() {
        assert_eq!(choose_document_text(Some(""), Some("real text"), "Text editor"), "real text");
        assert_eq!(choose_document_text(Some("value wins"), Some("text"), "Name"), "value wins");
        assert_eq!(choose_document_text(None, None, "Text editor"), "Text editor");
        assert_eq!(choose_document_text(Some("  "), Some(""), "Doc"), "Doc");
    }

    #[test]
    fn new_tab_selection_prefers_selected_untitled_and_rejects_ambiguity() {
        let tab = |name: &str, id: &str, selected: bool| TabInfo {
            name: name.into(),
            automation_id: id.into(),
            selected,
        };
        let before = vec![tab("Directive - Notepad", "tab-1", true)];
        let after = vec![
            tab("Directive - Notepad", "tab-1", false),
            tab("Untitled", "tab-2", true),
        ];
        let picked = select_new_tab(&before, &after).expect("new tab");
        assert_eq!(picked.automation_id, "tab-2");
        assert!(select_new_tab(&before, &before.clone()).is_none());
        let after2 = vec![tab("A", "a", false), tab("B", "b", false)];
        assert!(select_new_tab(&[], &after2).is_none());
    }

    #[test]
    fn filename_edit_selection_uses_tiers_and_rejects_disabled() {
        let cand = |id: &str, ct: &str, name: &str, enabled: bool, has_value: bool| EditCandidate {
            automation_id: id.into(),
            control_type: ct.into(),
            name: name.into(),
            enabled,
            has_value_pattern: has_value,
        };
        let candidates = vec![
            cand("", "ControlType.Edit", "Search", true, true),
            cand("1148", "ControlType.ComboBox", "File name:", true, false),
            cand("1148", "ControlType.Edit", "File name:", true, true),
        ];
        assert_eq!(select_filename_edit(&candidates), Some(2));
        let mut disabled = candidates.clone();
        disabled[2].enabled = false;
        assert_eq!(select_filename_edit(&disabled), Some(1));
        let sole = vec![cand("x", "ControlType.Edit", "Whatever", true, true)];
        assert_eq!(select_filename_edit(&sole), Some(0));
        let two = vec![
            cand("x", "ControlType.Edit", "One", true, true),
            cand("y", "ControlType.Edit", "Two", true, true),
        ];
        assert_eq!(select_filename_edit(&two), None);
        let none_enabled = vec![cand("1148", "ControlType.Edit", "File name:", false, true)];
        assert_eq!(select_filename_edit(&none_enabled), None);
    }

    #[test]
    fn filename_combo_pick_uses_lowest_combo_with_edit_child() {
        // (hwnd, y, has_edit_child): address combo high, save-in combo mid,
        // filename combo lowest with an Edit child.
        let combos = [(10usize, 386, true), (20, 420, false), (30, 90, true)];
        assert_eq!(pick_filename_combo(&combos), Some(10));
        assert_eq!(pick_filename_combo(&[(1, 10, false), (2, 20, false)]), None);
        assert_eq!(pick_filename_combo(&[]), None);
    }

    #[test]
    #[ignore = "launches the real packaged Notepad on this PC; run with --ignored"]
    fn real_notepad_type_inspect_and_close() {
        let run_id = format!(
            "{}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0),
            std::process::id()
        );
        let expected = format!(
            "VupsRouter Computer Use Verification\nDedicated Notepad instance\nRun ID: {run_id}\nWindow control and input verification test."
        );
        // The destination directory is caller-selected for this ignored live
        // test (set VUPSROUTER_NOTEPAD_TEST_DIR to the authorized workspace);
        // shipped code never hardcodes a personal path.
        let dest_dir = std::env::var_os("VUPSROUTER_NOTEPAD_TEST_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("vupsrouter-computer-use-tests"));
        std::fs::create_dir_all(&dest_dir).expect("create test destination directory");
        let dest = dest_dir.join(format!("VupsRouter-ComputerUse-Test-{run_id}.txt"));
        assert!(
            !dest.exists(),
            "destination must not already exist (never overwrite): {}",
            dest.display()
        );
        eprintln!("NOTEPAD_TEST run_id={run_id} dest={}", dest.display());
        // Identify the launched window by HWND/title diff, never by title
        // alone: other Notepad windows may already be open and must not be
        // touched. Packaged Notepad may open a new tab in an existing
        // window (same HWND, changed title) instead of a new window.
        let before_windows: Vec<WindowInfo> = list_windows(300)
            .into_iter()
            .filter(|w| title_matches(&w.title, "Notepad"))
            .collect();
        let before: Vec<(usize, String)> = before_windows
            .iter()
            .map(|w| (w.hwnd, w.title.clone()))
            .collect();
        // Tab inventory per pre-existing window, taken before launch so a
        // newly created tab can be told apart from restored session tabs.
        let before_tabs_by_hwnd: std::collections::HashMap<usize, Vec<TabInfo>> = before_windows
            .iter()
            .map(|w| (w.hwnd, list_tabs(w).unwrap_or_default()))
            .collect();
        let _child = Command::new("explorer.exe")
            .arg("shell:AppsFolder\\Microsoft.WindowsNotepad_8wekyb3d8bbwe!App")
            .spawn()
            .expect("explorer spawn");
        let deadline = Instant::now() + Duration::from_secs(10);
        let (window, pre_existing) = loop {
            if let Some(found) = select_dedicated_window(&before, &list_windows(300), "Notepad") {
                break found;
            }
            assert!(Instant::now() < deadline, "a dedicated Notepad window or tab appears within the bounded wait");
            thread::sleep(Duration::from_millis(150));
        };
        assert!(window.pid != 0, "window belongs to a real Notepad process");
        eprintln!("NOTEPAD_TEST pid={} hwnd={} title={:?} pre_existing={}", window.pid, window.hwnd, window.title, pre_existing);
        // Handle-based throughout: other Notepad windows may already be open,
        // and title-based focus would rightly refuse the ambiguity.
        assert!(focus_window_handle(window.hwnd), "focus the launched Notepad window");
        let foreground = active_window().expect("active window after focus");
        assert_eq!(foreground.hwnd, window.hwnd, "foreground is the launched Notepad window");
        eprintln!("NOTEPAD_TEST foreground verified hwnd={}", foreground.hwnd);
        // Tab isolation: identify the newly created tab in the dedicated
        // window, select it, and verify its document is blank before typing
        // a single character. Restored session tabs are never typed into.
        let before_tabs: Vec<TabInfo> = if pre_existing {
            before_tabs_by_hwnd.get(&window.hwnd).cloned().unwrap_or_default()
        } else {
            Vec::new()
        };
        let after_tabs = list_tabs(&window).expect("list tabs after launch");
        let new_tab = select_new_tab(&before_tabs, &after_tabs)
            .unwrap_or_else(|| panic!("BLOCKER: no identifiable new tab in the dedicated window; stopping without typing"));
        select_tab(&window, &new_tab).expect("select the new blank tab");
        eprintln!(
            "NOTEPAD_TEST new tab selected name={:?} automation_id={:?}",
            new_tab.name, new_tab.automation_id
        );
        let blank = read_text_in_window(&window, "Text editor").expect("read new tab document before typing");
        let blank_text = blank["element"]["text"].as_str().unwrap_or("");
        assert!(
            blank_text.is_empty() || blank_text == "Text editor",
            "new tab document is blank before typing (actual: {blank_text:?})"
        );
        assert!(focus_window_handle(window.hwnd), "refocus dedicated window before typing");
        // Foreground alone is not keyboard focus inside the window: after
        // tab selection the focus can sit on the tab strip, where typing and
        // paste go nowhere. Click into the document element first, then
        // re-verify the window is still foreground.
        // Window foreground is not document keyboard focus (focus can sit
        // on the tab strip, where typing goes nowhere): give focus to the
        // document element itself via UI Automation, then re-verify.
        ui_focus_element(&window, "Text editor").expect("focus document editor");
        let fg_after_click = active_window().expect("active window after document focus");
        assert_eq!(fg_after_click.hwnd, window.hwnd, "dedicated window still foreground after document focus");
        keyboard_type(&expected, None).expect("type into Notepad");
        let shot = capture_screen("active_window", 1280).expect("capture Notepad screenshot");
        let shot_path = shot["path"].as_str().unwrap_or("");
        assert!(
            !shot_path.is_empty() && std::path::Path::new(shot_path).exists(),
            "screenshot file exists: {shot}"
        );
        eprintln!("NOTEPAD_TEST screenshot={} {}x{}", shot_path, shot["width"], shot["height"]);
        // Outcome B (reported separately, never the acceptance gate):
        // UI Automation text readback of the document element.
        match read_text_in_window(&window, "Text editor") {
            Ok(v) => {
                let text = v["element"]["text"].as_str().unwrap_or("").replace("\r\n", "\n").replace('\r', "\n");
                let text = text.trim_end_matches(['\r', '\n']);
                eprintln!(
                    "NOTEPAD_TEST uia_readback matched={} text={:?}",
                    text == expected,
                    text
                );
            }
            Err(e) => eprintln!("NOTEPAD_TEST uia_readback unavailable code={} message={}", e.code, e.message),
        }
        // Save through the real Save As dialog into the authorized workspace.
        assert!(focus_window_handle(window.hwnd), "refocus before save");
        let all_before: std::collections::HashSet<usize> =
            list_windows(300).iter().map(|w| w.hwnd).collect();
        keyboard_hotkey(&["ctrl".to_string(), "s".to_string()], None).expect("Ctrl+S opens Save As");
        let dialog_deadline = Instant::now() + Duration::from_secs(8);
        let dialog = loop {
            let found = list_windows(300)
                .into_iter()
                .find(|w| !all_before.contains(&w.hwnd) && title_matches(&w.title, "Save"));
            if let Some(found) = found {
                break found;
            }
            assert!(Instant::now() < dialog_deadline, "Save As dialog appears within the bounded wait");
            thread::sleep(Duration::from_millis(150));
        };
        eprintln!(
            "NOTEPAD_TEST save dialog hwnd={} pid={} title={:?}",
            dialog.hwnd, dialog.pid, dialog.title
        );
        assert!(focus_window_handle(dialog.hwnd), "focus Save As dialog");
        // Verified filename entry: UIA ValuePattern when the identified edit
        // genuinely supports it, else verified Alt+N focus + paste — the
        // field value is read back and compared before anything submits.
        let dest_text = dest.to_string_lossy().into_owned();
        let set_result = set_save_filename(&dialog, &dest_text).expect("set verified filename");
        eprintln!("NOTEPAD_TEST filename set method={} verified={}", set_result["method"], set_result["fieldVerified"]);
        invoke_save_button(&dialog).expect("invoke Save button");
        let exists_deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if dest.exists() {
                break;
            }
            assert!(Instant::now() < exists_deadline, "saved file appears within the bounded wait: {}", dest.display());
            thread::sleep(Duration::from_millis(150));
        }
        // Outcome A (the acceptance gate): independent filesystem readback.
        let on_disk = std::fs::read_to_string(&dest).expect("read saved file back");
        let normalized = on_disk.replace("\r\n", "\n").replace('\r', "\n");
        let normalized = normalized.trim_end_matches(['\r', '\n']);
        assert_eq!(normalized, expected, "filesystem readback matches the requested text exactly");
        eprintln!("NOTEPAD_TEST filesystem readback verified: {}", dest.display());
        // Cleanup: close only this test's tab/window. The document was just
        // saved, so closing cannot prompt and user tabs are untouched.
        assert!(focus_window_handle(window.hwnd), "refocus before cleanup");
        if pre_existing {
            keyboard_hotkey(&["ctrl".to_string(), "w".to_string()], None).expect("close test tab");
        } else {
            // Close only our saved tab; a session-restored window may hold
            // other tabs that are not this test's to close.
            assert!(focus_window_handle(window.hwnd), "focus before tab cleanup");
            keyboard_hotkey(&["ctrl".to_string(), "w".to_string()], None).expect("close test tab");
            thread::sleep(Duration::from_millis(400));
        }
        eprintln!("NOTEPAD_TEST PASS");
    }

    #[test]
    #[ignore = "diagnostic: opens the real Save As dialog and dumps every UIA root; run with --ignored"]
    fn diagnostic_save_dialog_tree() {
        let run_id = format!(
            "{}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0),
            std::process::id()
        );
        let text = format!("VupsRouter save-dialog diagnostic {run_id}");
        eprintln!("DIALOG_DIAGNOSTIC run_id={run_id}");
        let before_windows: Vec<WindowInfo> = list_windows(300)
            .into_iter()
            .filter(|w| title_matches(&w.title, "Notepad"))
            .collect();
        let before: Vec<(usize, String)> = before_windows
            .iter()
            .map(|w| (w.hwnd, w.title.clone()))
            .collect();
        let before_tabs_by_hwnd: std::collections::HashMap<usize, Vec<TabInfo>> = before_windows
            .iter()
            .map(|w| (w.hwnd, list_tabs(w).unwrap_or_default()))
            .collect();
        let _child = Command::new("explorer.exe")
            .arg("shell:AppsFolder\\Microsoft.WindowsNotepad_8wekyb3d8bbwe!App")
            .spawn()
            .expect("explorer spawn");
        let deadline = Instant::now() + Duration::from_secs(10);
        let (window, pre_existing) = loop {
            if let Some(found) = select_dedicated_window(&before, &list_windows(300), "Notepad") {
                break found;
            }
            assert!(Instant::now() < deadline, "dedicated Notepad window/tab appears");
            thread::sleep(Duration::from_millis(150));
        };
        eprintln!(
            "DIALOG_DIAGNOSTIC pid={} hwnd={} title={:?} pre_existing={}",
            window.pid, window.hwnd, window.title, pre_existing
        );
        let before_tabs: Vec<TabInfo> = if pre_existing {
            before_tabs_by_hwnd.get(&window.hwnd).cloned().unwrap_or_default()
        } else {
            Vec::new()
        };
        let after_tabs = list_tabs(&window).expect("list tabs after launch");
        let new_tab = select_new_tab(&before_tabs, &after_tabs)
            .unwrap_or_else(|| panic!("BLOCKER: no identifiable new tab; stopping without typing"));
        select_tab(&window, &new_tab).expect("select new tab");
        eprintln!("DIALOG_DIAGNOSTIC new tab name={:?} automation_id={:?}", new_tab.name, new_tab.automation_id);
        let blank = read_text_in_window(&window, "Text editor").expect("read new tab document");
        let blank_text = blank["element"]["text"].as_str().unwrap_or("");
        assert!(
            blank_text.is_empty() || blank_text == "Text editor",
            "new tab is blank before typing (actual: {blank_text:?})"
        );
        assert!(focus_window_handle(window.hwnd), "focus dedicated window");
        ui_focus_element(&window, "Text editor").expect("focus document editor");
        keyboard_type(&text, None).expect("type diagnostic text");
        let shot = capture_screen("active_window", 1280).expect("screenshot after typing");
        eprintln!("DIALOG_DIAGNOSTIC screenshot={}", shot["path"]);
        let readback = read_text_in_window(&window, "Text editor");
        match &readback {
            Ok(v) => eprintln!("DIALOG_DIAGNOSTIC uia_readback={:?}", v["element"]["text"]),
            Err(e) => eprintln!("DIALOG_DIAGNOSTIC uia_readback unavailable {}: {}", e.code, e.message),
        }
        assert!(focus_window_handle(window.hwnd), "refocus before Ctrl+S");
        let all_before: std::collections::HashSet<usize> = list_windows(300).iter().map(|w| w.hwnd).collect();
        keyboard_hotkey(&["ctrl".to_string(), "s".to_string()], None).expect("Ctrl+S");
        let deadline = Instant::now() + Duration::from_secs(8);
        let dialog = loop {
            let found = list_windows(300)
                .into_iter()
                .find(|w| !all_before.contains(&w.hwnd) && title_matches(&w.title, "Save"));
            if let Some(found) = found {
                break found;
            }
            assert!(Instant::now() < deadline, "Save As dialog appears");
            thread::sleep(Duration::from_millis(150));
        };
        eprintln!(
            "DIALOG_DIAGNOSTIC dialog hwnd={} pid={} title={:?} class={:?}",
            dialog.hwnd, dialog.pid, dialog.title, dialog.class_name
        );
        let dump = dump_dialog_tree(&dialog).expect("dump dialog tree");
        eprintln!("DIALOG_DUMP {}", serde_json::to_string(&dump).expect("serialize dump"));
        // Cleanup without saving: Escape the dialog, clear our tab, close it.
        assert!(focus_window_handle(dialog.hwnd), "focus dialog for Escape");
        keyboard_press("Escape", None).expect("escape dialog");
        thread::sleep(Duration::from_millis(400));
        assert!(focus_window_handle(window.hwnd), "refocus window for cleanup");
        keyboard_hotkey(&["ctrl".to_string(), "a".to_string()], None).expect("select diagnostic text");
        keyboard_press("Delete", None).expect("clear diagnostic text");
        keyboard_hotkey(&["ctrl".to_string(), "w".to_string()], None).expect("close diagnostic tab");
        eprintln!("DIALOG_DIAGNOSTIC done");
    }

    #[test]
    #[ignore = "launches the real packaged Calculator on this PC; run with --ignored"]
    fn real_calculator_computes_17_times_23() {
        let _child = Command::new("explorer.exe")
            .arg("shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App")
            .spawn()
            .expect("explorer spawn");
        let window = wait_for_window_for_launch(None, "Calculator", true, Duration::from_secs(10))
            .expect("packaged Calculator window appears");
        let focused = focus_window_info("Calculator").expect("focus Calculator");
        assert_eq!(focused.hwnd, window.hwnd);
        keyboard_type("17*23", Some("Calculator")).expect("type expression");
        keyboard_press("Enter", Some("Calculator")).expect("equals");
        thread::sleep(Duration::from_millis(900));
        let tree = inspect_accessibility_tree(&focused, 4, 120).expect("inspect Calculator");
        assert!(
            tree.to_string().contains("391"),
            "accessibility tree shows 391: {tree}"
        );
        close_window("Calculator").expect("close Calculator");
    }
}
