// Moon Notes installer: a small window in the same style as the app. It copies Moon Notes for the
// current user (no administrator rights needed), creates the shortcuts, registers it under
// Windows "Installed apps", and also knows how to uninstall it (with --uninstall).
#![windows_subsystem = "windows"]

use serde::Serialize;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::{fs, thread, time::Duration};
use tauri::{AppHandle, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use windows::core::{Interface, GUID, HSTRING, PCWSTR};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, FOLDERID_UserProgramFiles, IShellLinkW, SHGetKnownFolderPath, ShellExecuteW,
    ShellLink, KF_FLAG_DEFAULT,
};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, IDYES, MB_ICONINFORMATION, MB_YESNO, SW_SHOWNORMAL};
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, REG_BINARY};
use winreg::{RegKey, RegValue};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const EXE: &str = "MoonNotes.exe";
const UNINSTALLER: &str = "Uninstall Moon Notes.exe";
const SHORTCUT: &str = "Moon Notes.lnk";
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\MoonNotes";
// Start with Windows: the same names the app uses (src-tauri/src/main.rs)
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPROVED_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const RUN_VALUE: &str = "MoonNotes";
/// Where the app stores the notes, under %APPDATA% (same as DATA_DIR in src-tauri/src/main.rs).
const DATA_DIR: &str = "MoonNotes";
/// The app's embedded browser cache, under %LOCALAPPDATA% (named after the identifier in
/// src-tauri/tauri.conf.json): always removed on uninstall.
const WEBVIEW_DIR: &str = "com.moonnotes.desktop";
/// The app language ("en" or "es"), inside the data folder (read by src-tauri/src/main.rs).
const LANG_FILE: &str = "language.txt";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// ---------------------------------------------------------------- language
/// The language picked on the first screen (English unless Spanish was picked).
static SPANISH: AtomicBool = AtomicBool::new(false);

/// Text in the chosen language: (English, Spanish).
fn tx(en: &str, es: &str) -> String {
    if SPANISH.load(Relaxed) { es.to_string() } else { en.to_string() }
}

fn lang_file() -> PathBuf {
    env_dir("APPDATA").join(DATA_DIR).join(LANG_FILE)
}

/// The language the installed app already uses (for the uninstaller and for updates).
fn saved_lang() -> Option<String> {
    fs::read_to_string(lang_file()).ok().map(|s| s.trim().to_string()).filter(|s| s == "en" || s == "es")
}

fn save_lang(lang: &str) {
    let p = lang_file();
    if let Some(dir) = p.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let _ = fs::write(p, lang);
}

/// MoonNotes.exe, compressed by build.rs.
static PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.z"));

struct Mode {
    uninstall: bool,
}

// ---------------------------------------------------------------- folders
fn known_folder(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

fn env_dir(var: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(var).unwrap_or_default())
}

/// %LOCALAPPDATA%\Programs\Moon Notes: the per-user programs folder, no elevation needed.
fn install_dir() -> PathBuf {
    known_folder(&FOLDERID_UserProgramFiles)
        .unwrap_or_else(|| env_dir("LOCALAPPDATA").join("Programs"))
        .join("Moon Notes")
}

fn start_menu_shortcut() -> Option<PathBuf> {
    known_folder(&FOLDERID_Programs).map(|p| p.join(SHORTCUT))
}

fn desktop_shortcut() -> Option<PathBuf> {
    known_folder(&FOLDERID_Desktop).map(|p| p.join(SHORTCUT))
}

// ---------------------------------------------------------------- registry
fn hkcu() -> RegKey {
    RegKey::predef(HKEY_CURRENT_USER)
}

fn installed_version() -> Option<String> {
    hkcu().open_subkey(UNINSTALL_KEY).ok()?.get_value("DisplayVersion").ok()
}

fn startup_on() -> bool {
    hkcu().open_subkey(RUN_KEY).and_then(|k| k.get_value::<String, _>(RUN_VALUE)).is_ok()
}

/// With Some(exe) the app starts with Windows; with None the entry is removed.
fn set_startup(exe: Option<&Path>) {
    let hk = hkcu();
    if let Ok((k, _)) = hk.create_subkey(RUN_KEY) {
        match exe {
            Some(e) => {
                let _ = k.set_value(RUN_VALUE, &format!("\"{}\"", e.display()));
            }
            None => {
                let _ = k.delete_value(RUN_VALUE);
            }
        }
    }
    if let Ok((a, _)) = hk.create_subkey(APPROVED_KEY) {
        if exe.is_some() {
            // even first byte = enabled (in case it was ever disabled from Task Manager)
            let mut b = vec![0u8; 12];
            b[0] = 2;
            let _ = a.set_raw_value(RUN_VALUE, &RegValue { bytes: b.into(), vtype: REG_BINARY });
        } else {
            let _ = a.delete_value(RUN_VALUE);
        }
    }
}

/// The entry in "Installed apps" (Settings → Apps), with its Uninstall button.
fn register(dir: &Path, exe: &Path, uninstaller: &Path, bytes: u64) -> Result<(), String> {
    let fail = tx("Couldn't register the app", "No se pudo registrar la app");
    let (k, _) = hkcu().create_subkey(UNINSTALL_KEY).map_err(|e| format!("{fail}: {e}"))?;
    let values = [
        ("DisplayName", "Moon Notes".to_string()),
        ("DisplayVersion", VERSION.to_string()),
        ("Publisher", "Moonlht".to_string()),
        ("DisplayIcon", format!("{},0", exe.display())),
        ("InstallLocation", dir.display().to_string()),
        ("UninstallString", format!("\"{}\" --uninstall", uninstaller.display())),
    ];
    for (n, v) in values {
        k.set_value(n, &v).map_err(|e| format!("{fail}: {e}"))?;
    }
    let _ = k.set_value("NoModify", &1u32);
    let _ = k.set_value("NoRepair", &1u32);
    let _ = k.set_value("EstimatedSize", &((bytes / 1024) as u32));
    Ok(())
}

// ---------------------------------------------------------------- files
/// Closes Moon Notes if it is running (so the program can be replaced or deleted).
fn close_app() {
    let closed = Command::new("taskkill")
        .args(["/F", "/T", "/IM", EXE]) // /T: its embedded browser too, otherwise it holds files for a while
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if closed {
        thread::sleep(Duration::from_millis(800));
    }
}

/// Writes next to the target and then replaces it (retrying, in case Windows still has it open).
fn write_file(p: &Path, data: &[u8]) -> Result<(), String> {
    let tmp = p.with_extension("new");
    fs::write(&tmp, data).map_err(|e| format!("{} {}: {e}", tx("Couldn't copy", "No se pudo copiar"), p.display()))?;
    let mut attempt = 0;
    loop {
        match fs::rename(&tmp, p) {
            Ok(()) => return Ok(()),
            Err(e) if attempt >= 20 => {
                let _ = fs::remove_file(&tmp);
                return Err(format!(
                    "{} {}: {e}. {}",
                    tx("Couldn't replace", "No se pudo reemplazar"),
                    p.display(),
                    tx("Close Moon Notes and try again.", "Cerrá Moon Notes y probá de nuevo.")
                ));
            }
            Err(_) => {
                attempt += 1;
                thread::sleep(Duration::from_millis(250));
            }
        }
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x.to_string_lossy().eq_ignore_ascii_case(&y.to_string_lossy()),
        _ => false,
    }
}

fn create_shortcut(lnk: &Path, target: &Path, work_dir: &Path) -> Result<(), String> {
    let fail = tx("Couldn't create the shortcut", "No se pudo crear el acceso directo");
    let err = |e: windows::core::Error| format!("{fail} {}: {e}", lnk.display());
    let description = tx("3D sticky notes on your desktop", "Notas adhesivas en 3D sobre el escritorio");
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(err)?;
        link.SetPath(&HSTRING::from(target.as_os_str())).map_err(err)?;
        link.SetWorkingDirectory(&HSTRING::from(work_dir.as_os_str())).map_err(err)?;
        link.SetDescription(&HSTRING::from(description)).map_err(err)?;
        link.SetIconLocation(&HSTRING::from(target.as_os_str()), 0).map_err(err)?;
        let file: IPersistFile = link.cast().map_err(err)?;
        file.Save(&HSTRING::from(lnk.as_os_str()), true).map_err(err)?;
    }
    Ok(())
}

fn remove_dir(dir: &Path) -> Result<(), String> {
    let mut attempt = 0;
    loop {
        match fs::remove_dir_all(dir) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) if attempt >= 12 => {
                return Err(format!(
                    "{} {}: {e}. {}",
                    tx("Couldn't delete", "No se pudo borrar"),
                    dir.display(),
                    tx("Close Moon Notes and try again.", "Cerrá Moon Notes y probá de nuevo.")
                ))
            }
            Err(_) => {
                attempt += 1;
                thread::sleep(Duration::from_millis(300));
            }
        }
    }
}

// ---------------------------------------------------------------- install / uninstall
fn do_install(desktop: bool, startup: bool, lang: &str) -> Result<(), String> {
    let dir = install_dir();
    close_app();
    fs::create_dir_all(&dir)
        .map_err(|e| format!("{} {}: {e}", tx("Couldn't create the folder", "No se pudo crear la carpeta"), dir.display()))?;

    let app = miniz_oxide::inflate::decompress_to_vec(PAYLOAD).map_err(|_| {
        tx("The installer is damaged: please download it again.", "El instalador está dañado: volvé a descargarlo.")
    })?;
    let exe = dir.join(EXE);
    write_file(&exe, &app)?;

    // the uninstaller is this same program (run with --uninstall)
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let uninstaller = dir.join(UNINSTALLER);
    let mut total = app.len() as u64;
    if !same_file(&me, &uninstaller) {
        let data = fs::read(&me)
            .map_err(|e| format!("{}: {e}", tx("Couldn't copy the uninstaller", "No se pudo copiar el desinstalador")))?;
        total += data.len() as u64;
        write_file(&uninstaller, &data)?;
    }

    if let Some(l) = start_menu_shortcut() {
        create_shortcut(&l, &exe, &dir)?;
    }
    if let Some(l) = desktop_shortcut() {
        if desktop {
            create_shortcut(&l, &exe, &dir)?;
        } else {
            let _ = fs::remove_file(l);
        }
    }
    register(&dir, &exe, &uninstaller, total)?;
    set_startup(if startup { Some(&exe) } else { None });
    save_lang(lang);
    Ok(())
}

fn do_uninstall(delete_notes: bool) -> Result<(), String> {
    close_app();
    for l in [start_menu_shortcut(), desktop_shortcut()].into_iter().flatten() {
        let _ = fs::remove_file(l);
    }
    set_startup(None);
    let _ = hkcu().delete_subkey_all(UNINSTALL_KEY);
    remove_dir(&install_dir())?;
    // the embedded browser may take a moment to release its files after the app closes
    let _ = remove_dir(&env_dir("LOCALAPPDATA").join(WEBVIEW_DIR));
    if delete_notes {
        remove_dir(&env_dir("APPDATA").join(DATA_DIR))?;
    }
    Ok(())
}

// ---------------------------------------------------------------- page commands
/// What the page needs to know to show the right screen.
#[derive(Serialize)]
struct Info {
    uninstall: bool,
    lang: Option<String>,
    installed: Option<String>,
    version: &'static str,
    folder: String,
    desktop: bool,
    startup: bool,
}

#[tauri::command]
fn info(mode: tauri::State<Mode>) -> Info {
    let installed = installed_version();
    let first = installed.is_none();
    Info {
        uninstall: mode.uninstall,
        lang: saved_lang(),
        version: VERSION,
        folder: install_dir().display().to_string(),
        // first install: everything on; on update, whatever the user already had
        desktop: first || desktop_shortcut().is_some_and(|p| p.exists()),
        startup: first || startup_on(),
        installed,
    }
}

/// The page reports the chosen language (for error messages, the window title and the shortcut).
#[tauri::command]
fn set_language(w: WebviewWindow, lang: String, title: String) {
    SPANISH.store(lang == "es", Relaxed);
    let _ = w.set_title(&title);
}

#[tauri::command]
async fn install(desktop: bool, startup: bool, lang: String) -> Result<(), String> {
    let lang = if lang == "es" { "es" } else { "en" };
    tauri::async_runtime::spawn_blocking(move || do_install(desktop, startup, lang))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn uninstall(delete_notes: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || do_uninstall(delete_notes)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn open_app() -> Result<(), String> {
    let dir = install_dir();
    Command::new(dir.join(EXE)).current_dir(&dir).spawn().map(|_| ()).map_err(|e| e.to_string())
}

#[tauri::command]
fn show(w: WebviewWindow) {
    let _ = w.show();
    let _ = w.set_focus();
}

#[tauri::command]
fn minimize(w: WebviewWindow) {
    let _ = w.minimize();
}

#[tauri::command]
fn close(app: AppHandle) {
    app.exit(0);
}

// ---------------------------------------------------------------- startup
/// Moon Notes (and this window) use Microsoft Edge WebView2, which ships with Windows 11.
fn has_webview2() -> bool {
    const ID: &str = r"Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
    let ok = |k: RegKey| k.get_value::<String, _>("pv").is_ok_and(|v| !v.is_empty() && v != "0.0.0.0");
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(format!(r"SOFTWARE\{ID}"), KEY_READ | KEY_WOW64_32KEY)
        .is_ok_and(ok)
        || hkcu().open_subkey(format!(r"Software\{ID}")).is_ok_and(ok)
        || env_dir("ProgramFiles(x86)").join(r"Microsoft\EdgeWebView\Application").exists()
}

fn warn_missing_webview2() {
    unsafe {
        let r = MessageBoxW(
            None,
            // no language has been chosen yet: show both
            &HSTRING::from(
                "Moon Notes needs \"Microsoft Edge WebView2\", a free Windows component this computer doesn't have.\n\
                 Do you want to open the download? When it finishes, open this installer again.\n\n\
                 Moon Notes necesita «Microsoft Edge WebView2», un componente gratuito de Windows que esta \
                 computadora no tiene.\n¿Querés abrir la descarga? Cuando termine, volvé a abrir este instalador.",
            ),
            &HSTRING::from("Moon Notes"),
            MB_YESNO | MB_ICONINFORMATION,
        );
        if r == IDYES {
            ShellExecuteW(
                None,
                &HSTRING::from("open"),
                &HSTRING::from("https://go.microsoft.com/fwlink/p/?LinkId=2124703"),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
        }
    }
}

/// The uninstaller lives inside the folder it has to delete: it copies itself to the temp
/// folder and continues from there.
fn relaunch_from_temp() -> bool {
    let Ok(me) = std::env::current_exe() else { return false };
    let copy = std::env::temp_dir().join(UNINSTALLER);
    fs::copy(&me, &copy).is_ok() && Command::new(&copy).args(["--uninstall", "--from-temp"]).spawn().is_ok()
}

/// Where this window's embedded browser keeps its data (deleted on exit).
fn window_data_dir() -> PathBuf {
    std::env::temp_dir().join("MoonNotesSetup")
}

/// On exit, once this process has ended: delete the window's temporary data
/// (and the temporary copy of the uninstaller).
fn clean_up_on_exit(from_temp: bool) {
    // `ping -n 4` is the classic way to wait ~3 seconds in cmd
    let mut cmd = format!("/c ping 127.0.0.1 -n 4 > nul & rmdir /s /q \"{}\"", window_data_dir().display());
    if from_temp {
        if let Ok(me) = std::env::current_exe() {
            cmd += &format!(" & del /f /q \"{}\"", me.display());
        }
    }
    let _ = Command::new("cmd").raw_arg(cmd).creation_flags(CREATE_NO_WINDOW).spawn();
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let uninstall_mode = args.iter().any(|a| a == "--uninstall");
    let from_temp = args.iter().any(|a| a == "--from-temp");
    if uninstall_mode && !from_temp && relaunch_from_temp() {
        return;
    }
    if !has_webview2() {
        warn_missing_webview2();
        return;
    }

    let app = tauri::Builder::default()
        .manage(Mode { uninstall: uninstall_mode })
        .invoke_handler(tauri::generate_handler![info, set_language, install, uninstall, open_app, show, minimize, close])
        .setup(move |app| {
            WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("Moon Notes")
                .inner_size(520.0, 440.0)
                .resizable(false)
                .maximizable(false)
                .decorations(false)
                .shadow(true)
                .center()
                .visible(false) // shown once the page has drawn (no white flash)
                .data_directory(window_data_dir())
                .build()?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to open the installer");
    app.run(move |_, ev| {
        if let tauri::RunEvent::Exit = ev {
            clean_up_on_exit(from_temp);
        }
    });
}
