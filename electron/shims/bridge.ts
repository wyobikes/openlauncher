// Talks to the Open Launcher core (the Rust process) over its local WebSocket bridge.
// Same commands and events as the Tauri edition.

type Pending = { resolve: (v: unknown) => void; reject: (e: unknown) => void };
type Handler = (event: { event: string; payload: unknown }) => void;


let socket: WebSocket | null = null;
let ready: Promise<WebSocket> | null = null;
let nextId = 1;
const pending = new Map<number, Pending>();
const handlers = new Map<string, Set<Handler>>();

function connect(): Promise<WebSocket> {
  if (ready) return ready;
  ready = new Promise((resolve) => {
    const { port, token } = window.openLauncher.bridge;
    const open = () => {
      const ws = new WebSocket(`ws://127.0.0.1:${port}/?token=${token}`);
      ws.onopen = () => {
        socket = ws;
        resolve(ws);
      };
      ws.onmessage = (m) => {
        const msg = JSON.parse(String(m.data));
        if (msg.event) {
          handlers.get(msg.event)?.forEach((h) => h({ event: msg.event, payload: msg.payload }));
          return;
        }
        const p = pending.get(msg.id);
        if (!p) return;
        pending.delete(msg.id);
        if (msg.ok) p.resolve(msg.result);
        else p.reject(msg.error);
      };
      ws.onclose = () => {
        socket = null;
        for (const p of pending.values()) p.reject("Lost the connection to the launcher core");
        pending.clear();
        ready = null;
        setTimeout(() => connect(), 1000);
      };
    };
    open();
  });
  return ready;
}

export async function call<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  const ws = socket ?? (await connect());
  return new Promise<T>((resolve, reject) => {
    const id = nextId++;
    pending.set(id, { resolve: resolve as (v: unknown) => void, reject });
    ws.send(JSON.stringify({ id, cmd, args }));
  });
}

export function on(event: string, handler: Handler): () => void {
  connect();
  if (!handlers.has(event)) handlers.set(event, new Set());
  handlers.get(event)!.add(handler);
  return () => handlers.get(event)?.delete(handler);
}
