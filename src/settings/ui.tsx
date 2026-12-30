// Small shared controls for the settings window.

import type { ButtonHTMLAttributes, InputHTMLAttributes, ReactNode, SelectHTMLAttributes } from "react";

const control =
  "w-full rounded-md border border-line bg-void px-2.5 py-1.5 text-[13px] text-ink outline-none " +
  "placeholder:text-faint focus:border-spectral/60 disabled:opacity-50";

export function Section({ title, hint, children }: { title: string; hint?: string; children: ReactNode }) {
  return (
    <section className="rounded-xl border border-line bg-panel p-5">
      <h2 className="text-[13px] font-semibold tracking-wide text-ink">{title}</h2>
      {hint && <p className="mt-1 text-[12px] leading-relaxed text-dim">{hint}</p>}
      <div className="mt-4 space-y-4">{children}</div>
    </section>
  );
}

export function Field({ label, hint, children }: { label: string; hint?: string; children: ReactNode }) {
  return (
    <label className="block">
      <span className="mb-1 block text-[12px] font-medium text-ink/90">{label}</span>
      {children}
      {hint && <span className="mt-1 block text-[11.5px] leading-relaxed text-dim">{hint}</span>}
    </label>
  );
}

export function TextInput(props: InputHTMLAttributes<HTMLInputElement>) {
  return <input {...props} className={`${control} ${props.className ?? ""}`} />;
}

export function Select(props: SelectHTMLAttributes<HTMLSelectElement>) {
  return <select {...props} className={`${control} ${props.className ?? ""}`} />;
}

export function Button({
  variant = "secondary",
  ...props
}: ButtonHTMLAttributes<HTMLButtonElement> & { variant?: "primary" | "secondary" | "danger" }) {
  const styles = {
    primary: "border-spectral/70 bg-spectral text-void hover:bg-[#a4ffe3]",
    secondary: "border-line bg-raised text-ink hover:border-spectral/50",
    danger: "border-danger/60 bg-transparent text-danger hover:bg-danger/10",
  }[variant];
  return (
    <button
      type="button"
      {...props}
      className={`rounded-md border px-3 py-1.5 text-[12.5px] font-medium transition-colors disabled:cursor-not-allowed disabled:opacity-50 ${styles} ${props.className ?? ""}`}
    />
  );
}

/** Outcome of the last action in a panel: what happened, or what went wrong. */
export type Feedback = { kind: "ok" | "error" | "busy"; text: string } | null;

export function FeedbackLine({ feedback }: { feedback: Feedback }) {
  if (!feedback) return null;
  const color = { ok: "text-spectral", error: "text-danger", busy: "text-dim" }[feedback.kind];
  return (
    <p role={feedback.kind === "error" ? "alert" : "status"} className={`text-[12px] leading-relaxed ${color}`}>
      {feedback.text}
    </p>
  );
}
