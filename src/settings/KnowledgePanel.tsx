import { open } from "@tauri-apps/plugin-dialog";
import { useCallback, useEffect, useMemo, useState } from "react";
import {
  api,
  describeIngested,
  describeSync,
  errorText,
  type AddOptions,
  type AppInfo,
  type Authority,
  type KbStats,
  type SourceRow,
} from "../lib/api";
import { useProgress } from "./Settings";
import { Button, Field, FeedbackLine, Section, Select, TextInput, type Feedback } from "./ui";

const AUTHORITIES: { value: Authority; label: string }[] = [
  { value: "official", label: "Official (the developer)" },
  { value: "wiki", label: "Wiki" },
  { value: "community", label: "Community testing or theory" },
  { value: "user", label: "My own notes" },
];

const DOCUMENT_EXTENSIONS = ["pdf", "docx", "md", "markdown", "txt", "csv", "tsv", "xlsx", "xls", "ods", "html", "htm", "srt", "vtt"];

/** How each authority is coloured in the source list. */
const AUTHORITY_STYLE: Record<Authority, string> = {
  official: "text-purple-ink",
  wiki: "text-dim",
  community: "text-warn",
  user: "text-dim",
};

/** Rows shown at once; the list is filtered rather than paged. */
const VISIBLE_ROWS = 200;

interface Draft {
  target: string;
  title: string;
  authority: "" | Authority;
  category: string;
  gameVersion: string;
  url: string;
}

const EMPTY_DRAFT: Draft = { target: "", title: "", authority: "", category: "", gameVersion: "", url: "" };

function optionsFrom(draft: Draft): AddOptions {
  const options: AddOptions = {};
  if (draft.title.trim()) options.title = draft.title.trim();
  if (draft.authority) options.authority = draft.authority;
  if (draft.category) options.category = draft.category;
  if (draft.gameVersion.trim()) options.game_version = draft.gameVersion.trim();
  if (draft.url.trim()) options.url = draft.url.trim();
  return options;
}

function SourceTable({
  sources,
  busy,
  onUpdate,
  onRemove,
}: {
  sources: SourceRow[];
  busy: boolean;
  onUpdate: (source: SourceRow) => void;
  onRemove: (source: SourceRow) => void;
}) {
  // Removal is a two-step click on the same row instead of a dialog.
  const [confirming, setConfirming] = useState<number | null>(null);
  return (
    <div className="max-h-[420px] overflow-y-auto rounded-md border border-line">
      <table className="w-full table-fixed text-left text-[12px]">
        <thead className="sticky top-0 bg-raised text-[11px] uppercase tracking-wider text-dim">
          <tr>
            <th className="w-[44%] px-3 py-2 font-medium">Source</th>
            <th className="w-[13%] px-2 py-2 font-medium">Type</th>
            <th className="w-[13%] px-2 py-2 font-medium">Authority</th>
            <th className="w-[10%] px-2 py-2 font-medium">Version</th>
            <th className="w-[20%] px-2 py-2 font-medium" />
          </tr>
        </thead>
        <tbody>
          {sources.map((source) => (
            <tr key={source.id} className="border-t border-line/70">
              <td className="px-3 py-1.5">
                <p className="truncate text-ink" title={source.title}>
                  {source.title}
                </p>
                <p className="truncate text-[11px] text-faint" title={source.uri}>
                  {source.uri}
                </p>
              </td>
              <td className="px-2 py-1.5 text-dim">{source.kind.replace("_", " ")}</td>
              <td className={`px-2 py-1.5 ${AUTHORITY_STYLE[source.authority]}`}>
                {source.authority}
              </td>
              <td className="px-2 py-1.5 font-mono text-[11px] text-dim">{source.game_version ?? ""}</td>
              <td className="px-2 py-1.5 text-right">
                {confirming === source.id ? (
                  <span className="space-x-1.5">
                    <Button
                      variant="danger"
                      className="!px-2 !py-0.5 !text-[11px]"
                      onClick={() => {
                        setConfirming(null);
                        onRemove(source);
                      }}
                    >
                      Remove
                    </Button>
                    <Button className="!px-2 !py-0.5 !text-[11px]" onClick={() => setConfirming(null)}>
                      Keep
                    </Button>
                  </span>
                ) : (
                  <span className="space-x-1.5">
                    {source.kind !== "note" && source.kind !== "steam_news" && (
                      <Button className="!px-2 !py-0.5 !text-[11px]" disabled={busy} onClick={() => onUpdate(source)}>
                        Update
                      </Button>
                    )}
                    <Button className="!px-2 !py-0.5 !text-[11px]" disabled={busy} onClick={() => setConfirming(source.id)}>
                      Remove…
                    </Button>
                  </span>
                )}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export function KnowledgePanel({ info }: { info: AppInfo }) {
  const [sources, setSources] = useState<SourceRow[]>([]);
  const [stats, setStats] = useState<KbStats | null>(null);
  const [filter, setFilter] = useState("");
  const [draft, setDraft] = useState<Draft>(EMPTY_DRAFT);
  const [note, setNote] = useState("");
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<Feedback>(null);
  const progress = useProgress();

  const refresh = useCallback(async () => {
    try {
      const [list, kbStats] = await Promise.all([api.listSources(), api.kbStats()]);
      setSources(list);
      setStats(kbStats);
    } catch (error) {
      setFeedback({ kind: "error", text: errorText(error) });
    }
  }, []);
  useEffect(() => void refresh(), [refresh]);

  /** Runs one knowledge-base job with shared busy and feedback handling. */
  const run = async (starting: string, job: () => Promise<string>) => {
    setBusy(true);
    setFeedback({ kind: "busy", text: starting });
    try {
      setFeedback({ kind: "ok", text: await job() });
    } catch (error) {
      setFeedback({ kind: "error", text: errorText(error) });
    } finally {
      setBusy(false);
      await refresh();
    }
  };

  const sync = () =>
    run("Syncing the wiki and official patch notes…", async () => {
      const report = await api.syncSources();
      if (report.failed.length > 0) {
        const reasons = report.failed.map(([title, reason]) => `${title}: ${reason}`).join(" ");
        throw new Error(`${describeSync(report)} ${reasons}`);
      }
      return describeSync(report);
    });

  const addSource = () =>
    run("Reading the source…", async () => {
      const added = await api.addSource(draft.target, optionsFrom(draft));
      setDraft(EMPTY_DRAFT);
      return `${added.title}: ${describeIngested(added)}`;
    });

  const addNote = () =>
    run("Saving the note…", async () => {
      const added = await api.addNote(note, optionsFrom({ ...draft, target: "", url: "" }));
      setNote("");
      return `Note: ${describeIngested(added)}`;
    });

  const browse = async () => {
    const picked = await open({ multiple: false, filters: [{ name: "Documents", extensions: DOCUMENT_EXTENSIONS }] });
    if (typeof picked === "string") setDraft((current) => ({ ...current, target: picked }));
  };

  const visible = useMemo(() => {
    const needle = filter.trim().toLowerCase();
    const matching =
      needle === ""
        ? sources
        : sources.filter((source) =>
            `${source.title} ${source.uri} ${source.kind} ${source.authority} ${source.category ?? ""}`
              .toLowerCase()
              .includes(needle),
          );
    return { rows: matching.slice(0, VISIBLE_ROWS), total: matching.length };
  }, [sources, filter]);

  const isFile = draft.target !== "" && !/^https?:\/\//i.test(draft.target);
  const set = <K extends keyof Draft>(key: K, value: Draft[K]) => setDraft((current) => ({ ...current, [key]: value }));

  return (
    <div className="space-y-4">
      <Section
        title={`${info.game} knowledge base`}
        hint="Answers are written from these sources and cite them. Syncing re-reads only what changed."
      >
        <div className="flex items-center gap-3">
          <Button variant="primary" onClick={sync} disabled={busy}>
            Sync wiki and patch notes
          </Button>
          {stats && (
            <span className="text-[12px] text-dim">
              {stats.sources} sources · {stats.chunks} passages · {stats.facts} table entries
            </span>
          )}
        </div>
        {busy && progress && <p className="truncate font-mono text-[11.5px] text-dim">{progress}</p>}
        <FeedbackLine feedback={feedback} />
      </Section>

      <Section
        title="Add a source"
        hint="A web page, a YouTube video (its captions are imported), or a file: PDF, Word, Markdown, text, CSV or a spreadsheet."
      >
        <Field label="Web address or file">
          <div className="flex gap-2">
            <TextInput
              placeholder="https://… or a file path"
              value={draft.target}
              onChange={(event) => set("target", event.target.value)}
            />
            <Button onClick={() => void browse()}>Browse…</Button>
          </div>
        </Field>
        <div className="grid grid-cols-2 gap-4">
          <Field label="Authority" hint="Community sources are presented as findings, not fact.">
            <Select value={draft.authority} onChange={(event) => set("authority", event.target.value as Draft["authority"])}>
              <option value="">Decide automatically</option>
              {AUTHORITIES.map((authority) => (
                <option key={authority.value} value={authority.value}>
                  {authority.label}
                </option>
              ))}
            </Select>
          </Field>
          <Field label="Category">
            <Select value={draft.category} onChange={(event) => set("category", event.target.value)}>
              <option value="">Decide automatically</option>
              {info.categories.map((category) => (
                <option key={category.id} value={category.id}>
                  {category.name}
                </option>
              ))}
            </Select>
          </Field>
          <Field label="Title (optional)">
            <TextInput value={draft.title} onChange={(event) => set("title", event.target.value)} />
          </Field>
          <Field label="Game version it applies to (optional)">
            <TextInput placeholder="for example 0.13.0" value={draft.gameVersion} onChange={(event) => set("gameVersion", event.target.value)} />
          </Field>
        </div>
        {isFile && (
          <Field label="Original address (optional)" hint="For a saved transcript or page: where it came from, so citations point there.">
            <TextInput placeholder="https://…" value={draft.url} onChange={(event) => set("url", event.target.value)} />
          </Field>
        )}
        <Button variant="primary" onClick={addSource} disabled={busy || draft.target.trim() === ""}>
          Add source
        </Button>

        <Field label="Or write a note" hint="Uses the category and game version above. Notes are cited as your own.">
          <textarea
            rows={3}
            value={note}
            onChange={(event) => setNote(event.target.value)}
            className="w-full rounded-md border border-line bg-void px-2.5 py-1.5 text-[13px] text-ink outline-none placeholder:text-faint focus:border-lime-ink"
            placeholder="Something you tested or want remembered"
          />
        </Field>
        <Button onClick={addNote} disabled={busy || note.trim() === ""}>
          Save note
        </Button>
      </Section>

      <Section title="Sources">
        <TextInput placeholder="Filter by title, address, type or authority" value={filter} onChange={(event) => setFilter(event.target.value)} />
        {sources.length === 0 ? (
          <p className="text-[12.5px] text-dim">Nothing imported yet. Sync the wiki and patch notes to begin.</p>
        ) : visible.total === 0 ? (
          <p className="text-[12.5px] text-dim">No source matches that filter.</p>
        ) : (
          <>
            <SourceTable
              sources={visible.rows}
              busy={busy}
              onUpdate={(source) =>
                run(`Updating ${source.title}…`, async () => `${source.title}: ${describeIngested(await api.updateSource(source.id))}`)
              }
              onRemove={(source) =>
                run(`Removing ${source.title}…`, async () => {
                  await api.removeSource(source.id);
                  return `Removed ${source.title}.`;
                })
              }
            />
            {visible.total > visible.rows.length && (
              <p className="text-[11.5px] text-dim">
                Showing {visible.rows.length} of {visible.total}. Filter to narrow the list.
              </p>
            )}
          </>
        )}
      </Section>
    </div>
  );
}
