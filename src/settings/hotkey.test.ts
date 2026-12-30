import { describe, expect, it } from "vitest";
import { acceleratorFor, type KeyPress } from "./hotkey";

function press(code: string, key: string, modifiers: Partial<KeyPress> = {}): KeyPress {
  return { code, key, ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, ...modifiers };
}

describe("acceleratorFor", () => {
  it("names plain keys", () => {
    expect(acceleratorFor(press("F9", "F9"))).toBe("F9");
    expect(acceleratorFor(press("KeyK", "k"))).toBe("K");
    expect(acceleratorFor(press("Backquote", "`"))).toBe("`");
  });

  it("orders modifiers consistently", () => {
    expect(acceleratorFor(press("Space", " ", { shiftKey: true, ctrlKey: true }))).toBe("Ctrl+Shift+Space");
    expect(acceleratorFor(press("Digit1", "!", { altKey: true, shiftKey: true }))).toBe("Alt+Shift+1");
  });

  it("waits while only modifiers are held", () => {
    expect(acceleratorFor(press("ControlLeft", "Control", { ctrlKey: true }))).toBeNull();
  });

  it("rejects keys that cannot be shortcuts", () => {
    expect(acceleratorFor(press("AudioVolumeUp", "AudioVolumeUp"))).toBeNull();
  });
});
