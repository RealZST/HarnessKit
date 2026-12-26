// @vitest-environment node
import { describe, expect, it } from "vitest";
import websiteOverviewLive from "../../../website/src/components/landing/OverviewLive.tsx?raw";
import websiteMascot from "../../../website/src/components/shared/Mascot.tsx?raw";
import websiteAgentCard from "../../../website/src/data/agent-card.ts?raw";
import websiteReferenceEn from "../../../website/src/data/agent-reference.ts?raw";
import websiteReferenceZh from "../../../website/src/data/agent-reference-zh.ts?raw";
import websiteAgentsSource from "../../../website/src/data/agents.ts?raw";
import appOnboarding from "../../components/onboarding/onboarding.tsx?raw";
import appAgentCard from "../../components/shared/agent-card.tsx?raw";
import appMascotMap from "../../components/shared/agent-mascot/agent-mascot.tsx?raw";
import zcodeIconUrl from "../../components/shared/agent-mascot/zcode-icon.png?url";
import appZcodeMascot from "../../components/shared/agent-mascot/zcode-mascot.tsx?raw";
import appTypes from "../types.ts?raw";

const appAgentOrder = (() => {
  const block = appTypes.match(/export const AGENT_ORDER = \[([\s\S]*?)\]/);
  if (!block) throw new Error("AGENT_ORDER not found in src/lib/types.ts");
  return [...block[1].matchAll(/"([^"]+)"/g)].map((m) => m[1]);
})();

const appDisplayNames = (() => {
  const block = appTypes.match(
    /const AGENT_DISPLAY_NAMES[^=]*=\s*\{([\s\S]*?)\n\};/,
  );
  if (!block)
    throw new Error("AGENT_DISPLAY_NAMES not found in src/lib/types.ts");
  return Object.fromEntries(
    [...block[1].matchAll(/"?([\w-]+)"?:\s*"([^"]+)"/g)].map((m) => [
      m[1],
      m[2],
    ]),
  );
})();

const extensionKinds = (() => {
  const block = websiteAgentsSource.match(
    /export const EXTENSION_KINDS = \[([\s\S]*?)\] as const/,
  );
  if (!block) throw new Error("EXTENSION_KINDS not found in website agents.ts");
  return [...block[1].matchAll(/"([^"]+)"/g)].map((m) => m[1]);
})();

const websiteAgents = [
  ...websiteAgentsSource.matchAll(
    /\{ id: "([\w-]+)", name: "([^"]+)", supports: ([^}]+) \}/g,
  ),
].map((m) => {
  const supports =
    m[3].trim() === "ALL"
      ? extensionKinds
      : [...m[3].matchAll(/"([^"]+)"/g)].map((x) => x[1]);
  return { id: m[1], name: m[2], supports };
});

function parseClickDurations(
  source: string,
  declaration: RegExp,
  what: string,
): Record<string, number> {
  const block = source.match(declaration);
  if (!block) throw new Error(`CLICK_DURATIONS not found in ${what}`);
  return Object.fromEntries(
    [...block[1].matchAll(/"?([\w-]+)"?:\s*(\d+),/g)].map((m) => [
      m[1],
      Number(m[2]),
    ]),
  );
}

function parseScatter(
  source: string,
  what: string,
): Record<string, { x: number; y: number; r: number }> {
  const block = source.match(
    /const SCATTER(?:_POSITIONS)?[^=]*=\s*\{([\s\S]*?)\n\};/,
  );
  if (!block) throw new Error(`SCATTER not found in ${what}`);
  return Object.fromEntries(
    [
      ...block[1].matchAll(
        /([\w-]+):\s*\{\s*x:\s*(-?\d+),\s*y:\s*(-?\d+),\s*r:\s*(-?\d+)\s*\}/g,
      ),
    ].map((m) => [m[1], { x: Number(m[2]), y: Number(m[3]), r: Number(m[4]) }]),
  );
}

describe("App ↔ website agent data sync (ZCode drift guard)", () => {
  it("keeps AGENT_ORDER and website AGENTS ids/names in step (19 agents, zcode last)", () => {
    expect(appAgentOrder).toHaveLength(19);
    expect(appAgentOrder[appAgentOrder.length - 1]).toBe("zcode");
    expect(websiteAgents.map((a) => a.id)).toEqual(appAgentOrder);
    for (const agent of websiteAgents) {
      // Website names are the full display names, which may differ from the
      // App's short card labels; both must agree on the ZCode id/label.
      expect(agent.name.trim()).not.toBe("");
    }
    expect(appDisplayNames.zcode).toBe("ZCode");
    expect(websiteAgents.find((a) => a.id === "zcode")?.name).toBe("ZCode");
    expect(websiteAgents.find((a) => a.id === "zcode")?.supports).toEqual([
      "skill",
      "mcp",
      "plugin",
      "hook",
      "cli",
    ]);
  });

  it("keeps click durations and default identical (zcode = 750ms)", () => {
    const appDurations = parseClickDurations(
      appAgentCard,
      /const CLICK_DURATIONS[^=]*=\s*\{([\s\S]*?)\n\};/,
      "app agent-card",
    );
    const webDurations = parseClickDurations(
      websiteAgentCard,
      /export const CLICK_DURATIONS[^=]*=\s*\{([\s\S]*?)\n\};/,
      "website agent-card",
    );
    expect(appDurations).toEqual(webDurations);
    expect(appDurations.zcode).toBe(750);
    expect(
      Number(
        appAgentCard.match(/CLICK_DURATIONS\[agent\.name\] \?\? (\d+)/)?.[1],
      ),
    ).toBe(600);
    expect(
      Number(websiteAgentCard.match(/DEFAULT_CLICK_MS = (\d+)/)?.[1]),
    ).toBe(600);
  });

  it("keeps onboarding scatter positions identical to website OverviewLive", () => {
    const appScatter = parseScatter(appOnboarding, "app onboarding");
    const webScatter = parseScatter(
      websiteOverviewLive,
      "website OverviewLive",
    );
    expect(appScatter).toEqual(webScatter);
    expect(appScatter.zcode).toEqual({ x: 120, y: 160, r: 20 });
    expect(Object.keys(appScatter)).toEqual(
      appAgentOrder.filter((id) => id !== "qoder-cn"),
    );
  });

  it("maps every agent to a mascot and uses the ZCode official icon asset", () => {
    const mapBlock = appMascotMap.match(
      /const MASCOT_MAP[\s\S]*?=\s*\{([\s\S]*?)\n\};/,
    );
    if (!mapBlock) throw new Error("MASCOT_MAP not found");
    for (const id of appAgentOrder) {
      expect(mapBlock[1], `MASCOT_MAP missing ${id}`).toMatch(
        new RegExp(`"?${id}"?:\\s*\\{`),
      );
    }
    expect(appMascotMap).toMatch(
      /zcode:\s*\{\s*component:\s*ZcodeMascot,\s*className:\s*"mascot-zcode"/,
    );
    expect(appZcodeMascot).toContain('from "./zcode-icon.png"');
    expect(zcodeIconUrl.length).toBeGreaterThan(0);
    expect(websiteMascot).toContain("@app-mascots/agent-mascot");
  });

  it("has ZCode records in both English and Chinese website reference data", () => {
    const enIds = [
      ...websiteReferenceEn.matchAll(/^\s{4}id: "([\w-]+)",/gm),
    ].map((m) => m[1]);
    const zhKeys = [
      ...websiteReferenceZh.matchAll(/^ {2}"?([\w-]+)"?: \{/gm),
    ].map((m) => m[1]);
    expect(enIds).toEqual(appAgentOrder);
    expect(zhKeys).toEqual(appAgentOrder);
    expect(websiteReferenceEn).toContain("plugins.enabledPlugins");
    expect(websiteReferenceZh).toContain("plugins.enabledPlugins");
    expect(websiteReferenceEn).toContain("hooks.enabled");
    expect(websiteReferenceZh).toContain("hooks.enabled");
  });
});
