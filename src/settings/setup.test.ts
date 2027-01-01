import { describe, expect, it } from "vitest";
import { isSetUp, missingFromWiki, needsReindex, shouldRunSetup, type SetupState } from "./setup";

const READY: SetupState = {
  ollama_reachable: true,
  chat_model_ready: true,
  embedding_model_ready: true,
  whisper_model_ready: true,
  kb_sources: 40,
  kb_chunks: 900,
};

describe("isSetUp", () => {
  it("is true when everything is present", () => {
    expect(isSetUp(READY)).toBe(true);
    expect(isSetUp({ ...READY, embedding_model_mismatch: false })).toBe(true);
  });

  it("is false when something is missing", () => {
    expect(isSetUp({ ...READY, whisper_model_ready: false })).toBe(false);
    expect(isSetUp({ ...READY, kb_chunks: 0 })).toBe(false);
  });

  it("is false when the knowledge base needs re-indexing, so setup repairs it", () => {
    const status = { ...READY, embedding_model_mismatch: true };
    expect(needsReindex(status)).toBe(true);
    expect(isSetUp(status)).toBe(false);
  });
});

describe("missingFromWiki", () => {
  it("reports nothing when the backend does not say", () => {
    expect(missingFromWiki(READY)).toBeNull();
  });

  it("reports nothing when the import is complete", () => {
    expect(missingFromWiki({ ...READY, wiki_complete: true, missing_entities: [] })).toBeNull();
  });

  it("lists the missing ghosts when the import is incomplete", () => {
    expect(missingFromWiki({ ...READY, wiki_complete: false, missing_entities: ["Banshee", "Mare"] })).toEqual([
      "Banshee",
      "Mare",
    ]);
    expect(missingFromWiki({ ...READY, wiki_complete: false })).toEqual([]);
  });
});

describe("shouldRunSetup", () => {
  const missing = { ...READY, whisper_model_ready: false };

  it("joins a run in progress, even when setup was already offered", () => {
    expect(shouldRunSetup({ ...missing, setup_running: true }, true)).toBe(true);
    expect(shouldRunSetup({ ...READY, setup_running: true }, true)).toBe(true);
  });

  it("offers setup once per window when something is missing", () => {
    expect(shouldRunSetup(missing, false)).toBe(true);
    expect(shouldRunSetup(missing, true)).toBe(false);
  });

  it("leaves a complete install alone", () => {
    expect(shouldRunSetup(READY, false)).toBe(false);
  });
});
