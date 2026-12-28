//! Centralized hook event name mapping between agents.
//!
//! Each agent uses its own event naming convention:
//! - Claude/Codex: PascalCase (Stop, PreToolUse, PostToolUse, ...)
//! - Gemini: PascalCase but different names (AfterAgent, BeforeTool, AfterTool, ...)
//! - Cursor: camelCase (stop, preToolUse, postToolUse, sessionStart, ...)
//! - Copilot: camelCase (sessionEnd, preToolUse, postToolUse, ...)
//! - Windsurf: snake_case (pre_user_prompt, post_cascade_response, ...)
//! - Antigravity: does not support hooks (use rules/workflows instead)
//!
//! This module provides a canonical intermediate form (Claude's names) and
//! per-agent translation functions.
//!
//! Official hook documentation:
//! - Claude Code: https://code.claude.com/docs/en/hooks
//! - Codex CLI:   https://developers.openai.com/codex/hooks
//! - Cursor:      https://cursor.com/docs/hooks
//! - Gemini CLI:  https://geminicli.com/docs/hooks/
//! - Copilot:     https://docs.github.com/en/copilot/how-tos/use-copilot-agents/coding-agent/use-hooks
//! - Windsurf:    https://docs.windsurf.com/windsurf/cascade/hooks
//! - Antigravity: no hook support — use rules instead: https://antigravity.google/docs/rules-workflows
//! - Kiro IDE:    https://kiro.dev/docs/hooks/
//! - ZCode:       https://zcode.z.ai/en/docs/hooks

// Canonical event names (Claude's convention) used as the internal lingua franca.
const CANONICAL_EVENTS: &[&str] = &[
    "Stop",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "UserPromptSubmit",
    "SessionStart",
    "SessionEnd",
    "Notification",
    "PreCompact",
    "PostCompact",
    "SubagentStart",
    "SubagentStop",
    "PermissionRequest",
];

/// A single mapping entry: (canonical_name, agent_name).
///
/// For events that have a true cross-agent equivalent, `canonical` is
/// `Some(<canonical (Claude) event name>)` shared across tables — e.g.
/// Cursor's `preToolUse` and Hermes' `pre_tool_call` both map to
/// `Some("PreToolUse")`.
///
/// For agent-specific events with no canonical equivalent (e.g. Windsurf's
/// `pre_run_command`, which is narrower than Claude's `PreToolUse`),
/// `canonical` is `None`: the event still passes through via
/// `to_<agent>(<own-event>)` (native-name check in `translate`), but never
/// participates in cross-agent translation. See `WINDSURF_EVENTS` for the
/// rationale.
struct EventMapping {
    canonical: Option<&'static str>,
    agent: &'static str,
}

/// Claude/Codex event mappings (identity — they use canonical names)
const CLAUDE_EVENTS: &[EventMapping] = &[
    EventMapping {
        canonical: Some("Stop"),
        agent: "Stop",
    },
    EventMapping {
        canonical: Some("PreToolUse"),
        agent: "PreToolUse",
    },
    EventMapping {
        canonical: Some("PostToolUse"),
        agent: "PostToolUse",
    },
    EventMapping {
        canonical: Some("PostToolUseFailure"),
        agent: "PostToolUseFailure",
    },
    EventMapping {
        canonical: Some("UserPromptSubmit"),
        agent: "UserPromptSubmit",
    },
    EventMapping {
        canonical: Some("SessionStart"),
        agent: "SessionStart",
    },
    EventMapping {
        canonical: Some("SessionEnd"),
        agent: "SessionEnd",
    },
    EventMapping {
        canonical: Some("Notification"),
        agent: "Notification",
    },
    EventMapping {
        canonical: Some("PreCompact"),
        agent: "PreCompact",
    },
    EventMapping {
        canonical: Some("PostCompact"),
        agent: "PostCompact",
    },
    EventMapping {
        canonical: Some("SubagentStart"),
        agent: "SubagentStart",
    },
    EventMapping {
        canonical: Some("SubagentStop"),
        agent: "SubagentStop",
    },
    EventMapping {
        canonical: Some("PermissionRequest"),
        agent: "PermissionRequest",
    },
];

/// Gemini event mappings
const GEMINI_EVENTS: &[EventMapping] = &[
    EventMapping {
        canonical: Some("Stop"),
        agent: "AfterAgent",
    },
    EventMapping {
        canonical: Some("PreToolUse"),
        agent: "BeforeTool",
    },
    EventMapping {
        canonical: Some("PostToolUse"),
        agent: "AfterTool",
    },
    EventMapping {
        canonical: Some("UserPromptSubmit"),
        agent: "BeforeAgent",
    },
    EventMapping {
        canonical: Some("SessionStart"),
        agent: "SessionStart",
    },
    EventMapping {
        canonical: Some("SessionEnd"),
        agent: "SessionEnd",
    },
    EventMapping {
        canonical: Some("Notification"),
        agent: "Notification",
    },
    EventMapping {
        canonical: Some("PreCompact"),
        agent: "PreCompress",
    },
];

/// Cursor event mappings
/// Since v2.4, Cursor supports native preToolUse/postToolUse and many more events.
/// See: https://cursor.com/docs/hooks
const CURSOR_EVENTS: &[EventMapping] = &[
    EventMapping {
        canonical: Some("Stop"),
        agent: "stop",
    },
    EventMapping {
        canonical: Some("PreToolUse"),
        agent: "preToolUse",
    },
    EventMapping {
        canonical: Some("PostToolUse"),
        agent: "postToolUse",
    },
    EventMapping {
        canonical: Some("PostToolUseFailure"),
        agent: "postToolUseFailure",
    },
    EventMapping {
        canonical: Some("UserPromptSubmit"),
        agent: "beforeSubmitPrompt",
    },
    EventMapping {
        canonical: Some("SessionStart"),
        agent: "sessionStart",
    },
    EventMapping {
        canonical: Some("SessionEnd"),
        agent: "sessionEnd",
    },
    EventMapping {
        canonical: Some("PreCompact"),
        agent: "preCompact",
    },
    EventMapping {
        canonical: Some("SubagentStart"),
        agent: "subagentStart",
    },
    EventMapping {
        canonical: Some("SubagentStop"),
        agent: "subagentStop",
    },
];

/// Copilot event mappings (VS Code / Copilot CLI use PascalCase, same as Claude)
/// Reference: https://code.visualstudio.com/docs/copilot/customization/hooks
const COPILOT_EVENTS: &[EventMapping] = &[
    EventMapping {
        canonical: Some("Stop"),
        agent: "Stop",
    },
    EventMapping {
        canonical: Some("PreToolUse"),
        agent: "PreToolUse",
    },
    EventMapping {
        canonical: Some("PostToolUse"),
        agent: "PostToolUse",
    },
    EventMapping {
        canonical: Some("UserPromptSubmit"),
        agent: "UserPromptSubmit",
    },
    EventMapping {
        canonical: Some("SessionStart"),
        agent: "SessionStart",
    },
    EventMapping {
        canonical: Some("SubagentStart"),
        agent: "SubagentStart",
    },
    EventMapping {
        canonical: Some("SubagentStop"),
        agent: "SubagentStop",
    },
];

/// Windsurf event mappings.
///
/// Windsurf provides 12 hook events; only 2 have a strict functional equivalent
/// in the canonical (Claude) taxonomy. The other 10 are listed with
/// `canonical: None`, which makes `to_windsurf(<windsurf-event>)` work as a
/// passthrough while cross-agent translation returns `None`.
///
/// Why so few mappings? Windsurf splits "tool use" into 4 narrow categories
/// (`read_code` / `write_code` / `run_command` / `mcp_tool_use`) while Claude's
/// `PreToolUse` covers all tools. Mapping any single Windsurf category to
/// `PreToolUse`/`PostToolUse` would silently change a hook's trigger set when
/// deployed across agents (over-fire in one direction, under-fire in the other),
/// breaking the "deploy a hook unchanged across agents" contract.
///
/// Reference: https://docs.windsurf.com/windsurf/cascade/hooks
const WINDSURF_EVENTS: &[EventMapping] = &[
    // --- Mapped (functionally equivalent to a canonical event) ---
    EventMapping {
        canonical: Some("UserPromptSubmit"),
        agent: "pre_user_prompt",
    },
    EventMapping {
        canonical: Some("Stop"),
        agent: "post_cascade_response",
    },
    // --- Windsurf-specific (no canonical equivalent; passthrough only) ---
    EventMapping {
        canonical: None,
        agent: "pre_read_code",
    },
    EventMapping {
        canonical: None,
        agent: "post_read_code",
    },
    EventMapping {
        canonical: None,
        agent: "pre_write_code",
    },
    EventMapping {
        canonical: None,
        agent: "post_write_code",
    },
    EventMapping {
        canonical: None,
        agent: "pre_run_command",
    },
    EventMapping {
        canonical: None,
        agent: "post_run_command",
    },
    EventMapping {
        canonical: None,
        agent: "pre_mcp_tool_use",
    },
    EventMapping {
        canonical: None,
        agent: "post_mcp_tool_use",
    },
    EventMapping {
        canonical: None,
        agent: "post_cascade_response_with_transcript",
    },
    EventMapping {
        canonical: None,
        agent: "post_setup_worktree",
    },
];

/// Hermes event mappings. Lifecycle events from ~/.hermes/config.yaml `hooks:`.
/// Reference: https://hermes-agent.nousresearch.com/docs/user-guide/features/hooks
const HERMES_EVENTS: &[EventMapping] = &[
    // --- Mapped (canonical equivalents) ---
    EventMapping {
        canonical: Some("PreToolUse"),
        agent: "pre_tool_call",
    },
    EventMapping {
        canonical: Some("PostToolUse"),
        agent: "post_tool_call",
    },
    EventMapping {
        canonical: Some("SessionStart"),
        agent: "on_session_start",
    },
    EventMapping {
        canonical: Some("SessionEnd"),
        agent: "on_session_end",
    },
    EventMapping {
        canonical: Some("SubagentStop"),
        agent: "subagent_stop",
    },
    // --- Hermes-specific (no canonical equivalent; passthrough only) ---
    EventMapping {
        canonical: None,
        agent: "pre_llm_call",
    },
    EventMapping {
        canonical: None,
        agent: "post_llm_call",
    },
    EventMapping {
        canonical: None,
        agent: "on_session_finalize",
    },
    EventMapping {
        canonical: None,
        agent: "on_session_reset",
    },
];

/// Kiro IDE Agent Hook mappings.
/// Reference: https://kiro.dev/docs/hooks/
const KIRO_EVENTS: &[EventMapping] = &[
    EventMapping {
        canonical: Some("SessionStart"),
        agent: "SessionStart",
    },
    EventMapping {
        canonical: Some("Stop"),
        agent: "Stop",
    },
    EventMapping {
        canonical: Some("PreToolUse"),
        agent: "PreToolUse",
    },
    EventMapping {
        canonical: Some("PostToolUse"),
        agent: "PostToolUse",
    },
    EventMapping {
        canonical: Some("UserPromptSubmit"),
        agent: "UserPromptSubmit",
    },
    // Kiro-specific triggers.
    EventMapping {
        canonical: None,
        agent: "PreTaskExec",
    },
    EventMapping {
        canonical: None,
        agent: "PostTaskExec",
    },
    EventMapping {
        canonical: None,
        agent: "PostFileCreate",
    },
    EventMapping {
        canonical: None,
        agent: "PostFileSave",
    },
    EventMapping {
        canonical: None,
        agent: "PostFileDelete",
    },
];

/// Grok Build: Claude PascalCase plus Grok-only events. Those extras have no
/// cross-agent equivalent (`canonical: None`) so they passthrough to Grok
/// and translate to None elsewhere.
const GROK_EVENTS: &[EventMapping] = &[
    EventMapping {
        canonical: Some("Stop"),
        agent: "Stop",
    },
    EventMapping {
        canonical: Some("PreToolUse"),
        agent: "PreToolUse",
    },
    EventMapping {
        canonical: Some("PostToolUse"),
        agent: "PostToolUse",
    },
    EventMapping {
        canonical: Some("PostToolUseFailure"),
        agent: "PostToolUseFailure",
    },
    EventMapping {
        canonical: Some("UserPromptSubmit"),
        agent: "UserPromptSubmit",
    },
    EventMapping {
        canonical: Some("SessionStart"),
        agent: "SessionStart",
    },
    EventMapping {
        canonical: Some("SessionEnd"),
        agent: "SessionEnd",
    },
    EventMapping {
        canonical: Some("Notification"),
        agent: "Notification",
    },
    EventMapping {
        canonical: Some("PreCompact"),
        agent: "PreCompact",
    },
    EventMapping {
        canonical: Some("PostCompact"),
        agent: "PostCompact",
    },
    EventMapping {
        canonical: Some("SubagentStart"),
        agent: "SubagentStart",
    },
    EventMapping {
        canonical: Some("SubagentStop"),
        agent: "SubagentStop",
    },
    EventMapping {
        canonical: None,
        agent: "PermissionDenied",
    },
    EventMapping {
        canonical: None,
        agent: "StopFailure",
    },
    EventMapping {
        canonical: None,
        agent: "StopCancelled",
    },
    EventMapping {
        canonical: None,
        agent: "SubagentEnd",
    },
];

/// Translate an event name from any agent's convention to the target agent's convention.
/// Returns None if the event has no equivalent in the target agent.
fn translate(
    event: &str,
    from_table: &[EventMapping],
    to_table: &[EventMapping],
) -> Option<String> {
    // First check if it's already a native name in the target table
    if to_table.iter().any(|m| m.agent == event) {
        return Some(event.to_string());
    }
    // Find canonical form from source table. An agent-specific event
    // (canonical: None) has no cross-agent equivalent, so it can only
    // succeed via the native-name check above.
    let canonical = match from_table.iter().find(|m| m.agent == event) {
        Some(mapping) => mapping.canonical?,
        // Also check if the event is already in canonical form
        None => CANONICAL_EVENTS.iter().find(|&&c| c == event).copied()?,
    };
    // Map canonical to target
    to_table
        .iter()
        .find(|m| m.canonical == Some(canonical))
        .map(|m| m.agent.to_string())
}

/// Translate an event name to Claude/Codex convention.
pub fn to_claude(event: &str) -> Option<String> {
    // Try all source tables
    translate(event, CLAUDE_EVENTS, CLAUDE_EVENTS)
        .or_else(|| translate(event, GEMINI_EVENTS, CLAUDE_EVENTS))
        .or_else(|| translate(event, CURSOR_EVENTS, CLAUDE_EVENTS))
        .or_else(|| translate(event, COPILOT_EVENTS, CLAUDE_EVENTS))
        .or_else(|| translate(event, WINDSURF_EVENTS, CLAUDE_EVENTS))
        .or_else(|| translate(event, HERMES_EVENTS, CLAUDE_EVENTS))
        .or_else(|| translate(event, KIRO_EVENTS, CLAUDE_EVENTS))
        .or_else(|| translate(event, GROK_EVENTS, CLAUDE_EVENTS))
}

/// Translate an event name to Gemini convention.
pub fn to_gemini(event: &str) -> Option<String> {
    translate(event, GEMINI_EVENTS, GEMINI_EVENTS)
        .or_else(|| translate(event, CLAUDE_EVENTS, GEMINI_EVENTS))
        .or_else(|| translate(event, CURSOR_EVENTS, GEMINI_EVENTS))
        .or_else(|| translate(event, COPILOT_EVENTS, GEMINI_EVENTS))
        .or_else(|| translate(event, WINDSURF_EVENTS, GEMINI_EVENTS))
        .or_else(|| translate(event, HERMES_EVENTS, GEMINI_EVENTS))
        .or_else(|| translate(event, KIRO_EVENTS, GEMINI_EVENTS))
        .or_else(|| translate(event, GROK_EVENTS, GEMINI_EVENTS))
}

/// Translate an event name to Cursor convention.
pub fn to_cursor(event: &str) -> Option<String> {
    translate(event, CURSOR_EVENTS, CURSOR_EVENTS)
        .or_else(|| translate(event, CLAUDE_EVENTS, CURSOR_EVENTS))
        .or_else(|| translate(event, GEMINI_EVENTS, CURSOR_EVENTS))
        .or_else(|| translate(event, COPILOT_EVENTS, CURSOR_EVENTS))
        .or_else(|| translate(event, WINDSURF_EVENTS, CURSOR_EVENTS))
        .or_else(|| translate(event, HERMES_EVENTS, CURSOR_EVENTS))
        .or_else(|| translate(event, KIRO_EVENTS, CURSOR_EVENTS))
        .or_else(|| translate(event, GROK_EVENTS, CURSOR_EVENTS))
}

/// Translate an event name to Copilot convention.
pub fn to_copilot(event: &str) -> Option<String> {
    translate(event, COPILOT_EVENTS, COPILOT_EVENTS)
        .or_else(|| translate(event, CLAUDE_EVENTS, COPILOT_EVENTS))
        .or_else(|| translate(event, GEMINI_EVENTS, COPILOT_EVENTS))
        .or_else(|| translate(event, CURSOR_EVENTS, COPILOT_EVENTS))
        .or_else(|| translate(event, WINDSURF_EVENTS, COPILOT_EVENTS))
        .or_else(|| translate(event, HERMES_EVENTS, COPILOT_EVENTS))
        .or_else(|| translate(event, KIRO_EVENTS, COPILOT_EVENTS))
        .or_else(|| translate(event, GROK_EVENTS, COPILOT_EVENTS))
}

/// Translate an event name to Windsurf convention.
pub fn to_windsurf(event: &str) -> Option<String> {
    translate(event, WINDSURF_EVENTS, WINDSURF_EVENTS)
        .or_else(|| translate(event, CLAUDE_EVENTS, WINDSURF_EVENTS))
        .or_else(|| translate(event, GEMINI_EVENTS, WINDSURF_EVENTS))
        .or_else(|| translate(event, CURSOR_EVENTS, WINDSURF_EVENTS))
        .or_else(|| translate(event, COPILOT_EVENTS, WINDSURF_EVENTS))
        .or_else(|| translate(event, HERMES_EVENTS, WINDSURF_EVENTS))
        .or_else(|| translate(event, KIRO_EVENTS, WINDSURF_EVENTS))
        .or_else(|| translate(event, GROK_EVENTS, WINDSURF_EVENTS))
}

/// Translate an event name to Hermes convention.
pub fn to_hermes(event: &str) -> Option<String> {
    translate(event, HERMES_EVENTS, HERMES_EVENTS)
        .or_else(|| translate(event, CLAUDE_EVENTS, HERMES_EVENTS))
        .or_else(|| translate(event, GEMINI_EVENTS, HERMES_EVENTS))
        .or_else(|| translate(event, CURSOR_EVENTS, HERMES_EVENTS))
        .or_else(|| translate(event, COPILOT_EVENTS, HERMES_EVENTS))
        .or_else(|| translate(event, WINDSURF_EVENTS, HERMES_EVENTS))
        .or_else(|| translate(event, KIRO_EVENTS, HERMES_EVENTS))
        .or_else(|| translate(event, GROK_EVENTS, HERMES_EVENTS))
}

/// Translate an event name to Kiro IDE convention.
pub fn to_kiro(event: &str) -> Option<String> {
    translate(event, KIRO_EVENTS, KIRO_EVENTS)
        .or_else(|| translate(event, CLAUDE_EVENTS, KIRO_EVENTS))
        .or_else(|| translate(event, GEMINI_EVENTS, KIRO_EVENTS))
        .or_else(|| translate(event, CURSOR_EVENTS, KIRO_EVENTS))
        .or_else(|| translate(event, COPILOT_EVENTS, KIRO_EVENTS))
        .or_else(|| translate(event, WINDSURF_EVENTS, KIRO_EVENTS))
        .or_else(|| translate(event, HERMES_EVENTS, KIRO_EVENTS))
        .or_else(|| translate(event, GROK_EVENTS, KIRO_EVENTS))
}

/// Translate an event name to Grok Build convention (Claude PascalCase
/// plus Grok-only events).
pub fn to_grok(event: &str) -> Option<String> {
    translate(event, GROK_EVENTS, GROK_EVENTS)
        .or_else(|| translate(event, CLAUDE_EVENTS, GROK_EVENTS))
        .or_else(|| translate(event, GEMINI_EVENTS, GROK_EVENTS))
        .or_else(|| translate(event, CURSOR_EVENTS, GROK_EVENTS))
        .or_else(|| translate(event, COPILOT_EVENTS, GROK_EVENTS))
        .or_else(|| translate(event, WINDSURF_EVENTS, GROK_EVENTS))
        .or_else(|| translate(event, HERMES_EVENTS, GROK_EVENTS))
        .or_else(|| translate(event, KIRO_EVENTS, GROK_EVENTS))
}

/// The events ZCode runs, under Claude's names. Its config schema rejects any
/// other key under `hooks.events`, and with it the whole file.
const ZCODE_EVENTS: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PermissionRequest",
    "PostToolUse",
    "PostToolUseFailure",
    "Stop",
];

/// Translate an event name to ZCode convention: Claude's name, for the events
/// ZCode has.
pub fn to_zcode(event: &str) -> Option<String> {
    to_claude(event).filter(|name| ZCODE_EVENTS.contains(&name.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_to_gemini() {
        assert_eq!(to_gemini("Stop"), Some("AfterAgent".into()));
        assert_eq!(to_gemini("PreToolUse"), Some("BeforeTool".into()));
    }

    #[test]
    fn gemini_to_claude() {
        assert_eq!(to_claude("AfterAgent"), Some("Stop".into()));
        assert_eq!(to_claude("BeforeTool"), Some("PreToolUse".into()));
    }

    #[test]
    fn cursor_to_gemini() {
        assert_eq!(to_gemini("stop"), Some("AfterAgent".into()));
        assert_eq!(to_gemini("preToolUse"), Some("BeforeTool".into()));
        assert_eq!(to_gemini("postToolUse"), Some("AfterTool".into()));
    }

    #[test]
    fn copilot_to_cursor() {
        assert_eq!(to_cursor("PreToolUse"), Some("preToolUse".into()));
        assert_eq!(to_cursor("Stop"), Some("stop".into()));
    }

    #[test]
    fn windsurf_round_trips_supported_events() {
        assert_eq!(
            to_windsurf("UserPromptSubmit"),
            Some("pre_user_prompt".into())
        );
        assert_eq!(to_windsurf("Stop"), Some("post_cascade_response".into()));
        assert_eq!(
            to_claude("pre_user_prompt"),
            Some("UserPromptSubmit".into())
        );
        assert_eq!(to_claude("post_cascade_response"), Some("Stop".into()));
    }

    #[test]
    fn passthrough_native() {
        assert_eq!(to_claude("Stop"), Some("Stop".into()));
        assert_eq!(to_gemini("AfterAgent"), Some("AfterAgent".into()));
        assert_eq!(to_cursor("stop"), Some("stop".into()));
        assert_eq!(to_copilot("PreToolUse"), Some("PreToolUse".into()));
        assert_eq!(
            to_windsurf("pre_user_prompt"),
            Some("pre_user_prompt".into())
        );
    }

    #[test]
    fn unsupported_event() {
        assert_eq!(to_cursor("Notification"), None);
        assert_eq!(to_gemini("PermissionRequest"), None);
        assert_eq!(to_windsurf("PreToolUse"), None);
    }

    #[test]
    fn kiro_events_translate_and_passthrough() {
        assert_eq!(to_kiro("PostFileSave"), Some("PostFileSave".into()));
        assert_eq!(to_kiro("PreTaskExec"), Some("PreTaskExec".into()));
        assert_eq!(to_kiro("BeforeTool"), Some("PreToolUse".into()));
        assert_eq!(to_claude("PostFileSave"), None);
        assert_eq!(to_kiro("pre_run_command"), None);
    }

    /// The 10 Windsurf-specific events have no canonical equivalent;
    /// they must passthrough when the target agent is Windsurf itself.
    #[test]
    fn windsurf_specific_events_passthrough_to_self() {
        let specific = [
            "pre_read_code",
            "post_read_code",
            "pre_write_code",
            "post_write_code",
            "pre_run_command",
            "post_run_command",
            "pre_mcp_tool_use",
            "post_mcp_tool_use",
            "post_cascade_response_with_transcript",
            "post_setup_worktree",
        ];
        for event in specific {
            assert_eq!(
                to_windsurf(event),
                Some(event.to_string()),
                "to_windsurf passthrough failed for '{}'",
                event
            );
        }
    }

    /// Windsurf-specific events have no semantic equivalent on other agents;
    /// translating them must return None to avoid silently changing trigger
    /// sets when a hook is deployed across agents.
    #[test]
    fn windsurf_specific_events_do_not_cross_translate() {
        let specific = [
            "pre_read_code",
            "post_read_code",
            "pre_write_code",
            "post_write_code",
            "pre_run_command",
            "post_run_command",
            "pre_mcp_tool_use",
            "post_mcp_tool_use",
            "post_cascade_response_with_transcript",
            "post_setup_worktree",
        ];
        for event in specific {
            assert_eq!(to_claude(event), None, "to_claude leaked for '{}'", event);
            assert_eq!(to_gemini(event), None, "to_gemini leaked for '{}'", event);
            assert_eq!(to_cursor(event), None, "to_cursor leaked for '{}'", event);
            assert_eq!(to_copilot(event), None, "to_copilot leaked for '{}'", event);
        }
    }

    /// Claude's `PreToolUse`/`PostToolUse` (and the equivalent events on Gemini,
    /// Cursor, Copilot) cover all tools, while Windsurf splits tool events into
    /// 4 narrow categories (read_code/write_code/run_command/mcp_tool_use).
    /// Mapping them would silently change the trigger set of a deployed hook
    /// (over-fire or under-fire), so the translation must return None for every
    /// agent's tool event.
    #[test]
    fn tool_events_from_any_agent_do_not_map_to_windsurf() {
        // Claude / Copilot (PascalCase)
        assert_eq!(to_windsurf("PreToolUse"), None);
        assert_eq!(to_windsurf("PostToolUse"), None);
        // Gemini (PascalCase, different names)
        assert_eq!(to_windsurf("BeforeTool"), None);
        assert_eq!(to_windsurf("AfterTool"), None);
        // Cursor (camelCase)
        assert_eq!(to_windsurf("preToolUse"), None);
        assert_eq!(to_windsurf("postToolUse"), None);
    }

    #[test]
    fn test_hermes_event_translation() {
        // canonical → hermes
        assert_eq!(to_hermes("PreToolUse").as_deref(), Some("pre_tool_call"));
        assert_eq!(to_hermes("PostToolUse").as_deref(), Some("post_tool_call"));
        assert_eq!(
            to_hermes("SessionStart").as_deref(),
            Some("on_session_start")
        );
        assert_eq!(to_hermes("SubagentStop").as_deref(), Some("subagent_stop"));
        // hermes native passthrough
        assert_eq!(to_hermes("pre_tool_call").as_deref(), Some("pre_tool_call"));
        // hermes → claude (cross-agent)
        assert_eq!(to_claude("pre_tool_call").as_deref(), Some("PreToolUse"));
        // hermes-specific event has no canonical equivalent
        assert_eq!(to_claude("pre_llm_call"), None);
        // but passes through to itself
        assert_eq!(to_hermes("pre_llm_call").as_deref(), Some("pre_llm_call"));
    }

    #[test]
    fn grok_events_translate_and_passthrough() {
        assert_eq!(to_grok("PreToolUse"), Some("PreToolUse".into()));
        assert_eq!(to_grok("BeforeTool"), Some("PreToolUse".into()));
        assert_eq!(to_grok("PermissionDenied"), Some("PermissionDenied".into()));
        assert_eq!(to_grok("StopFailure"), Some("StopFailure".into()));
        assert_eq!(to_claude("PermissionDenied"), None);
        assert_eq!(to_grok("pre_run_command"), None);
    }

    #[test]
    fn zcode_takes_its_own_events_and_refuses_the_rest() {
        assert_eq!(to_zcode("PreToolUse"), Some("PreToolUse".into()));
        assert_eq!(to_zcode("preToolUse"), Some("PreToolUse".into())); // Cursor
        assert_eq!(to_zcode("SessionEnd"), None);
        assert_eq!(to_zcode("SubagentStop"), None);
    }
}
