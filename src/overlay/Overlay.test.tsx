import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import tauriConfig from "../../src-tauri/tauri.conf.json?raw";
import { AnswerText } from "./Overlay";

describe("AnswerText", () => {
  it("draws no image, whatever the answer's Markdown asks for", () => {
    const answer = [
      "Hide in a **closet** [1]. ![x](http://example.test/a.png?q=what+the+player+asked)",
      "",
      "![later][ref]",
      "",
      '<img src="http://example.test/b.png">',
      "",
      "[ref]: https://example.test/c.png",
    ].join("\n");
    const html = renderToStaticMarkup(<AnswerText text={answer} />);
    expect(html).not.toContain("<img");
    expect(html).not.toContain("a.png");
    expect(html).not.toContain("c.png");
    // The rest of the answer is still there.
    expect(html).toContain("<strong");
    expect(html).toContain("closet");
  });
});

describe("the content security policy", () => {
  const csp = (JSON.parse(tauriConfig) as { app: { security: { csp: Record<string, string> } } }).app.security.csp;

  it("lets images come only from the app itself", () => {
    expect(csp["img-src"]).toBe("'self'");
    expect(csp["default-src"]).toBe("'self'");
  });

  it("names no remote host anywhere", () => {
    const sources = Object.values(csp).join(" ").split(/\s+/);
    const allowed = ["'self'", "'none'", "'unsafe-inline'", "ipc:", "http://ipc.localhost"];
    expect(sources.filter((source) => !allowed.includes(source))).toEqual([]);
  });
});
