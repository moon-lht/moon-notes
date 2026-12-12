// Moon Notes — 3D sticky notes on the Windows desktop.
//
// A single transparent window covers the desktop, sitting just above the wallpaper.
// The page (web/index.html) draws the notes with WebGL; this side handles Windows:
// letting clicks through to the desktop outside the notes, keeping the window on the
// desktop layer, the tray icon, the Win+Alt+N hotkey, saving to disk and starting with Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod desktop;

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::Duration;

use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow, WebviewWindowBuilder, Wry};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};

/// Folder under %APPDATA% where notes and settings are stored (the installer uses the same name).
const DATA_DIR: &str = "MoonNotes";
const DATA_FILE: &str = "notes.json";
/// Chosen language ("en" or "es"); written by the installer and changed from the tray menu.
const LANG_FILE: &str = "language.txt";
/// Where the "Donate" tray item leads.
const DONATE_URL: &str = "https://www.paypal.com/donate/?hosted_button_id=V7VGB834XDFB6";
const TRAY_ID: &str = "main";

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "MoonNotes";
/// Windows separately records whether the user disabled a startup program (Task Manager →
/// Startup apps): an even first byte means enabled, an odd one means disabled.
const APPROVED_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

/// Areas where the mouse hits the notes (page px, relative to the window), sent by the page.
struct Hit {
    regions: Vec<Vec<f64>>,
    /// The page is dragging or resizing: keep receiving the mouse everywhere.
    capture: bool,
}
/// Window origin on screen and its DPI scale, to convert screen px into page px.
#[derive(Clone, Copy)]
struct Geo {
    x: i32,
    y: i32,
    scale: f64,
}
static HIT: Mutex<Hit> = Mutex::new(Hit { regions: Vec::new(), capture: false });
static GEO: Mutex<Geo> = Mutex::new(Geo { x: 0, y: 0, scale: 1.0 });
/// "Hide notes" from the tray.
static HIDDEN: AtomicBool = AtomicBool::new(false);

/// Tray menu items whose text or check mark changes at runtime.
struct TrayItems {
    new: MenuItem<Wry>,
    front: MenuItem<Wry>,
    hide: MenuItem<Wry>,
    startup: CheckMenuItem<Wry>,
    language: Submenu<Wry>,
    english: CheckMenuItem<Wry>,
    spanish: CheckMenuItem<Wry>,
    donate: MenuItem<Wry>,
    quit: MenuItem<Wry>,
    /// Whether Win+Alt+N could be registered (another app may own it).
    hotkey_ok: bool,
}

// ---------------------------------------------------------------- language
/// English unless Spanish was chosen.
fn lang() -> &'static str {
    match fs::read_to_string(data_dir().join(LANG_FILE)) {
        Ok(s) if s.trim() == "es" => "es",
        _ => "en",
    }
}

/// Tray strings: (English, Spanish).
fn tr(key: &str) -> &'static str {
    let (en, es) = match key {
        "new" => ("New note", "Nueva nota"),
        "front" => ("Show desktop", "Mostrar escritorio"),
        "hide" => ("Hide notes", "Ocultar notas"),
        "show" => ("Show notes", "Mostrar notas"),
        "startup" => ("Start with Windows", "Iniciar con Windows"),
        "language" => ("Language", "Idioma"),
        "donate" => ("Donate", "Donar"),
        "quit" => ("Quit", "Salir"),
        "tip" => ("Moon Notes — Win+Alt+N: new note", "Moon Notes — Win+Alt+N: nota nueva"),
        _ => ("", ""),
    };
    if lang() == "es" { es } else { en }
}

fn new_label(hotkey_ok: bool) -> String {
    if hotkey_ok { format!("{}\tWin+Alt+N", tr("new")) } else { tr("new").to_string() }
}

#[tauri::command]
fn get_lang() -> &'static str {
    lang()
}

/// Saves the language, relabels the tray menu and tells the page to switch too.
fn set_lang(app: &AppHandle, code: &str) {
    let dir = data_dir();
    let _ = fs::create_dir_all(&dir);
    let _ = fs::write(dir.join(LANG_FILE), code);
    if let Some(t) = app.try_state::<TrayItems>() {
        let _ = t.new.set_text(new_label(t.hotkey_ok));
        let _ = t.front.set_text(tr("front"));
        let _ = t.hide.set_text(tr(if HIDDEN.load(Relaxed) { "show" } else { "hide" }));
        let _ = t.startup.set_text(tr("startup"));
        let _ = t.language.set_text(tr("language"));
        let _ = t.english.set_checked(code == "en");
        let _ = t.spanish.set_checked(code == "es");
        let _ = t.donate.set_text(tr("donate"));
        let _ = t.quit.set_text(tr("quit"));
        if let Some(tray) = app.tray_by_id(TRAY_ID) {
            let _ = tray.set_tooltip(Some(if t.hotkey_ok { tr("tip") } else { "Moon Notes" }));
        }
    }
    let _ = app.emit("lang", code);
}

/// Opens a web page in the default browser.
fn open_url(url: &str) {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let w = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (verb, target) = (w("open"), w(url));
    unsafe {
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
    }
}

// ---------------------------------------------------------------- storage
fn data_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join(DATA_DIR)
}

/// The saved notes as JSON (the page parses it), or nothing on first run.
#[tauri::command]
fn load_notes() -> Option<String> {
    fs::read_to_string(data_dir().join(DATA_FILE)).ok()
}

/// Writes to a temporary file first and then renames it, so a crash or power cut
/// in the middle never leaves a half-written notes file.
#[tauri::command]
fn save_notes(data: String) -> Result<(), String> {
    let dir = data_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!("{DATA_FILE}.tmp"));
    {
        let mut f = fs::File::create(&tmp).map_err(|e| e.to_string())?;
        f.write_all(data.as_bytes()).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
    }
    fs::rename(&tmp, dir.join(DATA_FILE)).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_regions(regions: Vec<Vec<f64>>, capture: bool) {
    let mut h = HIT.lock().unwrap();
    h.regions = regions;
    h.capture = capture;
}

// WebView2 asks for permission when the page reads the clipboard, so the note menus use Win32 instead.
#[tauri::command]
fn clipboard_read() -> String {
    desktop::clipboard_text()
}

#[tauri::command]
fn clipboard_write(text: String) -> bool {
    desktop::set_clipboard_text(&text)
}

#[tauri::command]
fn quit(app: AppHandle) {
    app.exit(0);
}

/// The page has drawn its first frame: only now is the window shown (no focus stealing, no flicker).
#[tauri::command]
fn page_ready(app: AppHandle) {
    run_main(&app, desktop::keep_on_desktop);
}

// ---------------------------------------------------------------- start with Windows
fn run_entry() -> Option<String> {
    winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(RUN_KEY)
        .and_then(|k| k.get_value::<String, _>(RUN_VALUE))
        .ok()
}

/// The executable path inside a Run value (which may be quoted).
fn entry_path(v: &str) -> PathBuf {
    let v = v.trim();
    let p = if let Some(rest) = v.strip_prefix('"') { rest.split('"').next().unwrap_or("") } else { v };
    PathBuf::from(p)
}

/// False if the user disabled the entry in Task Manager.
fn approved_by_windows() -> bool {
    winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(APPROVED_KEY)
        .and_then(|k| k.get_raw_value(RUN_VALUE))
        .map(|v| v.bytes.first().map_or(true, |b| b % 2 == 0))
        .unwrap_or(true)
}

/// Checked only if Windows will really launch THIS executable at sign-in.
fn startup_enabled() -> bool {
    let (Some(v), Ok(exe)) = (run_entry(), std::env::current_exe()) else { return false };
    let same = entry_path(&v).to_string_lossy().eq_ignore_ascii_case(&exe.to_string_lossy());
    same && approved_by_windows()
}

fn set_startup(on: bool) {
    let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    if let Ok((k, _)) = hkcu.create_subkey(RUN_KEY) {
        if on {
            if let Ok(exe) = std::env::current_exe() {
                let _ = k.set_value(RUN_VALUE, &format!("\"{}\"", exe.display()));
            }
        } else {
            let _ = k.delete_value(RUN_VALUE);
        }
    }
    // when turning it on, clear any "disabled" flag left behind by Task Manager
    if on {
        if let Ok((k, _)) = hkcu.create_subkey(APPROVED_KEY) {
            let mut bytes = vec![0u8; 12];
            bytes[0] = 2;
            let _ = k.set_raw_value(RUN_VALUE, &winreg::RegValue { bytes: bytes.into(), vtype: winreg::enums::RegType::REG_BINARY });
        }
    }
}

/// If the startup entry points to an executable that no longer exists (the app was moved),
/// point it at this one: the user had asked for it to start with Windows.
fn repair_startup() {
    if let Some(v) = run_entry() {
        if !entry_path(&v).exists() {
            set_startup(true);
        }
    }
}

// ---------------------------------------------------------------- window
/// Covers the work area of every monitor (the desktop minus the taskbar).
fn fit_window(win: &WebviewWindow) {
    let r = desktop::work_bounds();
    let _ = win.set_position(PhysicalPosition::new(r.left, r.top));
    let _ = win.set_size(PhysicalSize::new((r.right - r.left).max(1) as u32, (r.bottom - r.top).max(1) as u32));
    let scale = win.scale_factor().unwrap_or(1.0);
    *GEO.lock().unwrap() = Geo { x: r.left, y: r.top, scale };
}

/// Screen px → page px.
fn to_page(x: i32, y: i32) -> (f64, f64) {
    let g = *GEO.lock().unwrap();
    ((x - g.x) as f64 / g.scale, (y - g.y) as f64 / g.scale)
}

/// Point-in-polygon test (even-odd rule); `poly` is a flat list of x, y pairs.
fn point_in(poly: &[f64], x: f64, y: f64) -> bool {
    let n = poly.len() / 2;
    let mut inside = false;
    let mut j = n.wrapping_sub(1);
    for i in 0..n {
        let (xi, yi, xj, yj) = (poly[2 * i], poly[2 * i + 1], poly[2 * j], poly[2 * j + 1]);
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Whether the point is within `m` px of the polygon's bounding box.
fn near(poly: &[f64], x: f64, y: f64, m: f64) -> bool {
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for p in poly.chunks(2) {
        if p.len() < 2 {
            break;
        }
        x0 = x0.min(p[0]);
        x1 = x1.max(p[0]);
        y0 = y0.min(p[1]);
        y1 = y1.max(p[1]);
    }
    x >= x0 - m && x <= x1 + m && y >= y0 - m && y <= y1 + m
}

/// Follows the mouse: over a note the window receives clicks; elsewhere they go through to the
/// desktop. Near the notes it also tells the page, so a fast mouse can stir them like a draft.
fn start_pointer_thread(win: WebviewWindow) {
    std::thread::spawn(move || {
        let _ = win.set_ignore_cursor_events(true);
        let mut interactive = false;
        let mut last = (i32::MIN, i32::MIN);
        loop {
            std::thread::sleep(Duration::from_millis(16));
            if HIDDEN.load(Relaxed) {
                continue;
            }
            let (x, y) = desktop::cursor();
            let (lx, ly) = to_page(x, y);
            let (inside, close) = {
                let h = HIT.lock().unwrap();
                (
                    h.capture || h.regions.iter().any(|p| point_in(p, lx, ly)),
                    h.regions.iter().any(|p| near(p, lx, ly, 260.0)),
                )
            };
            // never switch while a button is held, or a drag would be cut in half
            if inside != interactive && !desktop::mouse_button_down() {
                if win.set_ignore_cursor_events(!inside).is_ok() {
                    interactive = inside;
                    if !inside {
                        let _ = win.emit("pointer-out", ());
                    }
                }
            }
            if !interactive && (x, y) != last && close && desktop::over_desktop_or_ours(x, y) {
                let _ = win.emit("cursor", (lx, ly));
            }
            last = (x, y);
        }
    });
}

fn run_main<F: FnOnce() + Send + 'static>(app: &AppHandle, f: F) {
    let _ = app.run_on_main_thread(f);
}

fn set_hidden(app: &AppHandle, hidden: bool) {
    HIDDEN.store(hidden, Relaxed);
    if let Some(win) = app.get_webview_window("main") {
        let _ = if hidden { win.hide() } else { win.show() };
    }
    if let Some(items) = app.try_state::<TrayItems>() {
        let _ = items.hide.set_text(tr(if hidden { "show" } else { "hide" }));
    }
}

/// Notes live only on the desktop: to see them the desktop is shown (like Win+D); they are
/// never put on top of other apps. Returns true if the desktop had to be shown.
fn reveal(app: &AppHandle) -> bool {
    if HIDDEN.load(Relaxed) {
        set_hidden(app, false);
    }
    desktop::show_desktop()
}

/// A new note under the mouse, ready to type in.
fn new_note(app: &AppHandle) {
    let shown = reveal(app);
    let app = app.clone();
    std::thread::spawn(move || {
        if shown {
            // wait for Windows to finish showing the desktop
            std::thread::sleep(Duration::from_millis(450));
        }
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.set_focus();
            let (x, y) = desktop::cursor();
            let _ = win.emit("new-note", to_page(x, y));
        }
    });
}

fn request_quit(app: &AppHandle) {
    // the page saves and then calls `quit`; if it doesn't answer, exit anyway
    let _ = app.emit("quit-request", ());
    let a = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        a.exit(0);
    });
}

fn build_tray(app: &AppHandle, hotkey_ok: bool) -> tauri::Result<()> {
    repair_startup();
    let new_i = MenuItem::with_id(app, "new", new_label(hotkey_ok), true, None::<&str>)?;
    let front = MenuItem::with_id(app, "front", tr("front"), true, None::<&str>)?;
    let hide = MenuItem::with_id(app, "hide", tr("hide"), true, None::<&str>)?;
    let startup = CheckMenuItem::with_id(app, "startup", tr("startup"), true, startup_enabled(), None::<&str>)?;
    // each language is written in itself, so it can be found even if you can't read the current one
    let english = CheckMenuItem::with_id(app, "lang-en", "English", true, lang() == "en", None::<&str>)?;
    let spanish = CheckMenuItem::with_id(app, "lang-es", "Español", true, lang() == "es", None::<&str>)?;
    let language = Submenu::with_items(app, tr("language"), true, &[&english, &spanish])?;
    let donate = MenuItem::with_id(app, "donate", tr("donate"), true, None::<&str>)?;
    let quit_i = MenuItem::with_id(app, "quit", tr("quit"), true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &new_i,
            &front,
            &hide,
            &PredefinedMenuItem::separator(app)?,
            &startup,
            &language,
            &PredefinedMenuItem::separator(app)?,
            &donate,
            &quit_i,
        ],
    )?;
    app.manage(TrayItems {
        new: new_i.clone(),
        front: front.clone(),
        hide: hide.clone(),
        startup: startup.clone(),
        language: language.clone(),
        english: english.clone(),
        spanish: spanish.clone(),
        donate: donate.clone(),
        quit: quit_i.clone(),
        hotkey_ok,
    });

    let mut tray = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip(if hotkey_ok { tr("tip") } else { "Moon Notes" })
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, ev| match ev.id().as_ref() {
            "new" => new_note(app),
            "front" => {
                reveal(app);
            }
            "hide" => set_hidden(app, !HIDDEN.load(Relaxed)),
            "startup" => {
                set_startup(!startup_enabled());
                if let Some(items) = app.try_state::<TrayItems>() {
                    let _ = items.startup.set_checked(startup_enabled());
                }
            }
            "lang-en" => set_lang(app, "en"),
            "lang-es" => set_lang(app, "es"),
            "donate" => open_url(DONATE_URL),
            "quit" => request_quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, ev| match ev {
            TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } => {
                reveal(tray.app_handle());
            }
            TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } => new_note(tray.app_handle()),
            _ => {}
        });
    // The logo pre-rendered at 32 px (raw RGBA): it looks sharper in the tray than the 256 px
    // image Tauri would otherwise scale down from the .ico.
    const TRAY_RGBA: &[u8] = include_bytes!("../icons/tray-32.rgba");
    tray = tray.icon(tauri::image::Image::new(TRAY_RGBA, 32, 32));
    tray.build(app)?;
    Ok(())
}

fn main() {
    // If Moon Notes is already running, this second copy hands it the right to come to the
    // foreground (Windows only grants it to the program the user just launched).
    desktop::allow_any_foreground();
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // launched again: new note ("--show": just reveal the notes)
            if args.iter().any(|a| a == "--show") {
                reveal(app);
            } else {
                new_note(app);
            }
        }))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, ev| {
                    if ev.state() == ShortcutState::Pressed {
                        new_note(app);
                    }
                })
                .build(),
        )
        .invoke_handler(tauri::generate_handler![load_notes, save_notes, set_regions, quit, page_ready, clipboard_read, clipboard_write, get_lang])
        .setup(|app| {
            let win = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("Moon Notes")
                .transparent(true)
                .decorations(false)
                .shadow(false)
                .resizable(false)
                .skip_taskbar(true)
                .focused(false)
                // keep the embedded browser rendering while the desktop is covered: when it
                // becomes visible again the notes must be there instantly (no flicker)
                .additional_browser_args(
                    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,CalculateNativeWinOcclusion \
                     --disable-backgrounding-occluded-windows --disable-renderer-backgrounding",
                )
                .build()?;
            fit_window(&win);

            let handle = app.handle().clone();
            let covered_handle = app.handle().clone();
            let leave_handle = app.handle().clone();
            desktop::install(
                win.hwnd()?.0 as isize,
                Box::new(move || {
                    // the display changed (monitors, resolution, scaling): refit the window
                    let h = handle.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(500));
                        if let Some(w) = h.get_webview_window("main") {
                            fit_window(&w);
                        }
                    });
                }),
                Box::new(move |covered| {
                    // the page rests (no air drafts) while the desktop is covered
                    let _ = covered_handle.emit("desktop-covered", covered);
                }),
                Box::new(move || {
                    // the user clicked the desktop or another app: finish typing
                    let _ = leave_handle.emit("focus-left", ());
                }),
            );
            start_pointer_thread(win.clone());

            let hotkey_ok = app
                .global_shortcut()
                .register(Shortcut::new(Some(Modifiers::SUPER | Modifiers::ALT), Code::KeyN))
                .is_ok();
            build_tray(app.handle(), hotkey_ok)?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("failed to start Moon Notes");
}
