# GlassLoad

[![CI](../../actions/workflows/ci.yml/badge.svg)](../../actions/workflows/ci.yml)

A download manager for Windows with a glass interface, written in Rust. It takes over downloads from your browser, loads them with several connections at once and also handles torrents.

[Deutsche Anleitung](README.de.md)

![GlassLoad](docs/screenshot.png)

## Features

- **Fast downloads** over HTTP and HTTPS with up to 32 connections per file.
- **Pause and resume,** also after restarting the app or the PC.
- **Torrents:** magnet links and `.torrent` files. The app stops uploading when a download is complete.
- **Browser extension** for Brave, Edge and Chrome. The app checks every link first, and if it cannot load it, the browser simply continues the download itself.
- **Queue, speed limit, search** and filters by file type.
- **Themes:** glass, dark, light or like Windows, with adjustable transparency and accent color.
- **German and English.** Switch in the settings. On first start the language follows Windows, and the browser extension follows the app.

## Download

Get `GlassLoad.exe` from the [Releases](../../releases) page. It is a single file and needs no installation. It needs Windows 10 or 11 with the WebView2 runtime, which Windows 11 already includes.

The file is not signed, so Windows may show a warning on first start. `SHA256SUMS.txt` in the release lets you check the download.

## Connect your browser

1. Start GlassLoad and click **Connect browser** at the bottom left.
2. Open `brave://extensions`, `edge://extensions` or `chrome://extensions` and turn on developer mode.
3. Click **Load unpacked** and choose the folder that GlassLoad shows.
4. Turn off extensions of other download managers, otherwise both try to take every download.

Start the app once by hand after moving the `.exe`, so that the browser finds it again.

## Building from source

Requirements:

- Windows 10 or 11
- [Rust](https://rustup.rs) 1.97 or later with the MSVC toolchain
- Visual Studio Build Tools with the C++ workload

```powershell
git clone https://github.com/xjustanoah/glassload
cd glassload
cargo test --workspace
cargo build --release
```

The result is `target\release\glassload.exe`. The GNU toolchain with [WinLibs](https://winlibs.com) works too, but then `WebView2Loader.dll` from the same folder has to stay next to the `.exe`.

If the linker complains about missing files, the folder path is too long. Move the project to a shorter path.

## Keyboard shortcuts

| Key | Action |
|---|---|
| Ctrl+V | Add links from the clipboard |
| Ctrl+N | New download |
| Ctrl+F | Search |
| Space | Pause or resume |
| Enter | Open |
| Del | Remove |

## Notes

- Closing the window keeps downloads running in the tray. To quit, right-click the tray icon and choose **Quit**.
- Cookies go only from the extension to the app on the same PC and are never saved. After an app restart, a paused download from a site with a login may have to be started again from the browser.
- While a torrent is loading, the app also uploads, and other participants can see your IP address.
- The glass effect needs **Transparency effects** in the Windows settings. Windows may show a solid color while the window is in the background.
- The list and settings are stored in `%APPDATA%\GlassLoad`.

## Project structure

| Folder | Contents |
|---|---|
| `core/` | Download engine, torrents, storage, browser connection, tests |
| `app/` | Window, tray icon, interface (`app/ui`) |
| `extension/` | Browser extension, embedded into the `.exe` |

## License

[MIT](LICENSE)
