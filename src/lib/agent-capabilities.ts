import {
  type AgentInfo,
  type Extension,
  type ExtensionKind,
  hookEventName,
  type McpTransport,
} from "@/lib/types";
import type { ScopeValue } from "@/stores/scope-store";

/** Whether `agent` can receive an MCP server of the given transport.
 *
 *  Same source of truth as `canInstallAtScope`: the backend derives
 *  `capabilities.mcp_remote` from each adapter's RemoteMcpSchema, and the
 *  deployer enforces the same rule (e.g. Codex takes Streamable HTTP but
 *  not SSE). Stdio always passes; an absent transport (legacy rows) is
 *  treated as stdio; absent capabilities (agent unknown / old backend)
 *  gate remote transports off. */
export function canReceiveMcpTransport(
  agent: AgentInfo | undefined,
  transport: McpTransport | undefined,
): boolean {
  if (!transport || transport === "stdio") return true;
  const flags = agent?.capabilities?.mcp_remote;
  if (!flags) return false;
  return transport === "http" ? flags.http : flags.sse;
}

/** Whether `agent` has an event for the one `hook` runs on.
 *
 *  `capabilities.hook_events` holds every event name the backend can
 *  translate to this agent, whichever agent's wording it is in, and
 *  `install_to_agent` refuses a hook on any other. The agent the hook sits
 *  on runs that event whether or not the list knows it. A name that is not
 *  `event:matcher:command` carries no event to judge, and neither does an
 *  absent list: both are left to that refusal. */
export function canReceiveHookEvent(
  agent: AgentInfo | undefined,
  hook: Partial<Pick<Extension, "name" | "agents">> | undefined,
): boolean {
  if (agent && hook?.agents?.includes(agent.name)) return true;
  const event = hook?.name ? hookEventName(hook.name) : null;
  const events = agent?.capabilities?.hook_events;
  return !event || !events || events.includes(event);
}

/** Whether this plugin ships WITH its agent and so cannot be deleted.
 *
 *  Mirrors `AgentAdapter::plugin_removal` returning `Shipped`: the backend
 *  refuses these, and the same list arrives as
 *  `capabilities.vendor_baseline_packs`, so the greyed-out button follows
 *  the refusal. Two agents have a non-empty list today. dsh's
 *  in-box bundles (`@deepseek-ai/dsh-base`, …) contribute most of its plugin
 *  rows, while a plugin the user installed carries the pack of the
 *  third-party bundle that brought it and stays deletable. Codex's name
 *  where its built-in plugins come from (`openai-bundled`, …), and a plugin
 *  the user picked from Codex's account marketplace carries no pack at all.
 *
 *  Keyed on the pack alone — never on the kind, and never on which agent owns
 *  the row. `getCachedFiltered` tests the same flat set of shipped packs, so
 *  the greyed-out button and the hide filter can never disagree about a row;
 *  an agent that later ships built-in skills instead of plugins is covered
 *  without a change here either. */
export function isVendorBaseline(
  pack: string | null | undefined,
  shippedPacks: ReadonlySet<string>,
): boolean {
  return !!pack && shippedPacks.has(pack);
}

/** That flat set: every pack that marks a plugin as built in, whichever agent
 *  it belongs to. */
export function shippedPacks(agents: readonly AgentInfo[]): Set<string> {
  return new Set(
    agents.flatMap((a) => a.capabilities?.vendor_baseline_packs ?? []),
  );
}

/** Kinds the cross-agent deployer accepts (`install_to_agent` refuses the
 *  rest — plugins are agent-specific packages with no portable form). */
export const INSTALLABLE_KINDS: ReadonlySet<ExtensionKind> = new Set([
  "skill",
  "mcp",
  "hook",
  "cli",
]);

export type InstallBlockReason =
  | "kind-unsupported"
  | "hook-unsupported"
  | "mcp-unsupported"
  | "global-hook-blocked"
  | "scope-unsupported"
  | "transport-unsupported"
  | "hook-event-unsupported";

/** Why `agent` cannot take an install of `kind` at `target`, or null when
 *  it can. The one gate behind both the detail panel's agent tiles and the
 *  bulk install plan, so a tile greyed out in one place is skipped for the
 *  same reason in the other. Checks run most-specific first: an agent with
 *  no hooks at all reports that, not the global-hook flag.
 *
 *  `source` is the copy that would be installed: an MCP server's transport
 *  and a hook's event can each rule an agent out.
 *
 *  `global-hook-blocked` covers agents that load workspace hooks only, so
 *  it fires for a Global target and lets project targets through. Every
 *  adapter reports `global_hook_install: true` today, so the branch is
 *  dormant — kept because the flag is the designed off-switch. */
export function installBlockReason(
  agent: AgentInfo | undefined,
  kind: ExtensionKind,
  target: ScopeValue,
  source?: Partial<Pick<Extension, "name" | "agents" | "mcp_transport">>,
): InstallBlockReason | null {
  if (!INSTALLABLE_KINDS.has(kind)) return "kind-unsupported";
  // Adapters with no MCP writer (PenguinHarness, Rovo CLI) report MCP as
  // unsupported outright.
  if (kind === "mcp" && agent?.capabilities?.mcp_supported === false)
    return "mcp-unsupported";
  if (kind === "hook") {
    if (!agent?.capabilities?.hooks_supported) return "hook-unsupported";
    if (target.type === "global" && !agent.capabilities.global_hook_install)
      return "global-hook-blocked";
  }
  if (!canInstallAtScope(agent, kind, target)) return "scope-unsupported";
  if (kind === "mcp" && !canReceiveMcpTransport(agent, source?.mcp_transport))
    return "transport-unsupported";
  if (kind === "hook" && !canReceiveHookEvent(agent, source))
    return "hook-event-unsupported";
  return null;
}

/** Whether `agent` can take an install of `kind` at `scope`.
 *
 *  Reads the backend-derived `AgentInfo.capabilities` (computed from the
 *  Rust adapter declarations in crates/hk-core/src/adapter/*.rs — see
 *  AgentCapabilities::from_adapter), so UI gating and backend deploy
 *  behavior share one source of truth and cannot drift.
 *
 *  Returns true for non-project scopes (Global / All) and false when the
 *  agent is unknown or its capabilities haven't loaded yet. */
export function canInstallAtScope(
  agent: AgentInfo | undefined,
  kind: ExtensionKind,
  scope: ScopeValue,
): boolean {
  if (scope.type !== "project") return true;
  const flags = agent?.capabilities?.project_install;
  if (!flags) return false;
  switch (kind) {
    case "skill":
      return flags.skill;
    case "mcp":
      return flags.mcp;
    case "hook":
      return flags.hook;
    case "cli":
      return flags.cli;
    default:
      return false;
  }
}
