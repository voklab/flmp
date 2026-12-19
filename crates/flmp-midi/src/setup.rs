//! Zero-touch FL Studio 2026 script installation and MIDI device binding.
//!
//! Installs the embedded Python controller script (`device_FLMP.py`) and piano roll note script
//! (`(FLMP notes).pyscript`), provisions the virtual MIDI loopback port, and binds the device
//! cleanly without requiring users to navigate FL Studio's MIDI settings.

use crate::loopback::{LoopbackInfo, ensure_loopback, remove_saved_loopback};
use crate::{DEFAULT_DAEMON_PORT, DEFAULT_FL_PORT, MidiBridgeError, SCRIPT_FOLDER_NAME};
use std::path::{Path, PathBuf};

pub const CONTROLLER_SCRIPT_TEMPLATE: &str =
    include_str!("../../../scripts/fl_controller/device_FLMP.py");
pub const PIANOROLL_SCRIPT_SOURCE: &str =
    include_str!("../../../scripts/fl_pianoroll/(FLMP notes).pyscript");
/// Until a Piano Roll script has run since FL Studio started, the controller's menu keys land
/// one entry lower. Two identical neighbours make both landing spots run the note script.
pub const PIANOROLL_SCRIPT_FILES: [&str; 2] = ["(FLMP notes).pyscript", "(FLMP notes) 2.pyscript"];

#[derive(Debug, Clone)]
pub struct SetupReport {
    pub settings_dir: PathBuf,
    pub controller_script_path: PathBuf,
    pub pianoroll_script_path: PathBuf,
    pub loopback: LoopbackInfo,
    pub registry_bound: bool,
    pub fl_was_running: bool,
}

/// Locate FL Studio's user data directory (`Documents/Image-Line/FL Studio`).
pub fn default_fl_user_data_dir() -> Result<PathBuf, MidiBridgeError> {
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .ok_or_else(|| MidiBridgeError::Setup("USERPROFILE not set".into()))?;
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| MidiBridgeError::Setup("HOME not set".into()))?;

    Ok(home.join("Documents").join("Image-Line").join("FL Studio"))
}

/// Locate FL Studio's user `Settings` directory (`Documents/Image-Line/FL Studio/Settings`).
pub fn default_fl_settings_dir() -> Result<PathBuf, MidiBridgeError> {
    Ok(default_fl_user_data_dir()?.join("Settings"))
}

/// Locate FL Studio's user `Projects` directory (`Documents/Image-Line/FL Studio/Projects`),
/// falling back to `Documents` if not present.
pub fn default_fl_projects_dir() -> Option<PathBuf> {
    if let Ok(fl_dir) = default_fl_user_data_dir() {
        let projects = fl_dir.join("Projects");
        if projects.is_dir() {
            return Some(projects);
        }
        if let Some(docs) = fl_dir.parent().and_then(|p| p.parent())
            && docs.is_dir()
        {
            return Some(docs.to_path_buf());
        }
    }
    None
}

/// Discover recently modified `.flp` projects in FL Studio's `Projects` directory (excluding
/// `Backup` autosaves) so producers can pick their active beat in one click.
pub fn scan_recent_flp_projects(limit: usize) -> Vec<PathBuf> {
    let Ok(fl_dir) = default_fl_user_data_dir() else {
        return Vec::new();
    };
    let projects_dir = fl_dir.join("Projects");
    if !projects_dir.is_dir() || limit == 0 {
        return Vec::new();
    }

    let mut found: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    collect_flps_shallow(&projects_dir, 0, &mut found);
    found.sort_by_key(|a| std::cmp::Reverse(a.0));
    found.into_iter().take(limit).map(|(_, p)| p).collect()
}

fn collect_flps_shallow(dir: &Path, depth: usize, out: &mut Vec<(std::time::SystemTime, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if depth < 1 {
                let name_lower = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if name_lower != "backup"
                    && name_lower != "flmp_samples"
                    && name_lower != "templates"
                    && !name_lower.starts_with("plugin database")
                {
                    collect_flps_shallow(&path, depth + 1, out);
                }
            }
        } else if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("flp"))
        {
            let mtime = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            out.push((mtime, path));
        }
    }
}

/// Extract a sortable version score from an FL Studio app bundle or executable path so
/// newest releases (`FL Studio 2026` > `2025` > `2024` > `21` > `FL Studio`) rank first.
pub fn fl_path_version_score(path: &Path) -> u32 {
    let label = fl_display_name(path);
    let mut best = 0u32;
    for token in label.split(|c: char| !c.is_ascii_digit()) {
        if let Ok(n) = token.parse::<u32>() {
            let normalized = if (20..100).contains(&n) { 2000 + n } else { n };
            if normalized > best {
                best = normalized;
            }
        }
    }
    best
}

/// Friendly producer-facing label for an FL Studio installation path (e.g. `"FL Studio 2026"`).
pub fn fl_display_name(path: &Path) -> String {
    // Walk up if pointing inside a macOS `.app` bundle or at `FL64.exe` on Windows.
    for anc in path.ancestors() {
        if let Some(name) = anc.file_name().and_then(|n| n.to_str())
            && let Some(stripped) = name.strip_suffix(".app")
        {
            return stripped.to_string();
        }
    }
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        && let Some(parent_name) = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
        && parent_name.to_ascii_lowercase().contains("fl")
    {
        return parent_name.to_string();
    }
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("FL Studio")
        .to_string()
}

/// Validate and normalize a user-selected or scanned FL Studio installation path into
/// a launchable `.app` bundle (macOS) or `FL64.exe`/`FL.exe` binary (Windows).
pub fn normalize_fl_install_path(path: &Path) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        for anc in path.ancestors() {
            let is_app = anc
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("app"));
            if is_app && anc.join("Contents").join("MacOS").is_dir() {
                return Some(anc.to_path_buf());
            }
        }
        if path.is_file() {
            return Some(path.to_path_buf());
        }
        None
    }
    #[cfg(windows)]
    {
        if path.is_file()
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        {
            return Some(path.to_path_buf());
        }
        if path.is_dir() {
            for bin in ["FL64.exe", "FL.exe"] {
                let candidate = path.join(bin);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        path.exists().then(|| path.to_path_buf())
    }
}

/// Scan the system for installed FL Studio applications (macOS `.app` bundles or Windows
/// `FL64.exe` installations via Registry + Program Files), sorted newest version first.
pub fn scan_fl_studio_installations() -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();

    #[cfg(target_os = "macos")]
    {
        let mut app_dirs = vec![PathBuf::from("/Applications")];
        if let Some(home) = std::env::var_os("HOME") {
            app_dirs.push(PathBuf::from(home).join("Applications"));
        }
        for dir in app_dirs {
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    let s = name.to_string_lossy();
                    if s.to_ascii_lowercase().starts_with("fl studio")
                        && s.to_ascii_lowercase().ends_with(".app")
                        && let Some(norm) = normalize_fl_install_path(&entry.path())
                    {
                        candidates.push(norm);
                    }
                }
            }
        }

        // Spotlight fallback if FL Studio was installed outside /Applications.
        if candidates.is_empty()
            && let Ok(out) = std::process::Command::new("mdfind")
                .arg("kMDItemCFBundleIdentifier == 'com.image-line.flstudio'")
                .output()
            && out.status.success()
        {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let p = PathBuf::from(line.trim());
                if let Some(norm) = normalize_fl_install_path(&p) {
                    candidates.push(norm);
                }
            }
        }
    }

    #[cfg(windows)]
    {
        use winreg::RegKey;
        use winreg::enums::*;

        // 1. Scan Image-Line & Windows Uninstall registry keys.
        for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            let hive = RegKey::predef(root);
            if let Ok(il) = hive.open_subkey_with_flags(r"Software\Image-Line", KEY_READ) {
                if let Ok(shared) = il.open_subkey_with_flags(r"Shared\Paths", KEY_READ)
                    && let Ok(p) = shared.get_value::<String, _>("FL Studio")
                    && let Some(norm) = normalize_fl_install_path(Path::new(p.trim_matches('"')))
                {
                    candidates.push(norm);
                }
                for sub in il.enum_keys().flatten() {
                    if !sub.to_ascii_lowercase().starts_with("fl studio") {
                        continue;
                    }
                    if let Ok(fl_key) = il.open_subkey_with_flags(&sub, KEY_READ) {
                        for val_name in ["InstallPath", "Path", "FL Studio"] {
                            if let Ok(p) = fl_key.get_value::<String, _>(val_name)
                                && let Some(norm) =
                                    normalize_fl_install_path(Path::new(p.trim_matches('"')))
                            {
                                candidates.push(norm);
                            }
                        }
                        if let Ok(gen_key) = fl_key.open_subkey_with_flags("General", KEY_READ) {
                            for val_name in ["InstallPath", "Path", "FL Studio"] {
                                if let Ok(p) = gen_key.get_value::<String, _>(val_name)
                                    && let Some(norm) =
                                        normalize_fl_install_path(Path::new(p.trim_matches('"')))
                                {
                                    candidates.push(norm);
                                }
                            }
                        }
                    }
                }
            }

            for uninst_path in [
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
                r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
            ] {
                if let Ok(uninst) = hive.open_subkey_with_flags(uninst_path, KEY_READ) {
                    for sub in uninst.enum_keys().flatten() {
                        if !sub.to_ascii_lowercase().contains("fl studio") {
                            continue;
                        }
                        if let Ok(k) = uninst.open_subkey_with_flags(&sub, KEY_READ) {
                            if let Ok(loc) = k.get_value::<String, _>("InstallLocation")
                                && let Some(norm) =
                                    normalize_fl_install_path(Path::new(loc.trim_matches('"')))
                            {
                                candidates.push(norm);
                            }
                            if let Ok(icon) = k.get_value::<String, _>("DisplayIcon") {
                                let raw = icon.split(',').next().unwrap_or(&icon).trim_matches('"');
                                if let Some(norm) = normalize_fl_install_path(Path::new(raw)) {
                                    candidates.push(norm);
                                }
                            }
                        }
                    }
                }
            }
        }

        // 2. Scan standard Program Files & secondary drives for `Image-Line\FL Studio*\FL64.exe`.
        let mut il_roots = Vec::new();
        for env_key in [
            "ProgramFiles",
            "ProgramW6432",
            "ProgramFiles(x86)",
            "LOCALAPPDATA",
        ] {
            if let Some(val) = std::env::var_os(env_key) {
                let base = PathBuf::from(val);
                il_roots.push(base.join("Image-Line"));
                il_roots.push(base.join("Programs").join("Image-Line"));
            }
        }
        for drive in ["C:\\", "D:\\", "E:\\"] {
            let d = PathBuf::from(drive);
            il_roots.push(d.join("Program Files").join("Image-Line"));
            il_roots.push(d.join("Image-Line"));
        }
        for il_dir in il_roots {
            if let Ok(entries) = std::fs::read_dir(&il_dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    if name.starts_with("fl studio")
                        && let Some(norm) = normalize_fl_install_path(&entry.path())
                    {
                        candidates.push(norm);
                    }
                }
            }
        }
    }

    sort_and_dedup_fl_paths(&mut candidates);
    candidates
}

fn sort_and_dedup_fl_paths(paths: &mut Vec<PathBuf>) {
    paths.sort_by(|a, b| {
        fl_path_version_score(b)
            .cmp(&fl_path_version_score(a))
            .then_with(|| b.cmp(a))
    });
    let mut seen = Vec::new();
    paths.retain(|p| {
        let key = p.to_string_lossy().to_ascii_lowercase();
        if seen.contains(&key) {
            false
        } else {
            seen.push(key);
            true
        }
    });
}

/// Return the highest-version installed FL Studio path found on this machine.
pub fn detect_fl_studio_path() -> Option<PathBuf> {
    scan_fl_studio_installations().into_iter().next()
}

fn resolve_fl_template_macro_path(
    raw: &str,
    fl_factory_root: &Path,
    fl_user_data_dir: Option<&Path>,
) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with(r"\\")
        || trimmed.starts_with("//")
        || trimmed.contains("..")
    {
        return None;
    }
    let normalized = trimmed.replace('\\', "/");
    let resolved = if let Some(rest) = normalized
        .strip_prefix("%FLStudioFactoryData%/")
        .or_else(|| normalized.strip_prefix("%FLStudioFactoryData%"))
    {
        let mut p = fl_factory_root.to_path_buf();
        for comp in rest.split('/').filter(|c| !c.is_empty()) {
            p.push(comp);
        }
        p
    } else if let Some(rest) = normalized
        .strip_prefix("%FLStudioUserData%/")
        .or_else(|| normalized.strip_prefix("%FLStudioUserData%"))
    {
        let mut p = fl_user_data_dir?.to_path_buf();
        for comp in rest.split('/').filter(|c| !c.is_empty()) {
            p.push(comp);
        }
        p
    } else {
        PathBuf::from(trimmed)
    };
    resolved
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("flp"))
        .then_some(resolved)
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_reg_xml_template(xml: &str) -> Option<String> {
    // Pick the last (highest-version) `<Value Name="Template" ...>...</Value>` entry in reg.xml.
    let marker = "Name=\"Template\"";
    let mut found: Option<String> = None;
    let mut rest = xml;
    while let Some(idx) = rest.find(marker) {
        rest = &rest[idx + marker.len()..];
        let Some(gt) = rest.find('>') else {
            break;
        };
        rest = &rest[gt + 1..];
        let Some(end) = rest.find("</Value>") else {
            break;
        };
        let val = rest[..end].trim();
        if !val.is_empty() {
            found = Some(val.to_string());
        }
        rest = &rest[end + "</Value>".len()..];
    }
    found
}

fn detect_host_configured_template(fl_factory_root: &Path) -> Option<PathBuf> {
    let user_data = default_fl_user_data_dir().ok();
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")?;
        let reg_xml = PathBuf::from(home)
            .join("Library")
            .join("Preferences")
            .join("Image-Line")
            .join("reg.xml");
        let xml = std::fs::read_to_string(reg_xml).ok()?;
        let raw = parse_macos_reg_xml_template(&xml)?;
        let path = resolve_fl_template_macro_path(&raw, fl_factory_root, user_data.as_deref())?;
        path.is_file().then_some(path)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = std::process::Command::new("reg")
            .args(["query", r"HKCU\Software\Image-Line"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let mut keys: Vec<String> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|l| l.to_ascii_lowercase().contains("fl studio"))
            .map(String::from)
            .collect();
        keys.sort_by(|a, b| {
            fl_path_version_score(Path::new(b)).cmp(&fl_path_version_score(Path::new(a)))
        });
        for key in keys {
            let general_key = format!(r"{key}\General");
            let Ok(q) = std::process::Command::new("reg")
                .args(["query", &general_key, "/v", "Template"])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
            else {
                continue;
            };
            if !q.status.success() {
                continue;
            }
            for line in String::from_utf8_lossy(&q.stdout).lines() {
                if let Some(pos) = line.find("REG_SZ") {
                    let raw = line[pos + "REG_SZ".len()..].trim();
                    if let Some(path) =
                        resolve_fl_template_macro_path(raw, fl_factory_root, user_data.as_deref())
                        && path.is_file()
                    {
                        return Some(path);
                    }
                }
            }
        }
        None
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (fl_factory_root, user_data);
        None
    }
}

/// Locate the Host's configured FL Studio default template (so joining collaborators inherit the
/// Host's exact startup presets & plugins), falling back to FL Studio's official `Empty.flp`.
pub fn find_fl_starter_template(fl_install_path: Option<&Path>) -> Option<PathBuf> {
    let target = fl_install_path
        .and_then(normalize_fl_install_path)
        .or_else(detect_fl_studio_path)?;

    #[cfg(target_os = "macos")]
    let fl_factory_root = target.join("Contents").join("Resources").join("FL");
    #[cfg(not(target_os = "macos"))]
    let fl_factory_root = target.parent()?.to_path_buf();

    if let Some(host_tpl) = detect_host_configured_template(&fl_factory_root) {
        return Some(host_tpl);
    }

    let templates_root = fl_factory_root.join("Data").join("Templates");
    for rel in [
        Path::new("Minimal").join("Empty").join("Empty.flp"),
        Path::new("Empty").join("Empty.flp"),
        Path::new("Minimal")
            .join("Basic with limiter")
            .join("Basic with limiter.flp"),
    ] {
        let candidate = templates_root.join(rel);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Launch FL Studio (optionally opening a `.flp` project file directly).
pub fn launch_fl_studio(
    fl_install_path: &Path,
    project_flp: Option<&Path>,
) -> Result<(), MidiBridgeError> {
    let target = normalize_fl_install_path(fl_install_path).ok_or_else(|| {
        MidiBridgeError::Setup(format!(
            "FL Studio not found at {}",
            fl_install_path.display()
        ))
    })?;

    if let Some(flp) = project_flp
        && !flp.is_file()
    {
        return Err(MidiBridgeError::Setup(format!(
            "Project file not found: {}",
            flp.display()
        )));
    }

    #[cfg(target_os = "macos")]
    {
        let mut cmd = std::process::Command::new("open");
        if target
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("app"))
        {
            cmd.arg("-a").arg(&target);
            if let Some(flp) = project_flp {
                cmd.arg(flp);
            }
            let status = cmd
                .status()
                .map_err(|e| MidiBridgeError::Setup(format!("failed to open FL Studio: {e}")))?;
            if !status.success() {
                return Err(MidiBridgeError::Setup(format!(
                    "macOS `open` exited with status {status}"
                )));
            }
        } else {
            let mut direct = std::process::Command::new(&target);
            if let Some(flp) = project_flp {
                direct.arg(flp);
            }
            direct
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map_err(|e| MidiBridgeError::Setup(format!("failed to launch FL Studio: {e}")))?;
        }
        Ok(())
    }

    #[cfg(windows)]
    {
        let mut cmd = std::process::Command::new(&target);
        if let Some(flp) = project_flp {
            cmd.arg(flp);
        }
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| MidiBridgeError::Setup(format!("failed to launch FL Studio: {e}")))?;
        Ok(())
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let mut cmd = std::process::Command::new(&target);
        if let Some(flp) = project_flp {
            cmd.arg(flp);
        }
        cmd.spawn()
            .map_err(|e| MidiBridgeError::Setup(format!("failed to launch FL Studio: {e}")))?;
        Ok(())
    }
}

/// Reveal a file or directory in macOS Finder or Windows File Explorer.
pub fn reveal_in_file_manager(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        let mut cmd = std::process::Command::new("/usr/bin/open");
        if path.is_file() {
            cmd.arg("-R").arg("--").arg(path);
        } else {
            cmd.arg("--").arg(path);
        }
        let _ = cmd.spawn();
    }
    #[cfg(windows)]
    {
        let explorer = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("WINDIR"))
            .map(|root| PathBuf::from(root).join("explorer.exe"))
            .filter(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("explorer.exe"));
        let mut cmd = std::process::Command::new(explorer);
        if path.is_file() {
            cmd.arg(format!("/select,{}", path.display()));
        } else {
            cmd.arg(path);
        }
        let _ = cmd.spawn();
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let dir = if path.is_file() {
            path.parent().unwrap_or(path)
        } else {
            path
        };
        let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
    }
}

/// Move one file to the macOS Trash or the Windows Recycle Bin, where the user can restore it.
/// Fails, and leaves the file alone, when the system cannot do that.
pub fn move_to_trash(path: &Path) -> Result<(), MidiBridgeError> {
    let failed = |why: &str| {
        MidiBridgeError::Setup(format!(
            "could not move {} to the trash: {why}",
            path.display()
        ))
    };
    if !path.is_absolute() || !path.is_file() {
        return Err(failed("it is not a file with a full path"));
    }

    #[cfg(target_os = "macos")]
    {
        use std::process::{Command, Stdio};
        // The Foundation call Finder itself uses, so the file gets "Put Back" in the Trash.
        const TRASH_SCRIPT: &str = "function run(argv){ObjC.import('Foundation');\
            if(!$.NSFileManager.defaultManager.trashItemAtURLResultingItemURLError(\
            $.NSURL.fileURLWithPath(argv[0]),null,null)){throw new Error('not moved');}}";
        let mut child = Command::new("osascript")
            .args(["-l", "JavaScript", "-e", TRASH_SCRIPT])
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| failed(&format!("osascript did not start ({e})")))?;
        if !wait_status_bounded(&mut child, std::time::Duration::from_secs(15))
            .is_some_and(|status| status.success())
        {
            return Err(failed("macOS refused"));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[repr(C)]
        #[cfg_attr(target_pointer_width = "32", repr(packed))]
        struct ShFileOpStructW {
            hwnd: *mut core::ffi::c_void,
            func: u32,
            from: *const u16,
            to: *const u16,
            flags: u16,
            any_operations_aborted: i32,
            name_mappings: *mut core::ffi::c_void,
            progress_title: *const u16,
        }
        #[link(name = "shell32")]
        unsafe extern "system" {
            fn SHFileOperationW(op: *mut ShFileOpStructW) -> i32;
        }
        const FO_DELETE: u32 = 0x0003;
        const FOF_SILENT: u16 = 0x0004;
        const FOF_NOCONFIRMATION: u16 = 0x0010;
        const FOF_ALLOWUNDO: u16 = 0x0040;
        const FOF_NOERRORUI: u16 = 0x0400;
        // Windows asks before deleting for good when a file cannot go to the Recycle Bin.
        const FOF_WANTNUKEWARNING: u16 = 0x4000;

        let mut from: Vec<u16> = path.as_os_str().encode_wide().collect();
        from.extend([0, 0]);
        let mut op = ShFileOpStructW {
            hwnd: std::ptr::null_mut(),
            func: FO_DELETE,
            from: from.as_ptr(),
            to: std::ptr::null(),
            flags: FOF_ALLOWUNDO
                | FOF_NOCONFIRMATION
                | FOF_SILENT
                | FOF_NOERRORUI
                | FOF_WANTNUKEWARNING,
            any_operations_aborted: 0,
            name_mappings: std::ptr::null_mut(),
            progress_title: std::ptr::null(),
        };
        // SAFETY: `op` has the layout of SHFILEOPSTRUCTW (packed on 32-bit Windows only), and
        // `from` is a double-NUL-terminated UTF-16 list that outlives the call.
        let code = unsafe { SHFileOperationW(&mut op) };
        if code != 0 || op.any_operations_aborted != 0 {
            return Err(failed(&format!("Windows refused (code {code})")));
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        return Err(failed("not supported on this platform"));
    }

    #[cfg(any(windows, target_os = "macos"))]
    if path.exists() {
        Err(failed("it is still there"))
    } else {
        Ok(())
    }
}

/// Returns `true` if the user is currently holding down the left or right mouse button,
/// so background Piano Roll note sync never opens FL's popup menu mid-drag.
pub fn is_mouse_button_down() -> bool {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "ApplicationServices", kind = "framework")]
        unsafe extern "C" {
            fn CGEventSourceButtonState(state_id: i32, button: u32) -> bool;
        }
        // 0 = kCGEventSourceStateCombinedSessionState; buttons 0 = Left, 1 = Right
        unsafe { CGEventSourceButtonState(0, 0) || CGEventSourceButtonState(0, 1) }
    }
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetAsyncKeyState(vkey: i32) -> i16;
        }
        // 0x01 = VK_LBUTTON, 0x02 = VK_RBUTTON
        unsafe {
            ((GetAsyncKeyState(0x01) as u16) & 0x8000) != 0
                || ((GetAsyncKeyState(0x02) as u16) & 0x8000) != 0
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        false
    }
}

/// Bring a running FL Studio window to foreground focus before running an explicit
/// user-requested Piano Roll script sync (e.g. clicking `Send Pattern Notes` or `Apply Notes`
/// inside the FLMP window, which temporarily gave OS focus to FLMP).
pub fn focus_fl_studio(fl_install_path: Option<&Path>) -> bool {
    if !is_fl_studio_running() {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        // Activate the already-running FL Studio process by bundle identifier first so we never
        // launch a second FL Studio version if multiple versions are installed.
        if std::process::Command::new("osascript")
            .args([
                "-e",
                "tell application id \"com.image-line.flstudio\" to activate",
            ])
            .status()
            .is_ok_and(|s| s.success())
        {
            return true;
        }
        if let Some(app) = fl_install_path
            .and_then(normalize_fl_install_path)
            .or_else(detect_fl_studio_path)
            && app
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("app"))
        {
            return std::process::Command::new("open")
                .arg("-a")
                .arg(&app)
                .status()
                .is_ok_and(|s| s.success());
        }
        false
    }
    #[cfg(windows)]
    {
        let _ = fl_install_path;
        #[link(name = "user32")]
        unsafe extern "system" {
            fn FindWindowW(
                lp_class_name: *const u16,
                lp_window_name: *const u16,
            ) -> *mut core::ffi::c_void;
            fn IsIconic(hwnd: *mut core::ffi::c_void) -> i32;
            fn ShowWindow(hwnd: *mut core::ffi::c_void, cmd_show: i32) -> i32;
            fn SetForegroundWindow(hwnd: *mut core::ffi::c_void) -> i32;
        }
        let mut class_utf16: Vec<u16> = "TFruityLoopsMainForm".encode_utf16().collect();
        class_utf16.push(0);
        unsafe {
            let hwnd = FindWindowW(class_utf16.as_ptr(), std::ptr::null());
            if hwnd.is_null() {
                return false;
            }
            if IsIconic(hwnd) != 0 {
                let _ = ShowWindow(hwnd, 9); // SW_RESTORE
            }
            SetForegroundWindow(hwnd) != 0
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = fl_install_path;
        false
    }
}

pub fn piano_roll_scripts_dir(settings_dir: &Path) -> PathBuf {
    settings_dir.join("Piano roll scripts")
}

/// Returns true if both FLMP Python scripts are installed AND match the current binary's embedded sources.
pub fn are_scripts_up_to_date(settings_override: Option<&Path>, fl_port: &str) -> bool {
    let settings_dir = match settings_override {
        Some(p) => p.to_path_buf(),
        None => match default_fl_settings_dir() {
            Ok(p) => p,
            Err(_) => return false,
        },
    };
    let ctrl_path = settings_dir
        .join("Hardware")
        .join(SCRIPT_FOLDER_NAME)
        .join("device_FLMP.py");
    let pr_dir = piano_roll_scripts_dir(&settings_dir);
    std::fs::read_to_string(ctrl_path)
        .ok()
        .is_some_and(|s| s == render_controller_script(fl_port))
        && PIANOROLL_SCRIPT_FILES.iter().all(|name| {
            std::fs::read_to_string(pr_dir.join(name))
                .ok()
                .is_some_and(|s| s == PIANOROLL_SCRIPT_SOURCE)
        })
}

/// Best-effort read-only inspection of the locally installed FL Studio version when FL isn't
/// currently connected over MIDI (e.g. `Contents/Info.plist` on macOS).
pub fn detect_installed_fl_version(fl_install_path: Option<&Path>) -> Option<String> {
    let target = fl_install_path
        .and_then(normalize_fl_install_path)
        .or_else(detect_fl_studio_path)?;

    #[cfg(target_os = "macos")]
    {
        let plist = target.join("Contents").join("Info.plist");
        let xml = std::fs::read_to_string(plist).ok()?;
        for key in ["CFBundleShortVersionString", "CFBundleVersion"] {
            let marker = format!("<key>{key}</key>");
            if let Some(idx) = xml.find(&marker) {
                let tail = &xml[idx + marker.len()..];
                if let Some(s_open) = tail.find("<string>") {
                    let after = &tail[s_open + "<string>".len()..];
                    if let Some(s_close) = after.find("</string>") {
                        let ver = after[..s_close].trim();
                        if ver.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                            return Some(ver.to_string());
                        }
                    }
                }
            }
        }
        None
    }

    #[cfg(windows)]
    {
        let ps = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("WINDIR"))
            .map(|r| {
                PathBuf::from(r)
                    .join("System32")
                    .join("WindowsPowerShell")
                    .join("v1.0")
                    .join("powershell.exe")
            })
            .filter(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("powershell.exe"));
        let out = std::process::Command::new(ps)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "(Get-Item -LiteralPath $env:FLMP_FL_EXE).VersionInfo.FileVersion",
            ])
            .env("FLMP_FL_EXE", &target)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let ver = String::from_utf8_lossy(&out.stdout)
            .trim()
            .replace(',', ".");
        ver.chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
            .then_some(ver)
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = target;
        None
    }
}

/// Returns true if both FLMP Python scripts are already installed in FL Studio's Settings folder.
pub fn are_scripts_installed(settings_override: Option<&Path>) -> bool {
    let settings_dir = match settings_override {
        Some(p) => p.to_path_buf(),
        None => match default_fl_settings_dir() {
            Ok(p) => p,
            Err(_) => return false,
        },
    };
    settings_dir
        .join("Hardware")
        .join(SCRIPT_FOLDER_NAME)
        .join("device_FLMP.py")
        .exists()
        && PIANOROLL_SCRIPT_FILES
            .iter()
            .all(|name| piano_roll_scripts_dir(&settings_dir).join(name).exists())
}

/// Check if FL Studio is currently running (`FL64.exe` on Windows, `OsxFL` on macOS).
pub fn is_fl_studio_running() -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let tasklist = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("WINDIR"))
            .map(|root| PathBuf::from(root).join("System32").join("tasklist.exe"))
            .filter(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("tasklist.exe"));
        let Ok(mut child) = Command::new(tasklist)
            .args(["/FI", "IMAGENAME eq FL64.exe", "/NH"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        wait_output_bounded(&mut child, std::time::Duration::from_secs(2))
            .is_some_and(|out| String::from_utf8_lossy(&out).contains("FL64.exe"))
    }
    #[cfg(target_os = "macos")]
    {
        use std::process::{Command, Stdio};
        let Ok(mut child) = Command::new("pgrep")
            .args(["-x", "OsxFL"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        wait_status_bounded(&mut child, std::time::Duration::from_secs(2))
            .is_some_and(|st| st.success())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        false
    }
}

/// Ask a running FL Studio to quit the way its own Quit does, so it can still ask about
/// unsaved changes. Returns once the request is sent, not once FL Studio has exited.
pub fn request_fl_studio_quit() -> Result<(), MidiBridgeError> {
    #[cfg(target_os = "macos")]
    {
        use std::process::{Command, Stdio};
        // Without `ignoring application responses` osascript blocks while FL Studio shows its
        // save dialog.
        let mut child = Command::new("osascript")
            .args([
                "-e",
                "ignoring application responses",
                "-e",
                "tell application id \"com.image-line.flstudio\" to quit",
                "-e",
                "end ignoring",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| MidiBridgeError::Setup(format!("failed to run osascript: {e}")))?;
        match wait_status_bounded(&mut child, std::time::Duration::from_secs(5)) {
            Some(status) if status.success() => Ok(()),
            _ => Err(MidiBridgeError::Setup(
                "FL Studio did not take the quit request".into(),
            )),
        }
    }
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn FindWindowW(
                lp_class_name: *const u16,
                lp_window_name: *const u16,
            ) -> *mut core::ffi::c_void;
            fn PostMessageW(
                hwnd: *mut core::ffi::c_void,
                msg: u32,
                wparam: usize,
                lparam: isize,
            ) -> i32;
        }
        const WM_CLOSE: u32 = 0x0010;
        let mut class_utf16: Vec<u16> = "TFruityLoopsMainForm".encode_utf16().collect();
        class_utf16.push(0);
        // SAFETY: the class name is a NUL-terminated UTF-16 buffer that outlives both calls,
        // and the window handle is checked for null before it is used.
        let posted = unsafe {
            let hwnd = FindWindowW(class_utf16.as_ptr(), std::ptr::null());
            !hwnd.is_null() && PostMessageW(hwnd, WM_CLOSE, 0, 0) != 0
        };
        if posted {
            Ok(())
        } else {
            Err(MidiBridgeError::Setup(
                "FL Studio's main window was not found".into(),
            ))
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Err(MidiBridgeError::Setup(
            "quitting FL Studio is not supported on this platform".into(),
        ))
    }
}

#[cfg(target_os = "macos")]
fn wait_status_bounded(
    child: &mut std::process::Child,
    timeout: std::time::Duration,
) -> Option<std::process::ExitStatus> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            Err(_) => return None,
        }
    }
}

#[cfg(windows)]
fn wait_output_bounded(
    child: &mut std::process::Child,
    timeout: std::time::Duration,
) -> Option<Vec<u8>> {
    use std::io::Read;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                let mut buf = Vec::new();
                if let Some(mut stdout) = child.stdout.take() {
                    let _ = stdout.read_to_end(&mut buf);
                }
                return Some(buf);
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            Err(_) => return None,
        }
    }
}

/// Validate a virtual MIDI port name so CLI/config strings can never inject newlines into
/// `device_FLMP.py`, XML metacharacters into `reg.xml`, or path separators into Windows Registry keys.
pub fn validate_midi_port_name(port: &str) -> Result<&str, MidiBridgeError> {
    let trimmed = port.trim();
    if trimmed.is_empty()
        || trimmed.len() > 48
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '-'))
    {
        return Err(MidiBridgeError::Setup(format!(
            "invalid MIDI port name {port:?} (allowed: 1..=48 ASCII letters, digits, spaces, '_', '-')"
        )));
    }
    Ok(trimmed)
}

/// Render `device_FLMP.py` with the configured FL port name in `# supportedDevices=...`.
pub fn render_controller_script(fl_port: &str) -> String {
    let safe_port = validate_midi_port_name(fl_port).unwrap_or(DEFAULT_FL_PORT);
    CONTROLLER_SCRIPT_TEMPLATE.replace(
        "# supportedDevices=FLMP Link",
        &format!("# supportedDevices={safe_port}"),
    )
}

/// Run the full zero-touch setup: install scripts, create virtual MIDI loopback, and bind
/// FL Studio's settings if FL is closed.
pub fn install_and_provision(
    settings_override: Option<&Path>,
    daemon_port: Option<&str>,
    fl_port: Option<&str>,
    bind_registry_when_closed: bool,
) -> Result<SetupReport, MidiBridgeError> {
    let settings_dir = match settings_override {
        Some(p) => p.to_path_buf(),
        None => default_fl_settings_dir()?,
    };
    let daemon_port = validate_midi_port_name(daemon_port.unwrap_or(DEFAULT_DAEMON_PORT))?;
    let fl_port = validate_midi_port_name(fl_port.unwrap_or(DEFAULT_FL_PORT))?;

    // 1. Install controller script
    let hw_dir = settings_dir.join("Hardware").join(SCRIPT_FOLDER_NAME);
    std::fs::create_dir_all(&hw_dir)?;
    let controller_script_path = hw_dir.join("device_FLMP.py");
    std::fs::write(&controller_script_path, render_controller_script(fl_port))?;

    // 2. Install piano roll note script
    let pr_dir = piano_roll_scripts_dir(&settings_dir);
    std::fs::create_dir_all(&pr_dir)?;
    for name in PIANOROLL_SCRIPT_FILES {
        std::fs::write(pr_dir.join(name), PIANOROLL_SCRIPT_SOURCE)?;
    }
    let pianoroll_script_path = pr_dir.join(PIANOROLL_SCRIPT_FILES[0]);

    // 3. Provision virtual MIDI loopback pair
    let loopback = ensure_loopback(daemon_port, fl_port)?;

    // 4. Bind FL Studio registry / reg.xml settings cleanly if FL is closed (backup-first,
    //    safe fallback even if FL's "Auto accept detected controller" is disabled).
    let fl_was_running = is_fl_studio_running();
    let registry_bound = if bind_registry_when_closed && !fl_was_running {
        bind_fl_registry_platform(fl_port, SCRIPT_FOLDER_NAME)?
    } else {
        false
    };

    Ok(SetupReport {
        settings_dir,
        controller_script_path,
        pianoroll_script_path,
        loopback,
        registry_bound,
        fl_was_running,
    })
}

fn bind_fl_registry_platform(
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(unused_variables))] fl_port: &str,
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(unused_variables))]
    script_folder: &str,
) -> Result<bool, MidiBridgeError> {
    #[cfg(windows)]
    {
        bind_fl_registry_windows(fl_port, script_folder)
    }
    #[cfg(target_os = "macos")]
    {
        bind_fl_reg_xml_macos(fl_port, script_folder)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Ok(false)
    }
}

/// Remove transient loopback and installed FLMP scripts cleanly.
pub fn teardown(
    settings_override: Option<&Path>,
    fl_port: Option<&str>,
    remove_scripts: bool,
) -> Result<bool, MidiBridgeError> {
    let removed_loopback = remove_saved_loopback().unwrap_or(false);
    if remove_scripts {
        let settings_dir = match settings_override {
            Some(p) => p.to_path_buf(),
            None => default_fl_settings_dir()?,
        };
        let hw_dir = settings_dir.join("Hardware").join(SCRIPT_FOLDER_NAME);
        if hw_dir.exists() {
            let _ = std::fs::remove_dir_all(&hw_dir);
        }
        for name in PIANOROLL_SCRIPT_FILES {
            let pr_script = piano_roll_scripts_dir(&settings_dir).join(name);
            if pr_script.exists() {
                let _ = std::fs::remove_file(&pr_script);
            }
        }
        for aux in ["flmp_request.json", "flmp_reply.json"] {
            let p = piano_roll_scripts_dir(&settings_dir).join(aux);
            if p.exists() {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    #[cfg(windows)]
    if remove_scripts
        && !is_fl_studio_running()
        && let Ok(safe_port) = validate_midi_port_name(fl_port.unwrap_or(DEFAULT_FL_PORT))
    {
        let _ = unbind_fl_registry_windows(safe_port);
    }
    #[cfg(target_os = "macos")]
    if remove_scripts
        && !is_fl_studio_running()
        && let Ok(safe_port) = validate_midi_port_name(fl_port.unwrap_or(DEFAULT_FL_PORT))
    {
        let _ = unbind_fl_reg_xml_macos(safe_port);
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = fl_port;
    Ok(removed_loopback)
}

#[cfg(windows)]
fn bind_fl_registry_windows(fl_port: &str, script_folder: &str) -> Result<bool, MidiBridgeError> {
    use std::collections::HashSet;
    use winreg::RegKey;
    use winreg::enums::*;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let fl_devices_path = r"Software\Image-Line\FL Studio 26\Devices";
    let Ok(devices_key) = hkcu.open_subkey_with_flags(fl_devices_path, KEY_READ | KEY_WRITE) else {
        return Ok(false);
    };

    // Find an unused MIDI port number (prefer 237 downward to avoid common hardware ports).
    let mut used_ports: HashSet<i32> = HashSet::new();
    for sub in ["MIDI input", "MIDI output"] {
        if let Ok(group) = devices_key.open_subkey_with_flags(sub, KEY_READ) {
            for name in group.enum_keys().flatten() {
                if name == fl_port {
                    continue;
                }
                if let Ok(dev) = group.open_subkey_with_flags(&name, KEY_READ)
                    && let Ok(port_str) = dev.get_value::<String, _>("Port")
                    && let Ok(p) = port_str.parse::<i32>()
                    && p >= 0
                {
                    used_ports.insert(p);
                }
            }
        }
    }

    let chosen_port = (100..=254)
        .rev()
        .find(|p| !used_ports.contains(p))
        .unwrap_or(237);
    let port_str = chosen_port.to_string();

    let (in_key, _) = devices_key
        .create_subkey(format!(r"MIDI input\{fl_port}"))
        .map_err(|e| MidiBridgeError::Setup(format!("create MIDI input key: {e}")))?;
    in_key.set_value("Type", &"-3")?;
    in_key.set_value("ScriptFolder", &script_folder)?;
    in_key.set_value("Enabled", &"1")?;
    in_key.set_value("Port", &port_str)?;
    in_key.set_value("LinkedOutName", &fl_port)?;
    if in_key.get_value::<String, _>("IDString").is_err() {
        in_key.set_value("IDString", &"-")?;
    }

    let (out_key, _) = devices_key
        .create_subkey(format!(r"MIDI output\{fl_port}"))
        .map_err(|e| MidiBridgeError::Setup(format!("create MIDI output key: {e}")))?;
    out_key.set_value("Port", &port_str)?;
    out_key.set_value("Sync", &"0")?;
    out_key.set_value("SendAllNotesOff", &"0")?;
    if out_key.get_value::<String, _>("IDString").is_err() {
        out_key.set_value("IDString", &"-")?;
    }

    Ok(true)
}

#[cfg(windows)]
fn unbind_fl_registry_windows(fl_port: &str) -> Result<(), MidiBridgeError> {
    use winreg::RegKey;
    use winreg::enums::*;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let fl_devices_path = r"Software\Image-Line\FL Studio 26\Devices";
    if let Ok(devices_key) = hkcu.open_subkey_with_flags(fl_devices_path, KEY_WRITE) {
        let _ = devices_key.delete_subkey_all(format!(r"MIDI input\{fl_port}"));
        let _ = devices_key.delete_subkey_all(format!(r"MIDI output\{fl_port}"));
    }
    Ok(())
}

fn xml_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

/// Patch FL Studio macOS `reg.xml` content to bind `fl_port` to `script_folder` with a paired
/// input/output port number across every FL Studio version block in the file (pure string
/// transform tested on all platforms).
pub fn patch_macos_reg_xml(
    xml: &str,
    fl_port: &str,
    script_folder: &str,
    port_num: u16,
) -> Option<String> {
    let safe_port = validate_midi_port_name(fl_port).ok()?;
    let safe_folder = validate_midi_port_name(script_folder).ok()?;
    let esc_port = xml_escape(safe_port);
    let esc_folder = xml_escape(safe_folder);
    let port_str = port_num.to_string();
    let input_block = format!(
        r#"        <Key Name="{esc_port}">
          <Value Name="Type" Type="2">-3</Value>
          <Value Name="ScriptFolder" Type="2">{esc_folder}</Value>
          <Value Name="Enabled" Type="2">1</Value>
          <Value Name="Port" Type="2">{port_str}</Value>
          <Value Name="LinkedOutName" Type="2">{esc_port}</Value>
          <Value Name="IDString" Type="2">-</Value>
        </Key>"#
    );
    let output_block = format!(
        r#"        <Key Name="{esc_port}">
          <Value Name="Port" Type="2">{port_str}</Value>
          <Value Name="Sync" Type="2">0</Value>
          <Value Name="SendAllNotesOff" Type="2">0</Value>
          <Value Name="IDString" Type="2">-</Value>
        </Key>"#
    );

    let mut out = xml.to_string();
    out = upsert_all_xml_child_keys(
        &out,
        r#"<Key Name="MIDI input">"#,
        &esc_port,
        Some(&input_block),
    )?;
    out = upsert_all_xml_child_keys(
        &out,
        r#"<Key Name="MIDI output">"#,
        &esc_port,
        Some(&output_block),
    )?;
    Some(out)
}

/// Remove `fl_port` bindings from all `<Key Name="MIDI input">` and `<Key Name="MIDI output">`
/// sections in FL Studio macOS `reg.xml`.
pub fn unpatch_macos_reg_xml(xml: &str, fl_port: &str) -> Option<String> {
    let mut out = xml.to_string();
    out = upsert_all_xml_child_keys(&out, r#"<Key Name="MIDI input">"#, fl_port, None)?;
    out = upsert_all_xml_child_keys(&out, r#"<Key Name="MIDI output">"#, fl_port, None)?;
    Some(out)
}

fn find_matching_key_end(xml: &str, body_start: usize) -> Option<usize> {
    let mut depth = 1i32;
    let mut scan = body_start;
    let bytes = xml.as_bytes();
    while scan < bytes.len() {
        let rest = &bytes[scan..];
        if rest.starts_with(b"<Key ") || rest.starts_with(b"<Key>") {
            // Self-closing `<Key .../>` does not increase nesting depth.
            let tag_end = rest.iter().position(|&b| b == b'>')?;
            if tag_end == 0 || rest[tag_end - 1] != b'/' {
                depth += 1;
            }
            scan += tag_end + 1;
        } else if rest.starts_with(b"</Key>") {
            depth -= 1;
            if depth == 0 {
                return Some(scan);
            }
            scan += 6;
        } else {
            scan += 1;
        }
    }
    None
}

fn upsert_all_xml_child_keys(
    xml: &str,
    parent_open: &str,
    child_name: &str,
    replacement: Option<&str>,
) -> Option<String> {
    let mut result = String::with_capacity(xml.len() + 512);
    let mut cursor = 0usize;
    let mut matched_any = false;
    let child_open = format!(r#"<Key Name="{child_name}">"#);

    while let Some(rel) = xml[cursor..].find(parent_open) {
        matched_any = true;
        let p_start = cursor + rel;
        let body_start = p_start + parent_open.len();
        let p_end = find_matching_key_end(xml, body_start)?;
        result.push_str(&xml[cursor..body_start]);

        let section = &xml[body_start..p_end];
        let new_section = match (section.find(&child_open), replacement) {
            (Some(c_rel_start), Some(rep)) => {
                let c_body_start = c_rel_start + child_open.len();
                let c_close = find_matching_key_end(section, c_body_start)?;
                let c_rel_end = c_close + "</Key>".len();
                format!(
                    "{}{}{}",
                    &section[..c_rel_start],
                    rep.trim_start(),
                    &section[c_rel_end..]
                )
            }
            (None, Some(rep)) => format!("{section}\n{rep}\n      "),
            (Some(c_rel_start), None) => {
                let c_body_start = c_rel_start + child_open.len();
                let c_close = find_matching_key_end(section, c_body_start)?;
                let mut c_rel_end = c_close + "</Key>".len();
                if section[c_rel_end..].starts_with('\n') {
                    c_rel_end += 1;
                }
                let trim_start = section[..c_rel_start]
                    .rfind('\n')
                    .filter(|&nl| section[nl + 1..c_rel_start].chars().all(|c| c == ' '))
                    .unwrap_or(c_rel_start);
                format!("{}{}", &section[..trim_start], &section[c_rel_end..])
            }
            (None, None) => section.to_string(),
        };

        result.push_str(&new_section);
        result.push_str("</Key>");
        cursor = p_end + "</Key>".len();
    }

    if !matched_any {
        return None;
    }
    result.push_str(&xml[cursor..]);
    Some(result)
}

#[cfg(any(target_os = "macos", test))]
fn choose_unused_port_from_reg_xml(xml: &str, fl_port: &str) -> u16 {
    use std::collections::HashSet;
    let stripped = unpatch_macos_reg_xml(xml, fl_port).unwrap_or_else(|| xml.to_string());
    let needle = r#"<Value Name="Port" Type="2">"#;
    let mut used = HashSet::new();
    let mut scan = 0usize;
    while let Some(rel) = stripped[scan..].find(needle) {
        let val_start = scan + rel + needle.len();
        if let Some(end_rel) = stripped[val_start..].find("</Value>") {
            if let Ok(p) = stripped[val_start..val_start + end_rel]
                .trim()
                .parse::<i32>()
                && p >= 0
            {
                used.insert(p as u16);
            }
            scan = val_start + end_rel + "</Value>".len();
        } else {
            break;
        }
    }
    (100..=254u16)
        .rev()
        .find(|p| !used.contains(p))
        .unwrap_or(237)
}

#[cfg(target_os = "macos")]
fn bind_fl_reg_xml_macos(fl_port: &str, script_folder: &str) -> Result<bool, MidiBridgeError> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| MidiBridgeError::Setup("HOME not set".into()))?;
    let reg_path = home
        .join("Library")
        .join("Preferences")
        .join("Image-Line")
        .join("reg.xml");
    if !reg_path.exists() {
        return Ok(false);
    }
    let original = std::fs::read_to_string(&reg_path)?;
    let port_num = choose_unused_port_from_reg_xml(&original, fl_port);
    let Some(updated) = patch_macos_reg_xml(&original, fl_port, script_folder, port_num) else {
        return Ok(false);
    };
    let backup_path = reg_path.with_extension("xml.flmp.bak");
    if !backup_path.exists() {
        std::fs::write(&backup_path, &original)?;
    }
    let tmp_path = reg_path.with_extension("xml.flmp.tmp");
    std::fs::write(&tmp_path, updated)?;
    std::fs::rename(&tmp_path, &reg_path)?;
    Ok(true)
}

#[cfg(target_os = "macos")]
fn unbind_fl_reg_xml_macos(fl_port: &str) -> Result<bool, MidiBridgeError> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| MidiBridgeError::Setup("HOME not set".into()))?;
    let reg_path = home
        .join("Library")
        .join("Preferences")
        .join("Image-Line")
        .join("reg.xml");
    if !reg_path.exists() {
        return Ok(false);
    }
    let original = std::fs::read_to_string(&reg_path)?;
    let Some(updated) = unpatch_macos_reg_xml(&original, fl_port) else {
        return Ok(false);
    };
    if updated != original {
        let tmp_path = reg_path.with_extension("xml.flmp.tmp");
        std::fs::write(&tmp_path, updated)?;
        std::fs::rename(&tmp_path, &reg_path)?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_reg_xml_patch_inserts_and_updates_idempotently() {
        let sample = r#"<XMLReg>
  <Key Name="Key1">
    <Key Name="Devices">
      <Key Name="MIDI input">
        <Key Name="MPK mini 3">
          <Value Name="Port" Type="2">-1</Value>
        </Key>
      </Key>
      <Key Name="MIDI output">
        <Key Name="MPK mini 3">
          <Value Name="Port" Type="2">-1</Value>
        </Key>
      </Key>
    </Key>
  </Key>
</XMLReg>"#;

        let once = patch_macos_reg_xml(sample, "FLMP Link", "FLMP", 237).unwrap();
        assert!(once.contains(r#"<Key Name="FLMP Link">"#));
        assert!(once.contains(r#"<Value Name="ScriptFolder" Type="2">FLMP</Value>"#));
        assert!(once.contains(r#"<Value Name="Port" Type="2">237</Value>"#));

        // Second pass updates cleanly without duplicating the key.
        let twice = patch_macos_reg_xml(&once, "FLMP Link", "FLMP", 238).unwrap();
        assert_eq!(twice.matches(r#"<Key Name="FLMP Link">"#).count(), 2); // 1 input + 1 output
        assert!(twice.contains(r#"<Value Name="Port" Type="2">238</Value>"#));
        assert!(!twice.contains(r#"<Value Name="Port" Type="2">237</Value>"#));

        let cleaned = unpatch_macos_reg_xml(&twice, "FLMP Link").unwrap();
        assert!(!cleaned.contains(r#"<Key Name="FLMP Link">"#));
        assert!(cleaned.contains(r#"<Key Name="MPK mini 3">"#));
    }

    #[test]
    fn macos_reg_xml_patch_updates_all_fl_versions_including_fl26() {
        let multi = r#"<XMLReg>
  <Key Name="Key1">
    <Key Name="HKEY_CURRENT_USER">
      <Key Name="Software">
        <Key Name="Image-Line">
          <Key Name="FL Studio 24">
            <Key Name="Devices">
              <Key Name="MIDI input">
                <Key Name="MPK mini 3">
                  <Value Name="Port" Type="2">254</Value>
                </Key>
              </Key>
              <Key Name="MIDI output">
                <Key Name="MPK mini 3">
                  <Value Name="Port" Type="2">254</Value>
                </Key>
              </Key>
            </Key>
          </Key>
          <Key Name="FL Studio 21"/>
          <Key Name="FL Studio 26">
            <Key Name="Devices">
              <Key Name="MIDI input">
                <Key Name="MPK mini 3">
                  <Value Name="Port" Type="2">-1</Value>
                </Key>
              </Key>
              <Key Name="MIDI output">
                <Key Name="MPK mini 3">
                  <Value Name="Port" Type="2">-1</Value>
                </Key>
              </Key>
            </Key>
          </Key>
        </Key>
      </Key>
    </Key>
  </Key>
</XMLReg>"#;

        let port = choose_unused_port_from_reg_xml(multi, "FLMP Link");
        assert_eq!(port, 253); // 254 is taken in FL Studio 24
        let patched = patch_macos_reg_xml(multi, "FLMP Link", "FLMP", port).unwrap();
        // Both FL Studio 24 and FL Studio 26 get 1 input + 1 output = 4 total keys.
        assert_eq!(patched.matches(r#"<Key Name="FLMP Link">"#).count(), 4);
        let fl26_tail = &patched[patched.find(r#"<Key Name="FL Studio 26">"#).unwrap()..];
        assert_eq!(fl26_tail.matches(r#"<Key Name="FLMP Link">"#).count(), 2);
        assert!(fl26_tail.contains(r#"<Value Name="Port" Type="2">253</Value>"#));
    }

    #[test]
    fn fl_version_sorting_prefers_newest_release_across_mac_and_win_layouts() {
        let mac_25 = PathBuf::from("/Applications").join("FL Studio 2025.app");
        let mac_26 = PathBuf::from("/Applications").join("FL Studio 2026.app");
        let win_24 = PathBuf::from("Program Files")
            .join("Image-Line")
            .join("FL Studio 2024")
            .join("FL64.exe");
        let win_26 = PathBuf::from("Program Files")
            .join("Image-Line")
            .join("FL Studio 2026")
            .join("FL64.exe");
        let plain = PathBuf::from("/Applications").join("FL Studio.app");

        assert_eq!(fl_display_name(&mac_26), "FL Studio 2026");
        assert_eq!(fl_display_name(&win_26), "FL Studio 2026");
        assert_eq!(fl_path_version_score(&mac_26), 2026);
        assert_eq!(fl_path_version_score(&mac_25), 2025);
        assert_eq!(fl_path_version_score(&win_24), 2024);
        assert_eq!(fl_path_version_score(&plain), 0);

        let mut list = vec![plain.clone(), mac_25.clone(), mac_26.clone()];
        sort_and_dedup_fl_paths(&mut list);
        assert_eq!(list, vec![mac_26, mac_25, plain]);
    }

    #[test]
    fn macos_reg_xml_patch_handles_non_ascii_utf8_without_panicking() {
        let xml = r#"<XMLReg>
  <Key Name="Software">
    <Key Name="Image-Line">
      <Key Name="FL Studio 26">
        <Key Name="Devices">
          <Key Name="MIDI input">
            <Key Name="José Übung">
              <Value Name="Port" Type="2">10</Value>
            </Key>
          </Key>
          <Key Name="MIDI output">
          </Key>
        </Key>
      </Key>
    </Key>
  </Key>
</XMLReg>"#;
        let patched = patch_macos_reg_xml(xml, "FLMP Link", "FLMP", 254).unwrap();
        assert!(patched.contains(r#"<Key Name="José Übung">"#));
        assert_eq!(patched.matches(r#"<Key Name="FLMP Link">"#).count(), 2);
    }

    #[test]
    fn parses_host_default_template_and_expands_fl_macros_safely() {
        let xml = r#"<XMLReg>
  <Key Name="FL Studio 21">
    <Value Name="Template" Type="2">%FLStudioFactoryData%/Data/Templates/Minimal/Empty/Empty.flp</Value>
  </Key>
  <Key Name="FL Studio 26">
    <Value Name="Template" Type="2">%FLStudioUserData%/Projects/Templates/Default.4/Default.4.flp</Value>
  </Key>
</XMLReg>"#;
        let raw = parse_macos_reg_xml_template(xml).expect("template value");
        assert!(raw.ends_with("Default.4.flp"));

        let factory = Path::new("/FL/Factory");
        let user_data = Path::new("/Users/test/FLData");
        let resolved =
            resolve_fl_template_macro_path(&raw, factory, Some(user_data)).expect("resolved");
        assert_eq!(
            resolved,
            PathBuf::from("/Users/test/FLData/Projects/Templates/Default.4/Default.4.flp")
        );

        let factory_res = resolve_fl_template_macro_path(
            r"%FLStudioFactoryData%\Data\Templates\Empty\Empty.flp",
            factory,
            Some(user_data),
        )
        .expect("factory resolved");
        assert_eq!(
            factory_res,
            PathBuf::from("/FL/Factory/Data/Templates/Empty/Empty.flp")
        );

        assert!(
            resolve_fl_template_macro_path(r"\\evil\share\bad.flp", factory, Some(user_data))
                .is_none()
        );
        assert!(
            resolve_fl_template_macro_path(
                "%FLStudioUserData%/../escape.flp",
                factory,
                Some(user_data)
            )
            .is_none()
        );
    }

    #[test]
    fn scripts_are_stale_until_both_piano_roll_script_copies_exist() {
        let tmp = std::env::temp_dir().join(format!("flmp_script_copies_{}", std::process::id()));
        let hw_dir = tmp.join("Hardware").join(SCRIPT_FOLDER_NAME);
        let pr_dir = piano_roll_scripts_dir(&tmp);
        std::fs::create_dir_all(&hw_dir).unwrap();
        std::fs::create_dir_all(&pr_dir).unwrap();
        std::fs::write(
            hw_dir.join("device_FLMP.py"),
            render_controller_script(DEFAULT_FL_PORT),
        )
        .unwrap();
        std::fs::write(
            pr_dir.join("(FLMP notes).pyscript"),
            PIANOROLL_SCRIPT_SOURCE,
        )
        .unwrap();

        let with_one_copy = are_scripts_up_to_date(Some(&tmp), DEFAULT_FL_PORT);
        std::fs::write(
            pr_dir.join("(FLMP notes) 2.pyscript"),
            PIANOROLL_SCRIPT_SOURCE,
        )
        .unwrap();
        let with_both_copies = are_scripts_up_to_date(Some(&tmp), DEFAULT_FL_PORT);
        let _ = std::fs::remove_dir_all(&tmp);

        assert!(!with_one_copy);
        assert!(with_both_copies);
    }

    #[test]
    fn move_to_trash_refuses_anything_but_a_file_with_a_full_path() {
        let dir = std::env::temp_dir().join(format!("flmp_trash_guard_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        assert!(move_to_trash(&dir).is_err());
        assert!(move_to_trash(&dir.join("missing.flp")).is_err());
        assert!(move_to_trash(Path::new("relative.flp")).is_err());
        assert!(dir.is_dir());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Leaves its file in the real Trash or Recycle Bin, so it runs on CI machines only.
    #[test]
    #[cfg(any(windows, target_os = "macos"))]
    fn move_to_trash_takes_a_file_off_the_disk() {
        if std::env::var_os("CI").is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("flmp_trash_real_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let doomed = dir.join("flmp_trash_test.flp");
        let bystander = dir.join("bystander.flp");
        std::fs::write(&doomed, b"FLhd").unwrap();
        std::fs::write(&bystander, b"FLhd").unwrap();

        let moved = move_to_trash(&doomed);
        let (doomed_left, bystander_left) = (doomed.exists(), bystander.exists());
        let _ = std::fs::remove_dir_all(&dir);

        assert!(moved.is_ok(), "{moved:?}");
        assert!(!doomed_left);
        assert!(bystander_left);
    }
}
