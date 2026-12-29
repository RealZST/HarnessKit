// ZCode, the Z.ai desktop app. Paths and formats follow its docs, checked
// against the runtime the 4.2.1 app ships:
//   skills     https://zcode.z.ai/en/docs/skill
//   MCP        https://zcode.z.ai/en/docs/mcp-services
//   hooks      https://zcode.z.ai/en/docs/hooks
//   AGENTS.md  https://zcode.z.ai/en/docs/agents
//   subagents  https://zcode.z.ai/en/docs/subagents
//   commands   https://zcode.z.ai/en/docs/commands
//   plugins    https://zcode.z.ai/en/docs/plugin
// Not modelled: a project's `.zcode/config.json`, whose MCP servers and hooks
// ZCode loads once the workspace is trusted, and the plugins built into ZCode
// (see `read_plugins`).
use super::{
    AgentAdapter, HookEntry, HookFormat, HookKind, McpFormat, McpServerEntry, McpTransport,
    PluginEntry, ProjectMarker, RemoteMcpSchema,
};
use crate::models::ConfigScope;
use std::path::{Path, PathBuf};

pub struct ZcodeAdapter {
    home: PathBuf,
}

impl Default for ZcodeAdapter {
    fn default() -> Self {
        Self {
            home: crate::home_dir(),
        }
    }
}

impl ZcodeAdapter {
    #[cfg(test)]
    pub fn with_home(home: PathBuf) -> Self {
        Self { home }
    }

    /// The user's settings, MCP servers and hooks: `~/.zcode/cli/config.json`.
    fn config_file(&self) -> PathBuf {
        self.base_dir().join("cli").join("config.json")
    }

    fn parse_json(path: &Path) -> Option<serde_json::Value> {
        let content = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&content).ok()
    }
}

/// Where ZCode keeps the plugins the user installed, beside its record of
/// them (`installed_plugins.json`) and of their marketplaces.
pub(crate) fn plugin_storage_dir(base_dir: &Path) -> PathBuf {
    base_dir.join("cli").join("plugins")
}

/// `marketplace id → https://github.com/<owner>/<repo>` for the marketplaces
/// that are GitHub repositories, so a plugin is attributed to where it came
/// from. ZCode's own marketplace is served from its CDN and has no such URL.
fn marketplace_repo_urls(storage_dir: &Path) -> std::collections::HashMap<String, String> {
    ZcodeAdapter::parse_json(&storage_dir.join("known_marketplaces.json"))
        .as_ref()
        .and_then(|catalog| catalog.get("marketplaces")?.as_array())
        .into_iter()
        .flatten()
        .filter_map(|marketplace| {
            let source = marketplace.get("source")?;
            if source.get("source")?.as_str()? != "github" {
                return None;
            }
            Some((
                marketplace.get("id")?.as_str()?.to_string(),
                format!("https://github.com/{}", source.get("repo")?.as_str()?),
            ))
        })
        .collect()
}

fn timestamp(record: &serde_json::Value, key: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(record.get(key)?.as_str()?)
        .ok()
        .map(|time| time.with_timezone(&chrono::Utc))
}

/// The command line of a ZCode hook handler. A `command` handler holds it as
/// one string. A `process` handler holds the executable and its arguments
/// apart, and ZCode starts it without a shell. They are joined here into the
/// line a shell would need, since that is what another agent is given when
/// the hook is installed there.
pub(crate) fn hook_command(handler: &serde_json::Value) -> Option<String> {
    let command = handler.get("command")?.as_str()?;
    match handler.get("type")?.as_str()? {
        "command" => Some(command.to_string()),
        "process" => Some(
            std::iter::once(command.to_string())
                .chain(super::json_string_vec(handler, "args"))
                .map(|word| shell_word(&word))
                .collect::<Vec<_>>()
                .join(" "),
        ),
        _ => None,
    }
}

/// One word of a command line, quoted when it holds anything a shell would
/// act on: spaces, wildcards, `$`, `;` and the like.
fn shell_word(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        word.to_string()
    } else if cfg!(windows) {
        format!("\"{}\"", word.replace('"', "\\\""))
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

impl AgentAdapter for ZcodeAdapter {
    fn name(&self) -> &str {
        "zcode"
    }

    fn base_dir(&self) -> PathBuf {
        self.home.join(".zcode")
    }

    fn detect(&self) -> bool {
        self.base_dir().is_dir()
    }

    fn skill_dirs(&self) -> Vec<PathBuf> {
        vec![
            self.base_dir().join("skills"),
            self.home.join(".agents").join("skills"),
        ]
    }

    fn mcp_config_path(&self) -> PathBuf {
        self.config_file()
    }

    fn hook_config_path(&self) -> PathBuf {
        self.config_file()
    }

    fn mcp_fallback_path_for(&self, scope: &ConfigScope) -> Option<PathBuf> {
        // ZCode reads `.agents/mcp.json` when the `.zcode` config of the same
        // scope lists no server, and never merges the two. Only the user's
        // is given: a project's `.zcode/config.json` is not written here.
        matches!(scope, ConfigScope::Global).then(|| self.home.join(".agents").join("mcp.json"))
    }

    fn plugin_dirs(&self) -> Vec<PathBuf> {
        vec![plugin_storage_dir(&self.base_dir())]
    }

    fn hook_format(&self) -> HookFormat {
        HookFormat::Zcode
    }

    fn mcp_format(&self) -> McpFormat {
        McpFormat::Zcode
    }

    fn remote_mcp_schema(&self) -> RemoteMcpSchema {
        // `type` is "http" or "sse", beside `url` and `headers`.
        RemoteMcpSchema::TypeAndUrl
    }

    fn supports_native_mcp_toggle(&self) -> bool {
        // "Disabling a server writes `"enabled": false` to its configuration."
        true
    }

    fn translate_hook_event(&self, event: &str) -> Option<String> {
        super::hook_events::to_zcode(event)
    }

    fn read_mcp_servers(&self) -> Vec<McpServerEntry> {
        self.read_mcp_servers_from(&self.mcp_config_path())
    }

    fn read_mcp_servers_from(&self, path: &Path) -> Vec<McpServerEntry> {
        let Some(config) = Self::parse_json(path) else {
            return vec![];
        };
        let Some(servers) = config
            .get("mcp")
            .and_then(|mcp| mcp.get("servers")?.as_object())
        else {
            return vec![];
        };
        servers
            .iter()
            .map(|(name, val)| {
                // Beside its own keys ZCode takes the ones other agents'
                // configs use: `"type": "remote"` for an HTTP server,
                // `environment`, `http_headers` and `enable`.
                let own_or = |key: &'static str, other: &'static str| {
                    if val.get(key).is_some() { key } else { other }
                };
                let flag = |key: &str| val.get(key).and_then(|v| v.as_bool());
                // `type` may be left out: a `command` is then a stdio
                // server, a `url` an HTTP one.
                let (transport, url) = match super::parse_type_url(val) {
                    (_, url) if val.get("type").and_then(|v| v.as_str()) == Some("remote") => {
                        (McpTransport::Http, url)
                    }
                    parsed => parsed,
                };
                McpServerEntry {
                    name: name.clone(),
                    command: val
                        .get("command")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .into(),
                    args: super::json_string_vec(val, "args"),
                    env: super::json_string_map(val, own_or("env", "environment")),
                    transport,
                    url,
                    headers: super::json_string_map(val, own_or("headers", "http_headers")),
                    // "Servers without this field are enabled."
                    enabled: flag("enable") != Some(false) && flag("enabled") != Some(false),
                }
            })
            .collect()
    }

    /// The plugins the user installed, which ZCode records in
    /// `installed_plugins.json`. A plugin runs when `plugins.enabledPlugins`
    /// holds `true` for it, and none run while `plugins.enabled` is `false`.
    ///
    /// The plugins built into ZCode are not listed. One the user has never
    /// switched has no entry in `enabledPlugins`, and whether it is then on
    /// is decided inside ZCode, differently for each plugin, so its state
    /// cannot be read from disk. Plugins recorded for a workspace are left
    /// out with the rest of the project-level config.
    fn read_plugins(&self) -> Vec<PluginEntry> {
        let storage_dir = plugin_storage_dir(&self.base_dir());
        let Some(registry) = Self::parse_json(&storage_dir.join("installed_plugins.json")) else {
            return vec![];
        };
        let config = Self::parse_json(&self.config_file());
        let plugins = config.as_ref().and_then(|config| config.get("plugins"));
        let plugins_on = plugins.and_then(|p| p.get("enabled")?.as_bool()) != Some(false);
        let switched_on = |id: &str| {
            plugins.and_then(|p| p.get("enabledPlugins")?.get(id)?.as_bool()) == Some(true)
        };
        let repo_urls = marketplace_repo_urls(&storage_dir);

        registry
            .get("plugins")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter(|record| record.get("scope").and_then(|v| v.as_str()) == Some("user"))
            .filter_map(|record| {
                let text = |key: &str| record.get(key).and_then(|v| v.as_str());
                // The id, `<name>@<marketplace>`, is the key of every other
                // place ZCode stores something about the plugin.
                let id = text("id")?;
                let (name, marketplace) = id.rsplit_once('@')?;
                Some(PluginEntry {
                    name: name.to_string(),
                    source: marketplace.to_string(),
                    enabled: plugins_on && switched_on(id),
                    path: text("installPath").map(PathBuf::from),
                    source_url: repo_urls.get(marketplace).cloned(),
                    uri: None,
                    installed_at: timestamp(record, "installedAt"),
                    updated_at: timestamp(record, "updatedAt"),
                    base_layers: vec![],
                    pack: None,
                })
            })
            .collect()
    }

    fn read_hooks(&self) -> Vec<HookEntry> {
        self.read_hooks_from(&self.hook_config_path())
    }

    fn read_hooks_from(&self, path: &Path) -> Vec<HookEntry> {
        let Some(config) = Self::parse_json(path) else {
            return vec![];
        };
        let Some(hooks) = config.get("hooks") else {
            return vec![];
        };
        // ZCode runs this file's hooks while `hooks.enabled` is true, and
        // never while it is false. With the key left out they run only when
        // something else switches hooks on (a trusted project's config, or a
        // plugin that brings hooks), which this file cannot tell, so they
        // are listed as off. A handler whose own `enabled` is false is
        // skipped either way.
        let file_enabled = hooks.get("enabled").and_then(|v| v.as_bool()) == Some(true);
        hooks
            .get("events")
            .and_then(|v| v.as_object())
            .into_iter()
            .flatten()
            .flat_map(|(event, groups)| {
                groups
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(move |group| (event, group))
            })
            .flat_map(|(event, group)| {
                let matcher = group.get("matcher").and_then(|v| v.as_str());
                group
                    .get("hooks")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(move |handler| {
                        Some(HookEntry {
                            event: event.clone(),
                            matcher: matcher.map(String::from),
                            command: hook_command(handler)?,
                            kind: HookKind::Command,
                            enabled: file_enabled
                                && handler.get("enabled").and_then(|v| v.as_bool()) != Some(false),
                        })
                    })
            })
            .collect()
    }

    fn global_rules_files(&self) -> Vec<PathBuf> {
        vec![self.base_dir().join("AGENTS.md")]
    }

    fn global_settings_files(&self) -> Vec<PathBuf> {
        vec![self.config_file()]
    }

    fn global_subagent_files(&self) -> Vec<PathBuf> {
        super::files_with_ext(&self.base_dir().join("agents"), "md").collect()
    }

    fn global_workflow_files(&self) -> Vec<PathBuf> {
        // Slash commands: ~/.zcode/commands/<name>.md
        super::files_with_ext(&self.base_dir().join("commands"), "md").collect()
    }

    fn project_markers(&self) -> Vec<ProjectMarker> {
        // Every project-level ZCode folder sits inside `.zcode/`.
        vec![ProjectMarker::Dir(".zcode")]
    }

    fn project_rules_patterns(&self) -> Vec<String> {
        // Only the workspace root's file is read, not those of subfolders.
        vec!["AGENTS.md".into()]
    }

    fn project_settings_patterns(&self) -> Vec<String> {
        vec![".zcode/config.json".into(), "zcode.json".into()]
    }

    fn project_subagent_patterns(&self) -> Vec<String> {
        vec![".zcode/agents/*.md".into()]
    }

    fn project_workflow_patterns(&self) -> Vec<String> {
        vec![".zcode/commands/*.md".into()]
    }

    fn project_skill_dirs(&self) -> Vec<String> {
        vec![".zcode/skills".into(), ".agents/skills".into()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write_config(home: &Path, config: serde_json::Value) {
        let cli = home.join(".zcode").join("cli");
        fs::create_dir_all(&cli).unwrap();
        fs::write(cli.join("config.json"), config.to_string()).unwrap();
    }

    #[test]
    fn lists_its_own_and_the_shared_skills() {
        let home = tempfile::tempdir().unwrap();
        let adapter = ZcodeAdapter::with_home(home.path().to_path_buf());
        let add_skill = |dir: &str, name: &str| {
            let skill = home.path().join(dir).join("skills").join(name);
            fs::create_dir_all(&skill).unwrap();
            fs::write(
                skill.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: Example\n---\nInstructions"),
            )
            .unwrap();
        };
        add_skill(".agents", "shared");
        assert!(!adapter.detect());

        add_skill(".zcode", "personal");
        assert!(adapter.detect());
        let skills = crate::scanner::scan_adapter(&adapter);
        let mut names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["personal", "shared"]);
    }

    #[test]
    fn reads_each_server_with_its_transport_and_enabled_flag() {
        let home = tempfile::tempdir().unwrap();
        write_config(
            home.path(),
            serde_json::json!({ "mcp": { "servers": {
                "local": { "command": "npx", "args": ["-y", "pkg"], "env": { "KEY": "v" } },
                "remote": { "url": "https://example.com/mcp", "headers": { "X-Key": "v" } },
                "events": { "type": "sse", "url": "https://example.com/sse", "enabled": false },
                "imported": {
                    "type": "remote", "url": "https://example.com/mcp",
                    "http_headers": { "X-Key": "v" }, "enable": false,
                },
            } } }),
        );

        let servers = ZcodeAdapter::with_home(home.path().to_path_buf()).read_mcp_servers();
        let server = |name: &str| servers.iter().find(|s| s.name == name).unwrap();
        assert_eq!(servers.len(), 4);
        assert_eq!(server("local").transport, McpTransport::Stdio);
        assert_eq!(server("local").args, ["-y", "pkg"]);
        assert_eq!(server("local").env["KEY"], "v");
        assert!(server("local").enabled);
        assert_eq!(server("remote").transport, McpTransport::Http);
        assert_eq!(server("remote").headers["X-Key"], "v");
        assert_eq!(server("events").transport, McpTransport::Sse);
        assert!(!server("events").enabled);
        assert_eq!(server("imported").transport, McpTransport::Http);
        assert_eq!(server("imported").headers["X-Key"], "v");
        assert!(!server("imported").enabled);
    }

    #[test]
    fn a_hook_is_on_only_when_the_file_switch_and_its_own_flag_are() {
        let home = tempfile::tempdir().unwrap();
        let events = serde_json::json!({ "PreToolUse": [ { "matcher": "Write|Edit", "hooks": [
            { "type": "command", "command": "./check.sh" },
            { "type": "process", "command": "node", "args": ["check.mjs", "two words"], "enabled": false },
        ] } ] });
        let adapter = ZcodeAdapter::with_home(home.path().to_path_buf());

        write_config(
            home.path(),
            serde_json::json!({ "hooks": { "enabled": true, "events": events } }),
        );
        let hooks = adapter.read_hooks();
        let listed: Vec<(&str, bool)> = hooks
            .iter()
            .map(|hook| (hook.command.as_str(), hook.enabled))
            .collect();
        let joined = if cfg!(windows) {
            "node check.mjs \"two words\""
        } else {
            "node check.mjs 'two words'"
        };
        assert_eq!(listed, [("./check.sh", true), (joined, false)]);
        assert_eq!(hooks[0].event, "PreToolUse");
        assert_eq!(hooks[0].matcher.as_deref(), Some("Write|Edit"));

        write_config(
            home.path(),
            serde_json::json!({ "hooks": { "events": events } }),
        );
        assert!(adapter.read_hooks().iter().all(|hook| !hook.enabled));
    }
}
