//! Scan synchronization: bulk upsert + stale-row pruning, install-meta heal/backfill.

use super::*;
use crate::scanner::ScanResult;
use std::collections::HashSet;

impl Store {
    /// Does this row's file still exist on disk, in either toggle state?
    ///
    /// HarnessKit disables file-backed extensions by renaming them with a
    /// `.disabled` suffix, and for a disabled skill the scanner deliberately
    /// records the *enabled* filename so the row's id survives toggling (see
    /// `scanner::scan_skill_dir`). Testing `source_path` alone would therefore
    /// report every disabled skill as missing. Check both names so "still on
    /// disk" means what it says.
    fn source_still_on_disk(source_path: &str) -> bool {
        Path::new(source_path).exists() || Path::new(&format!("{source_path}.disabled")).exists()
    }
    /// Decide whether a stale extension row (one absent from the latest scan)
    /// should be pruned from the store.
    ///
    /// `agent_scanned` says whether the scan visited the row's agent at all.
    /// When it did not (the agent failed detection, or HarnessKit no longer
    /// knows it), every exemption below except store-held disabled state is
    /// void and the row goes. Keeping it would show extensions for an agent
    /// that is not there, fed by files in directories shared with other
    /// agents such as `~/.agents/skills`.
    ///
    /// Kept (returns false):
    /// - disabled rows whose state the store alone holds — `disabled_config` is
    ///   where an MCP/hook entry goes once it is removed from the agent's config
    ///   file, and where a renamed plugin manifest's path is recorded. Pruning
    ///   those would destroy the only copy, so they are exempt even when the
    ///   agent was not visited (detection can fail transiently). This is the
    ///   same predicate `UPSERT_EXTENSION_SQL` uses to stop a scan from
    ///   overwriting `enabled`;
    /// - file-backed install_meta rows still on disk (or whose path is unknown)
    ///   — a momentary scan gap, not a real uninstall — unless the scan now
    ///   reports that file under another id (`source_reassigned`): the file
    ///   has a new row, and this one would otherwise outlive it as a duplicate
    ///   for as long as the file exists. A CLI row's file is its binary, which
    ///   a scan can miss while it is installed: a desktop app's `PATH` lacks
    ///   the entries a shell profile adds.
    ///
    /// Pruned (returns true): everything else that is gone, including rows
    /// with install_meta whose files the user deleted (e.g. `rm -rf ~/.claude`,
    /// or uninstalling a CLI) — otherwise they linger forever as ghost rows.
    ///
    /// Disabled *skills* fall in that last group by design: they carry no
    /// `disabled_config`, and a disabled skill still on disk is reported by the
    /// scanner as `SKILL.md.disabled` with `enabled = false`, so it is never
    /// stale in the first place. Reaching this function means both filenames are
    /// gone. Scanned MCP/hook entries carry no install_meta, so they take the
    /// normal no-meta prune path rather than the `has_install_meta` branch.
    fn stale_row_should_prune(
        agent_scanned: bool,
        enabled: bool,
        has_disabled_config: bool,
        has_install_meta: bool,
        source_path: Option<&str>,
        source_reassigned: bool,
    ) -> bool {
        if !enabled && has_disabled_config {
            return false;
        }
        if !agent_scanned {
            return true;
        }
        !(has_install_meta
            && !source_reassigned
            && source_path.is_none_or(Self::source_still_on_disk))
    }
    /// Was the row's agent among the ones the scan visited? `None` means the
    /// caller does not know (a partial sync), which counts as visited. A row
    /// with no agent (a CLI binary found without a skill naming it) is not
    /// agent-bound, so a scan always counts as having looked for it.
    fn row_agent_scanned(agents_json: &str, scanned_agents: Option<&[String]>) -> bool {
        let Some(scanned) = scanned_agents else {
            return true;
        };
        let agents: Vec<String> = serde_json::from_str(agents_json).unwrap_or_default();
        agents.is_empty() || agents.iter().any(|a| scanned.contains(a))
    }
    /// Ids in the store before a sync writes anything, so the sync can tell
    /// the rows it created from the ones that were already there.
    fn stored_ids(tx: &rusqlite::Transaction<'_>) -> Result<HashSet<String>, HkError> {
        let mut stmt = tx.prepare("SELECT id FROM extensions")?;
        let ids = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<_, _>>()?;
        Ok(ids)
    }
    /// Remove the rows the scan no longer produced, per `stale_row_should_prune`.
    /// `agent` marks a per-agent sync: its scan covers that agent's Global
    /// rows, so only those are candidates. `scanned_agents` is as in
    /// `row_agent_scanned`. `retired_ids` are rows the scan found to be wrong,
    /// not just missing: they go whatever `stale_row_should_prune` would keep.
    ///
    /// A row's file counts as reassigned when the scan reports the same path
    /// for the same agent under another id. Only skills and plugins qualify:
    /// MCP/hook rows share their config file, and a skill in a shared
    /// directory has one row per agent.
    ///
    /// A reassigned file's other row is the pruned row under a new id in two
    /// cases: it sits in the same scope, or the pruned row was retired and
    /// this sync created the other one (`known_before` lacks it). That row
    /// then inherits what the store held: install_meta (provenance and update
    /// checks) and tags where it has none, the pack and the pin. Any other row
    /// of the file is another copy, such as one plugin in Global and in a
    /// project, and keeps its own.
    fn prune_stale_rows(
        tx: &rusqlite::Transaction<'_>,
        extensions: &[Extension],
        known_before: &HashSet<String>,
        retired_ids: &[String],
        scanned_agents: Option<&[String]>,
        agent: Option<&str>,
    ) -> Result<(), HkError> {
        let scanned_ids: HashSet<&str> = extensions.iter().map(|e| e.id.as_str()).collect();
        let claimed: HashSet<(&str, String, &str)> = extensions
            .iter()
            .filter(|e| matches!(e.kind, ExtensionKind::Skill | ExtensionKind::Plugin))
            .filter_map(|e| {
                let agents = serde_json::to_string(&e.agents).ok()?;
                Some((e.kind.as_str(), agents, e.source_path.as_deref()?))
            })
            .collect();
        // (id, enabled, has_disabled_config, has_install_meta, kind, source_path, agents_json,
        //  scope_json)
        type StaleRow = (
            String,
            bool,
            bool,
            bool,
            String,
            Option<String>,
            String,
            String,
        );
        let rows: Vec<StaleRow> = {
            let mut stmt = tx.prepare(
                "SELECT id, enabled, (disabled_config IS NOT NULL), (install_type IS NOT NULL),
                        kind, source_path, agents_json,
                        COALESCE(scope_json, '{\"type\":\"global\"}')
                 FROM extensions
                 WHERE ?1 IS NULL
                    OR (COALESCE(json_extract(scope_json, '$.type'), 'global') = 'global'
                        AND id IN (SELECT extension_id FROM extension_agents
                                   WHERE agent_name = ?1))",
            )?;
            stmt.query_map(params![agent], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, bool>(1)?,
                    row.get::<_, bool>(2)?,
                    row.get::<_, bool>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                ))
            })?
            .filter_map(|r| r.map_err(|e| eprintln!("[hk] row error: {e}")).ok())
            .collect()
        };
        for (
            id,
            enabled,
            has_disabled_config,
            has_install_meta,
            kind,
            source_path,
            agents_json,
            scope_json,
        ) in &rows
        {
            if scanned_ids.contains(id.as_str()) {
                continue;
            }
            let source_reassigned = source_path
                .as_deref()
                .is_some_and(|p| claimed.contains(&(kind.as_str(), agents_json.clone(), p)));
            let retired = retired_ids.contains(id);
            if !retired
                && !Self::stale_row_should_prune(
                    Self::row_agent_scanned(agents_json, scanned_agents),
                    *enabled,
                    *has_disabled_config,
                    *has_install_meta,
                    source_path.as_deref(),
                    source_reassigned,
                )
            {
                continue;
            }
            if source_reassigned {
                let scope_key = serde_json::from_str::<ConfigScope>(scope_json)
                    .map(|scope| scope.scope_key())
                    .ok();
                let successors = extensions.iter().filter(|e| {
                    e.kind.as_str() == kind
                        && e.source_path == *source_path
                        && serde_json::to_string(&e.agents).is_ok_and(|a| a == *agents_json)
                        && (Some(e.scope.scope_key()) == scope_key
                            || (retired && !known_before.contains(&e.id)))
                });
                for successor in successors {
                    tx.execute(
                        "UPDATE extensions
                         SET (install_type, install_url, install_url_resolved, install_branch,
                              install_subpath, install_revision, remote_revision, checked_at,
                              check_error)
                           = (SELECT install_type, install_url, install_url_resolved,
                                     install_branch, install_subpath, install_revision,
                                     remote_revision, checked_at, check_error
                              FROM extensions WHERE id = ?1)
                         WHERE id = ?2 AND install_type IS NULL",
                        params![id, successor.id],
                    )?;
                    // A row this sync created holds only the scanned pack,
                    // which the stored one outranks as on any rescan. A row
                    // that was already there keeps the pack it has.
                    let pack = if known_before.contains(&successor.id) {
                        "COALESCE(pack, (SELECT pack FROM extensions WHERE id = ?1))"
                    } else {
                        "COALESCE((SELECT pack FROM extensions WHERE id = ?1), pack)"
                    };
                    tx.execute(
                        &format!(
                            "UPDATE extensions
                             SET tags_json = CASE WHEN tags_json = '[]'
                                             THEN (SELECT tags_json FROM extensions WHERE id = ?1)
                                             ELSE tags_json END,
                                 pack = {pack},
                                 pinned = MAX(pinned, (SELECT pinned FROM extensions WHERE id = ?1))
                             WHERE id = ?2"
                        ),
                        params![id, successor.id],
                    )?;
                }
            }
            tx.execute("DELETE FROM extensions WHERE id = ?1", params![id])?;
        }
        Ok(())
    }
    /// Sync one full scan in a single transaction: upsert every extension and
    /// remove stale rows, including every row of an agent the scan did not
    /// visit (see `stale_row_should_prune`).
    pub fn sync_scan(&self, scan: &ScanResult) -> Result<(), HkError> {
        self.sync_rows(
            &scan.extensions,
            &scan.retired_ids,
            Some(&scan.scanned_agents),
            &scan.built_in_packs,
        )
    }
    /// Sync a list of extensions without knowing which agents were visited,
    /// so every exemption in `stale_row_should_prune` applies to every row.
    /// A full scan must go through `sync_scan` instead, or the rows of an
    /// agent that has gone away are never pruned. Only tests use this now.
    pub fn sync_extensions(&self, extensions: &[Extension]) -> Result<(), HkError> {
        self.sync_rows(extensions, &[], None, &[])
    }
    /// Shared body of `sync_scan` and `sync_extensions`.
    /// Much faster than individual insert_extension calls (one fsync instead of N).
    /// NOTE: The ON CONFLICT clause intentionally does NOT touch install meta columns
    /// so that install source metadata survives re-scans.
    fn sync_rows(
        &self,
        extensions: &[Extension],
        retired_ids: &[String],
        scanned_agents: Option<&[String]>,
        built_in_packs: &[String],
    ) -> Result<(), HkError> {
        // unchecked_transaction: safe because Store is behind a Mutex (single-writer guaranteed)
        let tx = self.conn.unchecked_transaction()?;
        let known_before = Self::stored_ids(&tx)?;
        let built_in_packs = serde_json::to_string(built_in_packs)?;

        for ext in extensions {
            tx.execute(
                UPSERT_EXTENSION_SQL,
                params![
                    ext.id,
                    ext.kind.as_str(),
                    ext.name,
                    ext.description,
                    serde_json::to_string(&ext.source)?,
                    serde_json::to_string(&ext.agents)?,
                    serde_json::to_string(&ext.tags)?,
                    serde_json::to_string(&ext.permissions)?,
                    ext.enabled as i32,
                    ext.trust_score.map(|s| s as i32),
                    ext.installed_at.to_rfc3339(),
                    ext.updated_at.to_rfc3339(),
                    Option::<String>::None,
                    ext.source_path,
                    ext.cli_parent_id,
                    ext.cli_meta
                        .as_ref()
                        .map(|m| serde_json::to_string(m).unwrap_or_default()),
                    ext.pack,
                    serde_json::to_string(&ext.scope)?,
                    ext.mcp_transport.map(|t| t.as_str()),
                    built_in_packs,
                ],
            )?;
            // Keep extension_agents join table in sync
            Self::sync_extension_agents(&tx, &ext.id, &ext.agents)?;
        }

        // Drop any extension rows scoped to a project that no longer exists.
        // delete_project now cascades, but pre-1.3.1 deletions left orphans
        // behind that the stale-cleanup below would preserve (because they
        // carry install_meta from a marketplace install). Self-heal here so
        // upgrading users don't have to manually clear them.
        tx.execute(
            "DELETE FROM extensions \
             WHERE json_extract(scope_json, '$.type') = 'project' \
               AND json_extract(scope_json, '$.path') NOT IN \
                   (SELECT path FROM projects)",
            [],
        )?;

        Self::prune_stale_rows(
            &tx,
            extensions,
            &known_before,
            retired_ids,
            scanned_agents,
            None,
        )?;

        // Backfill install_meta from scanner-detected git source for extensions
        // that have no install metadata yet. This covers:
        // - Skills that existed before harnesskit was installed (user git-cloned them)
        // - Skills from previous versions before install tracking was added
        tx.execute_batch(
            "UPDATE extensions
             SET install_type = 'git',
                 install_url = json_extract(source_json, '$.url'),
                 install_revision = json_extract(source_json, '$.commit_hash')
             WHERE install_type IS NULL
               AND json_extract(source_json, '$.origin') = 'git'
               AND json_extract(source_json, '$.url') IS NOT NULL",
        )?;

        // Backfill install_type for CLI extensions that were installed before
        // install_meta tracking was added to install_cli
        tx.execute_batch(
            "UPDATE extensions
             SET install_type = 'cli-registry'
             WHERE install_type IS NULL
               AND kind = 'cli'
               AND cli_meta_json IS NOT NULL",
        )?;

        // Undo bogus `git` install_meta the backfill above stamped onto skills
        // reached via a symlink inside an agent-home dotfiles repo. Run before
        // pack backfill so the cleared rows don't re-acquire a pack.
        Self::heal_symlinked_git_install_meta(&tx, extensions)?;

        // Realign git install_meta the backfill stamped from a since-corrected
        // source (e.g. plugins re-attributed to their marketplace repo). Run
        // before pack backfill so pack re-derives from the refreshed URL.
        Self::refresh_stale_git_install_meta(&tx)?;

        // Backfill pack from install_url or source_json URL for deployed extensions
        // that lost their git context after being copied to agent directories
        Self::backfill_packs(&tx)?;

        tx.commit()?;
        Ok(())
    }
    /// Sync extensions for a specific agent only — upsert scanned extensions and remove stale ones.
    /// Only deletes stale extensions that belong to the specified agent.
    /// `built_in_packs` are that agent's `vendor_baseline_packs`.
    pub fn sync_extensions_for_agent(
        &self,
        agent: &str,
        extensions: &[Extension],
        built_in_packs: &[String],
    ) -> Result<(), HkError> {
        // unchecked_transaction: safe because Store is behind a Mutex (single-writer guaranteed)
        let tx = self.conn.unchecked_transaction()?;
        let known_before = Self::stored_ids(&tx)?;
        let built_in_packs = serde_json::to_string(built_in_packs)?;
        for ext in extensions {
            tx.execute(
                UPSERT_EXTENSION_SQL,
                params![
                    ext.id,
                    ext.kind.as_str(),
                    ext.name,
                    ext.description,
                    serde_json::to_string(&ext.source)?,
                    serde_json::to_string(&ext.agents)?,
                    serde_json::to_string(&ext.tags)?,
                    serde_json::to_string(&ext.permissions)?,
                    ext.enabled as i32,
                    ext.trust_score.map(|s| s as i32),
                    ext.installed_at.to_rfc3339(),
                    ext.updated_at.to_rfc3339(),
                    Option::<String>::None,
                    ext.source_path,
                    ext.cli_parent_id,
                    ext.cli_meta
                        .as_ref()
                        .map(|m| serde_json::to_string(m).unwrap_or_default()),
                    ext.pack,
                    serde_json::to_string(&ext.scope)?,
                    ext.mcp_transport.map(|t| t.as_str()),
                    built_in_packs,
                ],
            )?;
            // Keep extension_agents join table in sync
            Self::sync_extension_agents(&tx, &ext.id, &ext.agents)?;
        }

        Self::prune_stale_rows(&tx, extensions, &known_before, &[], None, Some(agent))?;

        // Backfill install_meta from scanner-detected git source
        tx.execute_batch(
            "UPDATE extensions
             SET install_type = 'git',
                 install_url = json_extract(source_json, '$.url'),
                 install_revision = json_extract(source_json, '$.commit_hash')
             WHERE install_type IS NULL
               AND json_extract(source_json, '$.origin') = 'git'
               AND json_extract(source_json, '$.url') IS NOT NULL",
        )?;

        // Backfill install_type for CLI extensions missing install_meta
        tx.execute_batch(
            "UPDATE extensions
             SET install_type = 'cli-registry'
             WHERE install_type IS NULL
               AND kind = 'cli'
               AND cli_meta_json IS NOT NULL",
        )?;

        Self::heal_symlinked_git_install_meta(&tx, extensions)?;

        Self::refresh_stale_git_install_meta(&tx)?;

        Self::backfill_packs(&tx)?;

        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::test_support::*;
    #[test]
    fn test_sync_extensions_purges_orphan_project_rows() {
        // Pre-1.3.1 delete_project did not cascade, leaving extension rows
        // pointing at a project that no longer existed. Simulate that state
        // by inserting an extension scoped to a project we never inserted,
        // then verify the next sync_extensions clears it out.
        let (store, _dir) = test_store();

        let mut orphan = sample_extension();
        orphan.id = "ext-orphan".into();
        orphan.scope = ConfigScope::Project {
            name: "ghost".into(),
            path: "/tmp/ghost".into(),
        };
        store.insert_extension(&orphan).unwrap();

        let mut keep = sample_extension();
        keep.id = "ext-keep".into();
        store.insert_extension(&keep).unwrap();

        store.sync_extensions(&[keep.clone()]).unwrap();

        let remaining: Vec<String> = store
            .list_extensions(None, None)
            .unwrap()
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert!(!remaining.contains(&"ext-orphan".to_string()));
        assert!(remaining.contains(&"ext-keep".to_string()));
    }
    #[test]
    fn test_sync_preserves_disabled_extensions() {
        let (store, _dir) = test_store();

        // Insert an extension and disable it the way `manager::toggle_mcp` does:
        // the entry is lifted out of the agent's config file and parked in
        // `disabled_config`, which makes this row the only copy of it. That is
        // what earns the row its exemption from stale pruning — flipping the
        // `enabled` flag alone would not, and must not.
        let mut ext = sample_extension();
        ext.id = "disabled-mcp".into();
        ext.kind = ExtensionKind::Mcp;
        ext.name = "my-mcp".into();
        store.insert_extension(&ext).unwrap();
        store.set_enabled("disabled-mcp", false).unwrap();
        store
            .set_disabled_config("disabled-mcp", Some(r#"{"command":"my-mcp"}"#))
            .unwrap();

        // Sync with an empty scan result (simulating MCP removed from config)
        store.sync_extensions(&[]).unwrap();

        // Disabled extension should survive the sync
        let fetched = store.get_extension("disabled-mcp").unwrap();
        assert!(
            fetched.is_some(),
            "Disabled extension should not be deleted by sync"
        );
        assert!(!fetched.unwrap().enabled);
    }
    #[test]
    fn test_a_pin_outlives_a_rescan_until_it_is_removed() {
        let (store, _dir) = test_store();
        let ext = sample_extension();
        store.insert_extension(&ext).unwrap();
        let ids = std::slice::from_ref(&ext.id);
        store.set_pinned(ids, true).unwrap();

        // What a scan reports is never pinned: the pin is only in the store.
        store.sync_extensions(std::slice::from_ref(&ext)).unwrap();
        assert!(store.get_extension(&ext.id).unwrap().unwrap().pinned);

        store.set_pinned(ids, false).unwrap();
        assert!(!store.get_extension(&ext.id).unwrap().unwrap().pinned);
    }
    #[test]
    fn test_stale_row_should_prune_decision() {
        // Args: (agent_scanned, enabled, has_disabled_config, has_install_meta,
        //        source_path, source_reassigned)
        let exists = env!("CARGO_MANIFEST_DIR"); // guaranteed to exist
        let missing = "/nonexistent/harnesskit/ghost/SKILL.md";

        // Disabled row whose state only the store holds (MCP/hook entry pulled
        // out of the agent's config, or a renamed plugin manifest) — kept.
        assert!(!Store::stale_row_should_prune(
            true,
            false,
            true,
            true,
            Some(missing),
            false
        ));
        // …even when the scan reports its file under another id.
        assert!(!Store::stale_row_should_prune(
            true,
            false,
            true,
            true,
            Some(exists),
            true
        ));
        // Disabled row with no such state — a skill whose SKILL.md and
        // SKILL.md.disabled are both gone — is a ghost and gets pruned.
        assert!(Store::stale_row_should_prune(
            true,
            false,
            false,
            true,
            Some(missing),
            false
        ));
        // Sourceless rows (no install_meta) are pruned when gone — prior behavior.
        assert!(Store::stale_row_should_prune(
            true, true, false, false, None, false
        ));
        // File-backed install_meta row whose file is gone → pruned (the ghost fix).
        assert!(Store::stale_row_should_prune(
            true,
            true,
            false,
            true,
            Some(missing),
            false
        ));
        // File-backed install_meta row whose file still exists → kept (scan gap).
        assert!(!Store::stale_row_should_prune(
            true,
            true,
            false,
            true,
            Some(exists),
            false
        ));
        // …but not when the scan reports that file under another id: the row
        // is a duplicate, not a scan gap.
        assert!(Store::stale_row_should_prune(
            true,
            true,
            false,
            true,
            Some(exists),
            true
        ));
        // Unknown source_path → kept (can't prove removal).
        assert!(!Store::stale_row_should_prune(
            true, true, false, true, None, false
        ));
        // Agent not visited by the scan: the on-disk exemptions are void, so a
        // file-backed install_meta row is pruned even though its file exists…
        assert!(Store::stale_row_should_prune(
            false,
            true,
            false,
            true,
            Some(exists),
            false
        ));
        // …and so is one whose path is unknown; only store-held disabled state
        // survives.
        assert!(Store::stale_row_should_prune(
            false, true, false, true, None, false
        ));
        assert!(!Store::stale_row_should_prune(
            false, false, true, false, None, false
        ));
    }
    #[test]
    fn test_row_agent_scanned() {
        let visited = vec!["claude".to_string()];
        // A partial sync knows nothing about agents: always counts as visited.
        assert!(Store::row_agent_scanned(r#"["windsurf"]"#, None));
        assert!(!Store::row_agent_scanned(r#"["windsurf"]"#, Some(&visited)));
        // One visited agent is enough (CLI rows list every agent of their skills).
        assert!(Store::row_agent_scanned(
            r#"["windsurf","claude"]"#,
            Some(&visited)
        ));
        // Agentless rows (a CLI binary no skill names) are not agent-bound.
        assert!(Store::row_agent_scanned("[]", Some(&visited)));
    }
    #[test]
    fn test_scan_then_sync_prunes_rows_of_an_agent_that_is_no_longer_detected() {
        // A skill in a shared directory such as ~/.agents/skills has one row
        // per agent that reads it. Once one of those agents is uninstalled its
        // row is never produced again, yet the file is still there, so the
        // install_meta exemption alone kept it forever. Store-held disabled
        // state is the one thing that must survive.
        use crate::adapter::{AgentAdapter, codex::CodexAdapter, windsurf::WindsurfAdapter};
        use crate::scanner;

        let (store, dir) = test_store();
        let home = dir.path();
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::create_dir_all(home.join(".codeium/windsurf")).unwrap();
        let skill = home.join(".agents/skills/shared");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: shared\ndescription: read by both agents\n---\n",
        )
        .unwrap();
        let adapters: Vec<Box<dyn AgentAdapter>> = vec![
            Box::new(CodexAdapter::with_home(home.to_path_buf())),
            Box::new(WindsurfAdapter::with_home(home.to_path_buf())),
        ];

        let scan = scanner::scan_all(&adapters, &[]);
        assert_eq!(scan.scanned_agents, ["codex", "windsurf"]);
        store.sync_scan(&scan).unwrap();
        let windsurf_skill = &store.list_extensions(None, Some("windsurf")).unwrap()[0];
        store
            .set_install_meta(
                &windsurf_skill.id,
                &InstallMeta {
                    install_type: "git".into(),
                    url: Some("https://github.com/octo/skills.git".into()),
                    url_resolved: None,
                    branch: None,
                    subpath: None,
                    revision: None,
                    remote_revision: None,
                    checked_at: None,
                    check_error: None,
                },
            )
            .unwrap();
        // An MCP entry HarnessKit disabled lives only in disabled_config.
        let mut off = sample_extension();
        off.id = "windsurf-mcp-off".into();
        off.kind = ExtensionKind::Mcp;
        off.agents = vec!["windsurf".into()];
        off.enabled = false;
        store.insert_extension(&off).unwrap();
        store
            .set_disabled_config(&off.id, Some(r#"{"command":"npx"}"#))
            .unwrap();

        // Devin Desktop is uninstalled; the shared skill stays where it is.
        std::fs::remove_dir_all(home.join(".codeium")).unwrap();
        let scan = scanner::scan_all(&adapters, &[]);
        assert_eq!(scan.scanned_agents, ["codex"]);
        store.sync_scan(&scan).unwrap();

        let windsurf_ids: Vec<String> = store
            .list_extensions(None, Some("windsurf"))
            .unwrap()
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(
            windsurf_ids,
            ["windsurf-mcp-off"],
            "the shared skill's row goes, the disabled MCP's row stays"
        );
        let codex = store.list_extensions(None, Some("codex")).unwrap();
        assert_eq!(
            codex.len(),
            1,
            "the detected agent's row for the same file stays"
        );
        assert_eq!(
            codex[0].install_meta, None,
            "a shared file is not a reassignment: the other agent's provenance stays put"
        );
    }
    #[test]
    fn test_sync_prunes_ghost_skill_with_install_meta_when_files_deleted() {
        // Regression: a marketplace/git-installed skill whose files the user
        // deleted (e.g. `rm -rf ~/.claude`) used to linger forever because any
        // install_meta row was exempt from stale cleanup. It should now be
        // pruned once its source_path is gone, as should an uninstalled CLI,
        // while a skill whose file still exists is kept.
        let (store, dir) = test_store();
        let meta = || {
            Some(InstallMeta {
                install_type: "marketplace".into(),
                url: Some("https://github.com/tw93/waza".into()),
                url_resolved: None,
                branch: None,
                subpath: None,
                revision: None,
                remote_revision: None,
                checked_at: None,
                check_error: None,
            })
        };

        // Skill installed from marketplace, but its file no longer exists.
        let mut ghost = sample_extension();
        ghost.id = "ghost-skill".into();
        ghost.name = "ghost-skill".into();
        ghost.source_path = Some("/nonexistent/harnesskit/ghost/SKILL.md".into());
        ghost.install_meta = meta();
        store.insert_extension(&ghost).unwrap();

        // Skill whose file still exists on disk (simulate a transient scan gap).
        let live_path = dir.path().join("live-SKILL.md");
        std::fs::write(&live_path, "x").unwrap();
        let mut live = sample_extension();
        live.id = "live-skill".into();
        live.name = "live-skill".into();
        live.source_path = Some(live_path.to_string_lossy().into_owned());
        live.install_meta = meta();
        store.insert_extension(&live).unwrap();

        // CLI whose binary was uninstalled.
        let mut cli = sample_extension();
        cli.id = "cli-tool".into();
        cli.name = "cli-tool".into();
        cli.kind = ExtensionKind::Cli;
        cli.source_path = Some("/nonexistent/harnesskit/cli-bin".into());
        cli.install_meta = meta();
        store.insert_extension(&cli).unwrap();

        // Disabled skill the user then deleted outside HarnessKit. Disabling a
        // skill only renames its file, so nothing is parked in disabled_config
        // and the store holds no state worth saving — once both filenames are
        // gone the row is a ghost like any other.
        let mut disabled_ghost = sample_extension();
        disabled_ghost.id = "disabled-ghost".into();
        disabled_ghost.name = "disabled-ghost".into();
        disabled_ghost.enabled = false;
        disabled_ghost.source_path = Some("/nonexistent/harnesskit/off/SKILL.md".into());
        disabled_ghost.install_meta = meta();
        store.insert_extension(&disabled_ghost).unwrap();

        // Disabled skill still on disk as SKILL.md.disabled — a scan gap must
        // not take it, even though its recorded source_path names SKILL.md.
        let off_dir = dir.path().join("off-skill");
        std::fs::create_dir_all(&off_dir).unwrap();
        std::fs::write(off_dir.join("SKILL.md.disabled"), "x").unwrap();
        let mut disabled_live = sample_extension();
        disabled_live.id = "disabled-live".into();
        disabled_live.name = "disabled-live".into();
        disabled_live.enabled = false;
        disabled_live.source_path = Some(off_dir.join("SKILL.md").to_string_lossy().into_owned());
        disabled_live.install_meta = meta();
        store.insert_extension(&disabled_live).unwrap();

        // Empty scan = nothing found on disk this round.
        store.sync_extensions(&[]).unwrap();

        let ids: Vec<String> = store
            .list_extensions(None, None)
            .unwrap()
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert!(
            !ids.contains(&"ghost-skill".to_string()),
            "ghost skill with deleted files should be pruned"
        );
        assert!(
            !ids.contains(&"disabled-ghost".to_string()),
            "disabled skill whose files are gone should be pruned too"
        );
        assert!(
            ids.contains(&"disabled-live".to_string()),
            "disabled skill still on disk as .disabled should be kept"
        );
        assert!(
            ids.contains(&"live-skill".to_string()),
            "skill whose file still exists should be kept"
        );
        assert!(
            !ids.contains(&"cli-tool".to_string()),
            "CLI whose binary is gone should be pruned"
        );
    }
    #[test]
    fn test_extension_agents_join_table_synced_by_sync_extensions() {
        let (store, _dir) = test_store();

        let mut ext1 = sample_extension();
        ext1.id = "ext-1".into();
        ext1.name = "ext-one".into();
        ext1.agents = vec!["claude".into()];

        let mut ext2 = sample_extension();
        ext2.id = "ext-2".into();
        ext2.name = "ext-two".into();
        ext2.agents = vec!["cursor".into(), "claude".into()];

        store
            .sync_extensions(&[ext1.clone(), ext2.clone()])
            .unwrap();

        // Verify both come back for claude
        let claude = store.list_extensions(None, Some("claude")).unwrap();
        assert_eq!(claude.len(), 2);

        // Only ext2 for cursor
        let cursor = store.list_extensions(None, Some("cursor")).unwrap();
        assert_eq!(cursor.len(), 1);
        assert_eq!(cursor[0].id, "ext-2");

        // Re-sync ext1 with changed agents (now also cursor)
        ext1.agents = vec!["claude".into(), "cursor".into()];
        store.sync_extensions(&[ext1, ext2]).unwrap();

        let cursor = store.list_extensions(None, Some("cursor")).unwrap();
        assert_eq!(cursor.len(), 2);
    }
    fn marketplace_meta(url: &str) -> InstallMeta {
        InstallMeta {
            install_type: "marketplace".into(),
            url: Some(url.into()),
            url_resolved: None,
            branch: None,
            subpath: None,
            revision: None,
            remote_revision: None,
            checked_at: None,
            check_error: None,
        }
    }
    /// Write a SKILL.md under `dir` and return two rows for it: `old` already
    /// in the store under one id, `new` as the next scan reports the same file
    /// under another id (its name is read differently now).
    fn reassigned_skill_rows(dir: &Path) -> (Extension, Extension) {
        let skill_file = dir.join("imagegen/SKILL.md");
        std::fs::create_dir_all(skill_file.parent().unwrap()).unwrap();
        std::fs::write(&skill_file, "---\nname: \"imagegen\"\n---\n").unwrap();
        let path = skill_file.to_string_lossy().into_owned();
        let mut old = sample_extension();
        old.id = "old-quoted".into();
        old.name = "\"imagegen\"".into();
        old.source_path = Some(path.clone());
        let mut new = sample_extension();
        new.id = "new-unquoted".into();
        new.name = "imagegen".into();
        new.source_path = Some(path);
        (old, new)
    }
    #[test]
    fn test_sync_prunes_old_row_of_a_file_now_scanned_under_a_new_id() {
        // Reading a skill's name differently (#173 stripped the quotes from
        // `name: "imagegen"`) changes the id derived from it, so the next scan
        // reports the same file under a new id. The old row is a marketplace
        // install whose file is of course still on disk, which used to exempt
        // it from pruning forever: a permanent duplicate in the list. The file
        // belongs to another row now, so the old row goes and its install_meta
        // follows the file, keeping provenance and update checks.
        let (store, dir) = test_store();
        let (old, new) = reassigned_skill_rows(dir.path());
        store.insert_extension(&old).unwrap();
        store
            .set_install_meta(
                &old.id,
                &marketplace_meta("https://github.com/openai/skills.git"),
            )
            .unwrap();

        store.sync_extensions(std::slice::from_ref(&new)).unwrap();

        assert!(store.get_extension(&old.id).unwrap().is_none());
        let moved = store.get_extension(&new.id).unwrap().unwrap().install_meta;
        assert_eq!(
            moved,
            Some(marketplace_meta("https://github.com/openai/skills.git"))
        );
    }
    #[test]
    fn test_sync_reassignment_carries_tags_pack_and_pin_to_the_new_row() {
        let (store, dir) = test_store();
        let (mut old, mut new) = reassigned_skill_rows(dir.path());
        old.tags = vec!["work".into()];
        new.tags = vec![];
        new.pack = Some("scanned/pack".into());
        old.pack = Some("team/pack".into());
        store.insert_extension(&old).unwrap();
        store
            .set_pinned(std::slice::from_ref(&old.id), true)
            .unwrap();

        store.sync_extensions(std::slice::from_ref(&new)).unwrap();

        let moved = store.get_extension(&new.id).unwrap().unwrap();
        assert_eq!(moved.tags, vec!["work".to_string()]);
        assert_eq!(moved.pack.as_deref(), Some("team/pack"));
        assert!(moved.pinned);
    }
    #[test]
    fn test_sync_reassignment_fills_a_duplicate_row_left_by_an_earlier_version() {
        // Both ids are already stored: the new one was added by a version
        // that did not prune the old one yet.
        let (store, dir) = test_store();
        let (old, new) = reassigned_skill_rows(dir.path());
        store.insert_extension(&old).unwrap();
        store
            .set_install_meta(&old.id, &marketplace_meta("openai/skills"))
            .unwrap();
        store.insert_extension(&new).unwrap();

        store.sync_extensions(std::slice::from_ref(&new)).unwrap();

        assert!(store.get_extension(&old.id).unwrap().is_none());
        assert_eq!(
            store.get_extension(&new.id).unwrap().unwrap().install_meta,
            Some(marketplace_meta("openai/skills"))
        );
    }
    #[test]
    fn test_sync_keeps_tags_apart_when_rows_in_other_scopes_share_the_file() {
        // One plugin cache folder backs a Global row and a row per project.
        // Uninstalling it from one project must not hand that row's tags to
        // the rows that were already there.
        let (store, dir) = test_store();
        let (mut global, mut gone) = reassigned_skill_rows(dir.path());
        global.tags = vec![];
        gone.tags = vec!["project-only".into()];
        gone.scope = ConfigScope::Project {
            name: "p1".into(),
            path: "/tmp/p1".into(),
        };
        store.register_project_by_path("/tmp/p1");
        store.insert_extension(&global).unwrap();
        store.insert_extension(&gone).unwrap();
        store
            .set_install_meta(&gone.id, &marketplace_meta("openai/skills"))
            .unwrap();

        store
            .sync_extensions(std::slice::from_ref(&global))
            .unwrap();

        assert!(store.get_extension(&gone.id).unwrap().is_none());
        let kept = store.get_extension(&global.id).unwrap().unwrap();
        assert!(kept.tags.is_empty());
        assert_eq!(kept.install_meta, None);
    }
    #[test]
    fn test_sync_scan_keeps_a_bound_source_and_lets_a_built_in_mark_follow_the_scan() {
        let (store, _dir) = test_store();
        let row = |id: &str, pack: Option<&str>| Extension {
            id: id.into(),
            pack: pack.map(str::to_string),
            ..sample_extension()
        };
        let scan = |extensions| crate::scanner::ScanResult {
            scanned_agents: sample_extension().agents,
            extensions,
            retired_ids: vec![],
            built_in_packs: vec!["vendor-built-in".into()],
        };
        let stored = |id: &str| store.get_extension(id).unwrap().unwrap().pack;
        store
            .sync_scan(&scan(vec![
                row("bound", Some("team/pack")),
                row("bound-then-marked", Some("team/pack")),
                row("marked", Some("vendor-built-in")),
            ]))
            .unwrap();

        store
            .sync_scan(&scan(vec![
                row("bound", None),
                row("bound-then-marked", Some("vendor-built-in")),
                row("marked", None),
            ]))
            .unwrap();

        assert_eq!(stored("bound").as_deref(), Some("team/pack"));
        assert_eq!(
            stored("bound-then-marked").as_deref(),
            Some("vendor-built-in")
        );
        assert_eq!(stored("marked"), None);
    }
    #[test]
    fn test_sync_scan_drops_a_retired_row_that_would_otherwise_be_kept() {
        // A marketplace row whose file is still on disk, or a disabled row
        // with a snapshot, survives a scan that misses it. Neither keeps a
        // row the scan says is wrong.
        let (store, dir) = test_store();
        let (mut old, _) = reassigned_skill_rows(dir.path());
        old.enabled = false;
        store.insert_extension(&old).unwrap();
        store
            .set_install_meta(&old.id, &marketplace_meta("openai/skills"))
            .unwrap();
        store.set_disabled_config(&old.id, Some("{}")).unwrap();
        let scan = |retired_ids| crate::scanner::ScanResult {
            extensions: vec![],
            scanned_agents: old.agents.clone(),
            retired_ids,
            built_in_packs: vec![],
        };

        store.sync_scan(&scan(vec![])).unwrap();
        assert!(store.get_extension(&old.id).unwrap().is_some());

        store.sync_scan(&scan(vec![old.id.clone()])).unwrap();
        assert!(store.get_extension(&old.id).unwrap().is_none());
    }
    #[test]
    fn test_sync_prunes_a_stale_row_stored_before_scopes_existed() {
        // Rows written before the scope column was added hold NULL there,
        // which stands for Global.
        let (store, _dir) = test_store();
        let mut legacy = sample_extension();
        legacy.agents = vec!["claude".into()];
        store.insert_extension(&legacy).unwrap();
        store
            .conn
            .execute("UPDATE extensions SET scope_json = NULL", [])
            .unwrap();

        store.sync_extensions_for_agent("claude", &[], &[]).unwrap();

        assert!(store.get_extension(&legacy.id).unwrap().is_none());
    }
    #[test]
    fn test_sync_moves_a_retired_global_row_s_tags_to_the_new_project_row() {
        // A plugin installed for a project only used to be stored as a Global
        // row. The scan retires that row and reports the project's row.
        let (store, dir) = test_store();
        let (mut misplaced, mut project_row) = reassigned_skill_rows(dir.path());
        misplaced.tags = vec!["work".into()];
        project_row.tags = vec![];
        project_row.scope = ConfigScope::Project {
            name: "p1".into(),
            path: "/tmp/p1".into(),
        };
        store.register_project_by_path("/tmp/p1");
        store.insert_extension(&misplaced).unwrap();
        store
            .set_install_meta(&misplaced.id, &marketplace_meta("openai/skills"))
            .unwrap();

        store
            .sync_scan(&crate::scanner::ScanResult {
                extensions: vec![project_row.clone()],
                scanned_agents: project_row.agents.clone(),
                retired_ids: vec![misplaced.id.clone()],
                built_in_packs: vec![],
            })
            .unwrap();

        assert!(store.get_extension(&misplaced.id).unwrap().is_none());
        let moved = store.get_extension(&project_row.id).unwrap().unwrap();
        assert_eq!(moved.tags, vec!["work".to_string()]);
        assert_eq!(moved.install_meta, Some(marketplace_meta("openai/skills")));
    }
    #[test]
    fn test_sync_for_agent_leaves_project_rows_alone() {
        // A per-agent sync carries a Global scan, so a project row missing
        // from it is not stale.
        let (store, _dir) = test_store();
        let mut project_row = sample_extension();
        project_row.id = "project-row".into();
        project_row.agents = vec!["claude".into()];
        project_row.scope = ConfigScope::Project {
            name: "p1".into(),
            path: "/tmp/p1".into(),
        };
        store.insert_extension(&project_row).unwrap();

        store.sync_extensions_for_agent("claude", &[], &[]).unwrap();

        assert!(store.get_extension(&project_row.id).unwrap().is_some());
    }
    #[test]
    fn test_sync_reassignment_keeps_the_new_row_s_existing_install_meta() {
        let (store, dir) = test_store();
        let (old, new) = reassigned_skill_rows(dir.path());
        store.insert_extension(&old).unwrap();
        store
            .set_install_meta(&old.id, &marketplace_meta("openai/skills"))
            .unwrap();
        store.insert_extension(&new).unwrap();
        store
            .set_install_meta(
                &new.id,
                &marketplace_meta("https://github.com/openai/skills/speech"),
            )
            .unwrap();

        store.sync_extensions(std::slice::from_ref(&new)).unwrap();

        assert!(store.get_extension(&old.id).unwrap().is_none());
        assert_eq!(
            store.get_extension(&new.id).unwrap().unwrap().install_meta,
            Some(marketplace_meta("https://github.com/openai/skills/speech"))
        );
    }
    #[test]
    fn test_sync_extensions_for_agent_uses_join_table() {
        let (store, _dir) = test_store();

        let mut ext1 = sample_extension();
        ext1.id = "agent-ext-1".into();
        ext1.name = "agent-ext-one".into();
        ext1.agents = vec!["claude".into()];

        let mut ext2 = sample_extension();
        ext2.id = "agent-ext-2".into();
        ext2.name = "agent-ext-two".into();
        ext2.agents = vec!["cursor".into()];

        // Sync for claude agent
        store
            .sync_extensions_for_agent("claude", &[ext1.clone()], &[])
            .unwrap();
        // Sync for cursor agent separately
        store
            .sync_extensions_for_agent("cursor", &[ext2.clone()], &[])
            .unwrap();

        let claude = store.list_extensions(None, Some("claude")).unwrap();
        assert_eq!(claude.len(), 1);
        assert_eq!(claude[0].id, "agent-ext-1");

        let cursor = store.list_extensions(None, Some("cursor")).unwrap();
        assert_eq!(cursor.len(), 1);
        assert_eq!(cursor[0].id, "agent-ext-2");

        // Remove ext1 from claude scan — it should be deleted
        store.sync_extensions_for_agent("claude", &[], &[]).unwrap();
        let claude = store.list_extensions(None, Some("claude")).unwrap();
        assert!(claude.is_empty());

        // cursor extension should still exist
        let cursor = store.list_extensions(None, Some("cursor")).unwrap();
        assert_eq!(cursor.len(), 1);
    }
    #[test]
    fn test_sync_for_agent_prunes_ghost_skill_with_install_meta() {
        // Same ghost-pruning rule as sync_extensions, exercised through the
        // per-agent path to guard its agent filter.
        let (store, dir) = test_store();
        let meta = || {
            Some(InstallMeta {
                install_type: "marketplace".into(),
                url: Some("https://github.com/tw93/waza".into()),
                url_resolved: None,
                branch: None,
                subpath: None,
                revision: None,
                remote_revision: None,
                checked_at: None,
                check_error: None,
            })
        };

        let mut ghost = sample_extension();
        ghost.id = "agent-ghost".into();
        ghost.agents = vec!["claude".into()];
        ghost.source_path = Some("/nonexistent/harnesskit/ghost/SKILL.md".into());
        ghost.install_meta = meta();
        store.insert_extension(&ghost).unwrap();

        let live_path = dir.path().join("agent-live-SKILL.md");
        std::fs::write(&live_path, "x").unwrap();
        let mut live = sample_extension();
        live.id = "agent-live".into();
        live.agents = vec!["claude".into()];
        live.source_path = Some(live_path.to_string_lossy().into_owned());
        live.install_meta = meta();
        store.insert_extension(&live).unwrap();

        // Disabled row whose entry the store alone holds.
        let mut agent_off = sample_extension();
        agent_off.id = "agent-off".into();
        agent_off.kind = ExtensionKind::Mcp;
        agent_off.agents = vec!["claude".into()];
        agent_off.enabled = false;
        agent_off.source_path = Some("/nonexistent/harnesskit/off/.mcp.json".into());
        store.insert_extension(&agent_off).unwrap();
        store
            .set_disabled_config("agent-off", Some(r#"{"command":"x"}"#))
            .unwrap();

        store.sync_extensions_for_agent("claude", &[], &[]).unwrap();

        let ids: Vec<String> = store
            .list_extensions(None, Some("claude"))
            .unwrap()
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert!(
            !ids.contains(&"agent-ghost".to_string()),
            "ghost skill should be pruned via the per-agent path"
        );
        assert!(
            ids.contains(&"agent-live".to_string()),
            "skill whose file still exists should be kept"
        );
        assert!(
            ids.contains(&"agent-off".to_string()),
            "row whose disabled entry lives only in the store should be kept"
        );
    }
}
