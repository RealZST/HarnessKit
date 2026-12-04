//! Tool names as each agent spells them in a hook `matcher`.
//!
//! A matcher on a tool event names the tools the hook fires for, and agents
//! disagree on those names: Claude's `Bash` is Cursor's `Shell` and Gemini's
//! `run_shell_command`. Copying a matcher unchanged between two vocabularies
//! leaves a hook that never fires.
//!
//! Sources, read 2026-12:
//! - Claude Code: https://code.claude.com/docs/en/hooks
//! - Codex CLI:   https://developers.openai.com/codex/hooks (shell "Match as `Bash`")
//! - Qoder CLI:   https://docs.qoder.com/cli/hooks
//! - Grok Build:  https://docs.grok.com/build/features/hooks (Claude names are mapped)
//! - Copilot:     https://docs.github.com/en/copilot/reference/hooks-configuration
//! - Cursor:      https://cursor.com/docs/agent/hooks
//! - Gemini CLI:  https://geminicli.com/docs/reference/tools/

use super::hook_events;

/// The vocabulary an agent's matchers are written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolNames {
    /// Claude Code's names, which Codex, Qoder, Grok Build and Copilot's
    /// PascalCase events also match against.
    Claude,
    Cursor,
    Gemini,
    /// A vocabulary of the agent's own that has no table here yet.
    Hermes,
    Kiro,
    Windsurf,
    /// Copilot's camelCase events, which match its runtime names (`bash`).
    CopilotRuntime,
}

impl ToolNames {
    fn column(self) -> Option<usize> {
        match self {
            Self::Claude => Some(0),
            Self::Cursor => Some(1),
            Self::Gemini => Some(2),
            Self::Hermes | Self::Kiro | Self::Windsurf | Self::CopilotRuntime => None,
        }
    }
}

/// One row per tool, one column per `ToolNames::column`. `None` where the
/// agent's documentation names no equivalent.
const TOOLS: &[[Option<&str>; 3]] = &[
    [Some("Bash"), Some("Shell"), Some("run_shell_command")],
    [Some("Read"), Some("Read"), Some("read_file")],
    [Some("Write"), Some("Write"), Some("write_file")],
    [Some("Edit"), None, Some("replace")],
    [Some("Grep"), Some("Grep"), Some("grep_search")],
    [Some("Glob"), None, Some("glob")],
    [Some("WebFetch"), None, Some("web_fetch")],
    [Some("WebSearch"), None, Some("google_web_search")],
];

/// Canonical events whose matcher is a tool name. Other events match a field
/// of their own (a session source, a subagent type).
const TOOL_EVENTS: &[&str] = &[
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PermissionRequest",
];

pub struct TranslatedMatcher {
    pub matcher: String,
    /// False when any part was copied as written between two vocabularies,
    /// so the hook may not fire for the tools the source meant.
    pub exact: bool,
}

/// Rewrite the matcher of a hook on `event` from one vocabulary to another.
/// Only plain names and `|` lists of them are translated; anything else is
/// kept as written and reported through `exact`.
pub fn translate_matcher(
    matcher: &str,
    event: &str,
    from: ToolNames,
    to: ToolNames,
) -> TranslatedMatcher {
    if from == to || matcher.is_empty() || matcher == "*" {
        return TranslatedMatcher {
            matcher: matcher.to_string(),
            exact: true,
        };
    }
    let columns = from.column().zip(to.column()).filter(|_| {
        hook_events::to_claude(event)
            .is_some_and(|canonical| TOOL_EVENTS.contains(&canonical.as_str()))
    });
    let mut exact = true;
    let names: Vec<&str> = matcher
        .split('|')
        .map(|name| {
            let translated = columns.and_then(|(from, to)| {
                TOOLS
                    .iter()
                    .find(|row| row[from] == Some(name))
                    .and_then(|row| row[to])
            });
            exact &= translated.is_some();
            translated.unwrap_or(name)
        })
        .collect();
    TranslatedMatcher {
        matcher: names.join("|"),
        exact,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_names_are_rewritten_and_anything_else_is_kept_and_reported() {
        let to_gemini = translate_matcher(
            "Bash|Edit",
            "PreToolUse",
            ToolNames::Claude,
            ToolNames::Gemini,
        );
        assert_eq!(to_gemini.matcher, "run_shell_command|replace");
        assert!(to_gemini.exact);

        let from_cursor =
            translate_matcher("Shell", "preToolUse", ToolNames::Cursor, ToolNames::Claude);
        assert_eq!(from_cursor.matcher, "Bash");

        // Cursor documents no edit tool, and an MCP pattern is not a plain name.
        let partial = translate_matcher(
            "Bash|Edit|mcp__github__.*",
            "PreToolUse",
            ToolNames::Claude,
            ToolNames::Cursor,
        );
        assert_eq!(partial.matcher, "Shell|Edit|mcp__github__.*");
        assert!(!partial.exact);

        let no_table =
            translate_matcher("Bash", "PreToolUse", ToolNames::Claude, ToolNames::Hermes);
        assert_eq!(no_table.matcher, "Bash");
        assert!(!no_table.exact);

        // A session source is not a tool name, even where it spells one.
        let not_a_tool =
            translate_matcher("Read", "SessionStart", ToolNames::Claude, ToolNames::Gemini);
        assert_eq!(not_a_tool.matcher, "Read");
        assert!(!not_a_tool.exact);

        for unchanged in ["*", ""] {
            assert!(
                translate_matcher(unchanged, "PreToolUse", ToolNames::Claude, ToolNames::Kiro)
                    .exact
            );
        }
    }
}
