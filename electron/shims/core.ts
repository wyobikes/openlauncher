// Stand-in for @tauri-apps/api/core in the Electron edition.
import { call } from "./bridge";

export function invoke<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  return call<T>(cmd, args);
}

/** Local files (game artwork) are served by the Electron app's ol-file: protocol. */
export function convertFileSrc(path: string): string {
  return `ol-file://local/${encodeURIComponent(path)}`;
}
