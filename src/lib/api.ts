// Typed access to the Rust backend. The shapes mirror the serde types in
// `src-tauri/src` and `crates/spectre-core/src`.

import { invoke } from "@tauri-apps/api/core";

export type RecordingMode = "push_to_talk" | "toggle";

/** Colours of both windows. Mirrors `Theme` in `spectre-core`. */
export type Theme = "dark" | "light";

export interface Settings {
  game: string;
  hotkey: string;
  toggle_overlay_hotkey: string;
  recording_mode: RecordingMode;
  max_recording_secs: number;
  silence_stop_ms: number;
  input_device: string;
  ollama_url: string;
  chat_model: string;
  embedding_model: string;
  whisper_model: string;
  language: string;
  whisper_threads: number;
  preload_models: boolean;
  top_k: number;
  max_messages: number;
  overlay_scale: number;
  overlay_linger_secs: number;
  theme: Theme;
  trace_enabled: boolean;
  trace_days: number;
  game_version: string;
  /** Whether usage and questions are shared. Null until the player has been asked. */
  share_usage: boolean | null;
}

/** What the Privacy section shows. Mirrors `PrivacyInfo` in `src-tauri/src/commands.rs`. */
export type PrivacyInfo = {
  share_usage: boolean | null;
  /** The random id this install is known by. Empty when it could not be read. */
  install_id: string;
  /** False in a build without reporting keys, which sends nothing whatever the answer. */
  can_send: boolean;
};

export interface OverlayConfig {
  hotkey: string;
  toggle_overlay_hotkey: string;
  recording_mode: RecordingMode;
  max_messages: number;
  linger_secs: number;
  theme: Theme;
  game: string;
}

export interface Category {
  id: string;
  name: string;
}

export interface AppInfo {
  game: string;
  categories: Category[];
  assistant_running: boolean;
  version: string;
  data_dir: string;
  trace_dir: string;
}

export interface SetupStatus {
  ollama_reachable: boolean;
  chat_model_ready: boolean;
  embedding_model_ready: boolean;
  whisper_model_ready: boolean;
  kb_sources: number;
  kb_chunks: number;
}

export type Authority = "official" | "wiki" | "community" | "user";

export interface AnswerSource {
  index: number;
  title: string;
  section: string;
  uri: string;
  kind: string;
  authority: Authority;
  game_version: string | null;
  published_at: string | null;
  retrieved_at: string;
  cited: boolean;
}

export interface Answer {
  text: string;
  sources: AnswerSource[];
}

export interface SourceRow {
  id: number;
  uri: string;
  kind: string;
  title: string;
  authority: Authority;
  category: string | null;
  game_version: string | null;
  published_at: string | null;
  retrieved_at: string;
  origin: string | null;
}

export interface KbStats {
  sources: number;
  chunks: number;
  facts: number;
  embedding_model: string | null;
}

export interface AddOptions {
  title?: string;
  authority?: Authority;
  category?: string;
  game_version?: string;
  published_at?: string;
  url?: string;
}

export type Ingested =
  | { outcome: "added"; chunks: number }
  | { outcome: "updated"; chunks: number }
  | { outcome: "unchanged" }
  | { outcome: "duplicate"; of: string }
  | { outcome: "empty" };

export type Added = Ingested & { title: string; kind: string };

export interface SyncReport {
  added: number;
  updated: number;
  unchanged: number;
  duplicates: number;
  empty: number;
  removed: number;
  failed: [title: string, reason: string][];
}

export type Activity = "idle" | "recording" | "transcribing" | "thinking";

export type OverlayEvent =
  | { type: "status"; activity: Activity }
  | { type: "notice"; level: "info" | "error"; text: string }
  | { type: "hearing"; id: number; text: string }
  | { type: "heard"; id: number }
  | { type: "dismiss"; id: number }
  | { type: "question"; id: number; text: string }
  | { type: "token"; id: number; delta: string }
  | { type: "done"; id: number; text: string; sources: AnswerSource[] }
  | { type: "failed"; id: number; error: string }
  | { type: "reconfigure" }
  | { type: "toggle_visibility" };

export const OVERLAY_EVENT = "spectre://overlay";
export const PROGRESS_EVENT = "spectre://progress";

export const api = {
  overlayConfig: () => invoke<OverlayConfig>("overlay_config"),
  overlayReady: () => invoke<void>("overlay_ready"),
  appInfo: () => invoke<AppInfo>("app_info"),
  getSettings: () => invoke<Settings>("get_settings"),
  saveSettings: (settings: Settings) => invoke<void>("save_settings", { settings }),
  setupStatus: () => invoke<SetupStatus>("setup_status"),
  runSetup: () => invoke<SyncReport>("run_setup"),
  syncSources: () => invoke<SyncReport>("sync_sources"),
  listSources: () => invoke<SourceRow[]>("list_sources"),
  kbStats: () => invoke<KbStats>("kb_stats"),
  addSource: (target: string, options: AddOptions) => invoke<Added>("add_source", { target, options }),
  addNote: (note: string, options: AddOptions) => invoke<Added>("add_note", { note, options }),
  updateSource: (id: number) => invoke<Ingested>("update_source", { id }),
  removeSource: (id: number) => invoke<void>("remove_source", { id }),
  inputDevices: () => invoke<string[]>("input_devices"),
  ask: (question: string) => invoke<Answer>("ask", { question }),
  autostartEnabled: () => invoke<boolean>("autostart_enabled"),
  setAutostart: (enabled: boolean) => invoke<void>("set_autostart", { enabled }),
  privacyInfo: () => {
    return invoke<PrivacyInfo>("privacy_info");
  },
  setSharing: (share: boolean) => {
    return invoke<Settings>("set_sharing", { share });
  },
  openPrivacyPolicy: () => {
    return invoke<void>("open_privacy_policy");
  },
  chatLogOpened: () => {
    return invoke<void>("chat_log_opened");
  },
};

/** Tauri rejects with the backend's error string; anything else is a bug. */
export function errorText(error: unknown): string {
  return typeof error === "string" ? error : error instanceof Error ? error.message : String(error);
}

export function describeIngested(result: Ingested): string {
  switch (result.outcome) {
    case "added":
      return `Added (${result.chunks} chunks).`;
    case "updated":
      return result.chunks > 0 ? `Updated (${result.chunks} chunks).` : "Updated.";
    case "unchanged":
      return "Already up to date.";
    case "duplicate":
      return `Skipped: the same content is already stored from ${result.of}.`;
    case "empty":
      return "Skipped: no readable text was found.";
  }
}

export function describeSync(report: SyncReport): string {
  const parts = [`${report.added} added`, `${report.updated} updated`, `${report.unchanged} unchanged`];
  if (report.removed > 0) parts.push(`${report.removed} removed`);
  if (report.duplicates > 0) parts.push(`${report.duplicates} duplicate`);
  if (report.failed.length > 0) parts.push(`${report.failed.length} failed`);
  return `${parts.join(", ")}.`;
}
