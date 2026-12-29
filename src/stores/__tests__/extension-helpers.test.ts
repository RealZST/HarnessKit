import { describe, expect, it } from "vitest";
import type { Extension, GroupedExtension } from "@/lib/types";
import { extensionGroupKey } from "@/lib/types";
import type { ScopeValue } from "@/stores/scope-store";
import {
  BUILTIN_PACK_PREFIX,
  buildGroups,
  compareScopes,
  enabledAgentSet,
  expandGroupKeys,
  extensionRowLink,
  getCachedFiltered,
  getCachedGroups,
  groupHasEnabledAgent,
  groupKeyById,
  inScope,
  pendingUpdates,
  resolveInstallTargetScope,
  visibleAgents,
} from "../extension-helpers";

const baseExt: Extension = {
  id: "test-1",
  kind: "skill",
  name: "my-skill",
  description: "A test skill",
  source: {
    origin: "git",
    url: "https://github.com/alice/repo.git",
    version: null,
    commit_hash: null,
  },
  agents: ["claude"],
  tags: ["utils"],
  pack: null,
  permissions: [],
  enabled: true,
  trust_score: 80,
  installed_at: "2025-01-01T00:00:00Z",
  updated_at: "2025-01-01T00:00:00Z",
  source_path: null,
  cli_parent_id: null,
  cli_meta: null,
  install_meta: null,
  scope: { type: "global" },
};

// ---------------------------------------------------------------------------
// buildGroups
// ---------------------------------------------------------------------------

describe("buildGroups", () => {
  it("groups extensions with same name and source into one group", () => {
    const a = { ...baseExt, id: "a", agents: ["claude"] };
    const b = { ...baseExt, id: "b", agents: ["cursor"] };
    const groups = buildGroups([a, b]);

    expect(groups).toHaveLength(1);
    expect(groups[0].instances).toHaveLength(2);
    expect(groups[0].agents).toContain("claude");
    expect(groups[0].agents).toContain("cursor");
  });

  it("merges a sourceless row into a URL-based sibling sharing kind+name+scope", () => {
    // When some instances of the same logical extension carry pack/url
    // metadata and others don't (e.g. a later scan finds a copy without
    // marketplace provenance), they should still group into one row.
    const shared: Extension = {
      ...baseExt,
      source: { origin: "agent", url: null, version: null, commit_hash: null },
      install_meta: null,
    };
    const withPack = { ...shared, pack: "owner/repo" };
    const a = { ...withPack, id: "a", agents: ["x"] };
    const b = { ...withPack, id: "b", agents: ["y"] };
    const c = { ...shared, id: "c", agents: ["z"], pack: null };

    const groups = buildGroups([a, b, c]);

    expect(groups).toHaveLength(1);
    expect(groups[0].instances).toHaveLength(3);
  });

  it("does NOT merge a sourceless row when there are multiple URL-based siblings (ambiguous)", () => {
    const shared: Extension = {
      ...baseExt,
      source: { origin: "agent", url: null, version: null, commit_hash: null },
      install_meta: null,
    };
    const a = { ...shared, id: "a", agents: ["x"], pack: "owner-1/repo" };
    const b = { ...shared, id: "b", agents: ["y"], pack: "owner-2/repo" };
    const c = { ...shared, id: "c", agents: ["z"], pack: null };

    const groups = buildGroups([a, b, c]);

    // Two distinct URL-based developers → can't decide where `c` belongs;
    // it stays as its own group rather than getting attached arbitrarily.
    expect(groups).toHaveLength(3);
  });

  it("separates extensions with different names", () => {
    const a = { ...baseExt, id: "a", name: "skill-a" };
    const b = { ...baseExt, id: "b", name: "skill-b" };
    const groups = buildGroups([a, b]);

    expect(groups).toHaveLength(2);
    expect(groups.map((g) => g.name).sort()).toEqual(["skill-a", "skill-b"]);
  });

  it("includes extensions with cli_parent_id as separate groups", () => {
    const parent = {
      ...baseExt,
      id: "parent",
      name: "my-cli",
      kind: "cli" as const,
    };
    const child = {
      ...baseExt,
      id: "child",
      name: "my-skill",
      cli_parent_id: "parent",
    };
    const groups = buildGroups([parent, child]);

    expect(groups).toHaveLength(2);
    expect(groups.map((g) => g.name).sort()).toEqual(["my-cli", "my-skill"]);
  });

  it("merges tags from all instances (deduped)", () => {
    const a = { ...baseExt, id: "a", tags: ["utils", "git"] };
    const b = { ...baseExt, id: "b", tags: ["git", "deploy"] };
    const groups = buildGroups([a, b]);

    expect(groups).toHaveLength(1);
    const tags = groups[0].tags;
    expect(tags).toHaveLength(3);
    expect(tags).toContain("utils");
    expect(tags).toContain("git");
    expect(tags).toContain("deploy");
  });

  it("uses minimum trust_score across instances", () => {
    const a = { ...baseExt, id: "a", trust_score: 90 };
    const b = { ...baseExt, id: "b", trust_score: 60 };
    const groups = buildGroups([a, b]);

    expect(groups).toHaveLength(1);
    expect(groups[0].trust_score).toBe(60);
  });

  it("returns null trust_score when all instances have null", () => {
    const a = { ...baseExt, id: "a", trust_score: null };
    const b = { ...baseExt, id: "b", trust_score: null };
    const groups = buildGroups([a, b]);

    expect(groups).toHaveLength(1);
    expect(groups[0].trust_score).toBeNull();
  });

  it("returns empty array for empty input", () => {
    expect(buildGroups([])).toEqual([]);
  });

  it("enabled is true if any instance is enabled", () => {
    const a = { ...baseExt, id: "a", enabled: false };
    const b = { ...baseExt, id: "b", enabled: true };
    const groups = buildGroups([a, b]);

    expect(groups).toHaveLength(1);
    expect(groups[0].enabled).toBe(true);
  });

  it("enabled is false when all instances are disabled", () => {
    const a = { ...baseExt, id: "a", enabled: false };
    const b = { ...baseExt, id: "b", enabled: false };
    const groups = buildGroups([a, b]);

    expect(groups).toHaveLength(1);
    expect(groups[0].enabled).toBe(false);
  });

  // -- permission merging (tests deduplicatePermissions indirectly) --

  it("merges permissions of same type (paths deduped and sorted)", () => {
    const a: Extension = {
      ...baseExt,
      id: "a",
      permissions: [{ type: "filesystem", paths: ["/tmp", "/home"] }],
    };
    const b: Extension = {
      ...baseExt,
      id: "b",
      permissions: [{ type: "filesystem", paths: ["/home", "/var"] }],
    };
    const groups = buildGroups([a, b]);
    const perms = groups[0].permissions;

    expect(perms).toHaveLength(1);
    expect(perms[0].type).toBe("filesystem");
    expect((perms[0] as { type: "filesystem"; paths: string[] }).paths).toEqual(
      ["/home", "/tmp", "/var"],
    );
  });

  it("keeps different permission types separate", () => {
    const a: Extension = {
      ...baseExt,
      id: "a",
      permissions: [{ type: "filesystem", paths: ["/tmp"] }],
    };
    const b: Extension = {
      ...baseExt,
      id: "b",
      permissions: [{ type: "network", domains: ["example.com"] }],
    };
    const groups = buildGroups([a, b]);
    const perms = groups[0].permissions;

    expect(perms).toHaveLength(2);
    const types = perms.map((p) => p.type).sort();
    expect(types).toEqual(["filesystem", "network"]);
  });

  it("returns empty permissions when no instances have permissions", () => {
    const a = {
      ...baseExt,
      id: "a",
      permissions: [] as Extension["permissions"],
    };
    const b = {
      ...baseExt,
      id: "b",
      permissions: [] as Extension["permissions"],
    };
    const groups = buildGroups([a, b]);

    expect(groups[0].permissions).toEqual([]);
  });
});

// ---------------------------------------------------------------------------
// pendingUpdates
// ---------------------------------------------------------------------------

describe("pendingUpdates", () => {
  it("asks for one update per row and passes over a pinned row", () => {
    const groups = buildGroups([
      { ...baseExt, id: "a-claude" },
      { ...baseExt, id: "a-codex", agents: ["codex"] },
      { ...baseExt, id: "held", name: "held-skill", pinned: true },
      { ...baseExt, id: "current", name: "current-skill" },
    ]);
    const found = { status: "update_available" as const, remote_hash: "abc" };
    const statuses = new Map([
      ["a-codex", found],
      ["held", found],
    ]);

    const pending = pendingUpdates(groups, statuses);

    expect(pending.map(({ group, id }) => [group.name, id])).toEqual([
      ["my-skill", "a-codex"],
    ]);
  });
});

// ---------------------------------------------------------------------------
// expandGroupKeys
// ---------------------------------------------------------------------------

describe("expandGroupKeys", () => {
  it("expands group keys into their instances", () => {
    const a = { ...baseExt, id: "ext-1", agents: ["claude"] };
    const b = { ...baseExt, id: "ext-2", agents: ["cursor"] };
    const groups = buildGroups([a, b]);
    const key = groups[0].groupKey;

    const rows = expandGroupKeys(groups, new Set([key]));
    expect(rows.map((e) => e.id).sort()).toEqual(["ext-1", "ext-2"]);
  });

  it("ignores unselected groups", () => {
    const a = { ...baseExt, id: "ext-1", name: "skill-a" };
    const b = { ...baseExt, id: "ext-2", name: "skill-b" };
    const groups = buildGroups([a, b]);
    // biome-ignore lint/style/noNonNullAssertion: test asserts the group exists; failing the find should fail the test.
    const keyA = groups.find((g) => g.name === "skill-a")!.groupKey;

    const rows = expandGroupKeys(groups, new Set([keyA]));
    expect(rows.map((e) => e.id)).toEqual(["ext-1"]);
  });

  it("returns empty array when no keys are selected", () => {
    const groups = buildGroups([baseExt]);
    expect(expandGroupKeys(groups, new Set())).toEqual([]);
  });
});

// ---------------------------------------------------------------------------
// Issue #16 reproduction: toggle status not updating
// ---------------------------------------------------------------------------

describe("Issue #16: single-instance toggle", () => {
  it("single instance enabled toggles correctly in buildGroups", () => {
    // Single agent → single instance → group enabled directly reflects instance
    const ext = { ...baseExt, id: "a", enabled: false, agents: ["claude"] };
    const groups = buildGroups([ext]);
    expect(groups).toHaveLength(1);
    expect(groups[0].enabled).toBe(false);

    // Simulate optimistic update: create new extension with enabled: true
    const toggled = { ...ext, enabled: true };
    const groupsAfter = buildGroups([toggled]);
    expect(groupsAfter).toHaveLength(1);
    expect(groupsAfter[0].enabled).toBe(true);
  });

  it("getCachedGroups invalidates when extensions array ref changes", () => {
    const ext = { ...baseExt, id: "a", enabled: false };
    const exts1 = [ext];
    const groups1 = getCachedGroups(exts1);
    expect(groups1[0].enabled).toBe(false);

    // Simulate optimistic update: .map() creates new array with new objects
    const exts2 = exts1.map((e) => ({ ...e, enabled: true }));
    const groups2 = getCachedGroups(exts2);

    // Cache should be invalidated — new array ref → rebuild
    expect(groups2[0].enabled).toBe(true);
    // Must be different references (new group objects)
    expect(groups2).not.toBe(groups1);
    expect(groups2[0]).not.toBe(groups1[0]);
  });

  it("getCachedGroups returns same ref when extensions array is identical", () => {
    const exts = [{ ...baseExt, id: "a" }];
    const g1 = getCachedGroups(exts);
    const g2 = getCachedGroups(exts);
    // Same input ref → same output ref (cache hit)
    expect(g2).toBe(g1);
  });

  it("optimistic update pattern produces new group with updated enabled", () => {
    // Simulates the exact flow in extension-store.ts toggle():
    // 1. Start with disabled extension
    const original: Extension[] = [
      {
        ...baseExt,
        id: "plugin-1",
        kind: "plugin",
        enabled: false,
        agents: ["claude"],
      },
    ];
    const groupsBefore = getCachedGroups(original);
    expect(groupsBefore[0].enabled).toBe(false);

    // 2. Optimistic update: set(() => ({ extensions: s.extensions.map(...) }))
    const ids = new Set(["plugin-1"]);
    const updated = original.map((e) =>
      ids.has(e.id) ? { ...e, enabled: true } : e,
    );
    const groupsAfter = getCachedGroups(updated);

    // 3. New groups should reflect the toggle
    expect(groupsAfter[0].enabled).toBe(true);
    // 4. Different references — Zustand selector would detect change
    expect(groupsAfter).not.toBe(groupsBefore);
  });
});

// ---------------------------------------------------------------------------
// vendor baseline: built-in source group + hide toggle
// ---------------------------------------------------------------------------

describe("getCachedFiltered and the vendor baseline", () => {
  // dsh ships ~130 plugin rows against ~20 from every other agent combined,
  // spread over three bundles. Those three are one provenance from the user's
  // side, and the whole set is what the hide toggle removes.
  const byAgent = {
    dsh: ["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"],
  };
  const baseline: Extension = {
    ...baseExt,
    id: "b1",
    kind: "plugin",
    name: "timer",
    pack: "@deepseek-ai/dsh-base",
  };
  const baseline2: Extension = {
    ...baseExt,
    id: "b2",
    kind: "plugin",
    name: "webserver",
    pack: "@deepseek-ai/dsh-web-app",
  };
  const thirdParty: Extension = {
    ...baseExt,
    id: "t",
    kind: "plugin",
    name: "dsh-market",
    pack: "dshmarket",
  };
  const unattributed: Extension = { ...baseExt, id: "u", pack: null };
  const groups = buildGroups([baseline, baseline2, thirdParty, unattributed]);
  const all: ScopeValue = { type: "all" };
  const ids = (r: GroupedExtension[]) => r.map((g) => g.instances[0].id).sort();

  it("collapses an agent's bundles into one selectable source", () => {
    const result = getCachedFiltered(
      groups,
      null,
      null,
      `${BUILTIN_PACK_PREFIX}dsh`,
      null,
      "",
      all,
      byAgent,
    );
    expect(ids(result)).toEqual(["b1", "b2"]);
  });

  it("hides the whole baseline and keeps everything the user added", () => {
    const result = getCachedFiltered(
      groups,
      null,
      null,
      null,
      null,
      "",
      all,
      byAgent,
      true,
    );
    // An unattributed row is the user's too — a hand-written skill has no pack.
    expect(ids(result)).toEqual(["t", "u"]);
  });

  it("shows the baseline by default", () => {
    const result = getCachedFiltered(
      groups,
      null,
      null,
      null,
      null,
      "",
      all,
      byAgent,
    );
    expect(result).toHaveLength(4);
  });

  it("hiding wins over an explicit built-in selection", () => {
    // The two contradict; going empty is honest, silently showing rows the
    // user asked to hide is not.
    const result = getCachedFiltered(
      groups,
      null,
      null,
      `${BUILTIN_PACK_PREFIX}dsh`,
      null,
      "",
      all,
      byAgent,
      true,
    );
    expect(result).toEqual([]);
  });

  it("still matches a real pack exactly", () => {
    const result = getCachedFiltered(
      groups,
      null,
      null,
      "dshmarket",
      null,
      "",
      all,
      byAgent,
    );
    expect(ids(result)).toEqual(["t"]);
  });
});

// ---------------------------------------------------------------------------
// getCachedFiltered with scope
// ---------------------------------------------------------------------------

describe("getCachedFiltered with scope", () => {
  const globalExt: Extension = {
    ...baseExt,
    id: "g",
    scope: { type: "global" },
  };
  const projectExt: Extension = {
    ...baseExt,
    id: "p",
    name: "proj-skill",
    scope: { type: "project", name: "alpha", path: "/p/alpha" },
  };
  const groups = buildGroups([globalExt, projectExt]);

  it("returns only global rows when scope = global", () => {
    const result = getCachedFiltered(groups, null, null, null, null, "", {
      type: "global",
    });
    expect(result.map((g) => g.instances[0].id)).toEqual(["g"]);
  });

  it("returns only project rows when scope = project", () => {
    const result = getCachedFiltered(groups, null, null, null, null, "", {
      type: "project",
      name: "alpha",
      path: "/p/alpha",
    });
    expect(result.map((g) => g.instances[0].id)).toEqual(["p"]);
  });

  it("returns all rows when scope = all", () => {
    const result = getCachedFiltered(groups, null, null, null, null, "", {
      type: "all",
    });
    expect(result.length).toBe(2);
  });
});

// ---------------------------------------------------------------------------
// resolveInstallTargetScope
// ---------------------------------------------------------------------------

describe("resolveInstallTargetScope", () => {
  it("targets the project itself in project mode", () => {
    expect(
      resolveInstallTargetScope({
        type: "project",
        name: "demo",
        path: "/tmp/demo",
      }),
    ).toEqual({ type: "project", name: "demo", path: "/tmp/demo" });
  });

  it("targets Global in Global mode and has no default in All mode", () => {
    expect(resolveInstallTargetScope({ type: "global" })).toEqual({
      type: "global",
    });
    expect(resolveInstallTargetScope({ type: "all" })).toBeNull();
  });
});

// ---------------------------------------------------------------------------
// one row per scope
// ---------------------------------------------------------------------------

describe("buildGroups keeps scopes apart", () => {
  // Skill "my-skill": global copy on claude+cursor, project copy on claude.
  const globalInst = {
    ...baseExt,
    id: "g",
    agents: ["claude", "cursor"],
    scope: { type: "global" } as const,
  };
  const projInst = {
    ...baseExt,
    id: "p",
    agents: ["claude"],
    scope: { type: "project", name: "demo", path: "/tmp/demo" } as const,
  };

  it("gives the Global and the project copy of one skill a row each", () => {
    const groups = buildGroups([globalInst, projInst]);

    expect(groups.map((g) => [g.scope, g.agents])).toEqual([
      [globalInst.scope, ["claude", "cursor"]],
      [projInst.scope, ["claude"]],
    ]);
  });
});

describe("buildGroups hook rows", () => {
  const hook = (id: string, event: string, agent: string) => ({
    ...baseExt,
    id,
    kind: "hook" as const,
    name: `${event}:*:notify.sh`,
    agents: [agent],
    source: { ...baseExt.source, url: null },
    pack: null,
  });

  it("folds one command under different events into a row, per scope", () => {
    const project = {
      type: "project",
      name: "demo",
      path: "/tmp/demo",
    } as const;
    const groups = buildGroups([
      hook("claude-global", "Stop", "claude"),
      hook("codex-global", "AfterAgent", "codex"),
      { ...hook("claude-project", "Stop", "claude"), scope: project },
    ]);

    expect(groups.map((g) => [g.scope.type, g.agents])).toEqual([
      ["global", ["claude", "codex"]],
      ["project", ["claude"]],
    ]);
  });
});

describe("getCachedFiltered agent filter", () => {
  it("does not surface a group whose filtered agent only exists in another scope", () => {
    const globalInst = {
      ...baseExt,
      id: "g2",
      agents: ["cursor"],
      scope: { type: "global" } as const,
    };
    const projInst = {
      ...baseExt,
      id: "p2",
      agents: ["claude"],
      scope: { type: "project", name: "demo", path: "/tmp/demo" } as const,
    };
    const groups = buildGroups([globalInst, projInst]);
    const project: ScopeValue = {
      type: "project",
      name: "demo",
      path: "/tmp/demo",
    };
    // cursor's copy is global-only: filtering by cursor in project mode
    // must yield nothing (badges wouldn't show cursor either).
    expect(
      getCachedFiltered(groups, null, "cursor", null, null, "", project),
    ).toHaveLength(0);
    expect(
      getCachedFiltered(groups, null, "claude", null, null, "", project),
    ).toHaveLength(1);
  });
});

// ---------------------------------------------------------------------------
// inScope
// ---------------------------------------------------------------------------

describe("inScope", () => {
  const globalInst = {
    ...baseExt,
    id: "gi",
    scope: { type: "global" } as const,
  };
  const projInst = {
    ...baseExt,
    id: "pi",
    scope: { type: "project", name: "demo", path: "/tmp/demo" } as const,
  };
  const all = [globalInst, projInst];

  it("filters by global / project path, passes everything through in All", () => {
    expect(inScope(all, { type: "global" }).map((i) => i.id)).toEqual(["gi"]);
    expect(
      inScope(all, {
        type: "project",
        name: "demo",
        path: "/tmp/demo",
      }).map((i) => i.id),
    ).toEqual(["pi"]);
    // Project match is by PATH, not name.
    expect(
      inScope(all, {
        type: "project",
        name: "demo",
        path: "/tmp/other",
      }),
    ).toEqual([]);
    expect(inScope(all, { type: "all" })).toHaveLength(2);
  });
});

// ---------------------------------------------------------------------------
// One count rule across Overview, Extensions and Audit
// ---------------------------------------------------------------------------

describe("enabledAgentSet", () => {
  it("returns null for an unfetched agent list so nothing gets hidden", () => {
    expect(enabledAgentSet([])).toBeNull();
  });

  it("keeps only the switched-on agents", () => {
    const set = enabledAgentSet([
      { name: "claude", enabled: true },
      { name: "windsurf", enabled: false },
    ]);
    expect([...(set ?? [])]).toEqual(["claude"]);
  });
});

describe("groupHasEnabledAgent", () => {
  const groupOn = (agents: string[]): GroupedExtension =>
    buildGroups([{ ...baseExt, id: agents.join("-"), agents }])[0];

  it("keeps a group that survives on one enabled agent", () => {
    expect(
      groupHasEnabledAgent(
        groupOn(["claude", "windsurf"]),
        new Set(["claude"]),
      ),
    ).toBe(true);
  });

  it("drops a group that exists only on switched-off agents", () => {
    expect(
      groupHasEnabledAgent(groupOn(["windsurf"]), new Set(["claude"])),
    ).toBe(false);
  });

  it("keeps agentless rows", () => {
    expect(groupHasEnabledAgent(groupOn([]), new Set(["claude"]))).toBe(true);
  });
});

describe("getCachedFiltered drops switched-off agents' rows", () => {
  const claudeOnly = { ...baseExt, id: "c", name: "kept", agents: ["claude"] };
  const windsurfOnly = {
    ...baseExt,
    id: "w",
    name: "dropped",
    agents: ["windsurf"],
  };
  const groups = buildGroups([claudeOnly, windsurfOnly]);
  const allScope: ScopeValue = { type: "all" };

  it("hides a row whose only agent is switched off", () => {
    const result = getCachedFiltered(
      groups,
      null,
      null,
      null,
      null,
      "",
      allScope,
      {},
      false,
      new Set(["claude"]),
    );
    expect(result.map((g) => g.name)).toEqual(["kept"]);
  });

  it("hides nothing when the agent list hasn't loaded (null)", () => {
    const result = getCachedFiltered(
      groups,
      null,
      null,
      null,
      null,
      "",
      allScope,
      {},
      false,
      null,
    );
    expect(result).toHaveLength(2);
  });

  it("is not a user filter: no Clear-filters affordance can bring the row back", () => {
    // Same call with every user filter cleared still hides it — the rule is
    // about what exists, not about what the user narrowed to.
    const cleared = getCachedFiltered(
      groups,
      null,
      null,
      null,
      null,
      "",
      allScope,
      {},
      false,
      new Set(["claude"]),
    );
    expect(cleared.some((g) => g.name === "dropped")).toBe(false);
  });
});

describe("groupKeyById", () => {
  it("maps every instance to its group's key, sibling merge included", () => {
    // The audit page starts from bare extension IDs. Recomputing
    // extensionGroupKey() per instance would split this pair in two — the
    // sourceless copy and its pack-carrying twin — and report one extension
    // as two rows.
    const shared: Extension = {
      ...baseExt,
      source: { origin: "agent", url: null, version: null, commit_hash: null },
      install_meta: null,
    };
    const withPack = { ...shared, id: "a", agents: ["claude"], pack: "o/r" };
    const sourceless = { ...shared, id: "b", agents: ["codex"], pack: null };

    const groups = buildGroups([withPack, sourceless]);
    const byId = groupKeyById(groups);

    expect(groups).toHaveLength(1);
    expect(byId.get("a")).toBe(groups[0].groupKey);
    expect(byId.get("b")).toBe(groups[0].groupKey);
    expect(extensionGroupKey(sourceless)).not.toBe(extensionGroupKey(withPack));
  });
});

describe("buildGroups with built-in plugins", () => {
  it("keeps a plugin of the user's own apart from a built-in one of its name", () => {
    const sourceless: Extension = {
      ...baseExt,
      kind: "plugin",
      name: "browser",
      source: { origin: "agent", url: null, version: null, commit_hash: null },
      install_meta: null,
      pack: null,
    };
    const builtIn = { ...sourceless, id: "a", pack: "openai-bundled" };
    const own = { ...sourceless, id: "b", agents: ["claude"] };

    const groups = buildGroups([builtIn, own], new Set(["openai-bundled"]));

    expect(groups.map((g) => g.pack)).toEqual(["openai-bundled", null]);
  });
});

describe("visibleAgents", () => {
  it("drops badges for switched-off agents", () => {
    const group = buildGroups([
      { ...baseExt, id: "a", agents: ["claude", "codex"] },
    ])[0];
    expect(visibleAgents(group, new Set(["claude"]))).toEqual(["claude"]);
    expect(visibleAgents(group)).toEqual(["claude", "codex"]);
  });
});

describe("compareScopes", () => {
  const project = (name: string) =>
    ({ type: "project", name, path: `/p/${name}` }) as const;

  it("puts Global before a project, then orders projects by name", () => {
    const scopes = [project("b"), { type: "global" } as const, project("a")];

    expect([...scopes].sort(compareScopes)).toEqual([
      { type: "global" },
      project("a"),
      project("b"),
    ]);
  });
});

describe("extensionRowLink", () => {
  it("opens the row in its own scope", () => {
    const project = {
      type: "project",
      name: "demo",
      path: "/tmp/demo",
    } as const;

    expect(extensionRowLink("skill\0lint", project)).toBe(
      "/extensions?groupKey=skill%00lint&scope=%2Ftmp%2Fdemo",
    );
    expect(extensionRowLink("k", { type: "global" })).toBe(
      "/extensions?groupKey=k",
    );
  });
});
