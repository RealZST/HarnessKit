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
            .map(|(name, val)| {
                let (transport, url) = super::parse_type_url(val);
                McpServerEntry {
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
                }
            })
            .collect()
    }

    fn read_hooks(&self) -> Vec<HookEntry> {
        self.read_hooks_from(&self.hook_config_path())
    }

    fn read_hooks_from(&self, path: &Path) -> Vec<HookEntry> {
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
}
