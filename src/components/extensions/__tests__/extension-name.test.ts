import { describe, expect, it } from "vitest";
import { extensionDisplayName, hookEventName } from "../extension-name";

describe("extensionDisplayName", () => {
  it("leaves plugin-length names unchanged", () => {
    expect(extensionDisplayName("plugin", "cursor")).toBe("cursor");
    expect(extensionDisplayName("skill", "accessibility-kanban")).toBe(
      "accessibility-kanban",
    );
  });

  it("shortens event:matcher:command hooks and strips path tokens", () => {
    expect(
      extensionDisplayName(
        "hook",
        "Stop:*:/usr/bin/afplay /System/Library/Sounds/Glass.aiff",
      ),
    ).toBe("afplay Glass.aiff");
  });

  it("strips Windows drive and UNC paths from hook command tokens", () => {
    expect(
      extensionDisplayName(
        "hook",
        String.raw`Stop:*:C:\Users\me\.claude\hooks\notify.exe C:/Sounds/Glass.wav \\srv\share\done.wav`,
      ),
    ).toBe("notify.exe Glass.wav done.wav");
  });

  it("returns a bare hook one-liner unchanged (truncation is CSS)", () => {
    const raw =
      "if [ -f copilot-hook.sh ] && [ -x copilot-hook.sh ]; then sh copilot-hook.sh; fi";
    expect(extensionDisplayName("hook", raw)).toBe(raw);
  });

  it("returns a blob hook name unchanged", () => {
    const raw = `gBDXELA${"A".repeat(200)}`;
    expect(extensionDisplayName("hook", raw)).toBe(raw);
  });
});

describe("hookEventName", () => {
  it("reads the event from an event:matcher:command name", () => {
    expect(
      hookEventName("Stop:*:/usr/bin/afplay /System/Library/Sounds/Glass.aiff"),
    ).toBe("Stop");
  });

  it("has no event for a bare one-liner or blob name", () => {
    expect(
      hookEventName("if [ -f copilot-hook.sh ]; then sh copilot-hook.sh; fi"),
    ).toBeNull();
    expect(hookEventName(`gBDXELA${"A".repeat(200)}`)).toBeNull();
  });
});
