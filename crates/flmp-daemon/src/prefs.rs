//! Persistent producer preferences, FL Studio path, recent `.flp` projects, and cached sessions.

use flmp_midi::setup::{
    detect_fl_studio_path, normalize_fl_install_path, scan_recent_flp_projects,
};
use flmp_net::HostCredentials;
use flmp_protocol::sanitize_display_name;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const PREFS_FILE_NAME: &str = "user_state.json";
const MAX_RECENT_PROJECTS: usize = 8;
const MAX_CACHED_SESSIONS: usize = 12;

fn default_true() -> bool {
    true
}

fn default_user_name() -> String {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Producer".into())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedSession {
    /// Hex-encoded 32-byte Ed25519 host `EndpointId`.
    pub id: String,
    pub session_name: String,
    pub was_host: bool,
    pub host_name: String,
    #[serde(default)]
    pub project_path: Option<PathBuf>,
    #[serde(default)]
    pub invite_ticket: Option<String>,
    #[serde(default)]
    pub host_credentials: Option<HostCredentials>,
    #[serde(default)]
    pub journal_path: Option<PathBuf>,
    #[serde(default = "default_true")]
    pub internet_mode: bool,
    #[serde(default)]
    pub last_active_unix_s: u64,
}

/// Live reachability state for a cached session displayed in "Previous Sessions".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionOnlineState {
    Checking,
    Online,
    Offline,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserPrefs {
    #[serde(default = "default_user_name")]
    pub user_name: String,
    #[serde(default)]
    pub color_idx: usize,
    #[serde(default = "default_true")]
    pub internet_mode: bool,
    #[serde(default)]
    pub fl_studio_path: Option<PathBuf>,
    #[serde(default)]
    pub selected_project: Option<PathBuf>,
    #[serde(default)]
    pub recent_projects: Vec<PathBuf>,
    /// Set once the user removes a recent project. FLMP then stops suggesting projects
    /// from FL Studio's folder, so a removed one does not come back.
    #[serde(default)]
    pub recent_projects_curated: bool,
    #[serde(default)]
    pub previous_sessions: Vec<CachedSession>,
    /// The FLMP version whose "What's new" notice this user has closed.
    #[serde(default)]
    pub last_seen_version: Option<String>,
    /// The user asked not to get "What's new" after updates. The button in the app still opens it.
    #[serde(default)]
    pub hide_whats_new: bool,
}

impl Default for UserPrefs {
    fn default() -> Self {
        Self {
            user_name: default_user_name(),
            color_idx: 0,
            internet_mode: true,
            fl_studio_path: None,
            selected_project: None,
            recent_projects: Vec::new(),
            recent_projects_curated: false,
            previous_sessions: Vec::new(),
            last_seen_version: None,
            hide_whats_new: false,
        }
    }
}

impl UserPrefs {
    /// True when "What's new" should open by itself: this version is new to the user and
    /// they did not opt out.
    pub fn announces_update(&self) -> bool {
        !self.hide_whats_new && self.last_seen_version.as_deref() != Some(env!("CARGO_PKG_VERSION"))
    }

    pub fn prefs_path(data_root: &Path) -> PathBuf {
        data_root.join(PREFS_FILE_NAME)
    }

    #[cfg(test)]
    pub fn load(data_root: &Path) -> Self {
        let mut prefs = Self::load_fast(data_root);
        prefs.discover_documents_projects();
        prefs
    }

    /// Fast startup load that avoids touching `~/Documents` on frame 1 (so macOS CoreMIDI
    /// publishes `"FLMP Link"` before any one-time Documents TCC prompt can block I/O).
    pub fn load_fast(data_root: &Path) -> Self {
        let path = Self::prefs_path(data_root);
        let mut prefs: Self = match std::fs::read_to_string(&path) {
            Ok(saved) => serde_json::from_str(&saved).unwrap_or_default(),
            // A first run has nothing new to announce.
            Err(_) => Self {
                last_seen_version: Some(env!("CARGO_PKG_VERSION").into()),
                ..Self::default()
            },
        };

        // Validate or auto-detect FL Studio installation path.
        let valid_fl = prefs
            .fl_studio_path
            .as_deref()
            .and_then(normalize_fl_install_path);
        prefs.fl_studio_path = valid_fl.or_else(detect_fl_studio_path);

        prefs
            .previous_sessions
            .sort_by_key(|a| std::cmp::Reverse(a.last_active_unix_s));
        prefs.previous_sessions.truncate(MAX_CACHED_SESSIONS);
        prefs
    }

    /// Validate project paths and seed recent `.flp` files from FL Studio's `Projects` folder.
    pub fn discover_documents_projects(&mut self) {
        if self.selected_project.as_ref().is_some_and(|p| !p.is_file()) {
            self.selected_project = None;
        }
        self.recent_projects.retain(|p| p.is_file());
        if self.wants_project_suggestions() {
            self.recent_projects = scan_recent_flp_projects(4);
        }
    }

    fn wants_project_suggestions(&self) -> bool {
        self.recent_projects.is_empty() && !self.recent_projects_curated
    }

    /// Takes a project off the recent list. The file on disk is not touched.
    pub fn remove_recent_project(&mut self, project: &Path) {
        self.recent_projects.retain(|p| p != project);
        self.recent_projects_curated = true;
    }

    pub fn save(&self, data_root: &Path) {
        if ensure_private_dir(data_root).is_err() {
            return;
        }
        let Ok(json) = serde_json::to_string_pretty(self) else {
            return;
        };
        let dst = Self::prefs_path(data_root);
        let tmp = dst.with_extension("json.tmp");
        if write_private_file(&tmp, json.as_bytes()).is_ok() {
            let _ = std::fs::rename(&tmp, &dst);
        }
    }

    pub fn set_project(&mut self, project: Option<PathBuf>) {
        if let Some(p) = project {
            self.recent_projects.retain(|x| x != &p);
            self.recent_projects.insert(0, p.clone());
            self.recent_projects.truncate(MAX_RECENT_PROJECTS);
            self.selected_project = Some(p);
        } else {
            self.selected_project = None;
        }
    }

    pub fn upsert_session(&mut self, mut entry: CachedSession) {
        if entry.last_active_unix_s == 0 {
            entry.last_active_unix_s = now_unix_s();
        }
        if let Some(existing) = self
            .previous_sessions
            .iter()
            .find(|s| s.id == entry.id)
            .cloned()
        {
            if entry.project_path.is_none() {
                entry.project_path = existing.project_path;
            }
            if entry.host_credentials.is_none() {
                entry.host_credentials = existing.host_credentials;
            }
            if entry.journal_path.is_none() {
                entry.journal_path = existing.journal_path;
            }
        }
        self.previous_sessions.retain(|s| s.id != entry.id);
        self.previous_sessions.insert(0, entry);
        self.previous_sessions.truncate(MAX_CACHED_SESSIONS);
    }

    pub fn remove_session(&mut self, id: &str) {
        self.previous_sessions.retain(|s| s.id != id);
    }

    /// Renames a session this user hosts. A joined session keeps the name its host gave it.
    pub fn rename_session(&mut self, id: &str, name: &str) {
        let name = sanitize_display_name(name, 64);
        if name.is_empty() {
            return;
        }
        if let Some(session) = self
            .previous_sessions
            .iter_mut()
            .find(|s| s.id == id && s.was_host)
        {
            session.session_name = name;
        }
    }
}

pub fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let mut b = std::fs::DirBuilder::new();
        b.recursive(true).mode(0o700);
        b.create(dir)?;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

fn write_private_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let _ = std::fs::remove_file(path);
    #[cfg(unix)]
    let mut f = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?
    };
    #[cfg(not(unix))]
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_data()
}

pub fn now_unix_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefs_roundtrip_persists_sessions_and_projects() {
        let dir = std::env::temp_dir().join(format!("flmp_prefs_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let flp = dir.join("Night_Drive.flp");
        std::fs::write(&flp, b"FLhd").unwrap();

        let mut prefs = UserPrefs {
            user_name: "Metro".into(),
            color_idx: 3,
            ..Default::default()
        };
        prefs.set_project(Some(flp.clone()));
        prefs.upsert_session(CachedSession {
            id: "abcd1234".into(),
            session_name: "Night Drive".into(),
            was_host: false,
            host_name: "Alice".into(),
            project_path: Some(flp.clone()),
            invite_ticket: Some("flmp1test".into()),
            host_credentials: None,
            journal_path: None,
            internet_mode: true,
            last_active_unix_s: 100,
        });
        prefs.save(&dir);

        let loaded = UserPrefs::load(&dir);
        assert_eq!(loaded.user_name, "Metro");
        assert_eq!(loaded.color_idx, 3);
        assert_eq!(loaded.selected_project, Some(flp.clone()));
        assert_eq!(loaded.recent_projects, vec![flp]);
        assert_eq!(loaded.previous_sessions.len(), 1);
        assert_eq!(loaded.previous_sessions[0].session_name, "Night Drive");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn whats_new_opens_after_an_update_unless_the_user_opted_out() {
        let mut prefs = UserPrefs {
            last_seen_version: Some("0.0.1".into()),
            ..UserPrefs::default()
        };
        assert!(prefs.announces_update());

        prefs.hide_whats_new = true;
        assert!(!prefs.announces_update());

        prefs.hide_whats_new = false;
        prefs.last_seen_version = Some(env!("CARGO_PKG_VERSION").into());
        assert!(!prefs.announces_update());
    }

    #[test]
    fn removed_recent_projects_are_not_suggested_again() {
        let (kept, removed) = (PathBuf::from("Song.flp"), PathBuf::from("Test.flp"));
        let mut prefs = UserPrefs::default();
        assert!(prefs.wants_project_suggestions());
        prefs.recent_projects = vec![kept.clone(), removed.clone()];

        prefs.remove_recent_project(&removed);
        assert_eq!(prefs.recent_projects, vec![kept.clone()]);

        prefs.remove_recent_project(&kept);
        assert!(prefs.recent_projects.is_empty());
        assert!(!prefs.wants_project_suggestions());
    }

    #[test]
    fn only_a_session_you_host_can_be_renamed() {
        let session = |id: &str, was_host| CachedSession {
            id: id.into(),
            session_name: "Test 3".into(),
            was_host,
            host_name: "Alice".into(),
            project_path: None,
            invite_ticket: None,
            host_credentials: None,
            journal_path: None,
            internet_mode: true,
            last_active_unix_s: 100,
        };
        let mut prefs = UserPrefs::default();
        prefs.upsert_session(session("mine", true));
        prefs.upsert_session(session("theirs", false));
        let name_of = |prefs: &UserPrefs, id: &str| {
            let found = prefs.previous_sessions.iter().find(|s| s.id == id);
            found.map(|s| s.session_name.clone())
        };

        prefs.rename_session("mine", "  Night Drive  ");
        assert_eq!(name_of(&prefs, "mine").as_deref(), Some("Night Drive"));

        prefs.rename_session("mine", "   ");
        assert_eq!(name_of(&prefs, "mine").as_deref(), Some("Night Drive"));

        // A joined session shows the name its host gave it.
        prefs.rename_session("theirs", "Mine now");
        assert_eq!(name_of(&prefs, "theirs").as_deref(), Some("Test 3"));
    }
}
