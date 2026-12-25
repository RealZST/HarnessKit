import type {
  ConfigScope,
  Extension,
  ExtensionKind,
  GroupedExtension,
  UpdateStatus,
} from "@/lib/types";
import {
  deriveExtensionUrl,
  extensionGroupKey,
  logicalExtensionName,
  scopeKey,
  sortAgentNames,
} from "@/lib/types";
import type { ScopeValue } from "@/stores/scope-store";

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

function deduplicatePermissions(
  perms: Extension["permissions"],
): Extension["permissions"] {
  const merged = new Map<string, Set<string>>();
  for (const p of perms) {
    const values =
      "paths" in p
        ? p.paths
        : "domains" in p
          ? p.domains
          : "commands" in p
            ? p.commands
            : "engines" in p
              ? p.engines
              : "keys" in p
                ? p.keys
                : [];
    const existing = merged.get(p.type) ?? new Set<string>();
    for (const v of values) existing.add(v);
    merged.set(p.type, existing);
  }
  const result: Extension["permissions"] = [];
  for (const [type, values] of merged) {
    const arr = [...values].sort();
    switch (type) {
      case "filesystem":
        result.push({ type, paths: arr });
        break;
      case "network":
        result.push({ type, domains: arr });
        break;
      case "shell":
        result.push({ type, commands: arr });
        break;
      case "database":
        result.push({ type, engines: arr });
        break;
      case "env":
        result.push({ type, keys: arr });
        break;
    }
  }
  return result;
}

/** The rows or instances that live in `scope` (All mode = everything).
 *  Accepts ConfigScope too (ConfigScope ⊂ ScopeValue). */
export function inScope<T extends { scope: ConfigScope }>(
  items: T[],
  scope: ScopeValue | ConfigScope,
): T[] {
  if (scope.type === "all") return items;
  const key = scope.type === "global" ? "global" : scope.path;
  return items.filter((i) => scopeKey(i.scope) === key);
}

/** The agents a row shows badges for: all of them, or the ones still
 *  switched on when `enabledAgents` is given.
 *
 *  A row that exists *only* on switched-off agents is gone from the list
 *  entirely, so leaving their badges on the rows that survive would be a
 *  half-truth: the same agent both absent and present depending on which row
 *  you look at. The file-level surfaces — PATHS, the delete dialog —
 *  deliberately do NOT take this projection; they must keep showing every
 *  copy on disk, so deleting a row can never quietly remove a file the user
 *  was never shown. */
export function visibleAgents(
  group: GroupedExtension,
  enabledAgents: ReadonlySet<string> | null = null,
): string[] {
  return enabledAgents
    ? group.agents.filter((a) => enabledAgents.has(a))
    : group.agents;
}

/** The agents a count should include, or null for "don't filter".
 *
 *  Null is what an unfetched agent list looks like: the backend always reports
 *  every adapter, so an empty array means the request hasn't landed, and
 *  reading that as "nothing is enabled" would blank every list on first paint.
 *  Callers pass the result straight to `groupHasEnabledAgent`. */
export function enabledAgentSet(
  agents: readonly { name: string; enabled: boolean }[],
): ReadonlySet<string> | null {
  if (agents.length === 0) return null;
  return new Set(agents.filter((a) => a.enabled).map((a) => a.name));
}

/** Does this group exist on at least one agent the user still has switched on?
 *
 *  Disabling an agent means "I don't use this" — its rows have no business
 *  padding the Extensions list or the audit report either. The rule is
 *  group-level on purpose: a skill installed on both Claude and a disabled
 *  Windsurf stays, with every instance intact, so deleting it still cleans up
 *  the Windsurf copy on disk. Only a group that lives *nowhere* enabled drops
 *  out. Agentless rows (rare, scanner-synthesised) always pass.
 *
 *  Every surface that reports an extension count routes through here — see
 *  `getCachedFiltered`, the Overview stats and the Audit page — so the three
 *  numbers can't drift apart again. */
export function groupHasEnabledAgent(
  group: GroupedExtension,
  enabledAgents: ReadonlySet<string>,
): boolean {
  return (
    group.agents.length === 0 || group.agents.some((a) => enabledAgents.has(a))
  );
}

/** Default target of an Install-to-Agent action for the active scope: the
 *  project itself, Global, or null in All mode, where there is no sensible
 *  default and the user has to pick one in the ScopeTargetField. */
export function resolveInstallTargetScope(
  scope: ScopeValue,
): ConfigScope | null {
  if (scope.type === "all") return null;
  return scope.type === "project"
    ? { type: "project", name: scope.name, path: scope.path }
    : { type: "global" };
}

const NO_PACKS: ReadonlySet<string> = new Set();

export function buildGroups(
  extensions: Extension[],
  /** Packs that mark a plugin as built in (`shippedPacks`). Every list that
   *  shows plugins passes them, so the lists group alike. */
  builtInPacks: ReadonlySet<string> = NO_PACKS,
): GroupedExtension[] {
  // Pre-pass: index URL-keyed groups by (kind, logical name, scope) so a
  // sourceless instance (e.g. an agent-discovered copy that lacks pack
  // metadata) can attach to its marketplace-installed sibling instead of
  // forming a separate row. Only redirect when there is exactly one such
  // sibling — multiple distinct developers in the same scope means we can't
  // tell which one a sourceless row belongs to. A built-in plugin is no such
  // sibling: it was installed from nowhere, so a row without a source that
  // shares its name is a plugin of the user's own, and stays its own row.
  const urlSiblings = new Map<string, Set<string>>();
  for (const ext of extensions) {
    if (deriveExtensionUrl(ext) == null) continue;
    if (ext.pack && builtInPacks.has(ext.pack)) continue;
    const sk = `${ext.kind}\0${logicalExtensionName(ext)}\0${scopeKey(ext.scope)}`;
    const keys = urlSiblings.get(sk) ?? new Set<string>();
    keys.add(extensionGroupKey(ext));
    urlSiblings.set(sk, keys);
  }

  const map = new Map<string, Extension[]>();
  for (const ext of extensions) {
    let key = extensionGroupKey(ext);
    if (deriveExtensionUrl(ext) == null) {
      const sk = `${ext.kind}\0${logicalExtensionName(ext)}\0${scopeKey(ext.scope)}`;
      const siblings = urlSiblings.get(sk);
      if (siblings?.size === 1) {
        key = siblings.values().next().value as string;
      }
    }
    const list = map.get(key);
    if (list) list.push(ext);
    else map.set(key, [ext]);
  }
  const groups: GroupedExtension[] = [];
  for (const [key, instances] of map) {
    const first = instances[0];
    groups.push({
      groupKey: key,
      scope: first.scope,
      name: first.name,
      kind: first.kind,
      description: first.description,
      source: first.source,
      agents: sortAgentNames([...new Set(instances.flatMap((e) => e.agents))]),
      tags: [...new Set(instances.flatMap((e) => e.tags))],
      pack: instances.find((e) => e.pack)?.pack ?? null,
      permissions: deduplicatePermissions(
        instances.flatMap((e) => e.permissions),
      ),
      enabled: instances.some((e) => e.enabled),
      trust_score: instances.reduce<number | null>(
        (min, e) =>
          e.trust_score != null
            ? min != null
              ? Math.min(min, e.trust_score)
              : e.trust_score
            : min,
        null,
      ),
      installed_at: instances.reduce(
        (earliest, e) =>
          e.installed_at < earliest ? e.installed_at : earliest,
        first.installed_at,
      ),
      updated_at: instances.reduce(
        (latest, e) => (e.updated_at > latest ? e.updated_at : latest),
        first.updated_at,
      ),
      instances,
    });
  }
  return groups;
}

/** The copy of a row that the last check found an update for, if any. */
function copyWithUpdate(
  group: GroupedExtension,
  statuses: Map<string, UpdateStatus>,
): Extension | undefined {
  return group.instances.find(
    (inst) => statuses.get(inst.id)?.status === "update_available",
  );
}

/** Whether the last check found an update for the row. */
export function hasUpdate(
  group: GroupedExtension,
  statuses: Map<string, UpdateStatus>,
): boolean {
  return copyWithUpdate(group, statuses) !== undefined;
}

/** A row is pinned when any of its copies is: an update replaces them all. */
export function isPinned(group: GroupedExtension): boolean {
  return group.instances.some((inst) => inst.pinned);
}

/** What "Update All" updates: the rows an update was found for, each with
 *  the id to ask the update for. Pinned rows are passed over. */
export function pendingUpdates(
  groups: GroupedExtension[],
  statuses: Map<string, UpdateStatus>,
): { group: GroupedExtension; id: string }[] {
  return groups.flatMap((group) => {
    const copy = isPinned(group) ? undefined : copyWithUpdate(group, statuses);
    return copy ? [{ group, id: copy.id }] : [];
  });
}

/** `instance id -> the groupKey buildGroups actually assigned it`.
 *
 *  For anything that starts from a bare extension ID — audit results, deep
 *  links — this is the only correct way to reach a row. Recomputing
 *  `extensionGroupKey(ext)` from the instance skips the sibling merge above,
 *  so a sourceless copy and its URL-carrying twin resolve to two different
 *  keys and show up as two rows for one extension. */
export function groupKeyById(groups: GroupedExtension[]): Map<string, string> {
  const map = new Map<string, string>();
  for (const g of groups) {
    for (const inst of g.instances) map.set(inst.id, g.groupKey);
  }
  return map;
}

/** A row's name with its project appended, for text that names rows of
 *  several scopes side by side. */
export function scopedName(name: string, scope: ConfigScope): string {
  return scope.type === "project" ? `${name} (${scope.name})` : name;
}

/** Order for rows that share a name: Global first, then by project. */
export function compareScopes(a: ConfigScope, b: ConfigScope): number {
  if (a.type === "global" || b.type === "global") {
    return Number(a.type !== "global") - Number(b.type !== "global");
  }
  return a.name.localeCompare(b.name) || a.path.localeCompare(b.path);
}

/** Link that opens one row on the Extensions page, in that row's scope. */
export function extensionRowLink(groupKey: string, scope: ConfigScope): string {
  const scopeParam =
    scope.type === "project" ? `&scope=${encodeURIComponent(scope.path)}` : "";
  return `/extensions?groupKey=${encodeURIComponent(groupKey)}${scopeParam}`;
}

/** Find all child extensions of a CLI group (by cli_parent_id or matching pack).
 *  When one instance of a group matches, all sibling instances are included
 *  so that toggle/delete affects every agent the extension is installed on. */
export function findCliChildren(
  extensions: Extension[],
  cliId: string | undefined,
  cliPack: string | null,
): Extension[] {
  // First pass: find groupKeys of matching extensions
  const matchedGroupKeys = new Set<string>();
  for (const e of extensions) {
    if (e.kind === "cli") continue;
    if (
      (cliId && e.cli_parent_id === cliId) ||
      (cliPack && e.pack === cliPack)
    ) {
      matchedGroupKeys.add(extensionGroupKey(e));
    }
  }
  // Second pass: return ALL extensions belonging to matched groups
  return extensions.filter(
    (e) => e.kind !== "cli" && matchedGroupKeys.has(extensionGroupKey(e)),
  );
}

/** Expand selected groupKeys into the underlying extension IDs. */
export function expandGroupKeys(
  groups: GroupedExtension[],
  keys: Set<string>,
): string[] {
  return groups
    .filter((g) => keys.has(g.groupKey))
    .flatMap((g) => g.instances.map((e) => e.id));
}

// ---------------------------------------------------------------------------
// Memoized accessors (module-level cache)
// ---------------------------------------------------------------------------

// Simple reference-equality memoization for grouped() —
// recomputes only when the extensions array reference changes.
let _cachedGroups: GroupedExtension[] = [];
let _cachedExtRef: Extension[] = [];
let _cachedBuiltInPacks = "";

// Memoization for filtered() — avoids re-filtering on every render call.
let _cachedFiltered: GroupedExtension[] = [];
let _cachedFilterKey = "";
let _cachedFilterGroupsRef: GroupedExtension[] = [];

export function getCachedGroups(
  extensions: Extension[],
  builtInPacks: ReadonlySet<string> = NO_PACKS,
): GroupedExtension[] {
  const packs = [...builtInPacks].join(",");
  if (extensions !== _cachedExtRef || packs !== _cachedBuiltInPacks) {
    _cachedExtRef = extensions;
    _cachedBuiltInPacks = packs;
    _cachedGroups = buildGroups(extensions, builtInPacks);
  }
  return _cachedGroups;
}

/** Synthetic `packFilter` value: one agent's whole shipped baseline, as a
 *  single "source". dsh ships its baseline across three bundles, and listing
 *  each as its own dropdown row is noise — they are one provenance from the
 *  user's side. Prefixed so it can never collide with a real pack name. */
export const BUILTIN_PACK_PREFIX = "__hk_builtin__:";

export function getCachedFiltered(
  groups: GroupedExtension[],
  kindFilter: ExtensionKind | null,
  agentFilter: string | null,
  packFilter: string | null,
  tagFilter: string | null,
  searchQuery: string,
  scope: ScopeValue,
  /** `agent name -> packs that ship with it`, from
   *  `capabilities.vendor_baseline_packs`. Empty for every agent whose
   *  baseline is compiled in and so never appears as an extension. */
  vendorBaselineByAgent: Record<string, string[]> = {},
  /** Drop every shipped-baseline row. The list is about what the user
   *  configured, and an agent that ships its own internals as extensions
   *  buries that — dsh contributes ~130 rows against ~20 from every other
   *  agent combined. Off by default: the baseline stays visible unless asked. */
  hideVendorBaseline = false,
  /** Agents the user has switched on. Rows that exist only on switched-off
   *  agents are dropped before any user filter runs — they are not part of
   *  the list at all, so no "Clear filters" affordance can bring them back.
   *  Defaults to null (no agent is disabled) for callers that don't care. */
  enabledAgents: ReadonlySet<string> | null = null,
): GroupedExtension[] {
  // Memoize: skip recomputation if inputs haven't changed
  const scopeKeyForCache =
    scope.type === "all"
      ? "all"
      : scope.type === "global"
        ? "global"
        : `project:${scope.path}`;
  const shippedPacks = new Set(Object.values(vendorBaselineByAgent).flat());
  const enabledKey = enabledAgents ? [...enabledAgents].sort().join(",") : "*";
  const key = `${groups.length}|${kindFilter}|${agentFilter}|${packFilter}|${tagFilter}|${searchQuery}|${scopeKeyForCache}|${[...shippedPacks].join(",")}|${hideVendorBaseline}|${enabledKey}`;
  if (key === _cachedFilterKey && groups === _cachedFilterGroupsRef) {
    return _cachedFiltered;
  }
  let result = groups;
  if (enabledAgents) {
    result = result.filter((g) => groupHasEnabledAgent(g, enabledAgents));
  }
  if (kindFilter) {
    result = result.filter((g) => g.kind === kindFilter);
  }
  if (agentFilter) {
    // Match against the badges the row renders, so the filter can never
    // surface a card whose visible badges don't contain the filtered agent.
    result = result.filter((g) =>
      visibleAgents(g, enabledAgents).includes(agentFilter),
    );
  }
  // Applied before packFilter so "hide built-ins" and an explicit built-in
  // source selection can't contradict each other on screen: the toggle wins
  // and the list goes empty, which is the honest answer.
  if (hideVendorBaseline && shippedPacks.size > 0) {
    result = result.filter((g) => !g.pack || !shippedPacks.has(g.pack));
  }
  if (packFilter?.startsWith(BUILTIN_PACK_PREFIX)) {
    const agent = packFilter.slice(BUILTIN_PACK_PREFIX.length);
    const packs = new Set(vendorBaselineByAgent[agent] ?? []);
    result = result.filter((g) => !!g.pack && packs.has(g.pack));
  } else if (packFilter) {
    result = result.filter((g) => g.pack === packFilter);
  }
  if (tagFilter) {
    result = result.filter((g) => g.tags.includes(tagFilter));
  }
  result = inScope(result, scope);
  if (searchQuery.trim()) {
    const q = searchQuery.toLowerCase();
    result = result.filter(
      (g) =>
        g.name.toLowerCase().includes(q) ||
        g.description.toLowerCase().includes(q),
    );
  }
  _cachedFilterKey = key;
  _cachedFilterGroupsRef = groups;
  _cachedFiltered = result;
  return result;
}
