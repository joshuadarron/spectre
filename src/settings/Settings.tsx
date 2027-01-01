import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { useCallback, useEffect, useRef, useState, type KeyboardEvent } from "react";
import {
  api,
  describeSync,
  errorText,
  PROGRESS_EVENT,
  type AnswerSource,
  type AppInfo,
  type Settings as SettingsData,
  type Theme,
} from "../lib/api";
import { applyTheme, themeFrom } from "../lib/theme";
import { acceleratorFor } from "./hotkey";
import { KnowledgePanel } from "./KnowledgePanel";
import { ConsentScreen, PrivacyPanel } from "./Privacy";
import { missingFromWiki, needsReindex, shouldRunSetup, type SetupState } from "./setup";
import { recordSharing, savedNoNotice } from "./sharing";
import { Button, Field, FeedbackLine, Section, Select, TextInput, type Feedback } from "./ui";

/** The Appearance choices, in the order they are offered. */
const THEMES: { value: Theme; label: string }[] = [
  { value: "dark", label: "Dark" },
  { value: "light", label: "Light" },
];

const TABS = ["Setup", "Voice", "AI", "Knowledge", "Privacy", "Try it"] as const;
type Tab = (typeof TABS)[number];

/** The latest progress line from a long-running backend job. */
export function useProgress(): string | null {
  const [line, setLine] = useState<string | null>(null);
  useEffect(() => {
    const unlisten = getCurrentWebviewWindow().listen<string>(PROGRESS_EVENT, ({ payload }) => setLine(payload));
    return () => void unlisten.then((stop) => stop());
  }, []);
  return line;
}

function HotkeyInput({
  value,
  onChange,
  allowEmpty,
}: {
  value: string;
  onChange: (value: string) => void;
  allowEmpty?: boolean;
}) {
  const [capturing, setCapturing] = useState(false);
  const onKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
    if (!capturing) return;
    event.preventDefault();
    if (event.key === "Escape") {
      setCapturing(false);
      return;
    }
    const accelerator = acceleratorFor(event);
    if (accelerator !== null) {
      onChange(accelerator);
      setCapturing(false);
    }
  };
  return (
    <div className="flex gap-2">
      <button
        type="button"
        onClick={() => setCapturing(true)}
        onBlur={() => setCapturing(false)}
        onKeyDown={onKeyDown}
        className={`min-w-44 rounded-md border px-3 py-1.5 text-left font-mono text-[12.5px] outline-none ${
          capturing ? "border-lime-ink text-lime-ink" : "border-line bg-void text-ink hover:border-purple"
        }`}
      >
        {capturing ? "Press a key… (Esc cancels)" : value || "None"}
      </button>
      {allowEmpty && value !== "" && <Button onClick={() => onChange("")}>Clear</Button>}
    </div>
  );
}

function StatusRow({ ok, label, detail }: { ok: boolean; label: string; detail?: string }) {
  return (
    <li className="flex items-baseline gap-3 text-[13px]">
      <span className={`w-16 font-mono text-[11px] font-semibold ${ok ? "text-lime-ink" : "text-warn"}`}>
        {ok ? "READY" : "MISSING"}
      </span>
      <span className="text-ink">{label}</span>
      {detail && <span className="text-[12px] text-dim">{detail}</span>}
    </li>
  );
}

/**
 * Whether setup was offered since this window was opened. Kept outside the
 * Setup tab, which is taken down whenever another tab is shown: coming back
 * to it must not count as opening the window again.
 */
let hasOfferedSetup = false;

function SetupPanel({ settings, info }: { settings: SettingsData; info: AppInfo }) {
  const [status, setStatus] = useState<SetupState | null>(null);
  const [feedback, setFeedback] = useState<Feedback>(null);
  const [running, setRunning] = useState(false);
  const [syncing, setSyncing] = useState(false);
  const [autostart, setAutostart] = useState<boolean | null>(null);
  const progress = useProgress();

  const refresh = useCallback(async () => {
    try {
      // The backend sends more than the base type names: see SetupState.
      setStatus((await api.setupStatus()) as SetupState);
      setAutostart(await api.autostartEnabled());
    } catch (error) {
      setFeedback({ kind: "error", text: errorText(error) });
    }
  }, []);
  useEffect(() => void refresh(), [refresh]);

  const runSetup = async () => {
    if (running) return;
    setRunning(true);
    setFeedback({
      kind: "busy",
      text: "Setting up. The first run downloads several gigabytes, so it can take a while. You can leave this window open and do something else.",
    });
    try {
      // The backend runs setup once at a time: when it is already running,
      // this waits for that run and gets its result.
      const report = await api.runSetup();
      const failed = report.failed.map(([title, reason]) => `${title}: ${reason}`).join(" ");
      setFeedback(
        report.failed.length > 0
          ? { kind: "error", text: `Setup finished with problems. ${describeSync(report)} ${failed}` }
          : { kind: "ok", text: `Setup complete. Knowledge base: ${describeSync(report)}` },
      );
    } catch (error) {
      setFeedback({ kind: "error", text: errorText(error) });
    } finally {
      setRunning(false);
      await refresh();
    }
  };

  // Anything missing is fetched without being asked for, once per time
  // the window is opened: a new install sets itself up, and a later visit
  // with Ollama stopped just starts it again. Setup that is already running
  // (this tab was left and come back to, or the window was reopened) is
  // joined, so the tab shows the run instead of looking idle.
  const hasChecked = useRef(false);
  useEffect(() => {
    if (status === null || hasChecked.current) return;
    hasChecked.current = true;
    const isRunning = shouldRunSetup(status, hasOfferedSetup);
    hasOfferedSetup = true;
    if (isRunning) void runSetup();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [status]);

  // The fix for an incomplete wiki import is the same sync the Knowledge
  // tab offers.
  const syncWiki = async () => {
    if (syncing) return;
    setSyncing(true);
    setFeedback({ kind: "busy", text: "Syncing the wiki and official patch notes…" });
    try {
      const report = await api.syncSources();
      const failed = report.failed.map(([title, reason]) => `${title}: ${reason}`).join(" ");
      setFeedback(
        report.failed.length > 0
          ? { kind: "error", text: `${describeSync(report)} ${failed}` }
          : { kind: "ok", text: describeSync(report) },
      );
    } catch (error) {
      setFeedback({ kind: "error", text: errorText(error) });
    } finally {
      setSyncing(false);
      await refresh();
    }
  };
  const missingGhosts = status === null ? null : missingFromWiki(status);
  const busy = running || syncing;

  const toggleAutostart = async (enabled: boolean) => {
    try {
      await api.setAutostart(enabled);
      setAutostart(enabled);
    } catch (error) {
      setFeedback({ kind: "error", text: errorText(error) });
    }
  };

  return (
    <div className="space-y-4">
      <Section
        title="What SPECTRE needs"
        hint="Everything runs on this computer. Setup starts by itself when something is missing: it downloads Ollama and the models once and imports the game's wiki and official patch notes."
      >
        {status === null ? (
          <p className="text-[12.5px] text-dim">Checking…</p>
        ) : (
          <ul className="space-y-1.5">
            <StatusRow ok={status.ollama_reachable} label="Ollama" detail={settings.ollama_url} />
            <StatusRow ok={status.chat_model_ready} label="Language model" detail={settings.chat_model} />
            <StatusRow ok={status.embedding_model_ready} label="Embedding model" detail={settings.embedding_model} />
            <StatusRow ok={status.whisper_model_ready} label="Speech model" detail={`whisper ${settings.whisper_model}`} />
            <StatusRow
              ok={status.kb_chunks > 0}
              label={`${info.game} knowledge base`}
              detail={`${status.kb_sources} sources, ${status.kb_chunks} passages`}
            />
            {needsReindex(status) && (
              <StatusRow
                ok={false}
                label="Knowledge base index"
                detail="The knowledge base needs re-indexing for the embedding model in use. Run setup to do it."
              />
            )}
            {missingGhosts !== null && (
              <StatusRow
                ok={false}
                label="Wiki import"
                detail={
                  missingGhosts.length > 0
                    ? `The wiki import is incomplete. Missing: ${missingGhosts.join(", ")}. Sync the wiki to fetch them.`
                    : "The wiki import is incomplete. Sync the wiki to finish it."
                }
              />
            )}
          </ul>
        )}
        <div className="flex items-center gap-3">
          <Button variant="primary" onClick={runSetup} disabled={busy}>
            {running ? "Setting up…" : "Run setup"}
          </Button>
          <Button onClick={refresh} disabled={busy}>
            Check again
          </Button>
          {missingGhosts !== null && (
            <Button onClick={syncWiki} disabled={busy}>
              {syncing ? "Syncing…" : "Sync wiki and patch notes"}
            </Button>
          )}
        </div>
        {busy && (progress ?? status?.setup_progress) && (
          <p className="truncate font-mono text-[11.5px] text-dim">{progress ?? status?.setup_progress}</p>
        )}
        <FeedbackLine feedback={feedback} />
      </Section>

      <Section
        title={`Start with ${info.game}`}
        hint="A small watcher runs in the background and starts SPECTRE when the game launches. SPECTRE itself closes when the game does. The watcher never listens to the microphone."
      >
        <label className="flex items-center gap-2.5 text-[13px]">
          <input
            type="checkbox"
            className="h-4 w-4 accent-lime"
            checked={autostart ?? false}
            disabled={autostart === null}
            onChange={(event) => void toggleAutostart(event.target.checked)}
          />
          Start the watcher when I sign in to Windows
        </label>
      </Section>
    </div>
  );
}

type Update = <K extends keyof SettingsData>(key: K, value: SettingsData[K]) => void;

function VoicePanel({ settings, update }: { settings: SettingsData; update: Update }) {
  const [devices, setDevices] = useState<string[]>([]);
  useEffect(() => {
    api.inputDevices().then(setDevices, () => setDevices([]));
  }, []);
  return (
    <div className="space-y-4">
      <Section title="Hotkeys" hint="These work while the game has focus. Pick keys the game does not use.">
        <Field label="Talk">
          <HotkeyInput value={settings.hotkey} onChange={(value) => update("hotkey", value)} />
        </Field>
        <Field label="Hide or show the overlay">
          <HotkeyInput
            value={settings.toggle_overlay_hotkey}
            onChange={(value) => update("toggle_overlay_hotkey", value)}
            allowEmpty
          />
        </Field>
      </Section>

      <Section title="Recording" hint="The microphone is only open between starting and stopping a recording.">
        <Field label="Mode">
          <Select
            value={settings.recording_mode}
            onChange={(event) => update("recording_mode", event.target.value as SettingsData["recording_mode"])}
          >
            <option value="push_to_talk">Push to talk: record while the key is held</option>
            <option value="toggle">Toggle: press to start, press again or stop talking to finish</option>
          </Select>
        </Field>
        {settings.recording_mode === "toggle" && (
          <Field label="Stop after silence (ms)" hint="0 turns automatic stopping off.">
            <TextInput
              type="number"
              min={0}
              step={100}
              value={settings.silence_stop_ms}
              onChange={(event) => update("silence_stop_ms", Math.max(0, Number(event.target.value)))}
            />
          </Field>
        )}
        <Field label="Longest recording (seconds)">
          <TextInput
            type="number"
            min={3}
            max={120}
            value={settings.max_recording_secs}
            onChange={(event) => update("max_recording_secs", Math.max(3, Number(event.target.value)))}
          />
        </Field>
        <Field label="Microphone">
          <Select value={settings.input_device} onChange={(event) => update("input_device", event.target.value)}>
            <option value="">System default</option>
            {devices.map((device) => (
              <option key={device} value={device}>
                {device}
              </option>
            ))}
            {settings.input_device !== "" && !devices.includes(settings.input_device) && (
              <option value={settings.input_device}>{settings.input_device} (not connected)</option>
            )}
          </Select>
        </Field>
      </Section>

      <Section title="Overlay">
        <Field
          label="Exchanges remembered"
          hint="How far back the model can see. The chat log shows exactly these, and older ones fade out as they are forgotten."
        >
          <TextInput
            type="number"
            min={1}
            max={8}
            value={settings.max_messages}
            onChange={(event) => update("max_messages", Math.min(8, Math.max(1, Number(event.target.value))))}
          />
        </Field>
        <Field label="Size">
          <Select
            value={String(settings.overlay_scale)}
            onChange={(event) => update("overlay_scale", Number(event.target.value))}
          >
            {[1, 1.25, 1.5, 1.75, 2, 2.5, 3].map((scale) => (
              <option key={scale} value={String(scale)}>
                {scale * 100}%
              </option>
            ))}
            {![1, 1.25, 1.5, 1.75, 2, 2.5, 3].includes(settings.overlay_scale) && (
              <option value={String(settings.overlay_scale)}>{Math.round(settings.overlay_scale * 100)}%</option>
            )}
          </Select>
        </Field>
        <Field
          label="Seconds on screen after an answer"
          hint="Then it fades. The hide-overlay hotkey brings the chat log back and keeps it up until pressed again."
        >
          <TextInput
            type="number"
            min={2}
            max={120}
            value={settings.overlay_linger_secs}
            onChange={(event) => update("overlay_linger_secs", Math.min(120, Math.max(2, Number(event.target.value))))}
          />
        </Field>
      </Section>

      <Section
        title="Appearance"
        hint="Colours of this window and the overlay. The overlay does not follow the Windows theme, because it sits on top of the game."
      >
        <Field label="Theme">
          <Select
            value={settings.theme}
            onChange={(event) => {
              update("theme", themeFrom(event.target.value));
            }}
          >
            {THEMES.map((theme) => {
              return (
                <option key={theme.value} value={theme.value}>
                  {theme.label}
                </option>
              );
            })}
          </Select>
        </Field>
      </Section>
    </div>
  );
}

function AiPanel({ settings, update, info }: { settings: SettingsData; update: Update; info: AppInfo }) {
  return (
    <div className="space-y-4">
      <Section title="Ollama" hint="After changing a model, run setup again to download it.">
        <Field label="Address">
          <TextInput value={settings.ollama_url} onChange={(event) => update("ollama_url", event.target.value)} />
        </Field>
        <Field label="Language model" hint="Smaller models leave more graphics memory for the game.">
          <TextInput value={settings.chat_model} onChange={(event) => update("chat_model", event.target.value)} />
        </Field>
        <Field
          label="Embedding model"
          hint="Changing this needs the knowledge base re-embedded. Save, then run setup again, which does it."
        >
          <TextInput
            value={settings.embedding_model}
            onChange={(event) => update("embedding_model", event.target.value)}
          />
        </Field>
        <label className="flex items-center gap-2.5 text-[13px]">
          <input
            type="checkbox"
            className="h-4 w-4 accent-lime"
            checked={settings.preload_models}
            onChange={(event) => update("preload_models", event.target.checked)}
          />
          Load models when the game starts, so the first answer is fast
        </label>
      </Section>

      <Section title="Speech recognition">
        <Field label="Whisper model" hint="base.en is fast; small.en hears game terms more reliably but is slower.">
          <Select value={settings.whisper_model} onChange={(event) => update("whisper_model", event.target.value)}>
            {["tiny.en", "base.en", "small.en", "medium.en", "tiny", "base", "small", "medium", "large-v3-turbo"].map(
              (model) => (
                <option key={model}>{model}</option>
              ),
            )}
          </Select>
        </Field>
        <Field label="Language" hint='A code such as "en", or "auto". The .en models only understand English.'>
          <TextInput value={settings.language} onChange={(event) => update("language", event.target.value)} />
        </Field>
        <Field label="CPU threads" hint="Fewer threads take less from the game; more transcribe faster.">
          <TextInput
            type="number"
            min={1}
            max={16}
            value={settings.whisper_threads}
            onChange={(event) => update("whisper_threads", Math.max(1, Number(event.target.value)))}
          />
        </Field>
      </Section>

      <Section title="Answers">
        <Field label="Passages given to the model" hint="More passages mean broader answers and slower replies.">
          <TextInput
            type="number"
            min={1}
            max={12}
            value={settings.top_k}
            onChange={(event) => update("top_k", Math.min(12, Math.max(1, Number(event.target.value))))}
          />
        </Field>
        <Field
          label="Game version you are playing"
          hint="Leave empty for the latest. When set, material from later versions is pushed down."
        >
          <TextInput
            placeholder="for example 0.13.0"
            value={settings.game_version}
            onChange={(event) => update("game_version", event.target.value.trim())}
          />
        </Field>
      </Section>

      <Section
        title="Trace"
        hint="A record of how each question was handled: what was heard, what was searched, the full prompt, the model's raw reply and timings. It holds what you said as text, never audio. The copy kept here stays on this computer. If sharing is on (see Privacy), each question is also sent for evaluation, whether or not a copy is kept here."
      >
        <label className="flex items-center gap-2.5 text-[13px]">
          <input
            type="checkbox"
            className="h-4 w-4 accent-lime"
            checked={settings.trace_enabled}
            onChange={(event) => update("trace_enabled", event.target.checked)}
          />
          Keep a trace of every question
        </label>
        <Field label="Days kept">
          <TextInput
            type="number"
            min={1}
            max={90}
            value={settings.trace_days}
            onChange={(event) => update("trace_days", Math.min(90, Math.max(1, Number(event.target.value))))}
          />
        </Field>
        <p className="select-text break-all font-mono text-[11.5px] text-dim">{info.trace_dir}</p>
      </Section>
    </div>
  );
}

function sourceLine(source: AnswerSource): string {
  const version = source.game_version ? `, v${source.game_version}` : "";
  const section = source.section && source.section !== source.title ? ` - ${source.section}` : "";
  return `${source.title}${section} (${source.authority}${version})`;
}

function TryPanel({ info }: { info: AppInfo }) {
  const [question, setQuestion] = useState("");
  const [asking, setAsking] = useState(false);
  const [answer, setAnswer] = useState<{ text: string; sources: AnswerSource[] } | null>(null);
  const [feedback, setFeedback] = useState<Feedback>(null);

  const ask = async () => {
    setAsking(true);
    setFeedback({ kind: "busy", text: "Thinking…" });
    setAnswer(null);
    try {
      setAnswer(await api.ask(question));
      setFeedback(null);
    } catch (error) {
      setFeedback({ kind: "error", text: errorText(error) });
    } finally {
      setAsking(false);
    }
  };

  return (
    <Section
      title="Ask without the microphone"
      hint={
        info.assistant_running
          ? "The answer also appears in the overlay, exactly as a spoken question would."
          : "Uses the same knowledge base and model as the overlay."
      }
    >
      <form
        className="flex gap-2"
        onSubmit={(event) => {
          event.preventDefault();
          void ask();
        }}
      >
        <TextInput
          placeholder={`Ask about ${info.game}`}
          value={question}
          onChange={(event) => setQuestion(event.target.value)}
        />
        <Button variant="primary" type="submit" disabled={asking || question.trim() === ""}>
          Ask
        </Button>
      </form>
      <FeedbackLine feedback={feedback} />
      {answer && (
        <div className="space-y-3">
          <p className="whitespace-pre-wrap text-[13.5px] leading-relaxed text-ink">{answer.text}</p>
          <ol className="space-y-1 border-t border-line pt-3 text-[12px]">
            {answer.sources.map((source) => (
              <li key={source.index} className={source.cited ? "text-ink" : "text-faint"}>
                <span className="mr-2 font-mono text-lime-ink">[{source.index}]</span>
                {sourceLine(source)}
                {source.uri.startsWith("http") && <span className="ml-2 break-all text-dim">{source.uri}</span>}
              </li>
            ))}
          </ol>
          <p className="text-[11.5px] text-dim">Dimmed sources were retrieved but not cited in the answer.</p>
        </div>
      )}
    </Section>
  );
}

export function Settings() {
  const [tab, setTab] = useState<Tab>("Setup");
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [saved, setSaved] = useState<SettingsData | null>(null);
  const [draft, setDraft] = useState<SettingsData | null>(null);
  const [feedback, setFeedback] = useState<Feedback>(null);
  const [consentNotice, setConsentNotice] = useState<string | null>(null);

  useEffect(() => {
    Promise.all([api.appInfo(), api.getSettings()]).then(
      ([loadedInfo, loadedSettings]) => {
        setInfo(loadedInfo);
        setSaved(loadedSettings);
        setDraft(loadedSettings);
        // The window opened in the remembered theme; the saved one decides.
        applyTheme(loadedSettings.theme);
      },
      (error) => setFeedback({ kind: "error", text: errorText(error) }),
    );
  }, []);

  if (info === null || saved === null || draft === null) {
    return (
      <main className="p-8">
        {feedback ? <FeedbackLine feedback={feedback} /> : <p className="text-[13px] text-dim">Loading…</p>}
      </main>
    );
  }

  const update: Update = (key, value) => {
    setDraft({ ...draft, [key]: value });
    setFeedback(null);
  };
  const dirty = JSON.stringify(draft) !== JSON.stringify(saved);
  const save = async () => {
    try {
      await api.saveSettings(draft);
      setSaved(draft);
      applyTheme(draft.theme);
      setFeedback({ kind: "ok", text: "Saved." });
    } catch (error) {
      setFeedback({ kind: "error", text: errorText(error) });
    }
  };
  const editable = tab === "Voice" || tab === "AI";

  // The sharing choice is saved the moment it is made, apart from the rest
  // of the form, so both copies of the settings take the new value and the
  // form does not look edited because of it.
  // A "no" that was saved but came with an error (what was waiting to be
  // sent could not be discarded) still counts as answered; the error comes
  // back as a notice for whoever asked.
  const answerSharing = async (isSharing: boolean): Promise<string | null> => {
    const outcome = await recordSharing(isSharing, api);
    setSaved({ ...saved, share_usage: outcome.share_usage });
    setDraft({ ...draft, share_usage: outcome.share_usage });
    return outcome.notice;
  };

  // Asked before anything else is shown, and again on every launch until
  // it has been answered. Nothing is sent while it is unanswered.
  if (saved.share_usage === null) {
    // The screen closes once the answer is saved, so a notice about it is
    // shown in the window that takes its place.
    const answerConsent = async (isSharing: boolean): Promise<string | null> => {
      const notice = await answerSharing(isSharing);
      setConsentNotice(notice);
      return notice;
    };
    return <ConsentScreen onAnswer={answerConsent} />;
  }

  return (
    <div className="flex h-full">
      <nav className="flex w-48 shrink-0 flex-col border-r border-line bg-panel p-4">
        <p className="font-mono text-[13px] font-semibold tracking-[0.3em] text-lime-ink">SPECTRE</p>
        <p className="mb-6 mt-1 text-[11.5px] text-dim">
          {info.game} · v{info.version}
        </p>
        <ul className="space-y-1">
          {TABS.map((name) => (
            <li key={name}>
              <button
                type="button"
                onClick={() => setTab(name)}
                aria-current={tab === name ? "page" : undefined}
                className={`w-full rounded-md px-3 py-1.5 text-left text-[13px] ${
                  tab === name ? "bg-raised font-medium text-ink" : "text-dim hover:text-ink"
                }`}
              >
                {name}
              </button>
            </li>
          ))}
        </ul>
        <p className="mt-auto text-[11px] leading-relaxed text-faint">
          {info.assistant_running ? "The overlay is running." : "Settings only. The overlay starts with the game."}
        </p>
      </nav>

      <div className="flex min-w-0 flex-1 flex-col">
        <main className="flex-1 overflow-y-auto p-6">
          <div className="mx-auto max-w-2xl">
            {consentNotice !== null && (
              <div className="mb-4 flex items-start gap-3 rounded-xl border border-line bg-panel p-4">
                <p role="alert" className="flex-1 text-[12px] leading-relaxed text-warn">
                  {savedNoNotice(consentNotice)}
                </p>
                <Button onClick={() => setConsentNotice(null)}>Dismiss</Button>
              </div>
            )}
            {tab === "Setup" && <SetupPanel settings={saved} info={info} />}
            {tab === "Voice" && <VoicePanel settings={draft} update={update} />}
            {tab === "AI" && <AiPanel settings={draft} update={update} info={info} />}
            {tab === "Knowledge" && <KnowledgePanel info={info} />}
            {tab === "Privacy" && <PrivacyPanel isSharing={saved.share_usage} onChange={answerSharing} />}
            {tab === "Try it" && <TryPanel info={info} />}
          </div>
        </main>
        {editable && (
          <footer className="flex items-center justify-end gap-3 border-t border-line bg-panel px-6 py-3">
            <FeedbackLine feedback={feedback} />
            <Button onClick={() => setDraft(saved)} disabled={!dirty}>
              Discard changes
            </Button>
            <Button variant="primary" onClick={save} disabled={!dirty}>
              Save
            </Button>
          </footer>
        )}
      </div>
    </div>
  );
}
