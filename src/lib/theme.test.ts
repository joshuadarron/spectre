import { describe, expect, it } from "vitest";
import { themeFrom } from "./theme";

describe("themeFrom", () => {
  it("keeps a known theme", () => {
    expect(themeFrom("light")).toBe("light");
    expect(themeFrom("dark")).toBe("dark");
  });

  it("falls back to dark for anything else", () => {
    expect(themeFrom(null)).toBe("dark");
    expect(themeFrom("system")).toBe("dark");
    expect(themeFrom(1)).toBe("dark");
  });
});
