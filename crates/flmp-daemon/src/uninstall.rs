//! Safe, automated cross-platform uninstaller for FLMP (macOS, Windows 11, and Linux).
//!
//! Safety guarantees:
//! - Removes ONLY FLMP's FL Studio scripts, transient virtual MIDI loopback, FL MIDI binding,
//!   FLMP's own local data folder (`flmp`), and (for packaged installs only) the verified FLMP
//!   app bundle / portable binary.
//! - NEVER touches user `.flp` projects, `FLMP_Backups/`, `FLMP_Samples/`, FL Studio itself,
//!   or any developer Git checkout.
//! - Passes every filesystem path strictly via argv / environment variables (zero shell interpolation).

use crate::updater::locate_repo_root;
use flmp_midi::setup::{is_fl_studio_running, teardown};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub enum RemovableApp {
    MacAppBundle(PathBuf),
    WindowsPortableDir(PathBuf),
    WindowsStandaloneExe(PathBuf),
    UnixStandaloneBinary(PathBuf),
}

impl RemovableApp {
    pub fn display_path(&self) -> PathBuf {
        match self {
            Self::MacAppBundle(p)
            | Self::WindowsPortableDir(p)
            | Self::WindowsStandaloneExe(p)
            | Self::UnixStandaloneBinary(p) => p.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct UninstallReport {
    pub loopback_removed: bool,
    pub data_removed: bool,
    pub app_removal_scheduled: bool,
    pub app_target_display: Option<String>,
    pub fl_was_running: bool,
    pub warning: Option<String>,
}

/// Strictly verify that `dir` is FLMP's own private data folder (`.../flmp`) and not a symlink
/// or top-level system/user directory before deleting it.
pub fn is_safe_data_root_to_delete(dir: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return false;
    }
    let name_ok = dir
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|n| n.eq_ignore_ascii_case("flmp"));
    name_ok && dir.components().count() >= 3
}

/// Remove FLMP's local cache, saved sessions, rollback backups, and settings folder safely.
pub fn cleanup_data_root(data_root: &Path) -> Result<bool, String> {
    if !data_root.exists() {
        return Ok(false);
    }
    if !is_safe_data_root_to_delete(data_root) {
        return Err(format!(
            "Refused to delete unexpected data directory: {}",
            data_root.display()
        ));
    }
    std::fs::remove_dir_all(data_root)
        .map_err(|e| format!("Could not remove FLMP settings folder: {e}"))?;
    Ok(true)
}

/// Check whether `dir` is a clean extracted `FLMP` Windows portable folder containing ONLY known
/// FLMP bundle files (so we never delete `Desktop`, `Downloads`, or any folder with user files).
#[cfg(any(windows, test))]
pub fn is_clean_flmp_windows_folder(dir: &Path) -> bool {
    const ALLOWED_FILES: &[&str] = &[
        "flmp.exe",
        "flmp.exe.old",
        "windows.devices.midi2.dll",
        "windows.devices.midi2.pri",
        "license-mit",
        "license-apache",
        "third_party_notices.md",
    ];
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return false;
    }
    let folder_ok = dir
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|n| n.eq_ignore_ascii_case("flmp"));
    if !folder_ok {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut saw_exe = false;
    let mut count = 0usize;
    for entry_res in entries {
        let Ok(entry) = entry_res else {
            return false;
        };
        count += 1;
        if count > 16 {
            return false;
        }
        let Ok(ft) = entry.file_type() else {
            return false;
        };
        if ft.is_symlink() || !ft.is_file() {
            return false;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_ascii_lowercase) else {
            return false;
        };
        if !ALLOWED_FILES.contains(&name.as_str()) {
            return false;
        }
        if name == "flmp.exe" {
            saw_exe = true;
        }
    }
    saw_exe
}

/// Identify the installed FLMP app bundle or standalone binary that is safe to remove.
/// Returns `None` when running inside a developer Git checkout (`cargo run`).
pub fn detect_removable_app_target(
    current_exe: &Path,
    in_dev_checkout: bool,
) -> Option<RemovableApp> {
    if in_dev_checkout {
        return None;
    }
    let exe_meta = std::fs::symlink_metadata(current_exe).ok()?;
    if exe_meta.file_type().is_symlink() || !exe_meta.is_file() {
        return None;
    }

    #[cfg(target_os = "macos")]
    {
        for anc in current_exe.ancestors() {
            let is_flmp_app = anc
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|n| n.eq_ignore_ascii_case("FLMP.app"));
            if is_flmp_app {
                let meta = std::fs::symlink_metadata(anc).ok()?;
                if !meta.file_type().is_symlink()
                    && meta.is_dir()
                    && anc.join("Contents").join("Info.plist").is_file()
                    && anc.join("Contents").join("MacOS").join("flmp").is_file()
                {
                    return Some(RemovableApp::MacAppBundle(anc.to_path_buf()));
                }
            }
        }
        let name_ok = current_exe
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|n| n.eq_ignore_ascii_case("flmp"));
        name_ok.then(|| RemovableApp::UnixStandaloneBinary(current_exe.to_path_buf()))
    }

    #[cfg(windows)]
    {
        let name_ok = current_exe
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|n| n.eq_ignore_ascii_case("flmp.exe"));
        if !name_ok {
            return None;
        }
        if let Some(parent) = current_exe.parent()
            && is_clean_flmp_windows_folder(parent)
        {
            return Some(RemovableApp::WindowsPortableDir(parent.to_path_buf()));
        }
        Some(RemovableApp::WindowsStandaloneExe(
            current_exe.to_path_buf(),
        ))
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let name_ok = current_exe
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|n| n.eq_ignore_ascii_case("flmp"));
        name_ok.then(|| RemovableApp::UnixStandaloneBinary(current_exe.to_path_buf()))
    }
}

/// Schedule clean removal of the installed FLMP app bundle / binary once the current process exits.
fn schedule_app_self_removal(target: &RemovableApp) -> Result<(), String> {
    match target {
        RemovableApp::MacAppBundle(bundle) => {
            use std::process::{Command, Stdio};
            Command::new("/bin/sh")
                .arg("-c")
                .arg("sleep 0.6 && rm -rf -- \"$1\"")
                .arg("--")
                .arg(bundle)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("Could not schedule FLMP.app removal: {e}"))?;
            Ok(())
        }
        RemovableApp::UnixStandaloneBinary(exe) => {
            std::fs::remove_file(exe)
                .map_err(|e| format!("Could not remove FLMP executable: {e}"))?;
            Ok(())
        }
        RemovableApp::WindowsPortableDir(dir) => {
            spawn_windows_deferred_cleanup(dir, true)
                .map_err(|e| format!("Could not schedule FLMP folder removal: {e}"))?;
            Ok(())
        }
        RemovableApp::WindowsStandaloneExe(exe) => {
            spawn_windows_deferred_cleanup(exe, false)
                .map_err(|e| format!("Could not schedule FLMP.exe removal: {e}"))?;
            Ok(())
        }
    }
}

#[cfg(windows)]
fn spawn_windows_deferred_cleanup(target: &Path, is_portable_dir: bool) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;

    let ps = std::env::var_os("SystemRoot")
        .or_else(|| std::env::var_os("WINDIR"))
        .map(|root| {
            PathBuf::from(root)
                .join("System32")
                .join("WindowsPowerShell")
                .join("v1.0")
                .join("powershell.exe")
        })
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("powershell.exe"));

    let script = if is_portable_dir {
        r#"
$pidVal = [int]$env:FLMP_UNINSTALL_PID
try { Wait-Process -Id $pidVal -Timeout 8 -ErrorAction SilentlyContinue } catch {}
Start-Sleep -Milliseconds 350
$dir = $env:FLMP_UNINSTALL_TARGET
for ($i = 0; $i -lt 6; $i++) {
    if (-not (Test-Path -LiteralPath $dir)) { break }
    Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 350
}
"#
    } else {
        r#"
$pidVal = [int]$env:FLMP_UNINSTALL_PID
try { Wait-Process -Id $pidVal -Timeout 8 -ErrorAction SilentlyContinue } catch {}
Start-Sleep -Milliseconds 350
$exe = $env:FLMP_UNINSTALL_TARGET
$parent = Split-Path -Parent $exe
$files = @(
    $exe,
    "$exe.old",
    (Join-Path $parent 'Windows.Devices.Midi2.dll'),
    (Join-Path $parent 'Windows.Devices.Midi2.pri')
)
for ($i = 0; $i -lt 6; $i++) {
    $anyLeft = $false
    foreach ($f in $files) {
        if (Test-Path -LiteralPath $f) {
            Remove-Item -LiteralPath $f -Force -ErrorAction SilentlyContinue
            if (Test-Path -LiteralPath $f) { $anyLeft = $true }
        }
    }
    if (-not $anyLeft) { break }
    Start-Sleep -Milliseconds 350
}
"#
    };

    let mut cmd = Command::new(ps);
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-WindowStyle",
        "Hidden",
        "-Command",
        script,
    ])
    .env("FLMP_UNINSTALL_PID", std::process::id().to_string())
    .env("FLMP_UNINSTALL_TARGET", target)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    cmd.spawn()?;
    Ok(())
}

#[cfg(not(windows))]
fn spawn_windows_deferred_cleanup(_target: &Path, _is_portable_dir: bool) -> std::io::Result<()> {
    Ok(())
}

/// Run the full automated FLMP uninstall:
/// 1. Removes FL Studio controller & Piano Roll scripts, virtual MIDI loopback, and FL binding.
/// 2. Removes FLMP's local settings, cache, journals, and saved sessions (`data_root`).
/// 3. For packaged installs (never source checkouts), schedules clean removal of the app bundle/exe.
///
/// User `.flp` projects, `FLMP_Backups/`, and `FLMP_Samples/` are never deleted.
pub fn run_full_uninstall(
    data_root: &Path,
    fl_port: &str,
    remove_app: bool,
) -> Result<UninstallReport, String> {
    let fl_was_running = is_fl_studio_running();
    let loopback_removed = teardown(None, Some(fl_port), true)
        .map_err(|e| format!("Failed to remove FL Studio scripts/MIDI link: {e}"))?;

    let data_removed = cleanup_data_root(data_root)?;

    let mut app_removal_scheduled = false;
    let mut app_target_display = None;
    let mut warning = None;

    if remove_app && let Ok(exe) = std::env::current_exe() {
        let in_dev = locate_repo_root().is_some();
        if let Some(target) = detect_removable_app_target(&exe, in_dev) {
            app_target_display = Some(target.display_path().display().to_string());
            match schedule_app_self_removal(&target) {
                Ok(()) => app_removal_scheduled = true,
                Err(err) => warning = Some(err),
            }
        }
    }

    Ok(UninstallReport {
        loopback_removed,
        data_removed,
        app_removal_scheduled,
        app_target_display,
        fl_was_running,
        warning,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_root_guard_only_allows_real_flmp_directory() {
        let tmp = std::env::temp_dir().join(format!("flmp_uninst_guard_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let good = tmp.join("flmp");
        let bad = tmp.join("Documents");
        std::fs::create_dir_all(&good).unwrap();
        std::fs::create_dir_all(&bad).unwrap();

        assert!(is_safe_data_root_to_delete(&good));
        assert!(!is_safe_data_root_to_delete(&bad));
        assert!(!is_safe_data_root_to_delete(Path::new("/")));

        assert!(cleanup_data_root(&bad).is_err());
        assert!(bad.is_dir());

        assert!(cleanup_data_root(&good).unwrap());
        assert!(!good.exists());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn windows_portable_folder_guard_refuses_user_files() {
        let tmp = std::env::temp_dir().join(format!("flmp_uninst_win_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let clean_dir = tmp.join("FLMP");
        std::fs::create_dir_all(&clean_dir).unwrap();
        std::fs::write(clean_dir.join("FLMP.exe"), b"exe").unwrap();
        std::fs::write(clean_dir.join("Windows.Devices.Midi2.dll"), b"dll").unwrap();
        std::fs::write(clean_dir.join("Windows.Devices.Midi2.pri"), b"pri").unwrap();
        std::fs::write(clean_dir.join("LICENSE-MIT"), b"mit").unwrap();

        assert!(is_clean_flmp_windows_folder(&clean_dir));

        // Adding any user file (like a beat or note) immediately blocks whole-folder deletion!
        std::fs::write(clean_dir.join("my_beat.flp"), b"FLhd").unwrap();
        assert!(!is_clean_flmp_windows_folder(&clean_dir));

        // Non-FLMP directory name (e.g. Desktop) is always rejected.
        let desktop = tmp.join("Desktop");
        std::fs::create_dir_all(&desktop).unwrap();
        std::fs::write(desktop.join("FLMP.exe"), b"exe").unwrap();
        assert!(!is_clean_flmp_windows_folder(&desktop));

        // Dev checkout mode never schedules binary removal.
        assert!(detect_removable_app_target(&clean_dir.join("FLMP.exe"), true).is_none());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
