import { describe, expect, it } from "vitest";
import type { AnswerSource, OverlayEvent } from "../lib/api";
import {
  citedSources,
  initialState,
  isBusy,
  linkCitations,
  reduce,
  remembered,
  type OverlayState,
} from "./state";

function apply(state: OverlayState, ...events: OverlayEvent[]): OverlayState {
  return events.reduce((current, event) => reduce(current, { type: "event", event }), state);
}

function source(index: number, uri: string, cited: boolean): AnswerSource {
  return {
    index,
    title: `Title ${uri}`,
    section: "",
    uri,
    kind: "wiki",
    authority: "wiki",
    game_version: null,
    published_at: null,
    retrieved_at: "2026-12-28T00:00:00Z",
    cited,
  };
}

describe("overlay reducer", () => {
  it("puts the newest question first and keeps earlier ones below", () => {
    const state = apply(
      initialState,
      { type: "question", id: 1, text: "first" },
      { type: "question", id: 2, text: "second" },
    );
    expect(state.messages.map((message) => message.question)).toEqual(["second", "first"]);
  });

  it("streams tokens into the right bubble and finishes it", () => {
    const state = apply(
      initialState,
      { type: "question", id: 1, text: "old" },
      { type: "question", id: 2, text: "new" },
      { type: "token", id: 2, delta: "Hel" },
      { type: "token", id: 2, delta: "lo" },
    );
    expect(state.messages[0]).toMatchObject({ id: 2, answer: "Hello", status: "streaming" });
    expect(state.messages[1]).toMatchObject({ id: 1, answer: "" });

    const done = apply(state, { type: "done", id: 2, text: "Hello [1].", sources: [source(1, "a", true)] });
    expect(done.messages[0]).toMatchObject({ answer: "Hello [1].", status: "done" });
    expect(done.messages[0]?.sources).toHaveLength(1);
  });

  it("shows a failure in its own bubble", () => {
    const state = apply(initialState, { type: "question", id: 1, text: "q" }, { type: "failed", id: 1, error: "Ollama is not running" });
    expect(state.messages[0]).toMatchObject({ status: "failed", answer: "Ollama is not running" });
  });

  it("hides and shows on toggle, and a new question brings it back", () => {
    const hidden = apply(initialState, { type: "toggle_visibility" });
    expect(hidden.visible).toBe(false);
    expect(apply(hidden, { type: "toggle_visibility" }).visible).toBe(true);
    expect(apply(hidden, { type: "question", id: 1, text: "q" }).visible).toBe(true);
  });

  it("queues notices newest first and dismisses by id", () => {
    const state = apply(
      initialState,
      { type: "notice", level: "info", text: "one" },
      { type: "notice", level: "error", text: "two" },
    );
    expect(state.notices.map((notice) => notice.text)).toEqual(["two", "one"]);
    const remaining = reduce(state, { type: "dismiss_notice", id: state.notices[0]!.id });
    expect(remaining.notices.map((notice) => notice.text)).toEqual(["one"]);
  });
});

describe("citedSources", () => {
  it("keeps only cited sources and merges chunks of one document", () => {
    const chips = citedSources([source(1, "deogen", true), source(2, "hunt", false), source(3, "deogen", true)]);
    expect(chips).toEqual([{ indices: [1, 3], title: "Title deogen", authority: "wiki", gameVersion: null }]);
  });
});

describe("a recording", () => {
  it("fills in while the key is held, then waits for the reply once it is let go", () => {
    let state = apply(
      initialState,
      { type: "hearing", id: 7, text: "" },
      { type: "hearing", id: 7, text: "what does" },
      { type: "hearing", id: 7, text: "what does the Deogen" },
    );
    expect(state.messages).toHaveLength(1);
    expect(state.messages[0]).toMatchObject({ status: "listening", question: "what does the Deogen" });
    state = apply(state, { type: "heard", id: 7 });
    expect(state.messages[0]).toMatchObject({ status: "streaming", question: "what does the Deogen", answer: "" });
    // A pass that finishes late changes nothing.
    state = apply(state, { type: "hearing", id: 7, text: "what" });
    expect(state.messages[0]?.question).toBe("what does the Deogen");
    state = apply(state, { type: "question", id: 7, text: "What does the Deogen do?" });
    expect(state.messages[0]).toMatchObject({ status: "streaming", question: "What does the Deogen do?" });
    // The next press opens a bubble of its own.
    state = apply(state, { type: "hearing", id: 8, text: "" });
    expect(state.messages.map((message) => [message.id, message.status])).toEqual([
      [8, "listening"],
      [7, "streaming"],
    ]);
  });
});

describe("the model's memory", () => {
  it("phases out the exchange that no longer fits, then forgets it", () => {
    let state = reduce(initialState, { type: "configure", maxMessages: 2 });
    state = apply(
      state,
      { type: "question", id: 1, text: "one" },
      { type: "question", id: 2, text: "two" },
      { type: "question", id: 3, text: "three" },
    );
    expect(state.messages.map((message) => [message.id, message.leaving ?? false])).toEqual([
      [3, false],
      [2, false],
      [1, true],
    ]);
    expect(remembered(state).map((message) => message.id)).toEqual([3, 2]);
    // One still fading does not push another out early.
    state = apply(state, { type: "question", id: 4, text: "four" });
    expect(remembered(state).map((message) => message.id)).toEqual([4, 3]);
    state = reduce(state, { type: "forget", id: 1 });
    expect(state.messages.map((message) => message.id)).toEqual([4, 3, 2]);
  });
});

describe("fading and the hotkey", () => {
  it("fades after an answer unless the player opened it", () => {
    const answered = apply(initialState, { type: "question", id: 1, text: "q" });
    expect(reduce(answered, { type: "fade" }).visible).toBe(false);

    const closed = reduce(answered, { type: "fade" });
    const opened = apply(closed, { type: "toggle_visibility" });
    expect(opened).toMatchObject({ visible: true, pinned: true });
    expect(reduce(opened, { type: "fade" }).visible).toBe(true);
    expect(apply(opened, { type: "toggle_visibility" })).toMatchObject({ visible: false, pinned: false });
  });

  it("comes back for a new question and is busy until it is answered", () => {
    const hidden = reduce(initialState, { type: "fade" });
    const asking = apply(hidden, { type: "hearing", id: 2, text: "" });
    expect(asking.visible).toBe(true);
    expect(isBusy(asking)).toBe(true);
    const done = apply(asking, { type: "question", id: 2, text: "q" }, { type: "done", id: 2, text: "a", sources: [] });
    expect(isBusy(done)).toBe(false);
  });
});

describe("live transcript", () => {
  it("fills in the question as the player talks, then settles it", () => {
    let state = apply(
      initialState,
      { type: "hearing", id: 7, text: "" },
      { type: "hearing", id: 7, text: "what does the" },
    );
    expect(state.messages).toMatchObject([{ id: 7, question: "what does the", status: "listening" }]);
    state = apply(
      state,
      { type: "question", id: 7, text: "What does the Deogen do?" },
      { type: "hearing", id: 7, text: "what does the dio" },
    );
    expect(state.messages).toMatchObject([{ id: 7, question: "What does the Deogen do?", status: "streaming" }]);
  });

  it("takes the bubble away when nothing was asked", () => {
    const state = apply(initialState, { type: "hearing", id: 7, text: "" }, { type: "dismiss", id: 7 });
    expect(state.messages).toEqual([]);
  });
});

describe("linkCitations", () => {
  it("turns citation markers into citation links", () => {
    expect(linkCitations("It is slow near players [1]. Fast far away [2, 3].")).toBe(
      "It is slow near players[1](#cite-1). Fast far away[2,3](#cite-2,3).",
    );
  });

  it("drops code fences around an answer", () => {
    expect(linkCitations("```markdown\n- one [6]\n```")).toBe("\n- one[6](#cite-6)\n");
  });

  it("leaves real links, tables and lists alone", () => {
    expect(linkCitations("See [the wiki](https://example.com).")).toBe("See [the wiki](https://example.com).");
    expect(linkCitations("| **Jinn** | Ultraviolet |\n- one [4]")).toBe("| **Jinn** | Ultraviolet |\n- one[4](#cite-4)");
  });
});
