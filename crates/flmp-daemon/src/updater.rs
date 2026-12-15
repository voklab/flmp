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
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const RELEASES_API_URL: &str = "https://api.github.com/repos/voklab/flmp/releases/latest";
const RELEASES_PAGE_URL: &str = "https://github.com/voklab/flmp/releases/latest";
const RELEASES_DOWNLOAD_PREFIX: &str = "https://github.com/voklab/flmp/releases/download/";
const MAX_RELEASE_ARCHIVE_BYTES: &str = "262144000"; // 250 MiB hard ceiling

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
        asset_name: Option<String>,
        asset_url: Option<String>,
        sha256_url: Option<String>,
    },
    Updating {
        stage: String,
    },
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
    ReadyToRestart {
        exe_path: PathBuf,
        repo: Option<PathBuf>,
    },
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
    let valid_ref =
        is_valid_git_hex_sha(&meta.prev_commit) || is_valid_release_tag(&meta.prev_commit);
    if !valid_ref {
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

fn is_valid_release_tag(s: &str) -> bool {
    s.starts_with('v')
        && s.len() <= 32
        && parse_semver_triple(s).is_some()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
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

fn resolve_curl_binary() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("WINDIR"))
            .map(|r| PathBuf::from(r).join("System32").join("curl.exe"))
            .filter(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("curl.exe"))
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/usr/bin/curl")
    }
}

fn is_safe_github_download_url(raw: &str) -> bool {
    raw.starts_with(RELEASES_DOWNLOAD_PREFIX)
        && raw.len() <= 384
        && raw
            .chars()
            .all(|c| c.is_ascii_graphic() && !matches!(c, '"' | '\'' | '`' | '\\'))
}

fn asset_matches_suffix(name: &str, suffix: &str) -> bool {
    // Supports both versioned (`FLMP-v0.3.2-macos-arm64.dmg`) and legacy (`FLMP-macos-arm64.dmg`) names.
    if name == format!("FLMP-{suffix}") {
        return true;
    }
    let Some(rest) = name.strip_prefix("FLMP-v") else {
        return false;
    };
    let Some(ver) = rest.strip_suffix(&format!("-{suffix}")) else {
        return false;
    };
    !ver.is_empty()
        && ver
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
}

fn select_platform_release_asset(
    assets: &[serde_json::Value],
    target_os: &str,
    target_arch: &str,
) -> Option<(String, String, Option<String>)> {
    let suffixes: &[&str] = match (target_os, target_arch) {
        ("macos", "aarch64") => &["macos-arm64.dmg", "macos-universal.dmg"],
        ("macos", "x86_64") => &["macos-x86_64.dmg", "macos-universal.dmg"],
        ("windows", _) => &["windows-x64.zip"],
        _ => &[],
    };

    for &suffix in suffixes {
        // Prefer versioned assets (`FLMP-v...-<suffix>`) over legacy unversioned names if both exist.
        let found = assets
            .iter()
            .filter_map(|a| {
                let name = a.get("name")?.as_str()?;
                let url = a.get("browser_download_url")?.as_str()?;
                if asset_matches_suffix(name, suffix) && is_safe_github_download_url(url) {
                    Some((
                        name.starts_with("FLMP-v"),
                        name.to_string(),
                        url.to_string(),
                    ))
                } else {
                    None
                }
            })
            .max_by_key(|(is_versioned, _, _)| *is_versioned);

        if let Some((_, name, url)) = found {
            let sha_name = format!("{name}.sha256");
            let sha_url = assets.iter().find_map(|a| {
                let n = a.get("name")?.as_str()?;
                let u = a.get("browser_download_url")?.as_str()?;
                if n == sha_name && is_safe_github_download_url(u) {
                    Some(u.to_string())
                } else {
                    None
                }
            });
            return Some((name, url, sha_url));
        }
    }
    None
}

fn check_github_release_version() -> UpdateState {
    let mut cmd = Command::new(resolve_curl_binary());
    cmd.args([
        "--proto",
        "=https",
        "--tlsv1.2",
        "-fsSL",
        "--max-time",
        "6",
        "-H",
        "Accept: application/vnd.github+json",
        "-H",
        "User-Agent: FLMP-Updater",
        RELEASES_API_URL,
    ]);
    configure_silent_command(&mut cmd);

    let Some(out) = run_with_timeout(&mut cmd, Duration::from_secs(7)) else {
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
        let (asset_name, asset_url, sha256_url) = json
            .get("assets")
            .and_then(|a| a.as_array())
            .and_then(|arr| {
                select_platform_release_asset(arr, std::env::consts::OS, std::env::consts::ARCH)
            })
            .map(|(n, u, s)| (Some(n), Some(u), s))
            .unwrap_or((None, None, None));
        UpdateState::ReleaseAvailable {
            tag: tag.to_string(),
            url,
            asset_name,
            asset_url,
            sha256_url,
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

/// Unified 1-click auto-updater:
/// - For local Git checkouts (`target/`): pulls, snapshots rollback, rebuilds, and restarts.
/// - For standalone packaged apps (`FLMP.app` / `FLMP.exe`): downloads the platform release from
///   GitHub Releases, verifies SHA-256, snapshots rollback, swaps atomically, and restarts.
#[allow(clippy::result_large_err)]
pub fn run_auto_update(
    data_root: &Path,
    known_state: &UpdateState,
    on_stage: impl Fn(&str),
    on_scripts_changed: impl FnOnce(),
) -> Result<PullOutcome, (UpdateState, String)> {
    if locate_repo_root().is_some() {
        return pull_rebuild_and_restart(data_root, on_stage, on_scripts_changed);
    }
    install_packaged_release(data_root, known_state, on_stage)
}

fn save_packaged_rollback_snapshot(data_root: &Path, new_tag: &str) -> Option<RollbackMeta> {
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

    let prev_tag = format!("v{}", env!("CARGO_PKG_VERSION"));
    let meta = RollbackMeta {
        prev_commit: prev_tag.clone(),
        prev_short_sha: prev_tag,
        updated_to_short_sha: new_tag.to_string(),
        binary_backup_path: backup_bin,
        controller_script_backup: None,
        pianoroll_script_backup: None,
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

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(target_os = "macos")]
struct DmgMountGuard(PathBuf);

#[cfg(target_os = "macos")]
impl Drop for DmgMountGuard {
    fn drop(&mut self) {
        let mut cmd = Command::new("/usr/bin/hdiutil");
        cmd.args(["detach", "-force"]).arg(&self.0);
        configure_silent_command(&mut cmd);
        let _ = run_with_timeout(&mut cmd, Duration::from_secs(15));
    }
}

fn parse_sha256_file(contents: &str) -> Option<String> {
    let token = contents.split_whitespace().next()?.trim();
    if token.len() == 64 && token.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(token.to_ascii_lowercase())
    } else {
        None
    }
}

fn compute_file_sha256(path: &Path) -> Result<String, String> {
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("Could not open downloaded file: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Failed reading downloaded file: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

fn ct_eq_ascii(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.bytes().zip(b.bytes()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn ensure_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".flmp_update_probe_{}", std::process::id()));
    if std::fs::write(&probe, b"ok").is_ok() {
        let _ = std::fs::remove_file(&probe);
        true
    } else {
        false
    }
}

fn download_release_file(url: &str, dest: &Path, timeout_secs: u64) -> Result<(), String> {
    if !is_safe_github_download_url(url) {
        return Err("Refused untrusted release download URL.".into());
    }
    let mut cmd = Command::new(resolve_curl_binary());
    cmd.args([
        "--proto",
        "=https",
        "--tlsv1.2",
        "-fsSL",
        "--max-time",
        &timeout_secs.to_string(),
        "--max-filesize",
        MAX_RELEASE_ARCHIVE_BYTES,
        "-H",
        "User-Agent: FLMP-Updater",
        "-o",
    ])
    .arg(dest)
    .arg(url);
    configure_silent_command(&mut cmd);

    let out = run_with_timeout(&mut cmd, Duration::from_secs(timeout_secs + 5))
        .ok_or_else(|| "Update download timed out — check your internet connection.".to_string())?;
    if !out.status.success() || !dest.is_file() {
        let err_tail = String::from_utf8_lossy(&out.stderr);
        let detail = err_tail.lines().last().unwrap_or("network error").trim();
        return Err(format!("Failed to download update ({detail})."));
    }
    Ok(())
}

#[allow(clippy::result_large_err)]
fn install_packaged_release(
    data_root: &Path,
    known_state: &UpdateState,
    on_stage: impl Fn(&str),
) -> Result<PullOutcome, (UpdateState, String)> {
    on_stage("Checking latest release...");
    let release_state = match known_state {
        UpdateState::ReleaseAvailable {
            asset_url: Some(_),
            sha256_url: Some(_),
            ..
        } => known_state.clone(),
        _ => check_github_release_version(),
    };

    let (tag, asset_name, asset_url, sha256_url) = match &release_state {
        UpdateState::UpToDate => return Ok(PullOutcome::AlreadyUpToDate),
        UpdateState::ReleaseAvailable {
            tag,
            asset_name: Some(name),
            asset_url: Some(url),
            sha256_url: Some(sha),
            ..
        } => (tag.clone(), name.clone(), url.clone(), sha.clone()),
        UpdateState::ReleaseAvailable { tag, .. } => {
            return Err((
                release_state.clone(),
                format!("Release {tag} is missing a verified installer for this computer."),
            ));
        }
        other => {
            return Err((
                other.clone(),
                "Could not reach GitHub Releases to download the update.".into(),
            ));
        }
    };

    let current_exe = std::env::current_exe().map_err(|e| {
        (
            release_state.clone(),
            format!("Could not locate running FLMP binary: {e}"),
        )
    })?;

    // Guard against read-only install locations BEFORE spending bandwidth downloading.
    #[cfg(target_os = "macos")]
    let target_app_bundle = {
        let app = enclosing_macos_app_bundle(&current_exe).ok_or_else(|| {
            (
                release_state.clone(),
                "In-app updates require running FLMP.app (drag FLMP to Applications first).".into(),
            )
        })?;
        if app.starts_with("/Volumes/") {
            return Err((
                release_state.clone(),
                "Move FLMP.app out of the disk image into Applications first, then click Update."
                    .into(),
            ));
        }
        let parent = app.parent().ok_or_else(|| {
            (
                release_state.clone(),
                "Could not resolve FLMP.app parent folder.".into(),
            )
        })?;
        if !ensure_dir_writable(parent) {
            return Err((
                release_state.clone(),
                format!(
                    "Cannot write to {} — move FLMP.app to a writable folder (like Applications) first.",
                    parent.display()
                ),
            ));
        }
        app
    };

    #[cfg(windows)]
    let target_install_dir = {
        let parent = current_exe.parent().ok_or_else(|| {
            (
                release_state.clone(),
                "Could not resolve FLMP.exe folder.".into(),
            )
        })?;
        if !ensure_dir_writable(parent) {
            return Err((
                release_state.clone(),
                format!(
                    "Cannot write to {} — move the FLMP folder to a writable location first.",
                    parent.display()
                ),
            ));
        }
        parent.to_path_buf()
    };

    let stage_root = data_root
        .join("update_stage")
        .join(format!("pkg_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&stage_root);
    std::fs::create_dir_all(&stage_root).map_err(|e| {
        (
            release_state.clone(),
            format!("Could not create update staging folder: {e}"),
        )
    })?;
    let _stage_guard = TempDirGuard(stage_root.clone());

    let archive_path = stage_root.join(&asset_name);
    let sha_path = stage_root.join(format!("{asset_name}.sha256"));

    on_stage(&format!("Downloading {tag}..."));
    download_release_file(&sha256_url, &sha_path, 30)
        .map_err(|msg| (release_state.clone(), msg))?;
    download_release_file(&asset_url, &archive_path, 120)
        .map_err(|msg| (release_state.clone(), msg))?;

    on_stage("Verifying integrity...");
    let sha_text = std::fs::read_to_string(&sha_path).map_err(|e| {
        (
            release_state.clone(),
            format!("Could not read checksum file: {e}"),
        )
    })?;
    let expected_sha = parse_sha256_file(&sha_text).ok_or_else(|| {
        (
            release_state.clone(),
            "Release checksum file was malformed — aborted update.".into(),
        )
    })?;
    let actual_sha =
        compute_file_sha256(&archive_path).map_err(|msg| (release_state.clone(), msg))?;
    if !ct_eq_ascii(&expected_sha, &actual_sha) {
        return Err((
            release_state.clone(),
            "Downloaded update failed SHA-256 verification — aborted for your safety.".into(),
        ));
    }

    #[cfg(target_os = "macos")]
    {
        on_stage("Extracting update...");
        let mount_dir = stage_root.join("dmg_mount");
        std::fs::create_dir_all(&mount_dir).map_err(|e| {
            (
                release_state.clone(),
                format!("Could not prepare DMG mount point: {e}"),
            )
        })?;
        let mut attach = Command::new("/usr/bin/hdiutil");
        attach
            .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
            .arg(&mount_dir)
            .arg(&archive_path);
        configure_silent_command(&mut attach);
        let attach_out =
            run_with_timeout(&mut attach, Duration::from_secs(45)).ok_or_else(|| {
                (
                    release_state.clone(),
                    "Mounting the macOS update image timed out.".into(),
                )
            })?;
        if !attach_out.status.success() {
            return Err((
                release_state.clone(),
                "Could not mount downloaded macOS update image.".into(),
            ));
        }
        let _mount_guard = DmgMountGuard(mount_dir.clone());

        let mounted_app = mount_dir.join("FLMP.app");
        let mounted_bin = mounted_app.join("Contents").join("MacOS").join("flmp");
        let bin_meta = std::fs::symlink_metadata(&mounted_bin).map_err(|_| {
            (
                release_state.clone(),
                "Update image did not contain a valid FLMP.app binary.".into(),
            )
        })?;
        if !bin_meta.is_file() || bin_meta.file_type().is_symlink() || bin_meta.len() < 1024 {
            return Err((
                release_state.clone(),
                "Update image contained an invalid FLMP executable.".into(),
            ));
        }

        on_stage("Installing update...");
        let _ = save_packaged_rollback_snapshot(data_root, &tag);

        let app_parent = target_app_bundle.parent().unwrap();
        let pid = std::process::id();
        let staged_new = app_parent.join(format!(".FLMP.app.new.{pid}"));
        let staged_old = app_parent.join(format!(".FLMP.app.old.{pid}"));
        let _ = std::fs::remove_dir_all(&staged_new);
        let _ = std::fs::remove_dir_all(&staged_old);

        let mut ditto = Command::new("/usr/bin/ditto");
        ditto.arg(&mounted_app).arg(&staged_new);
        configure_silent_command(&mut ditto);
        let ditto_out = run_with_timeout(&mut ditto, Duration::from_secs(60)).ok_or_else(|| {
            let _ = std::fs::remove_dir_all(&staged_new);
            (
                release_state.clone(),
                "Copying the updated FLMP.app timed out.".into(),
            )
        })?;
        if !ditto_out.status.success() {
            let _ = std::fs::remove_dir_all(&staged_new);
            return Err((
                release_state.clone(),
                "Failed to copy updated FLMP.app into place.".into(),
            ));
        }

        // Atomic same-volume bundle swap with instant rollback if the second rename fails.
        if let Err(err) = std::fs::rename(&target_app_bundle, &staged_old) {
            let _ = std::fs::remove_dir_all(&staged_new);
            return Err((
                release_state.clone(),
                format!("Could not replace current FLMP.app: {err}"),
            ));
        }
        if let Err(err) = std::fs::rename(&staged_new, &target_app_bundle) {
            let _ = std::fs::rename(&staged_old, &target_app_bundle);
            let _ = std::fs::remove_dir_all(&staged_new);
            return Err((
                release_state.clone(),
                format!("Failed finishing FLMP.app swap (previous app restored): {err}"),
            ));
        }
        let _ = std::fs::remove_dir_all(&staged_old);

        // Clear quarantine and refresh LaunchServices/IconServices so macOS immediately picks up
        // any updated app icon (`FLMP.icns`) and version metadata on relaunch.
        refresh_macos_app_bundle_icon(&target_app_bundle);

        on_stage("Restarting FLMP...");
        Ok(PullOutcome::ReadyToRestart {
            exe_path: target_app_bundle
                .join("Contents")
                .join("MacOS")
                .join("flmp"),
            repo: None,
        })
    }

    #[cfg(windows)]
    {
        on_stage("Extracting update...");
        let extract_dir = stage_root.join("extracted");
        std::fs::create_dir_all(&extract_dir).map_err(|e| {
            (
                release_state.clone(),
                format!("Could not prepare extraction folder: {e}"),
            )
        })?;
        let tar_bin = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("WINDIR"))
            .map(|r| PathBuf::from(r).join("System32").join("tar.exe"))
            .filter(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("tar.exe"));

        let mut tar = Command::new(tar_bin);
        tar.arg("-xf")
            .arg(&archive_path)
            .arg("-C")
            .arg(&extract_dir);
        configure_silent_command(&mut tar);
        let tar_out = run_with_timeout(&mut tar, Duration::from_secs(60)).ok_or_else(|| {
            (
                release_state.clone(),
                "Extracting the Windows update ZIP timed out.".into(),
            )
        })?;
        if !tar_out.status.success() {
            return Err((
                release_state.clone(),
                "Could not extract downloaded Windows update archive.".into(),
            ));
        }

        let extracted_bundle = extract_dir.join("FLMP");
        let extracted_exe = extracted_bundle.join("FLMP.exe");
        let exe_meta = std::fs::symlink_metadata(&extracted_exe).map_err(|_| {
            (
                release_state.clone(),
                "Update archive did not contain FLMP.exe.".into(),
            )
        })?;
        if !exe_meta.is_file() || exe_meta.file_type().is_symlink() || exe_meta.len() < 1024 {
            return Err((
                release_state.clone(),
                "Update archive contained an invalid FLMP.exe.".into(),
            ));
        }

        on_stage("Installing update...");
        let _ = save_packaged_rollback_snapshot(data_root, &tag);

        // Update optional sibling runtime/license files if missing or changed (skip if locked by OS).
        for sibling in [
            "Windows.Devices.Midi2.dll",
            "Windows.Devices.Midi2.pri",
            "LICENSE-MIT",
            "LICENSE-APACHE",
            "THIRD_PARTY_NOTICES.md",
        ] {
            let src = extracted_bundle.join(sibling);
            let dst = target_install_dir.join(sibling);
            if src.is_file() {
                let needs_copy = match (compute_file_sha256(&src), compute_file_sha256(&dst)) {
                    (Ok(a), Ok(b)) => !ct_eq_ascii(&a, &b),
                    _ => true,
                };
                if needs_copy {
                    let _ = std::fs::copy(&src, &dst);
                }
            }
        }

        // Windows allows renaming a running `.exe` so the new `FLMP.exe` can take its exact path.
        let old_backup = old_binary_path(&current_exe);
        let _ = std::fs::remove_file(&old_backup);
        std::fs::rename(&current_exe, &old_backup).map_err(|e| {
            (
                release_state.clone(),
                format!("Could not stage running FLMP.exe for replacement: {e}"),
            )
        })?;
        if let Err(err) = std::fs::copy(&extracted_exe, &current_exe) {
            let _ = std::fs::rename(&old_backup, &current_exe);
            return Err((
                release_state.clone(),
                format!("Failed installing new FLMP.exe (previous version restored): {err}"),
            ));
        }

        on_stage("Restarting FLMP...");
        Ok(PullOutcome::ReadyToRestart {
            exe_path: current_exe,
            repo: None,
        })
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (current_exe, actual_sha, archive_path, stage_root);
        Err((
            release_state,
            "In-app release installation is supported on macOS and Windows.".into(),
        ))
    }
}

/// Pull latest state from GitHub (`git pull --ff-only`), snapshot the current working binary for
/// 1-click rollback, refresh scripts, rebuild if Rust changed, and restart on Windows & macOS.
#[allow(clippy::result_large_err)]
pub fn pull_rebuild_and_restart(
    data_root: &Path,
    on_stage: impl Fn(&str),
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

    on_stage("Pulling latest update...");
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
    let ws_ver_newer = read_workspace_cargo_version(&repo)
        .is_some_and(|ws_ver| is_remote_semver_newer(env!("CARGO_PKG_VERSION"), &ws_ver));
    if old_head == new_head && !ws_ver_newer {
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
    let rust_changed = ws_ver_newer
        || changed_files.is_empty()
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

    on_stage("Building updated FLMP...");
    let exe_path = rebuild_updated_binary(&repo).map_err(|msg| {
        (
            UpdateState::NotReachable {
                detail: "Update build failed — previous binary kept intact".into(),
            },
            msg,
        )
    })?;
    on_stage("Restarting FLMP...");
    Ok(PullOutcome::ReadyToRestart {
        exe_path,
        repo: Some(repo),
    })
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
            refresh_macos_app_bundle_icon(&app_bundle);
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
fn refresh_macos_app_bundle_icon(app_bundle: &Path) {
    let mut xattr = Command::new("/usr/bin/xattr");
    xattr.args(["-dr", "com.apple.quarantine"]).arg(app_bundle);
    configure_silent_command(&mut xattr);
    let _ = run_with_timeout(&mut xattr, Duration::from_secs(5));

    let mut touch = Command::new("/usr/bin/touch");
    touch.arg(app_bundle);
    configure_silent_command(&mut touch);
    let _ = run_with_timeout(&mut touch, Duration::from_secs(3));

    let lsregister = Path::new(
        "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister",
    );
    if lsregister.is_file() {
        let mut reg = Command::new(lsregister);
        reg.arg("-f").arg(app_bundle);
        configure_silent_command(&mut reg);
        let _ = run_with_timeout(&mut reg, Duration::from_secs(8));
    }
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

    #[test]
    fn release_asset_selection_and_sha256_verification_work_and_reject_untrusted_urls() {
        let assets = vec![
            serde_json::json!({
                "name": "FLMP-v0.3.2-macos-arm64.dmg",
                "browser_download_url": "https://github.com/voklab/flmp/releases/download/v0.3.2/FLMP-v0.3.2-macos-arm64.dmg"
            }),
            serde_json::json!({
                "name": "FLMP-v0.3.2-macos-arm64.dmg.sha256",
                "browser_download_url": "https://github.com/voklab/flmp/releases/download/v0.3.2/FLMP-v0.3.2-macos-arm64.dmg.sha256"
            }),
            serde_json::json!({
                "name": "FLMP-v0.3.2-windows-x64.zip",
                "browser_download_url": "https://github.com/voklab/flmp/releases/download/v0.3.2/FLMP-v0.3.2-windows-x64.zip"
            }),
            serde_json::json!({
                "name": "FLMP-v0.3.2-windows-x64.zip.sha256",
                "browser_download_url": "https://github.com/voklab/flmp/releases/download/v0.3.2/FLMP-v0.3.2-windows-x64.zip.sha256"
            }),
        ];

        let (mac_name, mac_url, mac_sha) =
            select_platform_release_asset(&assets, "macos", "aarch64").expect("mac arm64 asset");
        assert_eq!(mac_name, "FLMP-v0.3.2-macos-arm64.dmg");
        assert!(mac_url.ends_with("/FLMP-v0.3.2-macos-arm64.dmg"));
        assert!(
            mac_sha
                .unwrap()
                .ends_with("/FLMP-v0.3.2-macos-arm64.dmg.sha256")
        );

        let (win_name, win_url, win_sha) =
            select_platform_release_asset(&assets, "windows", "x86_64").expect("win x64 asset");
        assert_eq!(win_name, "FLMP-v0.3.2-windows-x64.zip");
        assert!(win_url.ends_with("/FLMP-v0.3.2-windows-x64.zip"));
        assert!(
            win_sha
                .unwrap()
                .ends_with("/FLMP-v0.3.2-windows-x64.zip.sha256")
        );

        // Legacy unversioned names must still match as fallback.
        let legacy = vec![serde_json::json!({
            "name": "FLMP-macos-arm64.dmg",
            "browser_download_url": "https://github.com/voklab/flmp/releases/download/v0.3.1/FLMP-macos-arm64.dmg"
        })];
        let (leg_name, _, _) =
            select_platform_release_asset(&legacy, "macos", "aarch64").expect("legacy fallback");
        assert_eq!(leg_name, "FLMP-macos-arm64.dmg");

        // Untrusted download hosts must be rejected.
        let evil = vec![serde_json::json!({
            "name": "FLMP-macos-arm64.dmg",
            "browser_download_url": "https://evil.example.com/FLMP-macos-arm64.dmg"
        })];
        assert!(select_platform_release_asset(&evil, "macos", "aarch64").is_none());

        // SHA-256 parsing and file hashing must match known SHA-256 of "hello flmp".
        let tmp = std::env::temp_dir().join(format!("flmp_sha_test_{}", std::process::id()));
        std::fs::write(&tmp, b"hello flmp").unwrap();
        let digest = compute_file_sha256(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);
        let parsed = parse_sha256_file(&format!("{digest}  FLMP-macos-arm64.dmg\n")).unwrap();
        assert!(ct_eq_ascii(&digest, &parsed));
        assert!(parse_sha256_file("not-a-valid-hash  file.dmg").is_none());
        assert!(is_valid_release_tag("v0.3.0"));
        assert!(!is_valid_release_tag("not-a-tag"));
    }
}
