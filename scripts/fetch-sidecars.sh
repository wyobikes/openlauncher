#!/usr/bin/env bash
# Download the helper programs bundled with Open Launcher (Tauri "externalBin").
#   ./scripts/fetch-sidecars.sh linux     Syncthing + aria2 + 7-Zip + umu-launcher for Linux
#   ./scripts/fetch-sidecars.sh windows   Syncthing + aria2 + 7-Zip + PresentMon for Windows
# Everything the launcher runs as a separate program is bundled, so the AppImage and the
# portable zip need nothing installed (Linux: gamescope for the overlay is the one exception,
# and umu-run is a Python program, so python3 must exist, as it does on every distribution).
set -euo pipefail

SYNCTHING_VERSION="v2.1.7"
ARIA2_VERSION="1.37.0"
# aria2 publishes no checksum file; this is the hash of the official release zip.
ARIA2_WIN_SHA256="67d015301eef0b612191212d564c5bb0a14b5b9c4796b76454276a4d28d9b288"
UBOL_VERSION="2026.1103.1743"
UBOL_SHA256="79236476535b63706749e088e0ce99bb31d3d2ff15fabb4d7e990be23d6e4613"
SEVENZIP_VERSION="26.06"
# sha256 of the official 7-Zip x64 installer and Linux build (from the GitHub release).
SEVENZIP_WIN_SHA256="9b697f65ecc2d9b0152f5ee96d72dde522a7827690349d9307935dacf40f42ec"
SEVENZIP_LINUX_SHA256="2b539cf067b2ad48e1baa5093dbaa8818b73542d1222a0ffde9dc5f2922ea62e"
# aria2 publishes no Linux binaries; this is abcfy2's static (musl) build of the same release,
# https://github.com/abcfy2/aria2-static-build (GPL-2.0-or-later, like aria2 itself).
ARIA2_LINUX_SHA256="e0a09b12ef67f35f8a8e4fdddbec851d235b7c31da549d0578bff459032b499a"
# umu-launcher's own "zipapp" build: one Python file that needs only python3.
UMU_VERSION="1.4.4"
UMU_ZIPAPP_SHA256="eb590691841f7fad3fc3ad8fd5db4ccb87849fe7948e62b28ece7a4ee48cc851"
# PresentMon (MIT, Intel): frame times for the in-game overlay's FPS counter on Windows.
PRESENTMON_VERSION="2.6.0"
PRESENTMON_WIN_SHA256="b2a706bc6ad475749e3b7e3409263aa1e6906d45bdcf993f6dbc0f660188f1af"

TARGET="${1:-linux}"
cd "$(dirname "$0")/.."
BIN="src-tauri/binaries"
mkdir -p "$BIN"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

fetch_syncthing() {
    local os="$1" ext="$2" triple="$3" exe="$4"
    local name="syncthing-${os}-amd64-${SYNCTHING_VERSION}"
    local out="${BIN}/openlauncher-syncthing-${triple}${exe}"
    if [[ -f "$out" && -f "$out.version" && "$(cat "$out.version")" == "$SYNCTHING_VERSION" ]]; then
        echo "Syncthing ${SYNCTHING_VERSION} (${os}) already present"
        return
    fi
    local base="https://github.com/syncthing/syncthing/releases/download/${SYNCTHING_VERSION}"
    echo "Downloading ${name}.${ext}…"
    curl -fsSL --retry 8 --retry-delay 5 --retry-all-errors -o "${WORK}/${name}.${ext}" "${base}/${name}.${ext}"
    curl -fsSL --retry 8 --retry-delay 5 --retry-all-errors -o "${WORK}/sha256sum.txt.asc" "${base}/sha256sum.txt.asc"
    local expected actual
    expected="$(grep " ${name}.${ext}\$" "${WORK}/sha256sum.txt.asc" | awk '{print $1}')"
    actual="$(sha256sum "${WORK}/${name}.${ext}" | awk '{print $1}')"
    if [[ -z "$expected" || "$expected" != "$actual" ]]; then
        echo "Checksum mismatch for ${name}.${ext}" >&2
        exit 1
    fi
    if [[ "$ext" == "zip" ]]; then
        (cd "$WORK" && bsdtar -xf "${name}.${ext}")
    else
        tar -xzf "${WORK}/${name}.${ext}" -C "$WORK"
    fi
    install -m 0755 "${WORK}/${name}/syncthing${exe}" "$out"
    echo "$SYNCTHING_VERSION" > "$out.version"
    install -m 0644 "${WORK}/${name}/LICENSE.txt" "${BIN}/SYNCTHING-LICENSE.txt"
    echo "Installed $out ($(du -h "$out" | cut -f1))"
}

fetch_aria2_windows() {
    local out="${BIN}/aria2c-x86_64-pc-windows-msvc.exe"
    if [[ -f "$out" ]]; then
        echo "aria2 ${ARIA2_VERSION} (windows) already present"
        return
    fi
    local name="aria2-${ARIA2_VERSION}-win-64bit-build1"
    echo "Downloading ${name}.zip…"
    curl -fsSL --retry 8 --retry-delay 5 --retry-all-errors -o "${WORK}/${name}.zip" \
        "https://github.com/aria2/aria2/releases/download/release-${ARIA2_VERSION}/${name}.zip"
    local actual
    actual="$(sha256sum "${WORK}/${name}.zip" | awk '{print $1}')"
    if [[ "$ARIA2_WIN_SHA256" != "pinned-on-first-download" && "$actual" != "$ARIA2_WIN_SHA256" ]]; then
        echo "Checksum mismatch for ${name}.zip" >&2
        exit 1
    fi
    echo "aria2 zip sha256: $actual"
    (cd "$WORK" && bsdtar -xf "${name}.zip")
    install -m 0755 "${WORK}/${name}/aria2c.exe" "$out"
    install -m 0644 "${WORK}/${name}/COPYING" "${BIN}/ARIA2-LICENSE.txt"
    echo "Installed $out ($(du -h "$out" | cut -f1))"
}

fetch_aria2_linux() {
    local out="${BIN}/aria2c-x86_64-unknown-linux-gnu"
    if [[ -f "$out" && -f "$out.version" && "$(cat "$out.version")" == "$ARIA2_VERSION" ]]; then
        echo "aria2 ${ARIA2_VERSION} (linux) already present"
        return
    fi
    echo "Downloading aria2 ${ARIA2_VERSION} static build for Linux…"
    curl -fsSL --retry 8 --retry-delay 5 --retry-all-errors -o "${WORK}/aria2-linux.zip" \
        "https://github.com/abcfy2/aria2-static-build/releases/download/${ARIA2_VERSION}/aria2-x86_64-linux-musl_static.zip"
    echo "${ARIA2_LINUX_SHA256}  ${WORK}/aria2-linux.zip" | sha256sum -c --quiet
    curl -fsSL --retry 8 --retry-delay 5 --retry-all-errors -o "${WORK}/aria2-COPYING" \
        "https://raw.githubusercontent.com/aria2/aria2/release-${ARIA2_VERSION}/COPYING"
    mkdir -p "${WORK}/aria2l"
    (cd "${WORK}/aria2l" && bsdtar -xf ../aria2-linux.zip)
    install -m 0755 "${WORK}/aria2l/aria2c" "$out"
    echo "$ARIA2_VERSION" > "$out.version"
    install -m 0644 "${WORK}/aria2-COPYING" "${BIN}/ARIA2-LICENSE.txt"
    echo "Installed $out ($(du -h "$out" | cut -f1))"
}

fetch_7zip_linux() {
    local out="${BIN}/7z-x86_64-unknown-linux-gnu"
    if [[ -f "$out" && -f "$out.version" && "$(cat "$out.version")" == "$SEVENZIP_VERSION" ]]; then
        echo "7-Zip ${SEVENZIP_VERSION} (linux) already present"
        return
    fi
    local ver="${SEVENZIP_VERSION/./}"
    echo "Downloading 7-Zip ${SEVENZIP_VERSION} for Linux…"
    curl -fsSL --retry 8 --retry-delay 5 --retry-all-errors -o "${WORK}/7z-linux.tar.xz" \
        "https://github.com/ip7z/7zip/releases/download/${SEVENZIP_VERSION}/7z${ver}-linux-x64.tar.xz"
    echo "${SEVENZIP_LINUX_SHA256}  ${WORK}/7z-linux.tar.xz" | sha256sum -c --quiet
    mkdir -p "${WORK}/7zl"
    tar -xJf "${WORK}/7z-linux.tar.xz" -C "${WORK}/7zl"
    install -m 0755 "${WORK}/7zl/7zz" "$out"
    echo "$SEVENZIP_VERSION" > "$out.version"
    install -m 0644 "${WORK}/7zl/License.txt" "${BIN}/7ZIP-LICENSE.txt"
    echo "Installed $out ($(du -h "$out" | cut -f1))"
}

fetch_umu_linux() {
    local out="${BIN}/umu-run-x86_64-unknown-linux-gnu"
    if [[ -f "$out" && -f "$out.version" && "$(cat "$out.version")" == "$UMU_VERSION" ]]; then
        echo "umu-launcher ${UMU_VERSION} (zipapp) already present"
        return
    fi
    echo "Downloading umu-launcher ${UMU_VERSION} zipapp…"
    curl -fsSL --retry 8 --retry-delay 5 --retry-all-errors -o "${WORK}/umu.tar" \
        "https://github.com/Open-Wine-Components/umu-launcher/releases/download/${UMU_VERSION}/umu-launcher-${UMU_VERSION}-zipapp.tar"
    echo "${UMU_ZIPAPP_SHA256}  ${WORK}/umu.tar" | sha256sum -c --quiet
    curl -fsSL --retry 8 --retry-delay 5 --retry-all-errors -o "${WORK}/umu-LICENSE" \
        "https://raw.githubusercontent.com/Open-Wine-Components/umu-launcher/${UMU_VERSION}/LICENSE"
    mkdir -p "${WORK}/umu"
    bsdtar -xf "${WORK}/umu.tar" -C "${WORK}/umu"
    install -m 0755 "${WORK}/umu/umu/umu-run" "$out"
    echo "$UMU_VERSION" > "$out.version"
    install -m 0644 "${WORK}/umu-LICENSE" "${BIN}/UMU-LICENSE.txt"
    echo "Installed $out ($(du -h "$out" | cut -f1))"
}

fetch_7zip_windows() {
    local out="${BIN}/7z-x86_64-pc-windows-msvc.exe"
    if [[ -f "$out" && -f "${BIN}/7z.dll" ]]; then
        echo "7-Zip ${SEVENZIP_VERSION} (windows) already present"
        return
    fi
    local ver="${SEVENZIP_VERSION/./}"
    local base="https://github.com/ip7z/7zip/releases/download/${SEVENZIP_VERSION}"
    echo "Downloading 7-Zip ${SEVENZIP_VERSION}…"
    curl -fsSL --retry 8 --retry-delay 5 --retry-all-errors -o "${WORK}/7z-x64.exe" "${base}/7z${ver}-x64.exe"
    curl -fsSL --retry 8 --retry-delay 5 --retry-all-errors -o "${WORK}/7z-linux.tar.xz" "${base}/7z${ver}-linux-x64.tar.xz"
    echo "${SEVENZIP_WIN_SHA256}  ${WORK}/7z-x64.exe" | sha256sum -c --quiet
    echo "${SEVENZIP_LINUX_SHA256}  ${WORK}/7z-linux.tar.xz" | sha256sum -c --quiet
    # The Windows installer is a 7z self-extractor: unpack it with the Linux 7zz.
    mkdir -p "${WORK}/7zl" "${WORK}/7zw"
    tar -xJf "${WORK}/7z-linux.tar.xz" -C "${WORK}/7zl"
    "${WORK}/7zl/7zz" x -y -o"${WORK}/7zw" "${WORK}/7z-x64.exe" >/dev/null
    install -m 0755 "${WORK}/7zw/7z.exe" "$out"
    install -m 0644 "${WORK}/7zw/7z.dll" "${BIN}/7z.dll"
    install -m 0644 "${WORK}/7zw/License.txt" "${BIN}/7ZIP-LICENSE.txt"
    echo "Installed $out and 7z.dll"
}

fetch_presentmon_windows() {
    local out="${BIN}/presentmon-x86_64-pc-windows-msvc.exe"
    if [[ -f "$out" && -f "$out.version" && "$(cat "$out.version")" == "$PRESENTMON_VERSION" ]]; then
        echo "PresentMon ${PRESENTMON_VERSION} (windows) already present"
        return
    fi
    local base="https://github.com/GameTechDev/PresentMon/releases/download/v${PRESENTMON_VERSION}"
    echo "Downloading PresentMon ${PRESENTMON_VERSION}…"
    curl -fsSL --retry 8 --retry-delay 5 --retry-all-errors -o "${WORK}/presentmon.exe" "${base}/PresentMon-${PRESENTMON_VERSION}-x64.exe"
    echo "${PRESENTMON_WIN_SHA256}  ${WORK}/presentmon.exe" | sha256sum -c --quiet
    curl -fsSL --retry 8 --retry-delay 5 --retry-all-errors -o "${WORK}/presentmon-license.txt" \
        "https://raw.githubusercontent.com/GameTechDev/PresentMon/v${PRESENTMON_VERSION}/LICENSE.txt"
    install -m 0755 "${WORK}/presentmon.exe" "$out"
    echo "$PRESENTMON_VERSION" > "$out.version"
    install -m 0644 "${WORK}/presentmon-license.txt" "${BIN}/PRESENTMON-LICENSE.txt"
    echo "Installed $out ($(du -h "$out" | cut -f1))"
}

# uBlock Origin Lite (GPL-3.0), loaded into the bundled Chromium.
fetch_ubol() {
    local out="vendor/ubol"
    if [[ -f "$out/manifest.json" && -f "$out/.version" && "$(cat "$out/.version")" == "$UBOL_VERSION" ]]; then
        echo "uBlock Origin Lite ${UBOL_VERSION} already present"
        return
    fi
    echo "Downloading uBlock Origin Lite ${UBOL_VERSION}…"
    curl -fsSL --retry 8 --retry-delay 5 --retry-all-errors -o "${WORK}/ubol.zip" \
        "https://github.com/uBlockOrigin/uBOL-home/releases/download/${UBOL_VERSION}/uBOLite_${UBOL_VERSION}.chromium.zip"
    echo "${UBOL_SHA256}  ${WORK}/ubol.zip" | sha256sum -c --quiet
    rm -rf "$out"
    mkdir -p "$out"
    bsdtar -xf "${WORK}/ubol.zip" -C "$out"
    # Some releases wrap the extension in a folder.
    if [[ ! -f "$out/manifest.json" ]]; then
        local inner
        inner="$(dirname "$(find "$out" -name manifest.json -maxdepth 3 | head -1)")"
        mv "$inner"/* "$out"/ && rmdir "$inner" 2>/dev/null || true
    fi
    echo "$UBOL_VERSION" > "$out/.version"
    echo "Installed uBlock Origin Lite to $out"
}

case "$TARGET" in
    linux)
        fetch_syncthing linux tar.gz x86_64-unknown-linux-gnu ""
        fetch_aria2_linux
        fetch_7zip_linux
        fetch_umu_linux
        fetch_ubol
        ;;
    windows)
        fetch_syncthing windows zip x86_64-pc-windows-msvc .exe
        fetch_aria2_windows
        fetch_7zip_windows
        fetch_presentmon_windows
        fetch_ubol
        ;;
    *) echo "usage: $0 linux|windows" >&2; exit 2 ;;
esac
