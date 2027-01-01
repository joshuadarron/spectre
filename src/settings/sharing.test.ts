import { describe, expect, it } from "vitest";
import type { Settings } from "../lib/api";
import { recordSharing, savedNoNotice } from "./sharing";

function stored(share_usage: boolean | null): Settings {
  return { share_usage } as Settings;
}

describe("recordSharing", () => {
  it("returns the stored answer when it was saved cleanly", async () => {
    const outcome = await recordSharing(true, {
      setSharing: async (isSharing) => stored(isSharing),
      getSettings: async () => stored(null),
    });
    expect(outcome).toEqual({ share_usage: true, notice: null });
  });

  it("accepts a no that was saved although the queue could not be cleared", async () => {
    const outcome = await recordSharing(false, {
      setSharing: async () => {
        throw "the outbox would not open";
      },
      getSettings: async () => stored(false),
    });
    expect(outcome).toEqual({ share_usage: false, notice: "the outbox would not open" });
    expect(savedNoNotice(outcome.notice ?? "")).toContain("the outbox would not open");
  });

  it("rejects a no that was not saved", async () => {
    const answer = recordSharing(false, {
      setSharing: async () => {
        throw "the settings file is read-only";
      },
      getSettings: async () => stored(null),
    });
    await expect(answer).rejects.toBe("the settings file is read-only");
  });

  it("rejects a no when the stored answer cannot be read back", async () => {
    const answer = recordSharing(false, {
      setSharing: async () => {
        throw "the outbox would not open";
      },
      getSettings: async () => {
        throw "no settings";
      },
    });
    await expect(answer).rejects.toBe("the outbox would not open");
  });

  it("rejects a yes that failed, whatever is stored", async () => {
    const answer = recordSharing(true, {
      setSharing: async () => {
        throw "the settings file is read-only";
      },
      getSettings: async () => stored(false),
    });
    await expect(answer).rejects.toBe("the settings file is read-only");
  });
});
