//! Codex's account marketplace, `openai-curated-remote`.
//!
//! Codex fills it from the signed-in account, and it mixes two kinds of
//! plugin: ones the user picked from Codex's plugin directory, and ones the
//! app installs by itself. Which is which is something Codex learns from its
//! server and keeps in memory, so nothing on disk says it outright. What is on
//! disk is the directory, cached under `cache/remote_plugin_catalog/`, and
//! beside each installed plugin a record of its id in that directory. A
//! plugin of OpenAI's own that was installed before the directory was
//! fetched, and that the directory has never offered, was not picked from
//! it, which leaves the app as the one that installed it.
//!
//! That is a reading of Codex's files and not something they state, so every
//! part of it has to hold, and a plugin is left as the user's whenever one
//! does not.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;

pub(super) const MARKETPLACE: &str = "openai-curated-remote";

/// How the id of a plugin that OpenAI built itself begins. Only these are
/// taken for the app's own installs: other makers withdraw their plugins from
/// the directory as they please, so its silence about one of them proves
/// nothing.
const OPENAI_OWN_ID: &str = "plugin_connector_1p_";
/// Codex's record beside an installed plugin.
const INSTALL_RECORD: &str = ".codex-remote-plugin-install.json";
/// Where Codex caches the plugin lists it fetches. The directory is one of
/// them and a workspace's own plugins, for one, are another. A file does not
/// say which list it holds, other than through the scope of its plugins, so
/// the part of the directory that Codex caches while its remote plugins are
/// switched off counts as a copy of it.
const LISTINGS_DIR: &str = "cache/remote_plugin_catalog";
/// The scope of the plugins in the directory.
const DIRECTORY_SCOPE: &[u8] = b"GLOBAL";
/// The one layout of either file that is read here. Codex versions both, and
/// a later version is left alone, not guessed at.
const SCHEMA_VERSION: u8 = 1;
/// A listing runs to hundreds of megabytes, so it is searched as it is read,
/// this much at a time, and never held whole.
const READ_SIZE: usize = 1 << 20;
/// A listing opens with its version and then its first plugin, whose scope
/// comes well within this many bytes.
const OPENING_SIZE: u64 = 4096;

static LISTING_HEADER: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
    regex::bytes::Regex::new(&format!(
        r#"^\s*\{{\s*"schema_version"\s*:\s*{SCHEMA_VERSION}\s*,"#
    ))
    .expect("the listing header pattern is valid")
});

static FIRST_SCOPE: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
    regex::bytes::Regex::new(r#""scope"\s*:\s*"([^"]*)""#).expect("the scope pattern is valid")
});

/// A plugin of the marketplace as Codex installed it.
pub(super) struct Install {
    /// Its id in the directory.
    pub(super) id: String,
    /// When Codex last put the plugin on disk.
    installed: SystemTime,
}

impl Install {
    /// Read the record Codex keeps in `plugin_root`. `None` when there is no
    /// record this module can read, which leaves the plugin as the user's.
    pub(super) fn read(plugin_root: &Path) -> Option<Self> {
        #[derive(Deserialize)]
        struct Record {
            schema_version: u8,
            remote_plugin_id: String,
        }
        let path = plugin_root.join(INSTALL_RECORD);
        let record: Record = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
        if record.schema_version != SCHEMA_VERSION || record.remote_plugin_id.is_empty() {
            return None;
        }
        Some(Self {
            id: record.remote_plugin_id,
            installed: path.metadata().ok()?.modified().ok()?,
        })
    }
}

/// One cached copy of the directory.
struct Listing {
    path: PathBuf,
    len: u64,
    fetched: SystemTime,
}

impl Listing {
    /// Every cached copy of the directory. `None` when the folder holds a
    /// list this module cannot read: it may be the one that offers a plugin,
    /// so the others prove nothing.
    fn directory(codex_home: &Path) -> Option<Vec<Self>> {
        let Ok(files) = std::fs::read_dir(codex_home.join(LISTINGS_DIR)) else {
            return Some(vec![]);
        };
        let mut listings = Vec::new();
        for file in files {
            let file = file.ok()?;
            let path = file.path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            let meta = file.metadata().ok()?;
            let mut opening = Vec::new();
            std::fs::File::open(&path)
                .ok()?
                .take(OPENING_SIZE)
                .read_to_end(&mut opening)
                .ok()?;
            if !LISTING_HEADER.is_match(&opening) {
                return None;
            }
            // A list of another scope is not the directory, and one with no
            // plugins in it says nothing, whatever it is a list of.
            let scope = FIRST_SCOPE
                .captures(&opening)
                .and_then(|found| found.get(1));
            if scope.is_some_and(|scope| scope.as_bytes() == DIRECTORY_SCOPE) {
                listings.push(Self {
                    len: meta.len(),
                    fetched: meta.modified().ok()?,
                    path,
                });
            }
        }
        Some(listings)
    }

    /// What tells one state of this listing from the next: Codex replaces the
    /// file whenever it fetches the directory again.
    fn state(&self) -> String {
        let fetched = self
            .fetched
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let name = self.path.file_name().unwrap_or_default().to_string_lossy();
        format!("{name}:{}:{fetched}", self.len)
    }

    /// Add to `offered` every id this listing names.
    fn add_offered(
        &self,
        ids: &regex::bytes::Regex,
        longest: usize,
        offered: &mut HashSet<String>,
    ) -> std::io::Result<()> {
        let mut file = std::fs::File::open(&self.path)?;
        let mut buffer = vec![0u8; READ_SIZE + longest];
        let mut kept = 0;
        loop {
            let read = file.read(&mut buffer[kept..])?;
            if read == 0 {
                return Ok(());
            }
            let filled = kept + read;
            for quoted in ids.find_iter(&buffer[..filled]) {
                let id = &quoted.as_bytes()[1..quoted.len() - 1];
                offered.extend(std::str::from_utf8(id).map(str::to_string));
            }
            // An id cut in two by the end of this read is whole in the next.
            kept = filled.min(longest - 1);
            buffer.copy_within(filled - kept..filled, 0);
        }
    }
}

/// The ids among `ids` that a listing names. `None` when a listing could not
/// be read through, so nothing can be said about any of them.
fn offered<'a>(
    listings: &[Listing],
    ids: impl Iterator<Item = &'a String>,
) -> Option<HashSet<String>> {
    let ids: Vec<&String> = ids.collect();
    let alternatives: Vec<String> = ids.iter().map(|id| regex::escape(id)).collect();
    // Quoted, so that an id is never found inside a longer one.
    let quoted = regex::bytes::Regex::new(&format!("\"(?:{})\"", alternatives.join("|"))).ok()?;
    let longest = ids.iter().map(|id| id.len()).max()? + 2;
    let mut offered = HashSet::new();
    for listing in listings {
        listing.add_offered(&quoted, longest, &mut offered).ok()?;
    }
    Some(offered)
}

/// What the listings have shown about one plugin. Each part only ever moves
/// one way, so what follows from them is not undone when Codex updates the
/// plugin or drops a listing, only when a listing turns out to offer it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Seen {
    /// A listing has offered it. A plugin later withdrawn from the directory
    /// was still picked from it.
    offered: bool,
    /// The earliest it is known to have been on disk: Codex writes the
    /// install record again with every update of the plugin.
    installed: SystemTime,
    /// The newest fetch among the listings it has been looked up in. A
    /// listing speaks only for a plugin that was on disk when it was fetched,
    /// because an older one may simply predate the plugin.
    looked_up: Option<SystemTime>,
}

impl Seen {
    fn app_installed(&self) -> bool {
        !self.offered
            && self
                .looked_up
                .is_some_and(|fetched| self.installed < fetched)
    }
}

/// What has been learned so far, kept between scans. It also spares a scan
/// the listings, which are read again only once Codex has fetched one anew or
/// there is a plugin that has not been looked up.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct Known {
    /// The state of every listing at the last lookup.
    listings: Vec<String>,
    /// By id in the directory.
    plugins: BTreeMap<String, Seen>,
}

impl Known {
    /// Look the plugins up in the directory, unless these listings have
    /// answered for all of them already. Without a directory that can be
    /// read, what earlier ones showed stands and nothing is added to it.
    fn look_up(&mut self, codex_home: &Path) {
        let Some(listings) = Listing::directory(codex_home) else {
            return;
        };
        let Some(latest) = listings.iter().map(|listing| listing.fetched).max() else {
            return;
        };
        let mut states: Vec<String> = listings.iter().map(Listing::state).collect();
        states.sort();
        let answered =
            self.listings == states && self.plugins.values().all(|seen| seen.looked_up.is_some());
        if answered {
            return;
        }
        let Some(offered) = offered(&listings, self.plugins.keys()) else {
            return;
        };
        for (id, seen) in &mut self.plugins {
            seen.offered |= offered.contains(id);
            seen.looked_up = seen.looked_up.max(Some(latest));
        }
        self.listings = states;
    }
}

/// The ids among `installs` of plugins the app installed by itself.
pub(super) fn app_installed<'a>(
    codex_home: &Path,
    home: &Path,
    installs: impl IntoIterator<Item = &'a Install>,
) -> HashSet<&'a str> {
    let installs: Vec<&Install> = installs
        .into_iter()
        .filter(|install| install.id.starts_with(OPENAI_OWN_ID))
        .collect();
    if installs.is_empty() {
        return HashSet::new();
    }
    let saved_at = home
        .join(".harnesskit")
        .join("cache")
        .join("codex-remote-plugins.json");
    let saved: Known = std::fs::read(&saved_at)
        .ok()
        .and_then(|saved| serde_json::from_slice(&saved).ok())
        .unwrap_or_default();

    let mut known = saved.clone();
    for install in &installs {
        known
            .plugins
            .entry(install.id.clone())
            .and_modify(|seen| seen.installed = seen.installed.min(install.installed))
            .or_insert(Seen {
                offered: false,
                installed: install.installed,
                looked_up: None,
            });
    }
    known.look_up(codex_home);
    // A scan that cannot save starts the next one from what was saved before.
    if known != saved
        && let Ok(text) = serde_json::to_string(&known)
    {
        let _ = crate::deployer::atomic_write(&saved_at, &text);
    }

    installs
        .into_iter()
        .filter(|install| {
            known
                .plugins
                .get(&install.id)
                .is_some_and(Seen::app_installed)
        })
        .map(|install| install.id.as_str())
        .collect()
}
