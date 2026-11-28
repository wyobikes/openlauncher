// Stand-in for @tauri-apps/api/app.
export async function getVersion(): Promise<string> {
  return window.openLauncher.version;
}
