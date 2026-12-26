// ZCode: desktop/CLI agent with config root `~/.zcode`, config file at
// `~/.zcode/cli/config.json` (note the `cli/` segment).
//
// Layout verified against the local install on Windows (2026-12-23):
// - Skills: `~/.agents/skills` (Universal Agent Skills alias); plugin-bundled
//   skills sit under `~/.zcode/cli/plugins/cache/<marketplace>/<name>/<ver>/skills`.
//   Project skills: `.agents/skills`.
// - MCP: `config.json` -> `mcp.servers.<name>`, entries carry a `type`
//   discriminator: `{type:"stdio",command,args,env}` or `{type:"http",url,headers}`.
//   The same TypeAndUrl spelling Qoder/Claude use, just nested under `mcp`.
// - Plugins: `config.json` -> `plugins.enabledPlugins` maps `name@marketplace`
//   to a bool; payloads live in `plugins/cache/<marketplace>/<name>/<version>/`.
// - Hooks: `config.json` -> `hooks: { enabled, events: { "<Event>": [
//   {matcher?, hooks: [{type:"command"|"process", command, args?, timeoutMs?}]} ] } }`.
//   Configuration-file hooks only run when `hooks.enabled` is true (ZCode docs,
//   verified 2026-12-23). HarnessKit maps the `command` form to its single
//   command-string model; `process` handlers read as executable + args.
// - Global rules: `~/.zcode/AGENTS.md`; project rules: `AGENTS.md`.

use super::{
    AgentAdapter, HookEntry, HookFormat, HookKind, McpServerEntry, PluginEntry, ProjectMarker,
    RemoteMcpSchema,
};
use std::path::{Path, PathBuf};

/// Severity for a ZCode config diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ZcodeDiagnosticSeverity {
    Info,
    Warning,
    Error,
}

/// One structured finding about `~/.zcode/cli/config.json`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ZcodeDiagnostic {
    pub severity: ZcodeDiagnosticSeverity,
    pub code: String,
    pub message: String,
}

/// Overall state of the ZCode config file, so a missing file, an empty file and
/// a corrupted file are distinguishable instead of all reading as "no entries".
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ZcodeConfigState {
    Missing,
    Empty,
    Valid,
    Corrupted,
    Unreadable,
}

/// Result of inspecting the ZCode config file without modifying it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZcodeConfigReport {
    pub path: PathBuf,
    pub state: ZcodeConfigState,
    pub diagnostics: Vec<ZcodeDiagnostic>,
}

impl ZcodeConfigReport {
    /// True when the config cannot be trusted as a whole (unreadable, invalid
    /// JSON, non-object root, or a malformed top-level section).
    pub fn has_errors(&self) -> bool {
        self.state == ZcodeConfigState::Corrupted || self.state == ZcodeConfigState::Unreadable
    }
}

pub struct ZcodeAdapter {
    home: PathBuf,
    config_dir: PathBuf,
}

impl ZcodeAdapter {
    pub fn new() -> Self {
        Self::with_config_dir(crate::home_dir(), None)
    }

    /// Test/construction helper matching the other adapters' `with_home`.
    pub fn with_home(home: PathBuf) -> Self {
        Self::with_config_dir(home, None)
    }

    pub fn with_config_dir(home: PathBuf, config_dir: Option<PathBuf>) -> Self {
        let config_dir = config_dir
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| home.join(".zcode").join("cli"));
        Self { home, config_dir }
    }

    fn parse_json(path: &Path) -> Option<serde_json::Value> {
        let content = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&content).ok()
    }

    /// Inspect the config file and report structured diagnostics. Read methods
    /// keep returning empty collections on failure for trait compatibility;
    /// this report lets callers distinguish missing/empty/corrupted configs.
    pub fn diagnose_config(&self) -> ZcodeConfigReport {
        use ZcodeConfigState::{Corrupted, Empty, Missing, Unreadable, Valid};
        use ZcodeDiagnosticSeverity::{Error, Info, Warning};

        let path = self.mcp_config_path();
        let mut report = ZcodeConfigReport {
            path: path.clone(),
            state: Valid,
            diagnostics: Vec::new(),
        };

        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                report.state = Missing;
                report.diagnostics.push(ZcodeDiagnostic {
                    severity: Info,
                    code: "config_missing".into(),
                    message: format!("ZCode config not found: {}", path.display()),
                });
                return report;
            }
            Err(err) => {
                report.state = Unreadable;
                report.diagnostics.push(ZcodeDiagnostic {
                    severity: Error,
                    code: "config_unreadable".into(),
                    message: format!("Cannot read ZCode config {}: {err}", path.display()),
                });
                return report;
            }
        };

        if content.trim().is_empty() {
            report.state = Empty;
            report.diagnostics.push(ZcodeDiagnostic {
                severity: Info,
                code: "config_empty".into(),
                message: "ZCode config is empty; reads treat it as an empty object.".into(),
            });
            return report;
        }

        let root: serde_json::Value = match serde_json::from_str(&content) {
            Ok(root) => root,
            Err(err) => {
                report.state = Corrupted;
                report.diagnostics.push(ZcodeDiagnostic {
                    severity: Error,
                    code: "invalid_json".into(),
                    message: format!("Invalid JSON in ZCode config: {err}"),
                });
                return report;
            }
        };
        let Some(root_obj) = root.as_object() else {
            report.state = Corrupted;
            report.diagnostics.push(ZcodeDiagnostic {
                severity: Error,
                code: "root_not_object".into(),
                message: "ZCode config root is not a JSON object.".into(),
            });
            return report;
        };

        let push = |diagnostics: &mut Vec<ZcodeDiagnostic>,
                    severity: ZcodeDiagnosticSeverity,
                    code: &str,
                    message: String| {
            diagnostics.push(ZcodeDiagnostic {
                severity,
                code: code.to_string(),
                message,
            });
        };

        if let Some(mcp) = root_obj.get("mcp") {
            match mcp.as_object() {
                None => push(
                    &mut report.diagnostics,
                    Error,
                    "mcp_not_object",
                    "`mcp` is present but is not an object.".into(),
                ),
                Some(mcp_obj) => {
                    if let Some(servers) = mcp_obj.get("servers") {
                        match servers.as_object() {
                            None => push(
                                &mut report.diagnostics,
                                Error,
                                "mcp_servers_not_object",
                                "`mcp.servers` is present but is not an object.".into(),
                            ),
                            Some(servers) => {
                                for (name, entry) in servers {
                                    if !entry.is_object() {
                                        push(
                                            &mut report.diagnostics,
                                            Warning,
                                            "mcp_server_entry_invalid",
                                            format!(
                                                "`mcp.servers.{name}` is not an object and is ignored."
                                            ),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if let Some(hooks) = root_obj.get("hooks") {
            match hooks.as_object() {
                None => push(
                    &mut report.diagnostics,
                    Error,
                    "hooks_not_object",
                    "`hooks` is present but is not an object.".into(),
                ),
                Some(hooks_obj) => {
                    match hooks_obj.get("enabled") {
                        None => push(
                            &mut report.diagnostics,
                            Info,
                            "hooks_disabled",
                            "`hooks.enabled` is absent; ZCode config-file hooks are disabled."
                                .into(),
                        ),
                        Some(value) => match value.as_bool() {
                            Some(true) => {}
                            Some(false) => push(
                                &mut report.diagnostics,
                                Info,
                                "hooks_disabled",
                                "`hooks.enabled` is false; ZCode config-file hooks are disabled."
                                    .into(),
                            ),
                            None => push(
                                &mut report.diagnostics,
                                Error,
                                "hooks_enabled_not_bool",
                                "`hooks.enabled` is present but is not a boolean.".into(),
                            ),
                        },
                    }
                    if let Some(events) = hooks_obj.get("events") {
                        match events.as_object() {
                            None => push(
                                &mut report.diagnostics,
                                Error,
                                "hooks_events_not_object",
                                "`hooks.events` is present but is not an object.".into(),
                            ),
                            Some(events_obj) => {
                                for (event, groups) in events_obj {
                                    let Some(groups) = groups.as_array() else {
                                        push(
                                            &mut report.diagnostics,
                                            Warning,
                                            "hook_event_not_array",
                                            format!(
                                                "`hooks.events.{event}` is not an array and is ignored."
                                            ),
                                        );
                                        continue;
                                    };
                                    for (group_index, group) in groups.iter().enumerate() {
                                        let Some(group_obj) = group.as_object() else {
                                            push(
                                                &mut report.diagnostics,
                                                Warning,
                                                "hook_group_invalid",
                                                format!(
                                                    "`hooks.events.{event}[{group_index}]` is not an object and is ignored."
                                                ),
                                            );
                                            continue;
                                        };
                                        let Some(handlers) = group_obj
                                            .get("hooks")
                                            .and_then(|value| value.as_array())
                                        else {
                                            push(
                                                &mut report.diagnostics,
                                                Warning,
                                                "hook_group_missing_hooks",
                                                format!(
                                                    "`hooks.events.{event}[{group_index}].hooks` is missing or not an array."
                                                ),
                                            );
                                            continue;
                                        };
                                        for (handler_index, handler) in handlers.iter().enumerate()
                                        {
                                            if super::zcode_hook_command(handler).is_none() {
                                                let handler_type = handler
                                                    .get("type")
                                                    .and_then(|value| value.as_str())
                                                    .unwrap_or("<missing>");
                                                push(
                                                    &mut report.diagnostics,
                                                    Warning,
                                                    "hook_handler_invalid",
                                                    format!(
                                                        "`hooks.events.{event}[{group_index}].hooks[{handler_index}]` has unsupported type `{handler_type}` and is ignored."
                                                    ),
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if let Some(plugins) = root_obj.get("plugins") {
            match plugins.as_object() {
                None => push(
                    &mut report.diagnostics,
                    Error,
                    "plugins_not_object",
                    "`plugins` is present but is not an object.".into(),
                ),
                Some(plugins_obj) => {
                    if let Some(enabled_plugins) = plugins_obj.get("enabledPlugins") {
                        match enabled_plugins.as_object() {
                            None => push(
                                &mut report.diagnostics,
                                Error,
                                "plugins_enabled_plugins_not_object",
                                "`plugins.enabledPlugins` is present but is not an object.".into(),
                            ),
                            Some(enabled_map) => {
                                let cache_root = self.base_dir().join("plugins").join("cache");
                                for (key, value) in enabled_map {
                                    if !value.is_boolean() {
                                        push(
                                            &mut report.diagnostics,
                                            Warning,
                                            "plugin_enabled_not_bool",
                                            format!(
                                                "`plugins.enabledPlugins.{key}` is not a boolean; read as enabled."
                                            ),
                                        );
                                    }
                                    let (name, marketplace) =
                                        key.split_once('@').unwrap_or((key.as_str(), ""));
                                    let plugin_dir = cache_root.join(marketplace).join(name);
                                    if !plugin_dir.is_dir() {
                                        push(
                                            &mut report.diagnostics,
                                            Warning,
                                            "plugin_cache_missing",
                                            format!(
                                                "Plugin payload for `{key}` is missing at `plugins/cache/{marketplace}/{name}`."
                                            ),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if report
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == Error)
        {
            report.state = Corrupted;
        }
        report
    }
}

impl AgentAdapter for ZcodeAdapter {
    fn name(&self) -> &str {
        "zcode"
    }

    fn base_dir(&self) -> PathBuf {
        self.config_dir.clone()
    }

    fn detect(&self) -> bool {
        // The user root (~/.zcode) is the real install marker; config may live
        // one level deeper in cli/. Detect on the root so a partial install
        // still shows up.
        self.home.join(".zcode").exists()
    }

    fn skill_dirs(&self) -> Vec<PathBuf> {
        vec![self.home.join(".agents").join("skills")]
    }

    fn project_skill_dirs(&self) -> Vec<String> {
        vec![".agents/skills".into()]
    }

    fn project_markers(&self) -> Vec<ProjectMarker> {
        vec![ProjectMarker::Dir(".agents/skills")]
    }

    fn project_rules_patterns(&self) -> Vec<String> {
        vec!["AGENTS.md".into()]
    }

    fn plugin_dirs(&self) -> Vec<PathBuf> {
        // Plugins are manifest rows in `plugins.enabledPlugins`, not HK-owned
        // directories: the app owns `plugins/cache/<marketplace>/<name>/<ver>`
        // and toggles state in config.json.
        vec![]
    }

    fn mcp_config_path(&self) -> PathBuf {
        self.base_dir().join("config.json")
    }

    fn hook_config_path(&self) -> PathBuf {
        self.base_dir().join("config.json")
    }

    fn hook_format(&self) -> HookFormat {
        HookFormat::Zcode
    }

    fn mcp_format(&self) -> super::McpFormat {
        super::McpFormat::Zcode
    }

    fn remote_mcp_schema(&self) -> RemoteMcpSchema {
        RemoteMcpSchema::TypeAndUrl
    }

    fn read_mcp_servers(&self) -> Vec<McpServerEntry> {
        self.read_mcp_servers_from(&self.mcp_config_path())
    }

    fn read_mcp_servers_from(&self, path: &Path) -> Vec<McpServerEntry> {
        let Some(settings) = Self::parse_json(path) else {
            return vec![];
        };
        let Some(servers) = settings
            .get("mcp")
            .and_then(|m| m.get("servers"))
            .and_then(|v| v.as_object())
        else {
            return vec![];
        };
        servers
            .iter()
            .filter_map(|(name, val)| {
                // Skip malformed entries instead of showing an empty stdio
                // server; `diagnose_config` reports them as diagnostics.
                if !val.is_object() {
                    return None;
                }
                let (transport, url) = super::parse_type_url(val);
                Some(McpServerEntry {
                    name: name.clone(),
                    command: val
                        .get("command")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .into(),
                    args: super::json_string_vec(val, "args"),
                    env: super::json_string_map(val, "env"),
                    transport,
                    url,
                    headers: super::json_string_map(val, "headers"),
                    enabled: true,
                })
            })
            .collect()
    }

    fn read_hooks(&self) -> Vec<HookEntry> {
        self.read_hooks_from(&self.hook_config_path())
    }

    fn read_hooks_from(&self, path: &Path) -> Vec<HookEntry> {
        // Entries are listed even when `hooks.enabled` is false: that flag is
        // a global run switch, not a per-hook state, and `HookEntry.enabled`
        // cannot be toggled back without a saved snapshot. `diagnose_config`
        // reports `hooks_disabled` separately so callers can warn about it.
        let Some(settings) = Self::parse_json(path) else {
            return vec![];
        };
        let Some(events) = settings
            .get("hooks")
            .and_then(|h| h.get("events"))
            .and_then(|v| v.as_object())
        else {
            return vec![];
        };
        let mut entries = Vec::new();
        for (event, hook_list) in events {
            let Some(arr) = hook_list.as_array() else {
                continue;
            };
            for group in arr {
                let matcher = group
                    .get("matcher")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let Some(handlers) = group.get("hooks").and_then(|v| v.as_array()) else {
                    continue;
                };
                for handler in handlers {
                    let Some(command) = super::zcode_hook_command(handler) else {
                        continue;
                    };
                    entries.push(HookEntry {
                        event: event.clone(),
                        matcher: matcher.clone(),
                        command,
                        kind: HookKind::Command,
                        enabled: true,
                    });
                }
            }
        }
        entries
    }

    fn read_plugins(&self) -> Vec<PluginEntry> {
        let Some(settings) = Self::parse_json(&self.mcp_config_path()) else {
            return vec![];
        };
        let Some(enabled) = settings
            .get("plugins")
            .and_then(|p| p.get("enabledPlugins"))
            .and_then(|v| v.as_object())
        else {
            return vec![];
        };
        let cache_root = self.base_dir().join("plugins").join("cache");
        enabled
            .iter()
            .map(|(key, val)| {
                let (name_only, marketplace) = key
                    .split_once('@')
                    .map(|(n, m)| (n, m))
                    .unwrap_or((key.as_str(), ""));
                // Payloads are at cache/<marketplace>/<name>/<version>/; pick
                // the lexicographically last version dir when present.
                let path = std::fs::read_dir(cache_root.join(marketplace).join(name_only))
                    .ok()
                    .and_then(|rd| {
                        rd.flatten()
                            .filter(|e| e.path().is_dir())
                            .map(|e| e.path())
                            .max()
                    });
                PluginEntry {
                    name: key.clone(),
                    source: marketplace.to_string(),
                    enabled: val.as_bool().unwrap_or(true),
                    path,
                    source_url: None,
                    uri: None,
                    base_layers: vec![],
                    pack: None,
                    installed_at: None,
                    updated_at: None,
                }
            })
            .collect()
    }

    fn global_rules_files(&self) -> Vec<PathBuf> {
        vec![self.home.join(".zcode").join("AGENTS.md")]
    }

    fn global_settings_files(&self) -> Vec<PathBuf> {
        vec![self.mcp_config_path()]
    }
}

#[cfg(test)]
mod tests {
    use super::super::{AgentAdapter, McpTransport};
    use super::*;

    fn adapter_in(tmp: &Path) -> ZcodeAdapter {
        // with_config_dir takes the home; config_dir is derived as <home>/.zcode/cli
        ZcodeAdapter::with_config_dir(tmp.to_path_buf(), None)
    }

    #[test]
    fn config_path_is_under_zcode_cli() {
        let tmp = tempfile::tempdir().unwrap();
        let a = adapter_in(tmp.path());
        assert_eq!(a.name(), "zcode");
        assert_eq!(a.base_dir(), tmp.path().join(".zcode/cli"));
        assert_eq!(
            a.mcp_config_path(),
            tmp.path().join(".zcode/cli/config.json")
        );
        assert_eq!(a.skill_dirs(), vec![tmp.path().join(".agents/skills")]);
        assert_eq!(a.project_skill_dirs(), vec![".agents/skills".to_string()]);
        assert_eq!(a.hook_format(), super::super::HookFormat::Zcode);
    }

    #[test]
    fn detect_requires_user_root() {
        let tmp = tempfile::tempdir().unwrap();
        let a = adapter_in(tmp.path());
        assert!(!a.detect());
        std::fs::create_dir_all(tmp.path().join(".zcode")).unwrap();
        assert!(a.detect());
    }

    #[test]
    fn read_mcp_servers_parses_nested_stdio_and_http() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(".zcode/cli");
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("config.json");
        std::fs::write(
            &config,
            r#"{
                "mcp": {"servers": {
                    "local": {"type":"stdio","command":"uvx","args":["srv","serve"]},
                    "remote": {"type":"http","url":"https://mcp.readhub.cn","headers":{"Authorization":"Bearer t"}}
                }},
                "plugins": {"enabledPlugins": {"foo@bar": true}}
            }"#,
        )
        .unwrap();
        let servers = adapter_in(tmp.path()).read_mcp_servers_from(&config);
        assert_eq!(servers.len(), 2);
        let local = servers.iter().find(|s| s.name == "local").unwrap();
        assert_eq!(local.transport, McpTransport::Stdio);
        assert_eq!(local.command, "uvx");
        assert_eq!(local.args, vec!["srv", "serve"]);
        let remote = servers.iter().find(|s| s.name == "remote").unwrap();
        assert_eq!(remote.transport, McpTransport::Http);
        assert_eq!(remote.url.as_deref(), Some("https://mcp.readhub.cn"));
        assert_eq!(remote.headers["Authorization"], "Bearer t");
    }

    #[test]
    fn read_plugins_parses_enabled_plugins() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(".zcode/cli");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.json"),
            r#"{"plugins":{"enabledPlugins":{"computer-use@zcode-plugins-official":true,"mimosa@zcode-plugins-official":false}}}"#,
        )
        .unwrap();
        let plugins = adapter_in(tmp.path()).read_plugins();
        assert_eq!(plugins.len(), 2);
        let p = plugins
            .iter()
            .find(|p| p.name == "computer-use@zcode-plugins-official")
            .unwrap();
        assert!(p.enabled);
        assert_eq!(p.source, "zcode-plugins-official");
        let off = plugins
            .iter()
            .find(|p| p.name == "mimosa@zcode-plugins-official")
            .unwrap();
        assert!(!off.enabled);
    }

    #[test]
    fn read_hooks_parses_events_command_and_process_handlers() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(".zcode/cli");
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("config.json");
        std::fs::write(
            &config,
            r#"{
                "hooks": {
                    "enabled": true,
                    "events": {
                        "PreToolUse": [{
                            "matcher": "AskUserQuestion|ExitPlanMode",
                            "hooks": [
                                {"type":"command","command":"echo hi","timeout":10},
                                {"type":"process","command":"C:\\Python\\python.exe","args":["hook.py","a b"],"timeoutMs":5000}
                            ]
                        }],
                        "PermissionRequest": [{
                            "hooks": [{"type":"command","command":"echo allow"}]
                        }]
                    }
                }
            }"#,
        )
        .unwrap();
        let hooks = adapter_in(tmp.path()).read_hooks_from(&config);
        assert_eq!(hooks.len(), 3);
        let cmd = hooks
            .iter()
            .find(|h| h.event == "PreToolUse" && h.command == "echo hi")
            .unwrap();
        assert_eq!(cmd.matcher.as_deref(), Some("AskUserQuestion|ExitPlanMode"));
        assert_eq!(cmd.kind, super::super::HookKind::Command);
        let proc = hooks
            .iter()
            .find(|h| h.event == "PreToolUse" && h.command.starts_with("C:\\Python"))
            .unwrap();
        assert_eq!(proc.command, "C:\\Python\\python.exe hook.py \"a b\"");
        let perm = hooks
            .iter()
            .find(|h| h.event == "PermissionRequest")
            .unwrap();
        assert_eq!(perm.matcher, None);
        assert_eq!(perm.command, "echo allow");
    }

    #[test]
    fn diagnose_config_distinguishes_missing_empty_invalid_and_root_type() {
        use ZcodeConfigState::{Corrupted, Empty, Missing};

        let tmp = tempfile::tempdir().unwrap();
        let adapter = adapter_in(tmp.path());
        let report = adapter.diagnose_config();
        assert_eq!(report.state, Missing);
        assert!(!report.has_errors());
        assert_eq!(report.diagnostics[0].code, "config_missing");

        let dir = tmp.path().join(".zcode/cli");
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("config.json");
        std::fs::write(&config, "  \n").unwrap();
        let report = adapter.diagnose_config();
        assert_eq!(report.state, Empty);
        assert_eq!(report.diagnostics[0].code, "config_empty");

        std::fs::write(&config, "{not json").unwrap();
        let report = adapter.diagnose_config();
        assert_eq!(report.state, Corrupted);
        assert!(report.has_errors());
        assert_eq!(report.diagnostics[0].code, "invalid_json");

        std::fs::write(&config, r#"[1, 2, 3]"#).unwrap();
        let report = adapter.diagnose_config();
        assert_eq!(report.state, Corrupted);
        assert_eq!(report.diagnostics[0].code, "root_not_object");

        // A path that cannot be read as a file (directory here; permissions
        // use the same branch) is reported as Unreadable, not Missing.
        std::fs::remove_file(&config).unwrap();
        std::fs::create_dir(&config).unwrap();
        let report = adapter.diagnose_config();
        assert_eq!(report.state, super::ZcodeConfigState::Unreadable);
        assert!(report.has_errors());
        assert_eq!(report.diagnostics[0].code, "config_unreadable");
    }

    #[test]
    fn diagnose_config_reports_malformed_sections_and_hooks_disabled() {
        use ZcodeConfigState::Corrupted;

        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(".zcode/cli");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.json"),
            r#"{
                "mcp": "not-an-object",
                "hooks": {
                    "enabled": false,
                    "events": {
                        "PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "echo hi"}]}]
                    }
                },
                "plugins": {"enabledPlugins": []},
                "unknownTopLevel": {"keep": true}
            }"#,
        )
        .unwrap();

        let report = adapter_in(tmp.path()).diagnose_config();
        assert_eq!(report.state, Corrupted);
        let codes: Vec<&str> = report.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert!(codes.contains(&"mcp_not_object"));
        assert!(codes.contains(&"hooks_disabled"));
        assert!(codes.contains(&"plugins_enabled_plugins_not_object"));
        assert!(codes.iter().all(|c| !c.contains("unknown")));

        // A syntactically valid config whose sections are well-formed is Valid
        // even with unknown fields: unknown keys are preserved/ignored.
        std::fs::write(
            dir.join("config.json"),
            r#"{
                "unknownTopLevel": {"keep": true},
                "mcp": {"servers": {"a": {"type": "stdio", "command": "uvx", "x-extra": 1}}},
                "hooks": {"enabled": true, "events": {}},
                "plugins": {"enabledPlugins": {}}
            }"#,
        )
        .unwrap();
        let report = adapter_in(tmp.path()).diagnose_config();
        assert_eq!(report.state, super::ZcodeConfigState::Valid);
        assert!(!report.has_errors());
        assert!(report.diagnostics.is_empty());
    }

    #[test]
    fn diagnose_config_reports_plugin_cache_missing_and_bad_types() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(".zcode/cli");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.json"),
            r#"{"plugins":{"enabledPlugins":{"ghost@mkt":true,"bad@mkt":"yes"}}}"#,
        )
        .unwrap();
        let report = adapter_in(tmp.path()).diagnose_config();
        assert_eq!(report.state, super::ZcodeConfigState::Valid);
        let codes: Vec<&str> = report.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert_eq!(
            codes
                .iter()
                .filter(|c| **c == "plugin_cache_missing")
                .count(),
            2
        );
        assert!(codes.contains(&"plugin_enabled_not_bool"));
        assert!(!report.has_errors());

        // With the plugin payload present the cache warning disappears.
        std::fs::create_dir_all(dir.join("plugins/cache/mkt/ghost/1.0.0")).unwrap();
        std::fs::create_dir_all(dir.join("plugins/cache/mkt/bad/1.0.0")).unwrap();
        let report = adapter_in(tmp.path()).diagnose_config();
        let codes: Vec<&str> = report.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert!(!codes.contains(&"plugin_cache_missing"));
        assert!(codes.contains(&"plugin_enabled_not_bool"));
    }

    #[test]
    fn read_config_matrix_handles_multiple_matchers_duplicates_and_process_args() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(".zcode/cli");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.json"),
            r#"{
                "mcp": {"servers": {
                    "local": {"type":"stdio","command":"uvx","args":["srv"],"env":{"K":"V"}},
                    "remote": {"type":"http","url":"https://example.test/mcp","headers":{"X":"Y"}},
                    "bogus": "not-an-object"
                }},
                "hooks": {
                    "enabled": false,
                    "events": {
                        "PreToolUse": [
                            {"matcher": "Bash", "hooks": [
                                {"type":"command","command":"echo one","timeoutMs":1000},
                                {"type":"process","command":"C:\\tool.exe","args":["a b","say \"hi\"",""]}
                            ]},
                            {"matcher": "Edit", "hooks": [
                                {"type":"command","command":"echo one"}
                            ]}
                        ],
                        "Stop": [{"hooks": [
                            {"type":"command","command":"echo stop"},
                            {"type":"command","command":"echo stop"}
                        ]}]
                    }
                },
                "plugins": {"enabledPlugins": {"p@mkt": true, "q@mkt": false}}
            }"#,
        )
        .unwrap();

        let adapter = adapter_in(tmp.path());
        let servers = adapter.read_mcp_servers_from(&dir.join("config.json"));
        // The malformed "bogus" entry is skipped, not shown as an empty server.
        assert_eq!(servers.len(), 2);
        assert!(servers.iter().all(|s| s.name != "bogus"));

        let hooks = adapter.read_hooks_from(&dir.join("config.json"));
        // hooks.enabled=false still lists handlers (global off switch is a
        // diagnostic, not per-hook state); duplicates are reported as-is.
        assert_eq!(hooks.len(), 5);
        let process = hooks
            .iter()
            .find(|h| h.event == "PreToolUse" && h.command.starts_with("C:\\tool.exe"))
            .unwrap();
        assert_eq!(
            process.command,
            "C:\\tool.exe \"a b\" \"say \\\"hi\\\"\" \"\""
        );
        assert_eq!(process.matcher.as_deref(), Some("Bash"));
        assert_eq!(
            hooks
                .iter()
                .filter(|h| h.event == "Stop" && h.command == "echo stop")
                .count(),
            2
        );

        let report = adapter.diagnose_config();
        let codes: Vec<&str> = report.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert!(codes.contains(&"hooks_disabled"));
        assert!(codes.contains(&"mcp_server_entry_invalid"));
        assert!(codes.contains(&"plugin_cache_missing"));
        assert!(codes.iter().all(|c| *c != "mcp_not_object"));
    }

    #[test]
    fn read_plugins_picks_latest_version_and_reports_missing_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(".zcode/cli");
        std::fs::create_dir_all(dir.join("plugins/cache/mkt/foo/1.0.0")).unwrap();
        std::fs::create_dir_all(dir.join("plugins/cache/mkt/foo/2.0.0")).unwrap();
        std::fs::write(
            dir.join("config.json"),
            r#"{"plugins":{"enabledPlugins":{"foo@mkt":true,"missing@mkt":false}}}"#,
        )
        .unwrap();

        let plugins = adapter_in(tmp.path()).read_plugins();
        let foo = plugins.iter().find(|p| p.name == "foo@mkt").unwrap();
        assert!(foo.enabled);
        assert_eq!(foo.source, "mkt");
        assert_eq!(
            foo.path.as_deref(),
            Some(dir.join("plugins/cache/mkt/foo/2.0.0").as_path())
        );
        let missing = plugins.iter().find(|p| p.name == "missing@mkt").unwrap();
        assert!(!missing.enabled);
        assert_eq!(missing.path, None);
    }
}
