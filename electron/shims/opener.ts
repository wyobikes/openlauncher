// Stand-in for @tauri-apps/plugin-opener.
export async function openUrl(url: string): Promise<void> {
  return window.openLauncher.openUrl(url);
}
