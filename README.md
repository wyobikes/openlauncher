# Open Launcher

A game launcher for Linux and Windows that runs Windows games through Proton without Steam, downloads fast, keeps saves in sync between your machines, and has a real browser built in.

Open Launcher is experimental and at version 0.1.0. Expect rough edges.

## What it does

- **Library.** Add games from a folder, pick the executable, and launch them. On Linux each game gets its own Proton prefix, run through [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher) inside the Steam Linux Runtime, the same way Steam does, or directly through Proton's own script. A prefix lives in `~/.openlauncher/prefixes/<game id>`, a folder that keeps its name when the game is renamed, and `~/.openlauncher/prefixes/by-name` holds a link to each one under the game's name so you can find it by eye. Games are matched against Steam to pull in names and artwork.
- **Downloads.** A download manager built on [aria2](https://aria2.github.io/): several connections per file, pause and resume, retries for VPNs and weak connections. Archives are extracted automatically with bsdtar or 7-Zip, multi-part archives are handled, and a finished download can be added to the library in one step.
- **Browser.** A bundled, unmodified Chromium with its own profile, uBlock Origin Lite, and a small companion extension that hands downloads and magnet links to the launcher, with the site's cookies and referrer, so links that need a login still work. If a host refuses the fast downloader, the browser downloads the file itself and the launcher picks it up. On Windows the browser is docked inside the launcher. On Linux it opens in its own window, and the download handoff to the launcher is not complete yet, so Linux users should run the [Electron edition](#electron-edition) for now. Chromium is downloaded from Google's build server the first time you open it (about 150 MB) and is not shipped inside the launcher.
- **In-game overlay.** Press the controller's Guide button (the Xbox button) while a game runs and a menu opens over it: return to the game, return to the desktop, or show statistics in a corner. On Linux the game runs inside gamescope for this. See [In-game overlay](#in-game-overlay).
- **Debrid.** Link a [Real-Debrid](https://real-debrid.com/) or [TorBox](https://torbox.app/) account and magnet links and one-click-hoster links are fetched through it.
- **Devices.** Pair your machines over [Syncthing](https://syncthing.net/), copy games between them without re-downloading, and keep saves in sync. Everything stays on your own devices; there is no server.
  Pairing takes a PIN from each side: every PC shows a six-digit PIN on its Devices page, and two PCs pair only after each has had the other's PIN typed into it. A PIN works once, and changes after five wrong tries.
- **Saves.** Save locations are detected automatically, backed up, and synced between paired devices.

Open Launcher is not affiliated with Valve or Steam. The download tools exist for convenience and are meant for games you have legitimately acquired.

## Install

Builds are on the [releases page](https://github.com/wyobikes/openlauncher/releases):

| Platform | Package | Needs |
| --- | --- | --- |
| Linux | Electron edition AppImage or `.deb` (see [below](#electron-edition)) | Nothing to install: aria2, 7-Zip, umu-launcher and Syncthing are inside. `gamescope` is recommended for the in-game overlay. |
| Windows 10 / 11 | Portable `.zip` | The WebView2 runtime, which Windows already includes. aria2, 7-Zip, Syncthing and PresentMon are in the zip. |

The helper programs the launcher runs are bundled on both platforms, so the AppImage and the portable zip work as they are. On Linux, umu-launcher is a Python program and uses the system's `python3`, which every distribution has; if a distribution's own umu-launcher is installed, that copy is used instead of the bundled one.

App data lives in `~/.openlauncher` on Linux and `C:\Users\<you>\.openlauncher` on Windows: the library, downloads staging, the browser profile, Syncthing's state, and logs.

The first time device sync is turned on, Windows Firewall asks to allow the launcher and Syncthing. Allow them on private networks.

## In-game overlay

The overlay has two parts, both turned on in Settings, In-game overlay.

**Statistics** sit in a corner of the game while you play: FPS, CPU and GPU load and temperature, memory. They are shown on top of the game and never take the mouse, keyboard or controller from it. Position and level of detail are chosen in Settings.

**The Guide button menu is experimental and off by default.** A menu has to take input away from the game and hand it back, and that does not work reliably with every game yet. With it turned on, press the controller's Guide button (the Xbox button) while a game is running. A menu opens over the game, in the launcher's own look, with three items:

- **Return to game** closes the menu.
- **Return to desktop** minimizes the game and brings the launcher forward.
- **Display statistics** turns the statistics on or off, picks the corner they sit in (upper left, upper right, lower left, lower right), and the level of detail: FPS alone; FPS with CPU load, GPU load and RAM; or everything, which adds CPU and GPU temperature and video memory in use.

The D-pad or left stick moves, A selects, B goes back, and the Xbox button closes the menu. Arrow keys, Enter and Escape work too. Choices apply at once and are kept, and the same settings are on the Settings page under "In-game overlay".

**How it works on Windows.** The launcher follows the game's window with a transparent, click-through window laid exactly over it, so the statistics never take input or focus from the game. Windows games never see the Guide button through XInput, so claiming it costs them nothing. While the menu is open the game is paused, because Windows hands controller input to every program that asks for it and the menu's button presses would otherwise reach the game as well; the game continues the moment the menu closes. For online games that drop the connection when paused, this can be turned off in Settings.

**Where the numbers come from.**

- *FPS* comes from Intel's PresentMon, bundled with the launcher. Windows only lets administrators and members of the "Performance Log Users" group read frame times. If the FPS shows a dash, open Settings, In-game overlay, and choose "Allow FPS counter": Windows asks for permission once, and it takes effect after you sign out and back in.
- *GPU load and video memory* come from the NVIDIA driver when it is present, otherwise from Windows' own GPU counters, the same ones Task Manager shows.
- *Temperatures* are available when [LibreHardwareMonitor](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor) is installed and running with its Remote Web Server turned on (Options menu; leave the port at 8085). It can be started before the game or while it runs: the overlay looks for it every few seconds. The overlay reads its sensors from there and shows CPU temperature, and GPU temperature on AMD and Intel cards. Windows itself offers no way to read a CPU temperature without a driver, so without LibreHardwareMonitor those fields show a dash. NVIDIA cards report their own GPU temperature through the driver either way.
- *CPU load and RAM* come from Windows.

The menu's statistics page lists which of these sources were found on your machine.

**How it works on Linux.** With the overlay on, the game runs inside [gamescope](https://github.com/ValveSoftware/gamescope), Valve's nested compositor (install it from your distribution; without it games run as before and the overlay stays off). The launcher reads the controller straight from the kernel for the Guide button, and holds the controller while the menu is open so the game gets none of those presses: no pausing needed. The menu is drawn by a small helper the launcher starts inside gamescope, marked as a gamescope overlay so it sits above the game. FPS comes from gamescope's own per-frame timings, the same figures MangoHud shows; GPU load, memory and temperature from the amdgpu driver's sysfs or the NVIDIA driver, and on Intel and other GPUs from the kernel's per-program GPU accounting (the figures `gputop` shows), added up over your running programs; CPU temperature from the kernel's sensors (k10temp, zenpower or coretemp); CPU load and RAM from /proc. No extra software is needed for any of it. An integrated Intel GPU has no temperature sensor of its own, so GPU temperature shows a dash there; the CPU temperature covers the same chip. "Return to desktop" brings the launcher forward and, on an X11 desktop, minimizes the game; a Wayland desktop does not let one program minimize another's window, so there the game stays where it is.

**Limits.** On Windows the overlay floats over games that run borderless or with Windows' fullscreen optimizations, which is the default; a game in old-style exclusive fullscreen hides it. If a game's launcher process exits after starting the real game, the launcher treats the game as stopped and the overlay stops with it. On Linux a controller that Steam has claimed through Steam Input is invisible to the launcher while Steam runs.

## Developer build (Windows)

`./scripts/build-release.sh windows-dev` makes a second Windows package, `OpenLauncher-<version>-windows-x64-dev.zip`. It is the same launcher with one addition: a small diagnostics server that speaks [MCP](https://modelcontextprotocol.io), so a coding assistant such as Claude Code on another computer of your network can look at a problem on the Windows machine directly. The ordinary build does not contain the server at all.

What the server offers, all of it read-only:

- `launcher_info`: version and build, overlay settings, running games, and the list of log files.
- `read_log`: the end of a log file, or everything written since a given position, which is how a log is followed live.
- `overlay_status`: whether an overlay session is on, where temperatures come from and what is wrong with that source, and the statistics last sent to the HUD.
- `probe_hardware_monitor`: whether LibreHardwareMonitor is running, what listens on its web server's port, and what its sensor page answers at each address, with a plain conclusion.

It cannot change settings, start programs of the caller's choosing, or read files outside the launcher's log folder. Every request needs a token, made on first start and kept in `~/.openlauncher/dev-mcp.json`. It listens on port 47815 over plain HTTP, so use it on a network you trust; Windows Firewall asks once to allow it, and private networks are enough.

To connect, open Settings in the developer build. The "Developer build" card shows the server's address and a ready-made command, which you run on the computer where Claude Code is:

```
claude mcp add --transport http open-launcher-windows http://<windows-pc>:47815/mcp --header "Authorization: Bearer <token>"
```

The developer build uses the same app data as the ordinary one, so the library and settings are the same. Whichever build is running, the overlay also writes to `logs/launcher.log` why temperatures are missing, each time the reason changes.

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
- `src-tauri/src/` — the Rust core: `library.rs`, `proton.rs`, `downloads.rs`, `extract.rs`, `chromium.rs` and `companion.rs` (the browser and its extension), `overlay.rs`, `overlay_win.rs` and `overlay_linux.rs` (the in-game overlay), `debrid.rs`, `sync.rs`, `saves.rs`, `steam.rs`.
- `src/overlay/` — the overlay page shown over a running game (`overlay.html`).
- `src-tauri/companion/` — the browser companion extension.
- `scripts/` — sidecar fetching and release packaging.
- `electron/` — the Electron edition.

## License

Open Launcher is free software under the [GNU General Public License v3.0 or later](LICENSE).

It bundles or downloads, unmodified, software by other people under their own licenses: [aria2](https://github.com/aria2/aria2) (GPL-2.0-or-later; on Linux the static build from [abcfy2/aria2-static-build](https://github.com/abcfy2/aria2-static-build)), [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher) (GPL-3.0, its zipapp build), [Syncthing](https://github.com/syncthing/syncthing) (MPL-2.0), [7-Zip](https://www.7-zip.org/) (LGPL-2.1 with the unRAR restriction), [PresentMon](https://github.com/GameTechDev/PresentMon) (MIT), [uBlock Origin Lite](https://github.com/uBlockOrigin/uBOL-home) (GPL-3.0), [Chromium](https://www.chromium.org/) (BSD and the licenses listed at `chrome://credits`), and [Tauri](https://tauri.app/) (MIT / Apache-2.0). Their license texts ship alongside the launcher.
