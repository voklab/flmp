//! Deleting a project from disk together with what FLMP made for it.
//!
//! Only three kinds of files are touched: the project the user confirmed, the copies FLMP
//! wrote beside it (loaded updates and safety backups), and the journals of the sessions
//! that used it. Samples are left alone, because nothing records which project owns one.

use crate::prefs::UserPrefs;
use flmp_assets::flmp_copies_of;
use std::path::{Path, PathBuf};

/// What the Finder or Explorer calls the place deleted files go to.
pub const TRASH_NAME: &str = if cfg!(windows) {
    "Recycle Bin"
} else {
    "Trash"
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRemoval {
    /// The file the user confirmed.
    pub project: PathBuf,
    /// Loaded updates and backups of it that FLMP wrote beside it.
    pub flmp_copies: Vec<PathBuf>,
    /// Previous sessions that used the project or one of its copies.
    pub session_ids: Vec<String>,
    /// Journals of those sessions that no other session uses.
    pub journals: Vec<PathBuf>,
}

impl ProjectRemoval {
    pub fn plan(project: &Path, prefs: &UserPrefs, journals_dir: &Path) -> Self {
        let flmp_copies = flmp_copies_of(project);
        let is_removed =
            |path: &Path| path == project || flmp_copies.iter().any(|copy| copy == path);
        let (removed, kept): (Vec<_>, Vec<_>) = prefs
            .previous_sessions
            .iter()
            .partition(|s| s.project_path.as_deref().is_some_and(is_removed));
        let mut journals: Vec<PathBuf> = removed
            .iter()
            .filter_map(|s| s.journal_path.clone())
            .filter(|journal| {
                journal.parent() == Some(journals_dir)
                    && journal.extension().is_some_and(|ext| ext == "flmj")
                    && !kept
                        .iter()
                        .any(|s| s.journal_path.as_ref() == Some(journal))
            })
            .collect();
        journals.sort();
        journals.dedup();
        Self {
            project: project.to_path_buf(),
            session_ids: removed.iter().map(|s| s.id.clone()).collect(),
            journals,
            flmp_copies,
        }
    }

    /// Moves the project and its copies through `trash` and deletes the journals. Stops
    /// before touching anything else when the project itself cannot be moved. Returns the
    /// copies that could not be moved.
    pub fn carry_out(
        &self,
        mut trash: impl FnMut(&Path) -> Result<(), String>,
    ) -> Result<Vec<PathBuf>, String> {
        if self.project.exists() {
            trash(&self.project)?;
        }
        let left_behind = self
            .flmp_copies
            .iter()
            .filter(|copy| trash(copy).is_err())
            .cloned()
            .collect();
        for journal in &self.journals {
            let _ = std::fs::remove_file(journal);
        }
        if let Some(dir) = self.project.parent() {
            // `remove_dir` only removes an empty folder, so nothing else can go with it.
            let _ = std::fs::remove_dir(dir.join("FLMP_Backups"));
            if dir.parent().and_then(Path::file_name) == Some("FLMP_Sessions".as_ref()) {
                let _ = std::fs::remove_dir(dir);
            }
        }
        Ok(left_behind)
    }

    /// Drops the project, its copies and its sessions from the lists FLMP shows.
    pub fn forget(&self, prefs: &mut UserPrefs) {
        for path in std::iter::once(&self.project).chain(&self.flmp_copies) {
            prefs.remove_recent_project(path);
            if prefs.selected_project.as_ref() == Some(path) {
                prefs.selected_project = None;
            }
        }
        prefs
            .previous_sessions
            .retain(|s| !self.session_ids.contains(&s.id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefs::CachedSession;
    use std::fs;

    fn session(id: &str, project: &Path, journal: &Path) -> CachedSession {
        CachedSession {
            id: id.into(),
            session_name: id.into(),
            was_host: true,
            host_name: "Alex".into(),
            project_path: Some(project.to_path_buf()),
            invite_ticket: None,
            host_credentials: None,
            journal_path: Some(journal.to_path_buf()),
            internet_mode: true,
            last_active_unix_s: 1,
        }
    }

    fn touch(path: PathBuf) -> PathBuf {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"FLhd").unwrap();
        path
    }

    /// Stands in for the system trash: moves the file into `bin`.
    fn trash_into(bin: &Path) -> impl FnMut(&Path) -> Result<(), String> {
        let bin = bin.to_path_buf();
        fs::create_dir_all(&bin).unwrap();
        move |path| fs::rename(path, bin.join(path.file_name().unwrap())).map_err(|e| e.to_string())
    }

    #[test]
    fn removes_the_project_and_what_flmp_made_for_it_and_nothing_else() {
        let root = std::env::temp_dir().join(format!("flmp_removal_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let journals = root.join("data/journals");
        let folder = root.join("Projects/FLMP_Sessions/Beat");

        let project = touch(folder.join("Beat.flp"));
        let update = touch(folder.join("Beat_r2_0123456789ab.flp"));
        let backup = touch(folder.join("FLMP_Backups/Beat_backup_1000_abcd1234.flp"));
        let own_journal = touch(journals.join("host_1.flmj"));
        let shared_journal = touch(journals.join("guest_2.flmj"));
        let outside_journal = touch(root.join("elsewhere/host_3.flmj"));

        let other_project = touch(root.join("Projects/Other.flp"));
        let sample = touch(folder.join("kick.wav"));
        let other_journal = touch(journals.join("host_9.flmj"));

        let mut prefs = UserPrefs {
            selected_project: Some(project.clone()),
            recent_projects: vec![project.clone(), update.clone(), other_project.clone()],
            previous_sessions: vec![
                session("hosted", &project, &own_journal),
                session("from_update", &update, &shared_journal),
                session("outside", &project, &outside_journal),
                session("other", &other_project, &other_journal),
                session("shares_journal", &other_project, &shared_journal),
            ],
            ..UserPrefs::default()
        };

        let plan = ProjectRemoval::plan(&project, &prefs, &journals);
        assert_eq!(plan.flmp_copies, vec![update.clone(), backup.clone()]);
        assert_eq!(plan.session_ids, ["hosted", "from_update", "outside"]);
        assert_eq!(plan.journals, vec![own_journal.clone()]);

        let left_behind = plan.carry_out(trash_into(&root.join("bin"))).unwrap();
        plan.forget(&mut prefs);

        assert!(left_behind.is_empty());
        for gone in [&project, &update, &backup, &own_journal] {
            assert!(!gone.exists(), "{} should be gone", gone.display());
        }
        for kept in [
            &other_project,
            &sample,
            &other_journal,
            &shared_journal,
            &outside_journal,
        ] {
            assert!(kept.exists(), "{} must stay", kept.display());
        }
        assert!(!folder.join("FLMP_Backups").exists());
        assert!(folder.exists(), "a folder that still holds a sample stays");
        assert_eq!(prefs.selected_project, None);
        assert_eq!(prefs.recent_projects, vec![other_project]);
        let kept_ids: Vec<&str> = prefs
            .previous_sessions
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(kept_ids, ["other", "shares_journal"]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn nothing_changes_when_the_project_cannot_be_moved() {
        let root = std::env::temp_dir().join(format!("flmp_removal_fail_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let journals = root.join("journals");
        let project = touch(root.join("Beat.flp"));
        let update = touch(root.join("Beat_r2_0123456789ab.flp"));
        let journal = touch(journals.join("host_1.flmj"));
        let prefs = UserPrefs {
            previous_sessions: vec![session("hosted", &project, &journal)],
            ..UserPrefs::default()
        };

        let plan = ProjectRemoval::plan(&project, &prefs, &journals);
        let outcome = plan.carry_out(|_| Err("refused".into()));

        assert_eq!(outcome, Err("refused".into()));
        for kept in [&project, &update, &journal] {
            assert!(kept.exists(), "{} must stay", kept.display());
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_empty_session_folder_goes_but_a_user_folder_never_does() {
        let root = std::env::temp_dir().join(format!("flmp_removal_dirs_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let session_folder = root.join("FLMP_Sessions/Beat");
        let user_folder = root.join("My Beats");
        let prefs = UserPrefs::default();

        for folder in [&session_folder, &user_folder] {
            let project = touch(folder.join("Beat.flp"));
            ProjectRemoval::plan(&project, &prefs, &root.join("journals"))
                .carry_out(trash_into(&root.join("bin")))
                .unwrap();
            assert!(!project.exists());
        }

        assert!(!session_folder.exists());
        assert!(user_folder.exists());

        let _ = fs::remove_dir_all(&root);
    }
}
