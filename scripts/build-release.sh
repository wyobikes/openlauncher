#!/usr/bin/env bash
# Build Open Launcher release packages into ./release/
#   ./scripts/build-release.sh linux     AppImage + .deb
#   ./scripts/build-release.sh windows   portable .zip (cross-compiled with cargo-xwin)
#   ./scripts/build-release.sh windows-dev   the developer build: the same, plus a read-only
#                                            diagnostics (MCP) server for a coding assistant
#   ./scripts/build-release.sh all
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
VERSION="$(node -p "require('./src-tauri/tauri.conf.json').version")"
mkdir -p release

build_linux() {
    ./scripts/fetch-sidecars.sh linux
    npm run tauri build -- --bundles appimage,deb
    cp "src-tauri/target/release/bundle/appimage/Open Launcher_${VERSION}_amd64.AppImage" "release/OpenLauncher-${VERSION}-x86_64.AppImage"
    cp "src-tauri/target/release/bundle/deb/Open Launcher_${VERSION}_amd64.deb" "release/open-launcher_${VERSION}_amd64.deb"
}

build_windows() {
    ./scripts/fetch-sidecars.sh windows
    # cargo-xwin downloads the MSVC CRT and Windows SDK (Microsoft's license applies).
    # "dev" adds the diagnostics server (cargo feature dev-mcp) and gets its own package name,
    # so the two builds cannot be mistaken for each other.
    local variant="${1:-}" suffix="" exe="Open Launcher.exe"
    local features=()
    if [ "$variant" = dev ]; then
        suffix="-dev"
        exe="Open Launcher (Developer).exe"
        features=(--features dev-mcp)
    fi
    npm run tauri build -- --runner cargo-xwin --target x86_64-pc-windows-msvc --no-bundle "${features[@]}"
    local out="src-tauri/target/x86_64-pc-windows-msvc/release"
    local stage
    stage="$(mktemp -d)/OpenLauncher-${VERSION}-windows-x64${suffix}"
    mkdir -p "$stage/licenses"
    cp "$out/open-launcher.exe" "$stage/$exe"
    cp "$out/openlauncher-syncthing.exe" "$out/aria2c.exe" "$out/7z.exe" "$out/presentmon.exe" src-tauri/binaries/7z.dll "$stage/"
    cp -r vendor/ubol "$stage/ubol"
    cp LICENSE "$stage/licenses/OPEN-LAUNCHER-LICENSE.txt"
    cp src-tauri/binaries/SYNCTHING-LICENSE.txt src-tauri/binaries/ARIA2-LICENSE.txt src-tauri/binaries/7ZIP-LICENSE.txt src-tauri/binaries/PRESENTMON-LICENSE.txt "$stage/licenses/"
    cat > "$stage/README.txt" <<EOF
Open Launcher for Windows (portable)

Unzip anywhere and run "$exe". Keep the other .exe files next to it:
  openlauncher-syncthing.exe  - device sync (saves, copying games between PCs)
  aria2c.exe                  - download engine
  7z.exe, 7z.dll              - archive extraction (7-Zip)
  presentmon.exe              - frame times for the in-game overlay's FPS counter (Intel PresentMon)
  ubol\\                       - uBlock Origin Lite for the built-in browser

The browser (official Chromium, about 350 MB) downloads automatically the first time you open it.

Needs the Microsoft Edge WebView2 runtime, which Windows 10 and 11 already include.
App data is stored in C:\\Users\\<you>\\.openlauncher
The first time sync is turned on, Windows Firewall asks to allow the launcher and
Syncthing: allow them on Private networks.

Licensed under the GNU GPL v3 or later; see the licenses folder for bundled software.
EOF
    if [ "$variant" = dev ]; then
        cat >> "$stage/README.txt" <<'EOF'

DEVELOPER BUILD
This build also runs a small diagnostics server, so that a coding assistant (Claude Code) on
another computer of your network can read the launcher's logs and see what the in-game overlay
knows. It is read-only: it cannot change settings, start programs, or read files outside the
launcher's log folder. Every request needs a token; Settings > Developer build shows the
command that connects with it. It listens on port 47815 over plain HTTP, so use it on a
network you trust. Windows Firewall asks once to allow it: allow Private networks.
It uses the same app data as the ordinary build, so your library and settings are the same.
Use the ordinary build when you are not diagnosing something.
EOF
    fi
    rm -f "release/OpenLauncher-${VERSION}-windows-x64${suffix}.zip"
    (cd "$(dirname "$stage")" && bsdtar -a -cf "$OLDPWD/release/OpenLauncher-${VERSION}-windows-x64${suffix}.zip" "$(basename "$stage")")
}

case "${1:-all}" in
    linux) build_linux ;;
    windows) build_windows ;;
    windows-dev) build_windows dev ;;
    all) build_linux; build_windows ;;
    *) echo "usage: $0 linux|windows|windows-dev|all" >&2; exit 2 ;;
esac
ls -la release
