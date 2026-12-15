//! Embeds the FLMP (FlowLink MultiPlayer) `.ico` application icon into `flmp.exe` on Windows
//! when the Windows SDK resource compiler (`rc.exe`) is available, with zero external crates.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=../../packaging/windows/flmp.ico");
    println!("cargo:rerun-if-changed=../../packaging/windows/flmp.rc");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let win_dir = manifest_dir
        .join("..")
        .join("..")
        .join("packaging")
        .join("windows");
    let rc_file = win_dir.join("flmp.rc");
    let ico_file = win_dir.join("flmp.ico");
    if !rc_file.is_file() || !ico_file.is_file() {
        return;
    }

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let res_out = out_dir.join("flmp.res");

    if let Some(rc_bin) = find_windows_rc() {
        let ok = Command::new(rc_bin)
            .current_dir(&win_dir)
            .arg("/nologo")
            .arg("/fo")
            .arg(&res_out)
            .arg("flmp.rc")
            .status()
            .is_ok_and(|s| s.success());
        if ok && res_out.is_file() {
            println!("cargo:rustc-link-arg-bin=flmp={}", res_out.display());
        }
    }
}

fn find_windows_rc() -> Option<PathBuf> {
    if Command::new("rc.exe").arg("/?").output().is_ok() {
        return Some(PathBuf::from("rc.exe"));
    }
    let kits_root = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = std::fs::read_dir(kits_root) {
        let mut versions: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        versions.sort();
        for ver_dir in versions.into_iter().rev() {
            let candidate = ver_dir.join("x64").join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}
