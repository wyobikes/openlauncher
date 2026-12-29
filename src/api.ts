import { convertFileSrc, invoke } from "@tauri-apps/api/core";

export type Runner = "umu" | "proton";

export interface Game {
  id: string;
  name: string;
  installDir: string;
  executable: string;
  prefix: string;
  proton: string | null;
  runner: Runner | null;
  launchOptions: string;
  umuId: string;
  playTimeSecs: number;
  lastPlayed: number | null;
  added: number;
  steamAppId: number | null;
  art: { portrait: string | null; hero: string | null; header: string | null; logo: string | null } | null;
  debugLog: boolean;
  savePaths: string[];
  syncSaves: boolean;
  savesSyncedAt: number | null;
  saveSuggestions: string[];
  /** From the game's Steam store page; null until it has been matched and fetched. */
  info: { description: string; developers: string[]; releaseDate: string; genres: string[] } | null;
}

export interface SaveLocation {
  token: string;
  path: string;
  exists: boolean;
  size: number;
  files: number;
  source: "manifest" | "observed" | "chosen";
  /** Seconds since 1970 of its newest file, or null if it has none. */
  lastChanged: number | null;
  /** Its most recently changed files, newest first. */
  recent: { name: string; modified: number }[];
}

export interface CatalogGame {
  id: string;
  name: string;
  steamAppId: number | null;
  size: number;
  root: "install" | "prefix";
  exeRel: string;
}

export interface PeerStatus {
  deviceId: string;
  name: string;
  connected: boolean;
  address: string | null;
  pairCode: string;
  games: CatalogGame[];
  catalogUpdated: number | null;
}

export interface Transfer {
  folderId: string;
  peerId: string;
  peerName: string;
  game: CatalogGame;
  dest: string;
  state: "waiting" | "copying" | "done" | "error";
  doneBytes: number;
  totalBytes: number;
  error: string | null;
  newGameId: string | null;
}

export interface SyncStatus {
  running: boolean;
  deviceId: string;
  deviceName: string;
  port: number;
  /** This PC's pairing PIN, to be typed into the other PC. */
  pin: string;
  /** PCs this PC's PIN was typed into; they wait for their PIN to be typed here. */
  pinWanted: { deviceId: string; name: string; address: string }[];
  /** PCs whose PIN was typed here; they wait for this PC's PIN to be typed there. */
  pinGiven: { deviceId: string; name: string; address: string }[];
  paired: PeerStatus[];
  discovered: { deviceId: string; name: string; address: string; lastSeen: number }[];
  pending: { deviceId: string; name: string; address: string; pairCode: string }[];
  transfers: Transfer[];
  error: string | null;
}

export interface SteamResult {
  appId: number;
  name: string;
  image: string;
  score: number;
}

export interface SteamGuess {
  query: string;
  best: SteamResult | null;
  results: SteamResult[];
}

/** Local artwork file → URL the webview can show. */
export function artSrc(path: string | null | undefined): string | undefined {
  return path ? convertFileSrc(path) : undefined;
}

export interface ExeCandidate {
  path: string;
  name: string;
  size: number;
  installer: boolean;
}

export interface Settings {
  libraryPath: string;
  defaultProton: string | null;
  defaultRunner: Runner;
  defaultLaunchOptions: string;
  browserHome: string;
  sendBrowserDownloadsToAria2: boolean;
  deleteArchiveAfterExtract: boolean;
  maxConcurrentDownloads: number;
  connectionsPerServer: number;
  adblockEnabled: boolean;
  debridProvider: Provider | null;
  debridForMagnets: boolean;
  debridForHosters: boolean;
  syncEnabled: boolean;
  syncPort: number;
  deviceName: string;
  overlay: OverlaySettings;
  /** "light": blurred game artwork behind the window. "dark": black, with a glow around the game banner. */
  theme: "light" | "dark";
}

/** True in the Windows build: its web view says so. Used for wording, never for security. */
export const IS_WINDOWS = typeof navigator !== "undefined" && /Windows/i.test(navigator.userAgent);

export type OverlayCorner = "top-left" | "top-right" | "bottom-left" | "bottom-right";
export type OverlayLevel = "fps" | "standard" | "full";

/** The in-game overlay: statistics HUD, and the experimental Guide-button menu. */
export interface OverlaySettings {
  showStats: boolean;
  /** Experimental, off by default: open a menu over the game with the controller's Guide button. */
  guideMenu: boolean;
  position: OverlayCorner;
  level: OverlayLevel;
  /** Freeze the game while the menu is open, so menu button presses do not reach it. */
  pauseGame: boolean;
}

export type Provider = "realdebrid" | "torbox";
export const PROVIDER_LABEL: Record<Provider, string> = { realdebrid: "Real-Debrid", torbox: "TorBox" };

export interface DebridStatus {
  active: Provider | null;
  realdebridLinked: boolean;
  torboxLinked: boolean;
}

export interface DebridAccount {
  provider: Provider;
  user: string;
  premium: boolean;
  expires: string | null;
}

export interface AdblockStatus {
  enabled: boolean;
  state: "off" | "updating" | "compiling" | "ready" | "error" | "unavailable" | "";
  ruleCount: number;
  updatedAt: number | null;
  message: string | null;
  lists: string[];
}

export interface BrowserTab {
  id: string;
  url: string;
  title: string;
  loading: boolean;
  adblock: boolean;
}

export interface ChromiumStatus {
  state: "missing" | "installing" | "ready" | "starting" | "running" | "error";
  version: string | null;
  latest: string | null;
  progress: number;
  message: string | null;
  adblock: boolean;
  docked: boolean;
}

export interface BrowserTabs {
  tabs: BrowserTab[];
  active: string | null;
}

export interface SystemInfo {
  os: "linux" | "windows" | string;
  version: string;
  build: string;
  /** The developer build's diagnostics server; null in the ordinary build. */
  devServer: { url: string; command: string; problem: string | null } | null;
  umuAvailable: boolean;
  aria2Available: boolean;
  unrarAvailable: boolean;
  sevenZipAvailable: boolean;
  gamescopeAvailable: boolean;
  baseDir: string;
  prefixesDir: string;
  compatToolsDir: string;
  downloadsDir: string;
}

export interface ProtonInstall {
  name: string;
  path: string;
  source: "app" | "steam" | "system";
  removable: boolean;
}

export interface ReleaseAsset {
  name: string;
  url: string;
  size: number;
  checksumUrl: string | null;
  installed: boolean;
}

export interface ProtonRelease {
  tag: string;
  title: string;
  publishedAt: string | null;
  assets: ReleaseAsset[];
}

export type DownloadStatus =
  | "remote"
  | "waiting"
  | "active"
  | "paused"
  | "error"
  | "processing"
  | "multipart"
  | "ready"
  | "done"
  | "failed";

export interface Download {
  id: string;
  gid: string | null;
  url: string;
  kind: { type: "game" } | { type: "proton"; checksumUrl: string | null };
  source: string;
  name: string;
  status: DownloadStatus;
  total: number;
  completed: number;
  speed: number;
  files: string[];
  error: string | null;
  dir: string;
  result: string | null;
  torrentName: string | null;
  created: number;
  browserManaged: boolean;
  debrid: {
    provider: Provider;
    kind: "torrent" | "webdl";
    remoteId: string;
    remoteProgress: number;
    remoteStatus: string;
  } | null;
  parts: { url: string; out: string | null; done: boolean }[];
}

export const api = {
  getSettings: () => invoke<Settings>("get_settings"),
  saveSettings: (settings: Settings) => invoke<Settings>("save_settings", { settings }),
  systemInfo: () => invoke<SystemInfo>("system_info"),
  overlaySet: (settings: OverlaySettings) => invoke<OverlaySettings>("overlay_set", { settings }),
  overlayAllowFps: () => invoke<string>("overlay_allow_fps"),

  listGames: () => invoke<Game[]>("list_games"),
  runningGames: () => invoke<string[]>("running_games"),
  addGame: (name: string, executable: string, installDir?: string) =>
    invoke<Game>("add_game", { name, executable, installDir: installDir ?? null }),
  updateGame: (update: {
    id: string;
    name: string;
    executable: string;
    proton: string | null;
    runner: Runner | null;
    launchOptions: string;
    umuId: string;
    debugLog: boolean;
  }) => invoke<Game>("update_game", { update }),
  detectSaves: (id: string) => invoke<SaveLocation[]>("detect_saves", { id }),
  setSavePaths: (id: string, tokens: string[], sync: boolean) => invoke<Game>("set_save_paths", { id, tokens, sync }),
  addSaveFolder: (id: string, path: string) => invoke<Game>("add_save_folder", { id, path }),
  pushSavesNow: (id: string) => invoke<void>("push_saves_now", { id }),
  openSaveBackups: (id: string) => invoke<void>("open_save_backups", { id }),
  syncStatus: () => invoke<SyncStatus>("sync_status"),
  /** Type another PC's PIN here. Resolves "paired" when both PINs are exchanged, else "half". */
  syncPair: (deviceId: string, name: string, address: string | undefined, pin: string) =>
    invoke<"paired" | "half">("sync_pair", { deviceId, name, address: address ?? null, pin }),
  syncUnpair: (deviceId: string) => invoke<void>("sync_unpair", { deviceId }),
  syncDismiss: (deviceId: string) => invoke<void>("sync_dismiss", { deviceId }),
  syncRequestGame: (deviceId: string, gameId: string) => invoke<void>("sync_request_game", { deviceId, gameId }),
  syncCancelTransfer: (folderId: string) => invoke<void>("sync_cancel_transfer", { folderId }),
  steamSearch: (query: string) => invoke<SteamResult[]>("steam_search", { query }),
  steamGuess: (id: string) => invoke<SteamGuess>("steam_guess", { id }),
  steamApply: (id: string, appId: number, name: string) => invoke<Game>("steam_apply", { id, appId, name }),
  steamClear: (id: string) => invoke<Game>("steam_clear", { id }),
  /** Fetches the store description once for a matched game that has none yet. */
  steamInfo: (id: string) => invoke<Game>("steam_info", { id }),
  removeGame: (id: string, deleteFiles: boolean, deletePrefix: boolean) =>
    invoke<void>("remove_game", { id, deleteFiles, deletePrefix }),
  scanExecutables: (dir: string) => invoke<ExeCandidate[]>("scan_executables", { dir }),
  gameExecutables: (id: string) => invoke<ExeCandidate[]>("game_executables", { id }),
  launchGame: (id: string) => invoke<void>("launch_game", { id }),
  runInPrefix: (id: string, executable: string) => invoke<void>("run_in_prefix", { id, executable }),
  stopGame: (id: string) => invoke<void>("stop_game", { id }),
  gameLog: (id: string) => invoke<string>("game_log", { id }),
  openFolder: (path: string) => invoke<void>("open_folder", { path }),

  listProton: () => invoke<ProtonInstall[]>("list_proton"),
  removeProton: (path: string) => invoke<void>("remove_proton", { path }),
  protonReleases: (flavor: "ge" | "cachyos") => invoke<ProtonRelease[]>("proton_releases", { flavor }),
  installProton: (name: string, url: string, checksumUrl: string | null) =>
    invoke<void>("install_proton", { name, url, checksumUrl }),

  listDownloads: () => invoke<Download[]>("list_downloads"),
  addDownload: (url: string) => invoke<string>("add_download", { url }),
  debridSend: (url: string) => invoke<string>("debrid_send", { url }),
  debridStatus: () => invoke<DebridStatus>("debrid_status"),
  debridLink: (provider: Provider, token: string) => invoke<DebridAccount>("debrid_link", { provider, token }),
  debridUnlink: (provider: Provider) => invoke<void>("debrid_unlink", { provider }),
  debridSetActive: (provider: Provider | null) => invoke<void>("debrid_set_active", { provider }),
  debridAccount: (provider: Provider) => invoke<DebridAccount>("debrid_account", { provider }),
  adblockStatus: () => invoke<AdblockStatus>("adblock_status"),
  adblockUpdate: () => invoke<void>("adblock_update"),
  pauseDownload: (id: string) => invoke<void>("pause_download", { id }),
  resumeDownload: (id: string) => invoke<void>("resume_download", { id }),
  cancelDownload: (id: string, deleteFiles: boolean) => invoke<void>("cancel_download", { id, deleteFiles }),
  clearFinishedDownloads: () => invoke<void>("clear_finished_downloads"),
  extractDownload: (id: string) => invoke<void>("extract_download", { id }),
  importDownload: (id: string, name: string, executable: string) =>
    invoke<Game>("import_download", { id, name, executable }),

  browserShow: (rect: Rect) => invoke<BrowserTabs>("browser_show", { ...rect }),
  browserTabs: () => invoke<BrowserTabs>("browser_tabs"),
  browserNewTab: (url?: string) => invoke<string>("browser_new_tab", { url: url ?? null }),
  browserCloseTab: (id: string) => invoke<void>("browser_close_tab", { id }),
  browserSelectTab: (id: string) => invoke<void>("browser_select_tab", { id }),
  browserToggleTabAdblock: () => invoke<boolean>("browser_toggle_tab_adblock"),
  browserCurrentUrl: () => invoke<string>("browser_current_url"),
  browserOpenLog: () => invoke<void>("browser_open_log"),
  chromiumStatus: () => invoke<ChromiumStatus>("chromium_status"),
  chromiumOpen: (url?: string) => invoke<void>("chromium_open", { url: url ?? null }),
  chromiumUpdate: () => invoke<void>("chromium_update"),
  chromiumCheckUpdate: () => invoke<string | null>("chromium_check_update"),
  chromiumDock: (rect: Rect, visible: boolean) => invoke<void>("chromium_dock", { ...rect, visible }),
  chromiumDownloadInBrowser: (id: string) => invoke<void>("chromium_download_in_browser", { id }),
  browserBounds: (rect: Rect) => invoke<void>("browser_bounds", { ...rect }),
  browserHide: () => invoke<void>("browser_hide"),
  browserNavigate: (url: string) => invoke<void>("browser_navigate", { url }),
  browserAction: (action: "back" | "forward" | "reload" | "stop") => invoke<void>("browser_action", { action }),
  browserClearData: () => invoke<void>("browser_clear_data"),
};

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export function errorText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  return JSON.stringify(e);
}

export function formatBytes(n: number): string {
  if (!n) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.min(Math.floor(Math.log(n) / Math.log(1024)), units.length - 1);
  return `${(n / 1024 ** i).toFixed(i === 0 ? 0 : 1)} ${units[i]}`;
}

export function formatDuration(secs: number): string {
  if (secs < 60) return secs > 0 ? "< 1 min" : "Never played";
  const h = Math.floor(secs / 3600);
  const m = Math.floor((secs % 3600) / 60);
  return h > 0 ? `${h} h ${m} min` : `${m} min`;
}

export function formatDate(secs: number | null): string {
  if (!secs) return "Never";
  return new Date(secs * 1000).toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
}
