import { useEffect, useState } from "react";
import { getVersion } from "@tauri-apps/api/app";
import { openUrl } from "@tauri-apps/plugin-opener";
import "../styles/about.css";
import { isElectron } from "./ElectronBrowserPage";

function Link({ href, children }: { href: string; children: React.ReactNode }) {
  return (
    <a
      href="#"
      onClick={(e) => {
        e.preventDefault();
        openUrl(href);
      }}
    >
      {children}
    </a>
  );
}

export default function AboutPage({ windows }: { windows: boolean }) {
  const [version, setVersion] = useState("");
  useEffect(() => {
    getVersion().then(setVersion).catch(() => {});
  }, []);

  return (
    <div className="page aboutpg">
      <header className="page-head">
        <h1>About</h1>
        {version && <span className="sub">Open Launcher {version}</span>}
      </header>

      <div className="sec">
        <h2>About Open Launcher</h2>
        <p className="help lead">This is an experimental launcher with a few main goals:</p>
        <ol className="goals">
          <li>
            {windows
              ? "Provide a simple and easy to use game launcher, without relying on Steam."
              : "Provide a simple and easy to use game launcher for Linux, without relying on Steam."}
          </li>
          <li>
            Provide a fast download tool for games added through the built-in browser, with pause and retry for people
            on VPNs or weak internet.
          </li>
          <li>
            {windows
              ? "Provide easier navigation and organization for game folders and save files."
              : "Provide easier navigation and organization for Proton prefix locations and save files."}
          </li>
          <li>
            Provide a self-hosted option to move and copy games between local devices, and a built-in cross-save sync
            for those devices.
          </li>
          <li>
            This project is in no way affiliated with Valve or Steam. It has been created as a free and open source
            option for people to use. Any download tools are built in for convenience and should be used only for
            legitimate copies of games that you have legally acquired.
          </li>
        </ol>
      </div>

      <div className="sec">
        <h2>License</h2>
        <p className="help">
          Open Launcher is free software: you can redistribute it and/or modify it under the terms of the{" "}
          <b>GNU General Public License</b> as published by the Free Software Foundation, either version 3 of the
          License, or (at your option) any later version.
        </p>
        <p className="help">
          This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the
          implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the{" "}
          <Link href="https://www.gnu.org/licenses/gpl-3.0.html">GNU General Public License</Link> for more details. A
          copy of the license is included with the app.
        </p>
      </div>

      <div className="sec">
        <h2>Third-party software</h2>
        <ul className="notices">
          <li>
            <b>Syncthing</b> is bundled, unmodified, to sync saves and copy games between your devices. Syncthing is
            © the Syncthing contributors and licensed under the{" "}
            <Link href="https://www.mozilla.org/en-US/MPL/2.0/">Mozilla Public License 2.0</Link>. Its source code is
            available at <Link href="https://github.com/syncthing/syncthing">github.com/syncthing/syncthing</Link>.
            Open Launcher is not affiliated with or endorsed by the Syncthing project.
          </li>
          {windows ? (
            <li>
              <b>aria2</b> is bundled, unmodified, as the download engine. aria2 is © Tatsuhiro Tsujikawa and licensed
              under the <Link href="https://www.gnu.org/licenses/old-licenses/gpl-2.0.html">GNU GPL version 2</Link> or
              later. Its source code is available at{" "}
              <Link href="https://github.com/aria2/aria2">github.com/aria2/aria2</Link>.
            </li>
          ) : null}
          {windows ? (
            <li>
              <b>7-Zip</b> (7z.exe and 7z.dll) is bundled, unmodified, to extract archives. 7-Zip is © Igor Pavlov and
              licensed under the <Link href="https://www.gnu.org/licenses/old-licenses/lgpl-2.1.html">GNU LGPL</Link>,
              with some parts under the BSD 3-clause license; the RAR decompression code is subject to the unRAR
              license restriction (it may not be used to re-create the RAR compression algorithm). Source code:{" "}
              <Link href="https://www.7-zip.org">7-zip.org</Link>.
            </li>
          ) : (
            <li>
              <b>aria2</b> (download engine, GPL-2.0-or-later), <b>7-Zip</b> (archive extraction, LGPL-2.1-or-later
              with an unRAR restriction) and <b>umu-launcher</b> (running games with Proton, GPL-3.0) are bundled,
              unmodified. A copy installed on your system is used instead when there is one, and <b>gamescope</b>,
              which the in-game overlay needs, comes from your system.
            </li>
          )}
          {isElectron() && (
            <li>
              This is the <b>Electron edition</b>: the browser is the Chromium built into <b>Electron</b> (MIT license),
              and ads are blocked by <b>Ghostery's adblocker</b> (MPL-2.0) using uBlock Origin's and EasyList's filter
              lists. Source: <Link href="https://github.com/ghostery/adblocker">github.com/ghostery/adblocker</Link>.
            </li>
          )}
          {!isElectron() && (
          <li>
            The browser is <b>Chromium</b> ("Chrome for Testing", Google's stable build). It is downloaded from Google
            the first time you open it, not shipped inside Open Launcher. Chromium is open source under a BSD-style
            license and other licenses listed at <code>chrome://credits</code> in the browser.
          </li>
          )}
          {!isElectron() && (
          <li>
            <b>uBlock Origin Lite</b> is bundled, unmodified, as the browser's ad blocker. It is © Raymond Hill and
            licensed under the <Link href="https://www.gnu.org/licenses/gpl-3.0.html">GNU GPL v3</Link>. Source:{" "}
            <Link href="https://github.com/uBlockOrigin/uBOL-home">github.com/uBlockOrigin/uBOL-home</Link>.
          </li>
          )}
          <li>
            <b>Tauri</b> (MIT / Apache-2.0) is the app framework.
          </li>
          <li>
            Data downloaded at runtime: the save-location database from{" "}
            <Link href="https://github.com/mtkennerly/ludusavi-manifest">Ludusavi's manifest</Link> (based on
            PCGamingWiki) and game names and artwork from the Steam store. Steam and the Steam logo are trademarks of Valve Corporation.
          </li>
        </ul>
      </div>
    </div>
  );
}
