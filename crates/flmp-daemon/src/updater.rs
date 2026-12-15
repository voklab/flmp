//! Quiet, non-intrusive cross-platform GitHub updater (`git pull` + instant 1-second Rollback)
//! for both Windows and macOS.
//!
//! Safety & anti-annoyance guarantees:
//! - Strictly non-interactive (`GIT_TERMINAL_PROMPT=0`, `GCM_INTERACTIVE=never`, `BatchMode=yes`,
//!   and `CREATE_NO_WINDOW` on Windows) — never pops up auth dialogs or terminal windows.
//! - Never checks or updates during an active collaboration session; never auto-restarts unasked.
//! - Before applying any update, snapshots the known-good pre-update binary + commit SHA into
//!   `rollback/` so the user can revert to the previous working version in <1 second via the UI
//!   `Revert` button or `flmp rollback`.

use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const RELEASES_API_URL: &str = "https://api.github.com/repos/voklab/flmp/releases/latest";
const RELEASES_PAGE_URL: &str = "https://github.com/voklab/flmp/releases/latest";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateState {
    #[default]
    Checking,
    UpToDate,
    Available {
        commits_behind: u32,
        target_sha: String,
    },
    ReleaseAvailable {
        tag: String,
        url: String,
    },
    Updating,
    Reverting,
    NotReachable {
        detail: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RollbackMeta {
    pub prev_commit: String,
    pub prev_short_sha: String,
    pub updated_to_short_sha: String,
    pub binary_backup_path: PathBuf,
    #[serde(default)]
    pub controller_script_backup: Option<String>,
    #[serde(default)]
    pub pianoroll_script_backup: Option<String>,
    pub saved_at_unix_s: u64,
}

pub enum PullOutcome {
    AlreadyUpToDate,
    UpdatedLive,
    ReadyToRestart { exe_path: PathBuf, repo: PathBuf },
}

/// Remove any leftover `<exe>.old` left behind by a previous Windows self-update/rollback rename.
pub fn cleanup_stale_old_binary() {
    if let Ok(exe) = std::env::current_exe() {
        let old = old_binary_path(&exe);
        if old.is_file() {
            let _ = std::fs::remove_file(old);
        }
    }
}

fn old_binary_path(exe: &Path) -> PathBuf {
    let mut os = exe.as_os_str().to_os_string();
    os.push(".old");
    PathBuf::from(os)
}

fn rollback_dir(data_root: &Path) -> PathBuf {
    data_root.join("rollback")
}

fn rollback_meta_path(data_root: &Path) -> PathBuf {
    rollback_dir(data_root).join("rollback_meta.json")
}

/// Load available rollback metadata if a valid pre-update binary snapshot exists inside `rollback/`.
pub fn load_rollback_info(data_root: &Path) -> Option<RollbackMeta> {
    let raw = std::fs::read_to_string(rollback_meta_path(data_root)).ok()?;
    let meta: RollbackMeta = serde_json::from_str(&raw).ok()?;
    if !is_valid_git_hex_sha(&meta.prev_commit) {
        return None;
    }
    let expected_dir = rollback_dir(data_root);
    let in_rollback_dir = meta.binary_backup_path.parent() == Some(expected_dir.as_path())
        && meta.binary_backup_path.is_file();
    in_rollback_dir.then_some(meta)
}

fn is_valid_git_hex_sha(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// Short local git SHA of the workspace if detectable (for subtle version display).
pub fn current_local_short_sha() -> Option<String> {
    let repo = locate_repo_root()?;
    git_rev_parse(&repo, "--short=7", "HEAD")
}

/// Locate the local Git checkout root of FLMP when running directly from a compiled source clone.
///
/// SECURITY INVARIANT: Inspects ONLY `std::env::current_exe()` (never `current_dir()`), and verifies
/// the FLMP workspace layout (`crates/flmp-daemon/Cargo.toml`) so launching `flmp` while `cd`'d
/// inside an unrelated repository can never run `git` or `cargo` there. Returns `None` for
/// standalone `.dmg` / `.zip` installations so we never invoke `git` on end-user machines.
pub fn locate_repo_root() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    find_flmp_git_ancestor(&exe)
}

fn is_packaged_app_executable(exe: &Path) -> bool {
    let mut prev_contents = false;
    for comp in exe.components() {
        let s = comp.as_os_str().to_string_lossy();
        if s.eq_ignore_ascii_case("Contents") {
            prev_contents = true;
            continue;
        }
        if prev_contents && s.eq_ignore_ascii_case("MacOS") {
            return true;
        }
        prev_contents = false;
        if s.to_ascii_lowercase().ends_with(".app") {
            return true;
        }
    }
    false
}

fn find_flmp_git_ancestor(start: &Path) -> Option<PathBuf> {
    if is_packaged_app_executable(start) {
        return None;
    }
    for anc in start.ancestors() {
        if anc.join(".git").exists()
            && anc.join("Cargo.toml").is_file()
            && anc
                .join("crates")
                .join("flmp-daemon")
                .join("Cargo.toml")
                .is_file()
        {
            // Only treat executables compiled inside `<repo>/target/` as live source checkouts;
            // packaged artifacts sitting in `dist/` or copied elsewhere must check GitHub Releases.
            let rel = start.strip_prefix(anc).ok()?;
            let first = rel.components().next()?.as_os_str().to_string_lossy();
            if first.eq_ignore_ascii_case("target") {
                return Some(anc.to_path_buf());
            }
            return None;
        }
    }
    None
}

fn read_workspace_cargo_version(repo: &Path) -> Option<String> {
    let text = std::fs::read_to_string(repo.join("Cargo.toml")).ok()?;
    let mut in_ws_pkg = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_ws_pkg = trimmed == "[workspace.package]";
            continue;
        }
        if in_ws_pkg
            && let Some(rest) = trimmed.strip_prefix("version")
            && let Some((_, val)) = rest.split_once('=')
        {
            let v = val.trim().trim_matches('"').trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

fn is_official_flmp_remote(repo: &Path) -> bool {
    let Some(out) = run_with_timeout(
        git_command(Some(repo)).args(["config", "--get", "remote.origin.url"]),
        Duration::from_secs(3),
    ) else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let url = String::from_utf8_lossy(&out.stdout)
        .trim()
        .to_ascii_lowercase();
    let url = url.strip_suffix(".git").unwrap_or(&url);
    url == "https://github.com/voklab/flmp" || url == "git@github.com:voklab/flmp"
}

fn configure_silent_command(cmd: &mut Command) {
    cmd.stdin(Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env(
            "GIT_SSH_COMMAND",
            "ssh -o BatchMode=yes -o ConnectTimeout=5 -o StrictHostKeyChecking=yes",
        );
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

fn git_command(repo: Option<&Path>) -> Command {
    let mut cmd = Command::new("git");
    if let Some(dir) = repo {
        cmd.current_dir(dir);
    }
    configure_silent_command(&mut cmd);
    cmd
}

fn resolve_cargo_binary() -> PathBuf {
    #[cfg(windows)]
    let bin_name = "cargo.exe";
    #[cfg(not(windows))]
    let bin_name = "cargo";

    let home_env = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    if let Some(home) = std::env::var_os(home_env) {
        let candidate = PathBuf::from(home)
            .join(".cargo")
            .join("bin")
            .join(bin_name);
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from(bin_name)
}

/// Non-interactively check for updates:
/// - For standalone `.dmg` / `.zip` installs: queries GitHub Releases over HTTPS via built-in `curl`
///   (never invokes `git`, so Macs without Xcode Command Line Tools never get an install prompt).
/// - For local Git checkouts: runs a 10s-bounded non-interactive `git fetch`.
pub fn check_for_updates() -> UpdateState {
    let Some(repo) = locate_repo_root() else {
        return check_github_release_version();
    };
    if !is_official_flmp_remote(&repo) {
        return UpdateState::NotReachable {
            detail: "Custom Git remote (auto-update disabled)".into(),
        };
    }

    let Some(fetch_out) = run_with_timeout(
        git_command(Some(&repo)).args(["fetch", "--quiet", "origin"]),
        Duration::from_secs(10),
    ) else {
        return UpdateState::NotReachable {
            detail: "Git update check timed out or Git is unavailable".into(),
        };
    };

    if !fetch_out.status.success() {
        return UpdateState::NotReachable {
            detail: "GitHub repository is private or not reachable".into(),
        };
    }

    for (range, target_ref) in [("HEAD..@{u}", "@{u}"), ("HEAD..origin/main", "origin/main")] {
        if let Some(out) = run_with_timeout(
            git_command(Some(&repo)).args(["rev-list", "--count", range]),
            Duration::from_secs(4),
        ) && out.status.success()
            && let Ok(n) = String::from_utf8_lossy(&out.stdout).trim().parse::<u32>()
        {
            return if n > 0 {
                let target_sha = git_rev_parse(&repo, "--short=7", target_ref)
                    .unwrap_or_else(|| "latest".into());
                UpdateState::Available {
                    commits_behind: n,
                    target_sha,
                }
            } else if read_workspace_cargo_version(&repo)
                .is_some_and(|ws_ver| is_remote_semver_newer(env!("CARGO_PKG_VERSION"), &ws_ver))
            {
                let target_sha =
                    git_rev_parse(&repo, "--short=7", "HEAD").unwrap_or_else(|| "local".into());
                UpdateState::Available {
                    commits_behind: 1,
                    target_sha,
                }
            } else {
                UpdateState::UpToDate
            };
        }
    }

    UpdateState::UpToDate
}

fn check_github_release_version() -> UpdateState {
    #[cfg(windows)]
    let curl_bin = std::env::var_os("SystemRoot")
        .or_else(|| std::env::var_os("WINDIR"))
        .map(|r| PathBuf::from(r).join("System32").join("curl.exe"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("curl.exe"));
    #[cfg(not(windows))]
    let curl_bin = PathBuf::from("/usr/bin/curl");

    let mut cmd = Command::new(curl_bin);
    cmd.args([
        "--proto",
        "=https",
        "--tlsv1.2",
        "-fsSL",
        "--max-time",
        "4",
        "-H",
        "Accept: application/vnd.github+json",
        "-H",
        "User-Agent: FLMP-Updater",
        RELEASES_API_URL,
    ]);
    configure_silent_command(&mut cmd);

    let Some(out) = run_with_timeout(&mut cmd, Duration::from_secs(5)) else {
        return UpdateState::NotReachable {
            detail: "Could not reach GitHub Releases".into(),
        };
    };
    if !out.status.success() {
        return UpdateState::NotReachable {
            detail: "No public GitHub Release published yet".into(),
        };
    }

    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
        return UpdateState::NotReachable {
            detail: "Invalid response from GitHub Releases".into(),
        };
    };
    let Some(tag) = json.get("tag_name").and_then(|v| v.as_str()) else {
        return UpdateState::UpToDate;
    };
    let url = json
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or(RELEASES_PAGE_URL)
        .to_string();

    if is_remote_semver_newer(env!("CARGO_PKG_VERSION"), tag) {
        UpdateState::ReleaseAvailable {
            tag: tag.to_string(),
            url,
        }
    } else {
        UpdateState::UpToDate
    }
}

fn parse_semver_triple(s: &str) -> Option<(u32, u32, u32)> {
    let clean = s.trim().trim_start_matches('v').trim_start_matches('V');
    let core = clean.split(['-', '+']).next().unwrap_or(clean);
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

fn is_remote_semver_newer(local: &str, remote_tag: &str) -> bool {
    match (parse_semver_triple(local), parse_semver_triple(remote_tag)) {
        (Some(l), Some(r)) => r > l,
        _ => false,
    }
}

fn sanitize_release_url(raw: &str) -> &str {
    if raw.starts_with("https://github.com/voklab/flmp/")
        && raw.len() <= 256
        && raw
            .chars()
            .all(|c| c.is_ascii_graphic() && !matches!(c, '"' | '\'' | '`' | '\\'))
    {
        raw
    } else {
        RELEASES_PAGE_URL
    }
}

pub fn open_url_in_browser(url: &str) {
    let safe_url = sanitize_release_url(url);
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("/usr/bin/open").arg(safe_url).spawn();
    }
    #[cfg(windows)]
    {
        let rundll = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("WINDIR"))
            .map(|r| PathBuf::from(r).join("System32").join("rundll32.exe"))
            .filter(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("rundll32.exe"));
        let mut cmd = Command::new(rundll);
        cmd.args(["url.dll,FileProtocolHandler", safe_url]);
        configure_silent_command(&mut cmd);
        let _ = cmd.spawn();
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = Command::new("xdg-open").arg(safe_url).spawn();
    }
}

fn run_with_timeout(cmd: &mut Command, timeout: Duration) -> Option<Output> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().ok()?;
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    // Drain stdout/stderr on background threads so large outputs (e.g. cargo build) never deadlock OS pipes.
    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stdout_pipe.take() {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stderr_pipe.take() {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(_) => break None,
        }
    }?;

    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();
    Some(Output {
        status,
        stdout,
        stderr,
    })
}

fn save_pre_update_snapshot(
    data_root: &Path,
    repo: &Path,
    old_head: &str,
    new_head: &str,
) -> Option<RollbackMeta> {
    let current_exe = std::env::current_exe().ok()?;
    if !current_exe.is_file() {
        return None;
    }
    let dir = rollback_dir(data_root);
    std::fs::create_dir_all(&dir).ok()?;

    #[cfg(windows)]
    let backup_bin = dir.join("flmp.prev.exe");
    #[cfg(not(windows))]
    let backup_bin = dir.join("flmp.prev");

    std::fs::copy(&current_exe, &backup_bin).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(&backup_bin) {
            let mut perms = meta.permissions();
            perms.set_mode(0o755);
            let _ = std::fs::set_permissions(&backup_bin, perms);
        }
    }

    let ctrl_backup = git_show_file(repo, old_head, "scripts/fl_controller/device_FLMP.py");
    let pr_backup = git_show_file(repo, old_head, "scripts/fl_pianoroll/(FLMP notes).pyscript");

    let meta = RollbackMeta {
        prev_commit: old_head.to_string(),
        prev_short_sha: old_head.chars().take(7).collect(),
        updated_to_short_sha: new_head.chars().take(7).collect(),
        binary_backup_path: backup_bin,
        controller_script_backup: ctrl_backup,
        pianoroll_script_backup: pr_backup,
        saved_at_unix_s: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    };
    if let Ok(json) = serde_json::to_string_pretty(&meta) {
        let _ = std::fs::write(rollback_meta_path(data_root), json);
    }
    Some(meta)
}

fn git_show_file(repo: &Path, commit: &str, rel_path: &str) -> Option<String> {
    let spec = format!("{commit}:{rel_path}");
    let out = git_command(Some(repo))
        .args(["show", &spec])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Pull latest state from GitHub (`git pull --ff-only`), snapshot the current working binary for
/// 1-click rollback, refresh scripts, rebuild if Rust changed, and restart on Windows & macOS.
pub fn pull_rebuild_and_restart(
    data_root: &Path,
    on_scripts_changed: impl FnOnce(),
) -> Result<PullOutcome, (UpdateState, String)> {
    let Some(repo) = locate_repo_root() else {
        return Err((
            UpdateState::NotReachable {
                detail: "No local Git repository found".into(),
            },
            "Auto-update is not available in standalone mode.".into(),
        ));
    };
    if !is_official_flmp_remote(&repo) {
        return Err((
            UpdateState::NotReachable {
                detail: "Custom Git remote (auto-update disabled)".into(),
            },
            "Auto-update is disabled for non-official Git remotes.".into(),
        ));
    }

    let old_head = git_rev_parse_full(&repo, "HEAD").ok_or_else(|| {
        (
            UpdateState::NotReachable {
                detail: "Could not read Git HEAD".into(),
            },
            "Updater could not read local version state.".into(),
        )
    })?;

    let pull_out = run_with_timeout(
        git_command(Some(&repo)).args(["pull", "--ff-only", "origin"]),
        Duration::from_secs(25),
    )
    .ok_or_else(|| {
        (
            UpdateState::NotReachable {
                detail: "Git pull timed out or Git is unavailable".into(),
            },
            "Update download timed out.".into(),
        )
    })?;

    if !pull_out.status.success() {
        let stderr = String::from_utf8_lossy(&pull_out.stderr).to_ascii_lowercase();
        if stderr.contains("local changes")
            || stderr.contains("overwritten by merge")
            || stderr.contains("not possible to fast-forward")
        {
            return Err((
                check_for_updates(),
                "Local uncommitted edits conflict with the update — commit or stash first.".into(),
            ));
        }
        return Err((
            UpdateState::NotReachable {
                detail: "GitHub repository is private or not reachable".into(),
            },
            "Update server not reachable (repository is private or offline).".into(),
        ));
    }

    let new_head = git_rev_parse_full(&repo, "HEAD").unwrap_or_else(|| old_head.clone());
    if old_head == new_head {
        return Ok(PullOutcome::AlreadyUpToDate);
    }

    // Snapshot pre-update binary + scripts BEFORE replacing anything so 1-click Revert always works!
    if save_pre_update_snapshot(data_root, &repo, &old_head, &new_head).is_none() {
        return Err((
            UpdateState::UpToDate,
            "Aborted update because a pre-update rollback backup could not be saved.".into(),
        ));
    }

    let changed_files = git_changed_files(&repo, &old_head, &new_head);
    let scripts_changed = changed_files.iter().any(|f| f.starts_with("scripts/"));
    // Embedded Python scripts are compiled into the binary via `include_str!`, so rebuild whenever
    // `scripts/`, `crates/`, `packaging/`, or Cargo manifests change.
    let rust_changed = changed_files.is_empty()
        || scripts_changed
        || changed_files.iter().any(|f| {
            f.starts_with("crates/")
                || f.starts_with("packaging/")
                || f == "Cargo.toml"
                || f == "Cargo.lock"
        });

    let _ = &on_scripts_changed;
    if !rust_changed {
        return Ok(PullOutcome::UpdatedLive);
    }

    let exe_path = rebuild_updated_binary(&repo).map_err(|msg| {
        (
            UpdateState::NotReachable {
                detail: "Update build failed — previous binary kept intact".into(),
            },
            msg,
        )
    })?;
    Ok(PullOutcome::ReadyToRestart { exe_path, repo })
}

/// Instantly revert to the pre-update working binary, scripts, and clean Git commit (if clean),
/// then relaunch the restored version in <1 second without needing a Cargo recompile.
pub fn rollback_to_previous_version(
    data_root: &Path,
    restore_scripts: impl FnOnce(Option<&str>, Option<&str>),
    relaunch_after: bool,
) -> Result<RollbackMeta, String> {
    let meta = load_rollback_info(data_root)
        .ok_or_else(|| "No previous update backup found to revert to.".to_string())?;

    let current_exe = std::env::current_exe()
        .map_err(|e| format!("Could not locate running binary for rollback: {e}"))?;

    // 1. Only move Git HEAD back if the checkout is clean AND still on the exact updated commit,
    // so developer commits created after an update can never be discarded.
    if let Some(repo) = locate_repo_root()
        && is_official_flmp_remote(&repo)
        && is_valid_git_hex_sha(&meta.prev_commit)
        && !meta.updated_to_short_sha.is_empty()
        && git_rev_parse_full(&repo, "HEAD")
            .is_some_and(|h| h.starts_with(&meta.updated_to_short_sha))
    {
        let is_clean = git_command(Some(&repo))
            .args(["status", "--porcelain"])
            .output()
            .is_ok_and(|o| {
                o.status.success() && String::from_utf8_lossy(&o.stdout).trim().is_empty()
            });
        if is_clean {
            let _ = git_command(Some(&repo))
                .args(["reset", "--hard", &meta.prev_commit, "--"])
                .status();
        }
    }

    // 2. Restore pre-update FL Studio Python controller & piano roll scripts if backed up.
    restore_scripts(
        meta.controller_script_backup.as_deref(),
        meta.pianoroll_script_backup.as_deref(),
    );

    // 3. Replace the running binary with the pre-compiled known-good backup (`flmp.prev[.exe]`).
    let old_backup = old_binary_path(&current_exe);
    #[cfg(windows)]
    {
        let _ = std::fs::remove_file(&old_backup);
        std::fs::rename(&current_exe, &old_backup)
            .map_err(|e| format!("Failed to stage running executable for rollback: {e}"))?;
    }
    let _ = &old_backup;

    if let Err(err) = std::fs::copy(&meta.binary_backup_path, &current_exe) {
        #[cfg(windows)]
        if !current_exe.exists() && old_backup.exists() {
            let _ = std::fs::rename(&old_backup, &current_exe);
        }
        return Err(format!("Failed to restore previous binary: {err}"));
    }

    // Clear rollback metadata so we don't loop-revert repeatedly.
    let _ = std::fs::remove_file(rollback_meta_path(data_root));
    let _ = std::fs::remove_file(&meta.binary_backup_path);

    if !relaunch_after {
        return Ok(meta);
    }

    relaunch_installed_binary(&current_exe, locate_repo_root().as_deref());
}

fn git_rev_parse_full(repo: &Path, rev: &str) -> Option<String> {
    let out = git_command(Some(repo))
        .args(["rev-parse", rev])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn git_rev_parse(repo: &Path, flag: &str, rev: &str) -> Option<String> {
    let out = git_command(Some(repo))
        .args(["rev-parse", flag, rev])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn git_changed_files(repo: &Path, old_head: &str, new_head: &str) -> Vec<String> {
    let Ok(out) = git_command(Some(repo))
        .args(["diff", "--name-only", old_head, new_head])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim().replace('\\', "/"))
        .filter(|l| !l.is_empty())
        .collect()
}

fn rebuild_updated_binary(repo: &Path) -> Result<PathBuf, String> {
    let current_exe = std::env::current_exe()
        .map_err(|e| format!("Pulled latest code, but could not locate running binary: {e}"))?;

    #[cfg(windows)]
    let built_bin = repo.join("target").join("release").join("flmp.exe");
    #[cfg(not(windows))]
    let built_bin = repo.join("target").join("release").join("flmp");

    let same_target = paths_refer_to_same_file(&current_exe, &built_bin);
    let old_backup = old_binary_path(&current_exe);
    if cfg!(windows) && same_target {
        let _ = std::fs::remove_file(&old_backup);
        let _ = std::fs::rename(&current_exe, &old_backup);
    }

    let mut cargo_cmd = Command::new(resolve_cargo_binary());
    cargo_cmd
        .current_dir(repo)
        .args(["build", "--release", "--locked", "--bin", "flmp"]);
    configure_silent_command(&mut cargo_cmd);

    let build_out = run_with_timeout(&mut cargo_cmd, Duration::from_secs(300));
    match build_out {
        Some(out) if out.status.success() && built_bin.is_file() => {}
        _ => {
            if cfg!(windows) && same_target && !current_exe.exists() && old_backup.exists() {
                let _ = std::fs::rename(&old_backup, &current_exe);
            }
            return Err(
                "Pulled latest updates from GitHub, but rebuilding timed out or required Rust (`cargo`)."
                    .into(),
            );
        }
    }

    if !same_target {
        #[cfg(windows)]
        {
            let _ = std::fs::remove_file(&old_backup);
            let _ = std::fs::rename(&current_exe, &old_backup);
        }
        let _ = std::fs::copy(&built_bin, &current_exe);
    }

    Ok(if current_exe.is_file() {
        current_exe
    } else {
        built_bin
    })
}

pub fn trigger_relaunch(exe_path: &Path, repo_opt: Option<&Path>) -> ! {
    relaunch_installed_binary(exe_path, repo_opt)
}

fn relaunch_installed_binary(exe_path: &Path, repo_opt: Option<&Path>) -> ! {
    #[cfg(target_os = "macos")]
    {
        if let Some(app_bundle) = enclosing_macos_app_bundle(exe_path) {
            if let Some(repo) = repo_opt {
                let icns_src = repo.join("packaging").join("macos").join("FLMP.icns");
                if icns_src.is_file() {
                    let res_dir = app_bundle.join("Contents").join("Resources");
                    let _ = std::fs::create_dir_all(&res_dir);
                    let _ = std::fs::copy(&icns_src, res_dir.join("FLMP.icns"));
                }
                // Only ad-hoc re-sign local source-checkout rebuilds so notarized Developer ID
                // signatures on packaged releases are never overwritten.
                let _ = Command::new("/usr/bin/codesign")
                    .args(["--force", "--deep", "--sign", "-"])
                    .arg(&app_bundle)
                    .status();
            }
            let _ = Command::new("/bin/sh")
                .arg("-c")
                .arg("sleep 0.35 && open \"$1\"")
                .arg("--")
                .arg(&app_bundle)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            std::process::exit(0);
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = repo_opt;

    let mut relaunch = Command::new(exe_path);
    relaunch
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _ = relaunch.spawn();
    std::process::exit(0);
}

#[cfg(target_os = "macos")]
fn enclosing_macos_app_bundle(exe: &Path) -> Option<PathBuf> {
    for anc in exe.ancestors() {
        if anc
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("app"))
        {
            return Some(anc.to_path_buf());
        }
    }
    None
}

fn paths_refer_to_same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_workspace_git_repo_root_and_roundtrips_rollback_meta() {
        if let Some(root) = locate_repo_root() {
            assert!(root.join("Cargo.toml").is_file());
            assert!(root.join(".git").exists());
        }
        assert!(is_remote_semver_newer("0.1.0", "v0.1.1"));
        assert!(is_remote_semver_newer("0.1.0", "v0.2.0"));
        assert!(!is_remote_semver_newer("0.1.0", "v0.1.0"));

        let tmp = std::env::temp_dir().join(format!("flmp_rollback_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let rb_dir = rollback_dir(&tmp);
        std::fs::create_dir_all(&rb_dir).unwrap();
        let fake_bin = rb_dir.join("flmp.prev");
        std::fs::write(&fake_bin, b"binary").unwrap();
        let meta = RollbackMeta {
            prev_commit: "77d3709e5aa2ec8ef98c4c933a0bca0ed8120ead".into(),
            prev_short_sha: "77d3709".into(),
            updated_to_short_sha: "99aabb1".into(),
            binary_backup_path: fake_bin,
            controller_script_backup: Some("# script".into()),
            pianoroll_script_backup: None,
            saved_at_unix_s: 123,
        };
        std::fs::write(
            rollback_meta_path(&tmp),
            serde_json::to_string(&meta).unwrap(),
        )
        .unwrap();

        let loaded = load_rollback_info(&tmp).expect("load rollback info");
        assert_eq!(loaded.prev_short_sha, "77d3709");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn packaged_app_bundle_inside_repo_is_not_treated_as_source_checkout() {
        let tmp = std::env::temp_dir().join(format!("flmp_updater_bundle_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join(".git")).unwrap();
        std::fs::create_dir_all(tmp.join("crates/flmp-daemon")).unwrap();
        std::fs::write(
            tmp.join("Cargo.toml"),
            "[workspace.package]\nversion = \"0.3.0\"\n",
        )
        .unwrap();
        std::fs::write(tmp.join("crates/flmp-daemon/Cargo.toml"), "[package]\n").unwrap();

        let bundled_mac = tmp.join("dist/macos/FLMP.app/Contents/MacOS/flmp");
        let bundled_win = tmp.join("dist/windows/flmp.exe");
        let dev_bin = tmp.join("target/release/flmp");

        assert_eq!(
            find_flmp_git_ancestor(&bundled_mac),
            None,
            "packaged .app bundle inside dist/ must never be treated as a live git checkout"
        );
        assert_eq!(
            find_flmp_git_ancestor(&bundled_win),
            None,
            "packaged Windows binary inside dist/ must never be treated as a live git checkout"
        );
        assert_eq!(
            find_flmp_git_ancestor(&dev_bin),
            Some(tmp.clone()),
            "cargo target binary must still resolve its workspace repo root"
        );
        assert_eq!(
            read_workspace_cargo_version(&tmp).as_deref(),
            Some("0.3.0"),
            "workspace version should be parsed from [workspace.package]"
        );
        assert!(is_remote_semver_newer("0.1.0", "0.3.0"));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
