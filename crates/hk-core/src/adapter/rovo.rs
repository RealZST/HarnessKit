// Personal skills only. The Rovo CLI migration guide distinguishes ~/.rovo
// from the older ~/.rovodev directory:
// https://community.atlassian.com/forums/discussion/3315222/introducing-rovo-cli-beta
use super::{AgentAdapter, HookEntry, HookFormat, McpServerEntry};
use crate::models::ConfigScope;
use std::path::PathBuf;

pub struct RovoAdapter {
    root: PathBuf,
}

impl Default for RovoAdapter {
    fn default() -> Self {
        Self {
            root: crate::home_dir().join(".rovo"),
        }
    }
}

impl AgentAdapter for RovoAdapter {
    fn name(&self) -> &str {
        "rovo"
    }

    fn base_dir(&self) -> PathBuf {
        self.root.clone()
    }

    fn detect(&self) -> bool {
        self.root.is_dir()
    }

    fn skill_dirs(&self) -> Vec<PathBuf> {
        vec![self.root.join("skills")]
    }

    // The trait requires paths even for unsupported integrations.
    // Refuse all scoped lookups so neither writer can target these files.
    fn mcp_config_path(&self) -> PathBuf {
        self.root.join("mcp.json")
    }

    fn hook_config_path(&self) -> PathBuf {
        self.root.join("hooks.json")
    }

    fn mcp_config_path_for(&self, _scope: &ConfigScope) -> Option<PathBuf> {
        None
    }

    fn hook_config_path_for(&self, _scope: &ConfigScope) -> Option<PathBuf> {
        None
    }

    fn hook_format(&self) -> HookFormat {
        HookFormat::None
    }

    fn supports_global_hook_install(&self) -> bool {
        false
    }

    fn read_mcp_servers(&self) -> Vec<McpServerEntry> {
        vec![]
    }

    fn read_hooks(&self) -> Vec<HookEntry> {
        vec![]
    }

    fn plugin_dirs(&self) -> Vec<PathBuf> {
        vec![]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn discovers_only_personal_rovo_cli_skills() {
        let home = tempfile::tempdir().unwrap();
        let adapter = RovoAdapter {
            root: home.path().join(".rovo"),
        };
        let add_skill = |dir: &str| {
            let skill = home.path().join(dir).join("skills/example");
            fs::create_dir_all(&skill).unwrap();
            fs::write(
                skill.join("SKILL.md"),
                "---\nname: example\ndescription: Example\n---\nInstructions",
            )
            .unwrap();
        };
        add_skill(".rovodev");
        add_skill(".agents");
        assert!(!adapter.detect());
        assert!(crate::scanner::scan_adapter(&adapter).is_empty());

        add_skill(".rovo");
        assert!(adapter.detect());
        assert!(adapter.project_skill_dirs().is_empty());
        assert!(adapter.hook_config_path_for(&ConfigScope::Global).is_none());
        assert!(adapter.mcp_config_path_for(&ConfigScope::Global).is_none());
        assert_eq!(
            adapter.skill_dir_for(&ConfigScope::Global),
            Some(home.path().join(".rovo/skills"))
        );
        let skills = crate::scanner::scan_adapter(&adapter);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "example");
        assert_eq!(skills[0].agents, ["rovo"]);
    }
}
