<p align="center">
  <img src="app/src-tauri/icons/logo-1024.png" alt="Moon Notes logo" width="160">
</p>

<h1 align="center">Moon Notes</h1>

<p align="center">
  3D sticky notes that live right on your Windows desktop.
</p>

<p align="center">
  <img src="docs/moon-notes-demo.gif" alt="Moon Notes demo: creating, dragging, writing on and customizing sticky notes on the desktop" width="800">
</p>

## Features

- **Real-looking paper.** Every note is drawn in 3D: it bends and ripples while you drag it, swings from the point where you grab it, and casts a soft shadow on the desktop.
- **Right on the desktop.** Notes sit on top of your wallpaper; clicks outside a note go straight through to the desktop.
- **Handwritten look.** Click a note to write on it, in a handwritten font.
- **Make it yours.** 5 colors (yellow, pink, mint, sky blue, lilac), 4 ways to hold it (pushpin, tape, paper clip, glue) and a corner that can lie flat or curl up.
- **Handy tools.** Lock a note in place, duplicate it, bring it to the front or send it to the back, undo and redo.
- **Always saved.** Notes are saved automatically and come back every time you open Moon Notes.
- **Quick shortcut.** Press **Win + Alt + N** anywhere to create a new note.
- **English and Spanish.** Choose the language in the installer or later from the tray icon.
- **Private.** Everything stays on your computer. Moon Notes doesn't connect to the internet.

## Download and install

1. Download **MoonNotesSetup.exe** from the [Releases](../../releases) page.
2. Run it, pick your language and click **Install**.

Requires Windows 10 or 11 (64-bit) with Microsoft Edge WebView2, which is already included in Windows 11 and most Windows 10 PCs.

> **"Windows protected your PC"?** The installer isn't digitally signed yet, so Windows SmartScreen may warn you the first time. Click **More info** and then **Run anyway**.

## How to use it

- **Win + Alt + N**, or double-click the moon icon in the tray: new note.
- **Drag** a note to move it, **click** it to write.
- **Right-click** a note for all its options: color, holder, corner, lock, duplicate, delete...
- **Right-click the moon icon** in the tray to hide your notes, start Moon Notes with Windows, change the language or quit.

To uninstall, go to **Settings → Apps → Installed apps → Moon Notes → Uninstall**. You can choose to keep your notes.

Your notes are stored in `%APPDATA%\MoonNotes\notes.json`.

## Build from source

You need Windows and [Rust](https://www.rust-lang.org/tools/install) (stable, MSVC toolchain). Then, from the project folder:

```powershell
.\app\build.ps1
```

It builds the app and then the installer, and leaves **Moon Notes Setup.exe** in the project folder. The first build takes a few minutes.

### Project layout

| Folder | What's inside |
|---|---|
| `app/web` | The notes: a single HTML page that draws everything with plain WebGL (no libraries) |
| `app/src-tauri` | The desktop app (Rust + [Tauri 2](https://tauri.app)): the transparent window, the tray icon, the shortcut and saving notes |
| `app/installer` | The installer and uninstaller (Rust + Tauri 2), with the app embedded inside it |

## Support the project

Moon Notes is free. If you like it and want to support it, you can make a donation:

[![Donate with PayPal](https://img.shields.io/badge/Donate-PayPal-0070ba?logo=paypal&logoColor=white)](https://www.paypal.com/donate/?hosted_button_id=V7VGB834XDFB6)

You can also find **Donate** in the tray icon menu.

## Credits

- Handwritten font: [Caveat](https://github.com/googlefonts/caveat) by The Caveat Project Authors, licensed under the [SIL Open Font License 1.1](app/web/OFL-Caveat.txt).
- Built with [Tauri](https://tauri.app) and other open source Rust crates; their licenses are in [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt).

## License

[MIT](LICENSE) © 2026 Moonlht
