// Stand-in for @tauri-apps/plugin-dialog: native dialogs from the Electron main process.
type Filter = { name: string; extensions: string[] };

export async function open(options: { multiple?: boolean; directory?: boolean; defaultPath?: string; filters?: Filter[] } = {}): Promise<string | null> {
  return window.openLauncher.dialogOpen(options);
}

export async function confirm(message: string, options: { title?: string; kind?: string } = {}): Promise<boolean> {
  return window.openLauncher.confirm(message, options);
}
