// Desktop layer (Win32).
//
// One rule: the notes window ALWAYS sits right above the desktop window
// (Progman / WorkerW, the one holding the icons), never above another application.
//  - Normally the desktop is at the very bottom: the notes stay below the apps.
//  - On "Show desktop" (Win+D or the corner of the taskbar) Windows raises the
//    desktop above the apps: the notes rise with it, at the same instant.
// No modes and no "always on top": that way there are no z-order fights and no flicker.

use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows_sys::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

static MAIN: AtomicIsize = AtomicIsize::new(0);
static BYPASS: AtomicBool = AtomicBool::new(false);
static COVERED: AtomicBool = AtomicBool::new(false);
static DISPLAY_CB: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
static COVER_CB: OnceLock<Box<dyn Fn(bool) + Send + Sync>> = OnceLock::new();
static LEAVE_CB: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

const TIMER_ID: usize = 0x4E4C;
const SHOW_DESKTOP_CMD: usize = 407; // taskbar WM_COMMAND id for "Show desktop"

fn main_hwnd() -> HWND {
    MAIN.load(Relaxed) as HWND
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn class_of(h: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(h, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn ex_style(h: HWND) -> u32 {
    unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 }
}

pub fn is_ours(h: HWND) -> bool {
    if h.is_null() {
        return false;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, &mut pid) };
    pid == unsafe { GetCurrentProcessId() }
}

unsafe extern "system" fn find_defview_host(h: HWND, out: LPARAM) -> BOOL {
    let cls = wide("SHELLDLL_DefView");
    if !FindWindowExW(h, null_mut(), cls.as_ptr(), null()).is_null() {
        *(out as *mut HWND) = h;
        return 0;
    }
    1
}

/// Top-level window that hosts the desktop icons (Progman or WorkerW).
fn desktop_host() -> HWND {
    unsafe {
        let prog = GetShellWindow();
        let cls = wide("SHELLDLL_DefView");
        if !prog.is_null() && !FindWindowExW(prog, null_mut(), cls.as_ptr(), null()).is_null() {
            return prog;
        }
        let mut found: HWND = null_mut();
        EnumWindows(Some(find_defview_host), &mut found as *mut HWND as LPARAM);
        if found.is_null() {
            prog
        } else {
            found
        }
    }
}

/// The first window (not ours) directly above the desktop.
fn window_above_desktop(host: HWND) -> HWND {
    unsafe {
        let mut p = GetWindow(host, GW_HWNDPREV);
        while !p.is_null() && is_ours(p) {
            p = GetWindow(p, GW_HWNDPREV);
        }
        p
    }
}

/// Where to insert our window so it sits right above the desktop.
fn insert_after() -> Option<HWND> {
    let host = desktop_host();
    if host.is_null() {
        return None;
    }
    let p = window_above_desktop(host);
    // If only "always on top" windows are above the desktop (taskbar...),
    // the desktop is above every app: go above the normal windows.
    if p.is_null() || ex_style(p) & WS_EX_TOPMOST != 0 {
        return Some(HWND_TOP);
    }
    Some(p)
}

/// Are we right above the desktop? If not, go back there.
pub fn keep_on_desktop() {
    let us = main_hwnd();
    unsafe {
        if us.is_null() || IsWindowVisible(us) == 0 {
            return;
        }
        if ex_style(us) & WS_EX_TOPMOST != 0 {
            BYPASS.store(true, Relaxed);
            SetWindowPos(us, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            BYPASS.store(false, Relaxed);
        }
        let host = desktop_host();
        if host.is_null() {
            return;
        }
        // no foreign window may sit between us and the desktop
        let mut p = GetWindow(host, GW_HWNDPREV);
        while !p.is_null() && is_ours(p) && p != us {
            p = GetWindow(p, GW_HWNDPREV);
        }
        if p == us {
            return;
        }
        // the actual position is decided in WM_WINDOWPOSCHANGING (insert_after)
        SetWindowPos(us, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

fn cloaked(h: HWND) -> bool {
    let mut v: u32 = 0;
    unsafe {
        DwmGetWindowAttribute(h, DWMWA_CLOAKED as u32, &mut v as *mut u32 as *mut _, 4) == 0 && v != 0
    }
}

/// Is any visible application covering the desktop?
pub fn desktop_covered() -> bool {
    let host = desktop_host();
    if host.is_null() {
        return false;
    }
    unsafe {
        let mut p = GetWindow(host, GW_HWNDPREV);
        let mut i = 0;
        while !p.is_null() && i < 5000 {
            if !is_ours(p) && IsWindowVisible(p) != 0 && IsIconic(p) == 0 {
                let ex = ex_style(p);
                if ex & (WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) == 0 && !cloaked(p) {
                    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                    GetWindowRect(p, &mut r);
                    if r.right - r.left > 40 && r.bottom - r.top > 40 {
                        return true;
                    }
                }
            }
            p = GetWindow(p, GW_HWNDPREV);
            i += 1;
        }
    }
    false
}

/// If apps are covering the desktop, triggers "Show desktop" (like Win+D).
/// Returns true if it did.
pub fn show_desktop() -> bool {
    if !desktop_covered() {
        return false;
    }
    unsafe {
        let cls = wide("Shell_TrayWnd");
        let tray = FindWindowW(cls.as_ptr(), null());
        if tray.is_null() {
            return false;
        }
        PostMessageW(tray, WM_COMMAND, SHOW_DESKTOP_CMD, 0);
    }
    true
}

fn check_covered() {
    let c = desktop_covered();
    if COVERED.swap(c, Relaxed) != c {
        if let Some(cb) = COVER_CB.get() {
            cb(c);
        }
    }
}

static TICKS: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn on_timer(_: HWND, _: u32, _: usize, _: u32) {
    keep_on_desktop();
    if TICKS.fetch_add(1, Relaxed) % 4 == 0 {
        check_covered();
    }
}

unsafe extern "system" fn on_foreground(_: HWINEVENTHOOK, _: u32, h: HWND, _: i32, _: i32, _: u32, _: u32) {
    keep_on_desktop();
    check_covered();
    // Another window (or the desktop) came to the foreground: the page doesn't always notice
    // (WebView2 may not fire "blur"), so tell it, to finish editing.
    if !h.is_null() {
        let root = GetAncestor(h, GA_ROOT);
        if root != main_hwnd() && h != main_hwnd() {
            if let Some(cb) = LEAVE_CB.get() {
                cb();
            }
        }
    }
}

// The z-order of top-level windows changed (for example, Windows raised the desktop).
unsafe extern "system" fn on_reorder(_: HWINEVENTHOOK, _: u32, h: HWND, _: i32, _: i32, _: u32, _: u32) {
    if h.is_null() || h == GetDesktopWindow() {
        keep_on_desktop();
    }
}

unsafe extern "system" fn subclass_proc(
    h: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    match msg {
        WM_WINDOWPOSCHANGING => {
            let pos = &mut *(lp as *mut WINDOWPOS);
            if pos.flags & SWP_NOZORDER == 0 && !BYPASS.load(Relaxed) {
                // any z-order change (a click on a note, Windows, Tauri...) always
                // ends up in the same place: right above the desktop
                if let Some(after) = insert_after() {
                    pos.hwndInsertAfter = after;
                }
            }
        }
        WM_STYLECHANGING if wp as i32 == GWL_EXSTYLE => {
            // always a tool window (no taskbar button), never "always on top"
            let st = &mut *(lp as *mut STYLESTRUCT);
            st.styleNew = (st.styleNew | WS_EX_TOOLWINDOW) & !(WS_EX_APPWINDOW | WS_EX_TOPMOST);
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            if let Some(cb) = DISPLAY_CB.get() {
                cb();
            }
        }
        WM_SETTINGCHANGE if wp as u32 == SPI_SETWORKAREA => {
            if let Some(cb) = DISPLAY_CB.get() {
                cb();
            }
        }
        _ => {}
    }
    DefSubclassProc(h, msg, wp, lp)
}

/// Sets up the window (must be called from the main thread).
pub fn install(
    hwnd: isize,
    on_display_change: Box<dyn Fn() + Send + Sync>,
    on_covered_change: Box<dyn Fn(bool) + Send + Sync>,
    on_focus_left: Box<dyn Fn() + Send + Sync>,
) {
    MAIN.store(hwnd, Relaxed);
    let _ = DISPLAY_CB.set(on_display_change);
    let _ = COVER_CB.set(on_covered_change);
    let _ = LEAVE_CB.set(on_focus_left);
    unsafe {
        let h = hwnd as HWND;
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        SetWindowLongPtrW(h, GWL_EXSTYLE, (ex | WS_EX_TOOLWINDOW as isize) & !(WS_EX_APPWINDOW as isize));
        SetWindowSubclass(h, Some(subclass_proc), 1, 0);
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            null_mut(),
            Some(on_foreground),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        SetWinEventHook(
            EVENT_OBJECT_REORDER,
            EVENT_OBJECT_REORDER,
            null_mut(),
            Some(on_reorder),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        // "Show desktop" doesn't always change the active window: poll regularly anyway
        SetTimer(h, TIMER_ID, 50, Some(on_timer));
    }
    keep_on_desktop();
    check_covered();
}

unsafe extern "system" fn monitor_cb(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    let v = &mut *(data as *mut Vec<RECT>);
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(m, &mut mi) != 0 {
        v.push(mi.rcWork);
    }
    1
}

/// Rectangle spanning the work area of every monitor (without the taskbar).
pub fn work_bounds() -> RECT {
    let mut v: Vec<RECT> = Vec::new();
    unsafe {
        EnumDisplayMonitors(null_mut(), null(), Some(monitor_cb), &mut v as *mut Vec<RECT> as LPARAM);
    }
    let mut r = RECT { left: 0, top: 0, right: 1280, bottom: 720 };
    if let Some(first) = v.first() {
        r = *first;
        for m in &v[1..] {
            r.left = r.left.min(m.left);
            r.top = r.top.min(m.top);
            r.right = r.right.max(m.right);
            r.bottom = r.bottom.max(m.bottom);
        }
    }
    r
}

pub fn allow_any_foreground() {
    unsafe {
        AllowSetForegroundWindow(ASFW_ANY);
    }
}

pub fn cursor() -> (i32, i32) {
    let mut p = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut p) };
    (p.x, p.y)
}

pub fn mouse_button_down() -> bool {
    unsafe { GetAsyncKeyState(VK_LBUTTON as i32) < 0 || GetAsyncKeyState(VK_RBUTTON as i32) < 0 }
}

/// Is the desktop (or our notes) under the mouse? Not if another window is on top.
pub fn over_desktop_or_ours(x: i32, y: i32) -> bool {
    unsafe {
        let h = WindowFromPoint(POINT { x, y });
        if h.is_null() {
            return false;
        }
        let root = GetAncestor(h, GA_ROOT);
        if root.is_null() {
            return false;
        }
        if root == main_hwnd() {
            return true;
        }
        let cls = class_of(root);
        cls == "Progman" || cls == "WorkerW"
    }
}

// ---------------------------------------------------------------- clipboard (text)
// WebView2 asks for permission when the page reads the clipboard, so it is done here.
const CF_UNICODETEXT: u32 = 13;

fn open_clipboard() -> bool {
    use windows_sys::Win32::System::DataExchange::OpenClipboard;
    for _ in 0..10 {
        if unsafe { OpenClipboard(main_hwnd()) } != 0 {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    false
}

pub fn clipboard_text() -> String {
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, IsClipboardFormatAvailable};
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 || !open_clipboard() {
            return String::new();
        }
        let mut out = String::new();
        let h = GetClipboardData(CF_UNICODETEXT);
        if !h.is_null() {
            let p = GlobalLock(h) as *const u16;
            if !p.is_null() {
                let max = GlobalSize(h) / 2;
                let mut len = 0;
                while len < max && *p.add(len) != 0 {
                    len += 1;
                }
                out = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
                GlobalUnlock(h);
            }
        }
        CloseClipboard();
        out
    }
}

pub fn set_clipboard_text(text: &str) -> bool {
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, SetClipboardData};
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    let wide: Vec<u16> = text.replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().chain(Some(0)).collect();
    unsafe {
        if !open_clipboard() {
            return false;
        }
        EmptyClipboard();
        let mut ok = false;
        let h = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2);
        if !h.is_null() {
            let p = GlobalLock(h) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                GlobalUnlock(h);
                ok = !SetClipboardData(CF_UNICODETEXT, h).is_null();
            }
            if !ok {
                GlobalFree(h);
            }
        }
        CloseClipboard();
        ok
    }
}
