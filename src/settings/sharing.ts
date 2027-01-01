// Recording the answer to the sharing question.

import { errorText, type Settings } from "../lib/api";

/** The two backend calls recording an answer needs. */
export type SharingBackend = {
  setSharing: (isSharing: boolean) => Promise<Settings>;
  getSettings: () => Promise<Settings>;
};

/** The answer as it is now stored, and anything the player should be told about it. */
export type SharingOutcome = {
  share_usage: boolean | null;
  /** What went wrong after the answer was saved; null when nothing did. */
  notice: string | null;
};

/**
 * Records the player's answer to the sharing question.
 *
 * The backend saves a "no" even when it then fails to discard what was
 * waiting to be sent, and reports that failure as an error. The answer still
 * stands, so it is accepted here and the failure is handed back as a notice.
 * Whether the "no" was saved is read back from the backend, not assumed.
 *
 * @param isSharing - The player's answer.
 * @param backend - The backend calls to use.
 * @returns The stored answer, with a notice when a saved "no" came with an error.
 * @throws When the answer was not saved.
 */
export async function recordSharing(isSharing: boolean, backend: SharingBackend): Promise<SharingOutcome> {
  try {
    const updated = await backend.setSharing(isSharing);
    return { share_usage: updated.share_usage, notice: null };
  } catch (error) {
    if (isSharing) {
      throw error;
    }
    let stored: Settings;
    try {
      stored = await backend.getSettings();
    } catch {
      throw error;
    }
    if (stored.share_usage !== false) {
      throw error;
    }
    return { share_usage: false, notice: errorText(error) };
  }
}

/**
 * What to tell the player when a "no" was saved but came with an error.
 *
 * @param notice - The error the backend reported.
 * @returns The line to show.
 */
export function savedNoNotice(notice: string): string {
  return `Sharing is off and nothing will be sent. One thing did not go as planned: ${notice}`;
}
