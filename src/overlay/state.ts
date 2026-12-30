// Overlay state as a pure reducer over backend events.

import type { Activity, AnswerSource, OverlayEvent } from "../lib/api";

export interface Message {
  id: number;
  question: string;
  answer: string;
  /** "listening": the player is still talking and no reply has started. */
  status: "listening" | "streaming" | "done" | "failed";
  sources: AnswerSource[];
  /**
   * True once the model no longer remembers this exchange. It fades out
   * and is then forgotten here too.
   */
  leaving?: boolean;
}

export interface Notice {
  id: number;
  level: "info" | "error";
  text: string;
}

export interface OverlayState {
  activity: Activity;
  /** Newest first. */
  messages: Message[];
  notices: Notice[];
  visible: boolean;
  /**
   * True when the player opened the overlay with the hotkey: it then stays
   * up until they close it. Otherwise it fades by itself after an answer.
   */
  pinned: boolean;
  maxMessages: number;
  nextNoticeId: number;
}

export type Action =
  | { type: "event"; event: OverlayEvent }
  | { type: "configure"; maxMessages: number }
  | { type: "dismiss_notice"; id: number }
  | { type: "fade" }
  | { type: "forget"; id: number };

export const initialState: OverlayState = {
  activity: "idle",
  messages: [],
  notices: [],
  visible: true,
  pinned: false,
  maxMessages: 4,
  nextNoticeId: 1,
};

/**
 * Marks every exchange past the newest `max` as leaving. Exchanges already
 * on their way out do not count towards the limit.
 */
function phaseOut(messages: Message[], max: number): Message[] {
  let kept = 0;
  return messages.map((message) => {
    if (message.leaving) return message;
    kept += 1;
    return kept > max ? { ...message, leaving: true } : message;
  });
}

/** Exchanges the model still remembers, newest first. */
export function remembered(state: OverlayState): Message[] {
  return state.messages.filter((message) => !message.leaving);
}

function updateMessage(state: OverlayState, id: number, change: (message: Message) => Message): OverlayState {
  return { ...state, messages: state.messages.map((message) => (message.id === id ? change(message) : message)) };
}

export function reduce(state: OverlayState, action: Action): OverlayState {
  if (action.type === "configure") {
    return { ...state, maxMessages: action.maxMessages, messages: phaseOut(state.messages, action.maxMessages) };
  }
  if (action.type === "dismiss_notice") {
    return { ...state, notices: state.notices.filter((notice) => notice.id !== action.id) };
  }
  if (action.type === "forget") {
    return { ...state, messages: state.messages.filter((message) => message.id !== action.id) };
  }
  if (action.type === "fade") {
    return state.pinned ? state : { ...state, visible: false };
  }
  const event = action.event;
  switch (event.type) {
    case "status":
      return { ...state, activity: event.activity };
    case "notice":
      return {
        ...state,
        // Something worth telling the player brings a hidden overlay back.
        visible: true,
        nextNoticeId: state.nextNoticeId + 1,
        notices: [{ id: state.nextNoticeId, level: event.level, text: event.text }, ...state.notices].slice(0, 3),
      };
    case "hearing": {
      const known = state.messages.find((message) => message.id === event.id);
      if (known === undefined) {
        const message: Message = { id: event.id, question: event.text, answer: "", status: "listening", sources: [] };
        return { ...state, visible: true, messages: phaseOut([message, ...state.messages], state.maxMessages) };
      }
      // A late partial transcript must not overwrite the final one.
      if (known.status !== "listening") return state;
      return updateMessage(state, event.id, (message) => ({ ...message, question: event.text }));
    }
    case "heard":
      // The key is up: no longer a recording, now waiting for the reply.
      return updateMessage(state, event.id, (message) =>
        message.status === "listening" ? { ...message, status: "streaming" } : message,
      );
    case "dismiss":
      return { ...state, messages: state.messages.filter((message) => message.id !== event.id) };
    case "question": {
      if (state.messages.some((message) => message.id === event.id)) {
        return updateMessage(state, event.id, (message) => ({ ...message, question: event.text, status: "streaming" }));
      }
      const message: Message = { id: event.id, question: event.text, answer: "", status: "streaming", sources: [] };
      return { ...state, visible: true, messages: phaseOut([message, ...state.messages], state.maxMessages) };
    }
    case "token":
      return updateMessage(state, event.id, (message) => ({ ...message, answer: message.answer + event.delta }));
    case "done":
      return updateMessage(state, event.id, (message) => ({
        ...message,
        answer: event.text,
        status: "done",
        sources: event.sources,
      }));
    case "failed":
      return updateMessage(state, event.id, (message) => ({ ...message, answer: event.error, status: "failed" }));
    case "toggle_visibility":
      // Opening it by hand keeps it open; closing it by hand also unpins it.
      return state.visible ? { ...state, visible: false, pinned: false } : { ...state, visible: true, pinned: true };
    case "reconfigure":
      return state;
  }
}

export interface SourceChip {
  /** Citation numbers that point at this source. */
  indices: number[];
  title: string;
  authority: AnswerSource["authority"];
  gameVersion: string | null;
}

/**
 * The sources to show under an answer: the ones it cited, merged per
 * document. Several numbered chunks often come from one page.
 */
export function citedSources(sources: AnswerSource[]): SourceChip[] {
  const chips = new Map<string, SourceChip>();
  for (const source of sources) {
    if (!source.cited) continue;
    const chip = chips.get(source.uri);
    if (chip) {
      chip.indices.push(source.index);
    } else {
      chips.set(source.uri, {
        indices: [source.index],
        title: source.title,
        authority: source.authority,
        gameVersion: source.game_version,
      });
    }
  }
  return [...chips.values()];
}

/** Where a citation link points; the number list follows the prefix. */
export const CITE_HREF = "#cite-";

/**
 * Turns citation markers such as `[2]` or `[1, 3]` into Markdown links the
 * renderer can pick out and draw as superscripts. Real Markdown links
 * (`[text](url)`) are left alone. Code fence lines are dropped.
 */
export function linkCitations(markdown: string): string {
  // Models sometimes wrap a whole answer in a code fence, which would show
  // the Markdown as source instead of rendering it.
  const unfenced = markdown.replace(/^[ \t]*```\w*[ \t]*$/gm, "");
  return unfenced.replace(
    /[ \t]*\[(\d+(?:\s*[,;]\s*\d+)*)\](?!\()/g,
    (_marker, numbers: string) => {
      const list = numbers.replace(/\s*[,;]\s*/g, ",");
      return `[${list}](${CITE_HREF}${list})`;
    },
  );
}

/** Whether something is still happening that the player is waiting on. */
export function isBusy(state: OverlayState): boolean {
  return (
    state.activity !== "idle" ||
    state.messages.some((message) => message.status === "listening" || message.status === "streaming")
  );
}
