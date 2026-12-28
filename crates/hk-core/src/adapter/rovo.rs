// Skills, plus the user-level files the Agents page lists. Rovo CLI keeps its
// own files in ~/.rovo, not in the ~/.rovodev of the Rovo Dev CLI it replaces.
// The post below names AGENTS.md, config.yml and subagents/ there:
// https://community.atlassian.com/forums/discussion/3315222/introducing-rovo-cli-beta
// Like Rovo Dev CLI, it also loads the shared ~/.agents/skills, and a subagent
// is one Markdown file:
// https://support.atlassian.com/rovo/docs/extend-rovo-dev-cli-with-agent-skills/
// https://support.atlassian.com/rovo/docs/use-subagents-in-rovo-dev-cli/
use super::{AgentAdapter, HookEntry, HookFormat, McpServerEntry};
use crate::models::ConfigScope;
use std::path::PathBuf;

pub struct RovoAdapter {
    home: PathBuf,
}

impl Default for RovoAdapter {
    fn default() -> Self {
        Self {
            home: crate::home_dir(),
        }
    }
}

impl AgentAdapter for RovoAdapter {
    fn name(&self) -> &str {
        "rovo"
    }

    fn base_dir(&self) -> PathBuf {
        self.home.join(".rovo")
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

    // The trait requires paths even for unsupported integrations.
    // Refuse all scoped lookups so neither writer can target these files.
    fn mcp_config_path(&self) -> PathBuf {
        self.base_dir().join("mcp.json")
    }

    fn hook_config_path(&self) -> PathBuf {
        self.base_dir().join("hooks.json")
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

    fn read_mcp_servers(&self) -> Vec<McpServerEntry> {
        vec![]
    }

    fn read_hooks(&self) -> Vec<HookEntry> {
        vec![]
    }

    fn plugin_dirs(&self) -> Vec<PathBuf> {
        vec![]
    }

    fn global_rules_files(&self) -> Vec<PathBuf> {
        vec![self.base_dir().join("AGENTS.md")]
    }

    fn global_settings_files(&self) -> Vec<PathBuf> {
        vec![self.base_dir().join("config.yml")]
    }

    fn global_subagent_files(&self) -> Vec<PathBuf> {
        super::files_with_ext(&self.base_dir().join("subagents"), "md").collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn lists_its_own_and_the_shared_skills_and_not_those_of_rovo_dev_cli() {
        let home = tempfile::tempdir().unwrap();
        let adapter = RovoAdapter {
            home: home.path().to_path_buf(),
        };
        let add_skill = |dir: &str, name: &str| {
            let skill = home.path().join(dir).join("skills").join(name);
            fs::create_dir_all(&skill).unwrap();
            fs::write(
                skill.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: Example\n---\nInstructions"),
            )
            .unwrap();
        };
        add_skill(".rovodev", "legacy");
        add_skill(".agents", "shared");
        assert!(!adapter.detect());

        add_skill(".rovo", "personal");
        assert!(adapter.detect());
        assert!(adapter.project_skill_dirs().is_empty());
        assert!(adapter.hook_config_path_for(&ConfigScope::Global).is_none());
        assert!(adapter.mcp_config_path_for(&ConfigScope::Global).is_none());
        assert_eq!(
            adapter.skill_dir_for(&ConfigScope::Global),
            Some(home.path().join(".rovo/skills"))
        );
        let skills = crate::scanner::scan_adapter(&adapter);
        let mut names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["personal", "shared"]);
        assert!(skills.iter().all(|skill| skill.agents == ["rovo"]));
    }

    #[test]
    fn lists_the_user_memory_config_and_subagent_files() {
        let home = tempfile::tempdir().unwrap();
        let adapter = RovoAdapter {
            home: home.path().to_path_buf(),
        };
        let rovo = home.path().join(".rovo");
        fs::create_dir_all(rovo.join("subagents")).unwrap();
        fs::write(rovo.join("subagents/reviewer.md"), "").unwrap();
        fs::write(rovo.join("subagents/notes.txt"), "").unwrap();

        assert_eq!(adapter.global_rules_files(), [rovo.join("AGENTS.md")]);
        assert_eq!(adapter.global_settings_files(), [rovo.join("config.yml")]);
        assert_eq!(
            adapter.global_subagent_files(),
            [rovo.join("subagents/reviewer.md")]
        );
    }
}
