// Stand-in for @tauri-apps/api/event: events come from the core over the bridge.
import { on } from "./bridge";

export type UnlistenFn = () => void;
export type Event<T> = { event: string; payload: T };

export async function listen<T>(event: string, handler: (e: Event<T>) => void): Promise<UnlistenFn> {
  return on(event, handler as (e: { event: string; payload: unknown }) => void);
}
