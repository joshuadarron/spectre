// The sharing question, asked once before anything else, and the Privacy
// section where the answer can be changed afterwards.

import { useEffect, useState, type ReactNode } from "react";
import { api, errorText, type PrivacyInfo } from "../lib/api";
import { savedNoNotice } from "./sharing";
import { Button, FeedbackLine, Section, type Feedback } from "./ui";

/** Where the privacy policy is published, shown so it can be read before opening. */
export const PRIVACY_URL = "https://joshuadarron.github.io/spectre/privacy.html";

/** What is sent when the player shares, one line each. */
export const SHARED_ITEMS: readonly string[] = [
  "Each question: what you said as text, what was searched for, the passages that were found, the full prompt, the answer, timings and errors.",
  "How the app is used: starting and stopping, setup steps, which settings you change (not what you change them to), and what kind of sources you add (not their addresses or names).",
  "Details of this computer: operating system, processor, graphics card, memory, screen and overlay size, and the app version.",
  "A random install id, so your questions can be told apart from other people's. It is not made from anything about you or this computer.",
];

/**
 * Saves an answer to the sharing question. Resolves with a notice when the
 * answer was saved but something went wrong afterwards, with null when
 * nothing did, and rejects when the answer was not saved.
 */
type Answer = (isSharing: boolean) => Promise<string | null>;

/**
 * A button that opens the privacy policy in the browser.
 *
 * @param onError - Called with what went wrong when the page cannot be opened.
 * @returns The button, with the address beside it so it can be read first.
 */
function PolicyLink({ onError }: { onError: (text: string) => void }) {
  const open = async (): Promise<void> => {
    try {
      await api.openPrivacyPolicy();
    } catch (error) {
      onError(errorText(error));
    }
  };
  return (
    <div className="flex flex-wrap items-center gap-3">
      <Button
        onClick={() => {
          void open();
        }}
      >
        Read the privacy policy
      </Button>
      <span className="select-text break-all font-mono text-[11.5px] text-dim">{PRIVACY_URL}</span>
    </div>
  );
}

/**
 * One titled paragraph of the consent screen.
 *
 * @param title - What the paragraph is about.
 * @param children - The paragraph itself.
 * @returns The titled block.
 */
function Part({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div>
      <h2 className="text-[12px] font-semibold uppercase tracking-wider text-lime-ink">{title}</h2>
      <div className="mt-1.5 text-[13px] leading-relaxed text-ink">{children}</div>
    </div>
  );
}

/**
 * The first-run question: share usage and questions with the developer, or not.
 * Shown in place of the settings window until it is answered. Nothing is sent
 * before a yes, and the app works the same after a no.
 *
 * @param onAnswer - Saves the answer; rejects when it could not be saved. A
 * saved answer closes this screen, so any notice about it is the caller's to show.
 * @returns The consent screen.
 */
export function ConsentScreen({ onAnswer }: { onAnswer: Answer }) {
  const [isSaving, setIsSaving] = useState(false);
  const [feedback, setFeedback] = useState<Feedback>(null);

  const answer = async (isSharing: boolean): Promise<void> => {
    setIsSaving(true);
    try {
      await onAnswer(isSharing);
    } catch (error) {
      setFeedback({ kind: "error", text: errorText(error) });
      setIsSaving(false);
    }
  };

  return (
    <main className="h-full overflow-y-auto bg-void">
      <div className="mx-auto max-w-xl px-6 py-10">
        <p className="font-mono text-[13px] font-semibold tracking-[0.3em] text-lime-ink">SPECTRE</p>
        <h1 className="mt-4 text-[20px] font-semibold text-ink">Help improve SPECTRE?</h1>
        <p className="mt-2 text-[13px] leading-relaxed text-dim">
          SPECTRE is an experiment in game coaching. It only gets better by seeing how it is used and how its answers
          turn out. You can share that with the developer or keep it to yourself. SPECTRE works the same either way.
        </p>

        <div className="mt-6 space-y-5 rounded-xl border border-line bg-panel p-5">
          <Part title="What is sent if you share">
            <ul className="list-disc space-y-1.5 pl-5">
              {SHARED_ITEMS.map((item) => {
                return <li key={item}>{item}</li>;
              })}
            </ul>
          </Part>
          <Part title="What is never sent">
            Audio. Recordings of your voice never leave this computer, only the text SPECTRE heard. The speech and
            language models still run here.
          </Part>
          <Part title="Where it goes">
            Usage goes to PostHog, an analytics service. Each question also goes to an evaluation system hosted on
            RocketRide, where answers are graded and reviewed by the developer.
          </Part>
          <Part title="Why">To find where the assistant gets things wrong and make it better.</Part>
          <Part title="Changing your mind">
            You can turn sharing on or off at any time in Settings, under Privacy. Turning it off stops sending at once.
          </Part>
          <PolicyLink
            onError={(text) => {
              setFeedback({ kind: "error", text });
            }}
          />
        </div>

        <div className="mt-6 grid grid-cols-2 gap-3">
          <Button
            className="py-2.5"
            disabled={isSaving}
            onClick={() => {
              void answer(true);
            }}
          >
            Share and continue
          </Button>
          <Button
            className="py-2.5"
            disabled={isSaving}
            onClick={() => {
              void answer(false);
            }}
          >
            Don't share
          </Button>
        </div>
        <div className="mt-3">
          <FeedbackLine feedback={feedback} />
        </div>
      </div>
    </main>
  );
}

/**
 * The Privacy section of settings: the sharing switch, this install's id and
 * the privacy policy. The switch takes effect when it is flipped, not on Save.
 *
 * @param isSharing - The saved answer to the sharing question.
 * @param onChange - Saves a new answer; rejects when it could not be saved.
 * @returns The Privacy panel.
 */
export function PrivacyPanel({ isSharing, onChange }: { isSharing: boolean; onChange: Answer }) {
  const [info, setInfo] = useState<PrivacyInfo | null>(null);
  const [feedback, setFeedback] = useState<Feedback>(null);
  const [idFeedback, setIdFeedback] = useState<Feedback>(null);

  useEffect(() => {
    api.privacyInfo().then(setInfo, (error) => {
      setFeedback({ kind: "error", text: errorText(error) });
    });
  }, []);

  const change = async (next: boolean): Promise<void> => {
    let notice: string | null;
    try {
      notice = await onChange(next);
    } catch (error) {
      setFeedback({ kind: "error", text: errorText(error) });
      return;
    }
    if (notice !== null) {
      // Saved, but not everything that goes with it worked: do not claim
      // that what was waiting has been discarded.
      setFeedback({ kind: "error", text: savedNoNotice(notice) });
      return;
    }
    if (next) {
      setFeedback({ kind: "ok", text: "Sharing is on." });
      return;
    }
    setFeedback({ kind: "ok", text: "Sharing is off. Anything that was waiting to be sent has been discarded." });
  };

  const copyId = async (): Promise<void> => {
    if (info === null) {
      return;
    }
    try {
      await navigator.clipboard.writeText(info.install_id);
      setIdFeedback({ kind: "ok", text: "Copied." });
    } catch {
      // The id is selectable, so it can still be copied by hand.
      setIdFeedback({ kind: "error", text: "Could not copy. Select the id and copy it by hand." });
    }
  };

  const hasId = info !== null && info.install_id !== "";
  const isUnableToSend = info !== null && !info.can_send;

  return (
    <div className="space-y-4">
      <Section
        title="Sharing"
        hint="SPECTRE is an experiment in game coaching, and sharing is how it gets better. Usage goes to PostHog. Each question goes to an evaluation system hosted on RocketRide, where answers are graded and reviewed by the developer. Audio is never sent, only the text SPECTRE heard."
      >
        <label className="flex items-center gap-2.5 text-[13px]">
          <input
            type="checkbox"
            className="h-4 w-4 accent-lime"
            checked={isSharing}
            onChange={(event) => {
              void change(event.target.checked);
            }}
          />
          Share usage and my questions with the developer
        </label>
        <ul className="list-disc space-y-1 pl-5 text-[12px] leading-relaxed text-dim">
          {SHARED_ITEMS.map((item) => {
            return <li key={item}>{item}</li>;
          })}
        </ul>
        <p className="text-[12px] leading-relaxed text-dim">
          Turning this off stops sending at once and discards anything that was waiting to be sent. What was already
          sent stays where it went.
        </p>
        {isUnableToSend && (
          <p className="text-[12px] leading-relaxed text-warn">
            This build was made without reporting keys, so it sends nothing whichever way this is set.
          </p>
        )}
        <FeedbackLine feedback={feedback} />
      </Section>

      <Section
        title="Install id"
        hint="A random id made when SPECTRE was first run. It is how your questions are told apart from other people's, and what to quote if you ask for your data. It is not made from anything about you or this computer."
      >
        <div className="flex flex-wrap items-center gap-3">
          <code className="select-text break-all rounded-md border border-line bg-void px-2.5 py-1.5 font-mono text-[12.5px] text-ink">
            {hasId && info.install_id}
            {!hasId && "Not available"}
          </code>
          <Button
            disabled={!hasId}
            onClick={() => {
              void copyId();
            }}
          >
            Copy
          </Button>
        </div>
        <FeedbackLine feedback={idFeedback} />
      </Section>

      <Section title="Privacy policy" hint="What is collected, where it is kept and how to have it removed.">
        <PolicyLink
          onError={(text) => {
            setFeedback({ kind: "error", text });
          }}
        />
      </Section>
    </div>
  );
}
