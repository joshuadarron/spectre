// What the Setup tab knows about the backend's setup status, apart from
// drawing it.

import type { SetupStatus } from "../lib/api";

/**
 * What `setup_status` returns: the status itself plus the state of the setup
 * job. The optional fields are newer than the base type; a backend that does
 * not send one is read as "nothing to report" for it.
 */
export type SetupState = SetupStatus & {
  /** The knowledge base was embedded with another model than the one in settings. */
  embedding_model_mismatch?: boolean;
  /** False when the wiki import lacks pages the game's profile expects. */
  wiki_complete?: boolean;
  /** The ghosts whose pages are missing, when `wiki_complete` is false. */
  missing_entities?: string[];
  /** True while the backend's setup job runs, whichever window started it. */
  setup_running?: boolean;
  /** The running job's last progress line. */
  setup_progress?: string | null;
};

/**
 * Whether the knowledge base has to be re-embedded before it can be searched.
 *
 * @param status - The setup status.
 * @returns True when setup has re-indexing to do.
 */
export function needsReindex(status: SetupState): boolean {
  return status.embedding_model_mismatch === true;
}

/**
 * Whether everything SPECTRE needs is in place. Mirrors `Status::ready` in
 * `spectre-core`: when this is false, running setup is the fix.
 *
 * @param status - The setup status.
 * @returns True when there is nothing for setup to fetch or repair.
 */
export function isSetUp(status: SetupState): boolean {
  return (
    status.ollama_reachable &&
    status.chat_model_ready &&
    status.embedding_model_ready &&
    status.whisper_model_ready &&
    status.kb_chunks > 0 &&
    !needsReindex(status)
  );
}

/**
 * The ghosts the wiki import is missing.
 *
 * @param status - The setup status.
 * @returns Their names, or null when the import is complete or the backend
 * does not say. An incomplete import with no names gives an empty list.
 */
export function missingFromWiki(status: SetupState): string[] | null {
  if (status.wiki_complete !== false) {
    return null;
  }
  return status.missing_entities ?? [];
}

/**
 * Whether the Setup tab should start (or join) setup when it opens.
 *
 * A run in progress is always joined, so the tab shows it instead of looking
 * idle. Otherwise setup is offered once per time the window is opened, and
 * only when something is missing.
 *
 * @param status - The setup status.
 * @param hasOffered - Whether setup was already offered since the window opened.
 * @returns True when the tab should call setup.
 */
export function shouldRunSetup(status: SetupState, hasOffered: boolean): boolean {
  if (status.setup_running === true) {
    return true;
  }
  return !hasOffered && !isSetUp(status);
}
