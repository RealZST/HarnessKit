// @vitest-environment node
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { AGENTS, EXTENSION_KINDS } from "./agents";

function appAgentOrder(): string[] {
  const source = readFileSync(new URL("../../../src/lib/types.ts", import.meta.url), "utf8");
  const block = source.match(/export const AGENT_ORDER = \[([\s\S]*?)\]/);
  if (!block) throw new Error("AGENT_ORDER not found in src/lib/types.ts");
  return [...block[1].matchAll(/"([^"]+)"/g)].map((m) => m[1]);
}

function readmeSupports(relativePath: string): Record<string, string[]> {
  const source = readFileSync(new URL(`../../../${relativePath}`, import.meta.url), "utf8");
  const lines = source.split(/\r?\n/);
  const headerIndex = lines.findIndex((line) => /^\|\s*Agent\s*\|/.test(line));
  if (headerIndex === -1) throw new Error(`support table not found in ${relativePath}`);
  const header = lines[headerIndex].split("|").slice(1, -1).map((cell) => cell.trim());
  const kindByHeader: Record<string, string> = {
    Skills: "skill", Skill: "skill", MCP: "mcp", Plugins: "plugin", Plugin: "plugin",
    Hooks: "hook", Hook: "hook", "Agent-first CLIs": "cli", "Agent-first CLI": "cli",
  };
  const result: Record<string, string[]> = {};
  for (let index = headerIndex + 2; index < lines.length; index++) {
    const line = lines[index].trim();
    if (!line.startsWith("|")) break;
    const cells = line.split("|").slice(1, -1).map((cell) => cell.trim());
    const name = cells[0].replace(/\*\*/g, "");
    const agent = AGENTS.find((entry) => entry.name === name);
    if (!agent) throw new Error(`${relativePath}: unknown agent ${name}`);
    result[agent.id] = header.slice(1).flatMap((column, columnIndex) => {
      if (cells[columnIndex + 1] !== "✓") return [];
      const kind = kindByHeader[column];
      if (!kind) throw new Error(`${relativePath}: unknown column ${column}`);
      return [kind];
    });
  }
  return result;
}

describe("agents data", () => {
  it("lists exactly the App's agents in AGENT_ORDER order", () => {
    expect(AGENTS.map((a) => a.id)).toEqual(appAgentOrder());
    expect(AGENTS).toHaveLength(19);
    expect(AGENTS[AGENTS.length - 1].id).toBe("zcode");
  });
  it("every agent supports skills", () => {
    for (const a of AGENTS) expect(a.supports).toContain("skill");
  });
  it("supports only uses known kinds", () => {
    for (const a of AGENTS) for (const k of a.supports) expect(EXTENSION_KINDS).toContain(k);
  });
  it("matches the README capability tables (en + zh)", () => {
    for (const file of ["README.md", "README.zh-CN.md"]) {
      const table = readmeSupports(file);
      expect(Object.keys(table), `${file} row order`).toEqual(AGENTS.map((a) => a.id));
      expect(Object.fromEntries(AGENTS.map((a) => [a.id, a.supports])), file).toEqual(table);
    }
  });
});
