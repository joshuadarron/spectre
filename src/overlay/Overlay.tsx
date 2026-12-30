import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { useEffect, useReducer, useState, type CSSProperties, type Dispatch } from "react";
import Markdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import { api, OVERLAY_EVENT, type Activity, type OverlayConfig, type OverlayEvent } from "../lib/api";
import {
  CITE_HREF,
  citedSources,
  initialState,
  isBusy,
  linkCitations,
  reduce,
  remembered,
  type Action,
  type Message,
  type Notice,
} from "./state";

const NOTICE_MS = { info: 5000, error: 10000 };
/** How long the "press F9" hint stays up after launch. */
const HINT_MS = 8000;

const ACTIVITY_LABEL: Record<Exclude<Activity, "idle">, string> = {
  recording: "Listening",
  transcribing: "Transcribing",
  thinking: "Thinking",
};

function Ghost({ className }: { className?: string }) {
  return (
    <svg viewBox="0 0 16 16" className={className} aria-hidden="true">
      <path
        fill="currentColor"
        d="M8 1C4.9 1 3 3.3 3 6.3v7.4c0 .5.6.8 1 .4l1.1-1c.3-.2.7-.2.9 0l1.3 1.2c.4.3 1 .3 1.4 0L10 13.1c.2-.2.6-.2.9 0l1.1 1c.4.4 1 .1 1-.4V6.3C13 3.3 11.1 1 8 1ZM6.2 7.5a1.3 1.3 0 1 1 0-2.6 1.3 1.3 0 0 1 0 2.6Zm3.6 0a1.3 1.3 0 1 1 0-2.6 1.3 1.3 0 0 1 0 2.6Z"
      />
    </svg>
  );
}

function StatusPill({ activity, hint }: { activity: Activity; hint: string | null }) {
  if (activity === "idle" && hint === null) return null;
  const recording = activity === "recording";
  return (
    <div
      role="status"
      className={`animate-bubble-in flex items-center gap-2 rounded-full border px-3 py-1.5 shadow-lg shadow-black/40 ${
        recording ? "border-danger/60 bg-[#1a0b10]/95" : "border-spectral/25 bg-void/90"
      }`}
    >
      <Ghost className={`h-3.5 w-3.5 ${recording ? "text-danger" : "text-spectral"}`} />
      <span className="font-mono text-[10px] font-semibold tracking-[0.28em] text-ink">SPECTRE</span>
      <span className="h-3 w-px bg-line" />
      {activity === "idle" ? (
        <span className="text-[11px] text-dim">{hint}</span>
      ) : (
        <span className={`flex items-center gap-1.5 text-[11px] font-medium ${recording ? "text-danger" : "text-spectral"}`}>
          <span className={`h-1.5 w-1.5 animate-pulse-dot rounded-full ${recording ? "bg-danger" : "bg-spectral"}`} />
          {ACTIVITY_LABEL[activity]}
        </span>
      )}
    </div>
  );
}

function NoticeToast({ notice, dispatch }: { notice: Notice; dispatch: Dispatch<Action> }) {
  // `dispatch` is stable, so the timer is not restarted by unrelated renders
  // (answer text streaming in re-renders the overlay many times a second).
  useEffect(() => {
    const timer = setTimeout(() => dispatch({ type: "dismiss_notice", id: notice.id }), NOTICE_MS[notice.level]);
    return () => clearTimeout(timer);
  }, [notice.id, notice.level, dispatch]);
  return (
    <div
      role={notice.level === "error" ? "alert" : "status"}
      className={`animate-bubble-in max-w-full rounded-lg border px-3 py-2 text-[12px] leading-snug shadow-lg shadow-black/40 ${
        notice.level === "error"
          ? "border-danger/50 bg-[#1a0b10]/95 text-[#ffd0d5]"
          : "border-line bg-void/90 text-dim"
      }`}
    >
      {notice.text}
    </div>
  );
}

const AUTHORITY_STYLE = {
  official: "text-spectral",
  wiki: "text-dim",
  community: "text-warn",
  user: "text-dim",
} as const;

const AUTHORITY_LABEL = { official: "official", wiki: "wiki", community: "community", user: "your note" } as const;

const MARKDOWN_PLUGINS = [remarkGfm];

/** How each Markdown element is drawn inside a bubble. */
const MARKDOWN_COMPONENTS: Components = {
  // The overlay ignores the mouse, so links are never clickable: a citation
  // becomes a superscript number and any other link is shown as its text.
  a: ({ href, children }) =>
    href?.startsWith(CITE_HREF) ? (
      <sup className="ml-0.5 font-mono text-[9.5px] font-semibold text-spectral">{children}</sup>
    ) : (
      <span>{children}</span>
    ),
  p: ({ children }) => <p>{children}</p>,
  strong: ({ children }) => <strong className="font-semibold text-white">{children}</strong>,
  em: ({ children }) => <em className="italic">{children}</em>,
  // A checklist ("- [x] done") draws its own boxes in place of bullets.
  ul: ({ children, className }) =>
    className?.includes("contains-task-list") ? (
      <ul className="space-y-0.5">{children}</ul>
    ) : (
      <ul className="list-disc space-y-0.5 pl-4 marker:text-spectral/70">{children}</ul>
    ),
  input: ({ checked }) => (
    <span
      className={`mr-2 inline-flex h-3.5 w-3.5 translate-y-[2px] items-center justify-center rounded-[3px] border text-[10px] leading-none ${
        checked ? "border-spectral bg-spectral/20 text-spectral" : "border-dim/60"
      }`}
      aria-label={checked ? "done" : "not done"}
    >
      {checked ? "✓" : ""}
    </span>
  ),
  del: ({ children }) => <del className="text-dim line-through">{children}</del>,
  ol: ({ children }) => (
    <ol className="list-decimal space-y-0.5 pl-5 marker:font-mono marker:text-[11px] marker:text-spectral">
      {children}
    </ol>
  ),
  li: ({ children }) => <li className="pl-0.5">{children}</li>,
  h1: ({ children }) => <p className="font-semibold text-white">{children}</p>,
  h2: ({ children }) => <p className="font-semibold text-white">{children}</p>,
  h3: ({ children }) => <p className="font-semibold text-white">{children}</p>,
  code: ({ children }) => <code className="rounded bg-white/10 px-1 font-mono text-[12px]">{children}</code>,
  blockquote: ({ children }) => <blockquote className="border-l-2 border-spectral/40 pl-2 text-ink/85">{children}</blockquote>,
  hr: () => <hr className="border-line/80" />,
  table: ({ children }) => <table className="w-full border-collapse text-[12.5px] leading-snug">{children}</table>,
  thead: ({ children }) => <thead className="text-left text-[11px] text-dim">{children}</thead>,
  th: ({ children }) => <th className="border-b border-line px-1.5 py-1 font-medium first:pl-0">{children}</th>,
  td: ({ children }) => <td className="border-b border-line/50 px-1.5 py-1 align-top first:pl-0">{children}</td>,
};

function AnswerText({ text }: { text: string }) {
  return (
    <div className="space-y-1.5 text-[13.5px] leading-[1.45] text-ink">
      <Markdown remarkPlugins={MARKDOWN_PLUGINS} components={MARKDOWN_COMPONENTS}>
        {linkCitations(text)}
      </Markdown>
    </div>
  );
}

/** How much fainter the oldest remembered exchange is than the newest. */
const OLDEST_DIMMING = 0.5;
/** Length of the `row-leave` animation. */
const LEAVE_MS = 900;

/**
 * Letters typed per second: the further behind the transcript the typing
 * is, the faster it goes, so a new batch of words flows out over the time
 * it takes the next to arrive rather than landing all at once.
 */
const TYPING_SLOWEST = 22;
const TYPING_FASTEST = 220;
const TYPING_CATCH_UP = 3;

/**
 * Shows `text` being typed out. The running transcript arrives a few words
 * at a time and is sometimes revised; this keeps what still matches and
 * types the rest, so words appear letter by letter as they are spoken.
 */
function Typed({ text }: { text: string }) {
  const [shown, setShown] = useState("");
  useEffect(() => {
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) {
      setShown(text);
      return;
    }
    let frame = 0;
    let last = performance.now();
    // Letters owed but not yet typed, as a fraction.
    let owed = 0;
    const step = (now: number) => {
      const seconds = Math.min(0.1, (now - last) / 1000);
      last = now;
      setShown((current) => {
        let kept = 0;
        while (kept < current.length && kept < text.length && current[kept] === text[kept]) kept += 1;
        // Words that were revised are corrected at once; only new ones are typed.
        if (kept < current.length) return text.slice(0, kept);
        const behind = text.length - kept;
        if (behind === 0) {
          owed = 0;
          return current;
        }
        owed += seconds * Math.min(TYPING_FASTEST, Math.max(TYPING_SLOWEST, behind * TYPING_CATCH_UP));
        const letters = Math.floor(owed);
        owed -= letters;
        return letters === 0 ? current : text.slice(0, kept + letters);
      });
      frame = requestAnimationFrame(step);
    };
    frame = requestAnimationFrame(step);
    return () => cancelAnimationFrame(frame);
  }, [text]);
  return <>{shown}</>;
}

/** One exchange: the question on top, filling in while the player is still
 * talking, and the reply under it. */
function Bubble({
  message,
  age,
  dispatch,
}: {
  message: Message;
  /** 0 for the newest exchange, 1 for the oldest the model still remembers. */
  age: number;
  dispatch: Dispatch<Action>;
}) {
  // The older an exchange, the closer it is to dropping out of the model's
  // memory, and the fainter it is drawn.
  const opacity = 1 - OLDEST_DIMMING * age;
  const leaving = message.leaving === true;
  const forget = () => dispatch({ type: "forget", id: message.id });
  // Should the animation never report its end, forget the exchange anyway.
  useEffect(() => {
    if (!leaving) return;
    const timer = setTimeout(() => dispatch({ type: "forget", id: message.id }), LEAVE_MS + 300);
    return () => clearTimeout(timer);
  }, [leaving, message.id, dispatch]);
  const listening = message.status === "listening";
  const failed = message.status === "failed";
  const waiting = message.status === "streaming" && message.answer === "";
  const sources = citedSources(message.sources);
  return (
    // Outer grid animates its row from 0fr to 1fr, easing older bubbles
    // down, and back to 0fr when the exchange is forgotten.
    <li
      className={`grid transition-opacity duration-700 ${leaving ? "animate-row-leave" : "animate-row-open"}`}
      style={{ opacity, "--row-opacity": opacity } as CSSProperties}
      onAnimationEnd={(event) => {
        if (leaving && event.animationName === "row-leave") forget();
      }}
    >
      <div className="min-h-0 overflow-hidden">
        <article
          className={`animate-bubble-in mb-2 rounded-xl border px-3.5 py-3 shadow-xl shadow-black/50 ${
            failed ? "border-danger/45 bg-[#160a0e]/95" : "border-spectral/20 bg-panel/95"
          }`}
        >
          {listening && (
            <p className="flex items-center gap-2 text-[11px] font-medium text-danger" role="status">
              <span className="h-1.5 w-1.5 animate-pulse-dot rounded-full bg-danger" />
              Recording
            </p>
          )}
          {message.question !== "" && (
            <p className={`flex gap-1.5 text-[11.5px] leading-snug text-dim ${listening ? "mt-1.5" : "mb-1.5"}`}>
              <span className="text-spectral/80" aria-hidden="true">
                ›
              </span>
              <span className="sr-only">You asked: </span>
              <span>{listening ? <Typed text={message.question} /> : message.question}</span>
            </p>
          )}
          {listening ? null : waiting ? (
            <div className="flex h-5 items-center gap-1" aria-label="Thinking">
              {[0, 1, 2].map((dot) => (
                <span
                  key={dot}
                  className="h-1.5 w-1.5 animate-pulse-dot rounded-full bg-spectral"
                  style={{ animationDelay: `${dot * 160}ms` }}
                />
              ))}
            </div>
          ) : failed ? (
            <p className="text-[12.5px] leading-snug text-[#ffd0d5]">{message.answer}</p>
          ) : (
            <AnswerText text={message.answer} />
          )}
          {sources.length > 0 && (
            <ul className="mt-2.5 flex flex-wrap gap-x-3 gap-y-1 border-t border-line/80 pt-2 text-[10.5px] leading-tight">
              {sources.map((source) => (
                <li key={source.indices.join("-")} className="flex min-w-0 items-baseline gap-1">
                  <span className="font-mono font-semibold text-spectral">{source.indices.join(",")}</span>
                  <span className="max-w-[190px] truncate text-ink/85">{source.title}</span>
                  <span className={AUTHORITY_STYLE[source.authority]}>
                    {AUTHORITY_LABEL[source.authority]}
                    {source.gameVersion ? ` · v${source.gameVersion}` : ""}
                  </span>
                </li>
              ))}
            </ul>
          )}
        </article>
      </div>
    </li>
  );
}

function hintFor(config: OverlayConfig): string {
  return config.recording_mode === "push_to_talk"
    ? `Hold ${config.hotkey} to ask`
    : `Press ${config.hotkey} to ask`;
}

export function Overlay() {
  const [state, dispatch] = useReducer(reduce, initialState);
  const [config, setConfig] = useState<OverlayConfig | null>(null);
  const [showHint, setShowHint] = useState(true);

  useEffect(() => {
    let cancelled = false;
    const loadConfig = async () => {
      const loaded = await api.overlayConfig();
      if (cancelled) return;
      setConfig(loaded);
      dispatch({ type: "configure", maxMessages: loaded.max_messages });
    };
    void loadConfig();
    // Events are addressed to this window by label, so listen on the window.
    const unlisten = getCurrentWebviewWindow().listen<OverlayEvent>(OVERLAY_EVENT, ({ payload }) => {
      if (payload.type === "reconfigure") {
        setShowHint(true);
        void loadConfig();
      }
      dispatch({ type: "event", event: payload });
    });
    // Only once the listener exists can the backend deliver what it queued
    // while this page was loading.
    void unlisten.then(() => api.overlayReady());
    return () => {
      cancelled = true;
      void unlisten.then((stop) => stop());
    };
  }, []);

  // The hint shows at launch and after a settings change, then gets out of the way.
  useEffect(() => {
    if (!showHint || config === null) return;
    const timer = setTimeout(() => setShowHint(false), HINT_MS);
    return () => clearTimeout(timer);
  }, [showHint, config]);

  // Once nothing is happening, the overlay stays up a few seconds and then
  // fades, unless the player opened it themselves. Anything new restarts
  // the wait.
  const busy = isBusy(state);
  const lingerMs = (config?.linger_secs ?? 8) * 1000;
  useEffect(() => {
    if (!state.visible || state.pinned || busy) return;
    const timer = setTimeout(() => dispatch({ type: "fade" }), lingerMs);
    return () => clearTimeout(timer);
  }, [state.visible, state.pinned, busy, lingerMs, state.messages, state.notices]);

  const kept = remembered(state);
  const inBubble = state.messages.some((message) => message.status === "listening" || message.status === "streaming");
  const hint = showHint && config !== null && state.messages.length === 0 ? hintFor(config) : null;

  return (
    <main
      className={`flex h-full flex-col items-end gap-2 transition-opacity duration-500 ${
        state.visible ? "opacity-100" : "opacity-0"
      }`}
      aria-hidden={!state.visible}
    >
      {/* While an exchange is under way its own bubble says so. */}
      {!inBubble && <StatusPill activity={state.activity} hint={hint} />}
      {state.notices.map((notice) => (
        <NoticeToast key={notice.id} notice={notice} dispatch={dispatch} />
      ))}
      <ol className="w-full" aria-live="polite">
        {state.messages.map((message) => {
          const position = kept.indexOf(message);
          const age = position <= 0 || kept.length < 2 ? (position < 0 ? 1 : 0) : position / (kept.length - 1);
          return <Bubble key={message.id} message={message} age={age} dispatch={dispatch} />;
        })}
      </ol>
    </main>
  );
}
