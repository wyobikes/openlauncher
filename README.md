# Open Launcher

A game launcher for Linux and Windows that runs Windows games through Proton without Steam, downloads fast, keeps saves in sync between your machines, and has a real browser built in.

Open Launcher is experimental and at version 0.1.0. Expect rough edges.

## What it does

- **Library.** Add games from a folder, pick the executable, and launch them. On Linux each game gets its own Proton prefix, run through [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher) inside the Steam Linux Runtime, the same way Steam does, or directly through Proton's own script. Games are matched against Steam to pull in names and artwork.
- **Downloads.** A download manager built on [aria2](https://aria2.github.io/): several connections per file, pause and resume, retries for VPNs and weak connections. Archives are extracted automatically with bsdtar or 7-Zip, multi-part archives are handled, and a finished download can be added to the library in one step.
- **Browser.** A bundled, unmodified Chromium with its own profile, uBlock Origin Lite, and a small companion extension that hands downloads and magnet links to the launcher, with the site's cookies and referrer, so links that need a login still work. If a host refuses the fast downloader, the browser downloads the file itself and the launcher picks it up. On Windows the browser is docked inside the launcher. On Linux it opens in its own window, and the download handoff to the launcher is not complete yet, so Linux users should run the [Electron edition](#electron-edition) for now. Chromium is downloaded from Google's build server the first time you open it (about 150 MB) and is not shipped inside the launcher.
- **In-game overlay.** Press the controller's Guide button (the Xbox button) while a game runs and a menu opens over it: return to the game, return to the desktop, or show statistics in a corner of your choice, at one of three levels, from FPS alone up to FPS, CPU and GPU load and temperature, video memory and RAM. Windows games never see the Guide button, so nothing is taken from them. On Windows today; Linux follows through gamescope and MangoHud.
- **Debrid.** Link a [Real-Debrid](https://real-debrid.com/) or [TorBox](https://torbox.app/) account and magnet links and one-click-hoster links are fetched through it.
- **Devices.** Pair your machines over [Syncthing](https://syncthing.net/), copy games between them without re-downloading, and keep saves in sync. Everything stays on your own devices; there is no server.
- **Saves.** Save locations are detected automatically, backed up, and synced between paired devices.

Open Launcher is not affiliated with Valve or Steam. The download tools exist for convenience and are meant for games you have legitimately acquired.

## Install

Builds are on the [releases page](https://github.com/wyobikes/openlauncher/releases):

| Platform | Package | Needs |
| --- | --- | --- |
| Linux | Electron edition AppImage or `.deb` (see [below](#electron-edition)) | `aria2`, `libarchive-tools` (bsdtar). Recommended: `umu-launcher`, `unrar`, `7zip`. |
| Windows 10 / 11 | Portable `.zip` | The WebView2 runtime, which Windows already includes. aria2, 7-Zip, Syncthing and PresentMon are in the zip. |

The `.deb` declares those dependencies. For the AppImage, install them with your package manager first.

App data lives in `~/.openlauncher` on Linux and `C:\Users\<you>\.openlauncher` on Windows: the library, downloads staging, the browser profile, Syncthing's state, and logs.

The first time device sync is turned on, Windows Firewall asks to allow the launcher and Syncthing. Allow them on private networks.

The overlay's FPS counter reads frame times through Intel's PresentMon, which Windows only lets administrators and members of the "Performance Log Users" group do. If the FPS shows a dash, open Settings, In-game overlay, and choose "Allow FPS counter": Windows asks for permission once, and the change takes effect after you sign out and back in. GPU load and memory come from the NVIDIA driver or Windows' own counters, and only the NVIDIA driver reports a GPU temperature. CPU temperature, and GPU temperature on AMD and Intel, are shown when [LibreHardwareMonitor](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor) is running with its Options, Remote Web Server turned on (port 8085), since Windows offers no other way to read them without a driver; the menu's statistics page says where each figure comes from. While the menu is open the game is paused, because Windows hands controller input to every program and the menu's presses would otherwise reach the game too; this can be turned off in Settings for online games. The overlay floats over games that run borderless or with Windows' fullscreen optimizations, which is the default; a game in old-style exclusive fullscreen hides it.

## Build from source

You need a stable Rust toolchain, Node.js 20 or newer, and the [Tauri system prerequisites](https://tauri.app/start/prerequisites/) for your platform.

```bash
npm install
```

```bash
npm run tauri dev
```

Release packages are built with the script in `scripts/`, which first fetches the bundled helper programs (Syncthing, and on Windows also aria2 and 7-Zip) with pinned versions and checksums:

```bash
./scripts/build-release.sh linux
```

```bash
./scripts/build-release.sh windows
```

The Windows build cross-compiles from Linux with [cargo-xwin](https://github.com/rust-cross/cargo-xwin). Output lands in `release/`.

## Electron edition

**On Linux, use this edition for now.** The Tauri edition's browser cannot be embedded in the launcher window on Linux: Wayland does not let one application host another application's window, so Chromium runs separately, and the binding that hands its downloads to the launcher's downloader is not fully featured there yet. The Electron edition has neither problem, because Electron ships Chromium inside the app and exposes its tabs and downloads directly.

The `electron/` folder holds this second front end for the same Rust core. The core runs in bridge mode with no window of its own, the same React interface is shown in an Electron window, and the browser is embedded inside that window as real Chromium tabs, with Ghostery's ad blocker running the uBlock Origin and EasyList filter lists. Once the Tauri edition gains an in-app browser and a complete downloader binding on Linux, it becomes the single edition on every platform.

Run it from source:

```bash
cd electron && npm install && npm start
```

Build Linux packages (AppImage and `.deb`) into `electron/dist/`:

```bash
cd electron && npm run dist
```

## Project layout

- `src/` — the React interface (pages for Library, Browser, Downloads, Devices, Proton, Settings).
- `src-tauri/src/` — the Rust core: `library.rs`, `proton.rs`, `downloads.rs`, `extract.rs`, `chromium.rs` and `companion.rs` (the browser and its extension), `overlay.rs` and `overlay_win.rs` (the in-game overlay), `debrid.rs`, `sync.rs`, `saves.rs`, `steam.rs`.
- `src/overlay/` — the overlay page shown over a running game (`overlay.html`).
- `src-tauri/companion/` — the browser companion extension.
- `scripts/` — sidecar fetching and release packaging.
- `electron/` — the Electron edition.

## License

Open Launcher is free software under the [GNU General Public License v3.0 or later](LICENSE).

It bundles or downloads, unmodified, software by other people under their own licenses: [aria2](https://github.com/aria2/aria2) (GPL-2.0-or-later), [Syncthing](https://github.com/syncthing/syncthing) (MPL-2.0), [7-Zip](https://www.7-zip.org/) (LGPL-2.1 with the unRAR restriction), [PresentMon](https://github.com/GameTechDev/PresentMon) (MIT), [uBlock Origin Lite](https://github.com/uBlockOrigin/uBOL-home) (GPL-3.0), [Chromium](https://www.chromium.org/) (BSD and the licenses listed at `chrome://credits`), and [Tauri](https://tauri.app/) (MIT / Apache-2.0). Their license texts ship alongside the launcher.
