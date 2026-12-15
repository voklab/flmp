fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=FLMP_MIDI2_SDK_DIR");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        windows_build();
    }
}

fn windows_build() {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    const MIDI2_VERSION: &str = "0.99.107-preview.15";
    const MIDI2_NUPKG_URL: &str = "https://github.com/microsoft/MIDI/releases/download/inbox-preview-15/Windows.Devices.Midi2.0.99.107-preview.15.nupkg";
    const MIDI2_NUPKG_SHA256: &str =
        "267a321f3d07ab4c6702684c674cf001f4198a91cc73d5d061dd03f160ff5c3f";

    const REL_WINMD: &str = "ref/native/Windows.Devices.Midi2.winmd";
    const SHA256_WINMD: &str = "a2475ee2bf79d8892f9b8a8f3485f873325548c88e31154538e6e217e330339c";

    const REL_DLL: &str = "runtimes/win-x64/native/Windows.Devices.Midi2.dll";
    const SHA256_DLL: &str = "3fffebb5809c2621c27d21acea5f778e5a691850189d8750ad5cfbe218a24d94";

    const REL_PRI: &str = "runtimes/win-x64/native/Windows.Devices.Midi2.pri";
    const SHA256_PRI: &str = "d04a030d84c77c6be8c0f2018a6d70fcd142ab5c940644b74223523f975da9fa";

    const REQUIRED_FILES: &[(&str, &str)] = &[
        (REL_WINMD, SHA256_WINMD),
        (REL_DLL, SHA256_DLL),
        (REL_PRI, SHA256_PRI),
    ];

    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        "internal SHA-256 self-test failed"
    );

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    // Walk up until we find the `build` directory; its parent is `target/<profile>`
    // and its grandparent is `target/` (shared across debug/release profiles).
    let profile_dir = out_dir
        .ancestors()
        .find(|p| p.file_name().is_some_and(|n| n == "build"))
        .and_then(|p| p.parent())
        .map(Path::to_path_buf)
        .expect("could not locate Cargo profile target directory");
    let target_root = profile_dir
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| profile_dir.clone());

    let (sdk_root, allow_download) = match std::env::var_os("FLMP_MIDI2_SDK_DIR") {
        Some(custom) => (PathBuf::from(custom), false),
        None => (
            target_root.join("midi2-sdk-cache").join(MIDI2_VERSION),
            true,
        ),
    };

    if !verify_all_files(&sdk_root, REQUIRED_FILES) {
        if !allow_download {
            panic!(
                "FLMP_MIDI2_SDK_DIR ({}) is missing required Windows.Devices.Midi2 {MIDI2_VERSION} files or failed SHA-256 verification",
                sdk_root.display()
            );
        }
        fetch_and_extract_verified_sdk(
            &sdk_root,
            MIDI2_NUPKG_URL,
            MIDI2_NUPKG_SHA256,
            REQUIRED_FILES,
        );
    }

    let winmd = sdk_root.join(REL_WINMD);
    windows_bindgen::builder()
        .input(winmd.to_str().expect("utf-8 winmd path"))
        .input_default()
        .filter("Windows.Devices.Midi2.Transports.Loopback")
        .filter("RoInitialize")
        .write();

    // Copy SHA-256-verified runtime DLL + PRI into `OUT_DIR` (preserved by CI build caches) and
    // next to compiled binaries/tests so `cargo run`, `cargo test`, and `build_windows.ps1` work cleanly.
    for dest in [
        out_dir.clone(),
        profile_dir.clone(),
        profile_dir.join("deps"),
    ] {
        std::fs::create_dir_all(&dest).expect("create target runtime directory");
        for (rel, expected_sha) in [(REL_DLL, SHA256_DLL), (REL_PRI, SHA256_PRI)] {
            let file_name = Path::new(rel).file_name().expect("file name");
            let src = sdk_root.join(rel);
            let dst = dest.join(file_name);
            if !file_matches_sha256(&dst, expected_sha) {
                std::fs::copy(&src, &dst).unwrap_or_else(|e| {
                    panic!("failed to copy {} -> {}: {e}", src.display(), dst.display())
                });
            }
        }
    }

    fn system32_exe(name: &str) -> PathBuf {
        std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("WINDIR"))
            .map(|root| PathBuf::from(root).join("System32").join(name))
            .filter(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from(name))
    }

    fn verify_all_files(root: &Path, required: &[(&str, &str)]) -> bool {
        required
            .iter()
            .all(|(rel, expected)| file_matches_sha256(&root.join(rel), expected))
    }

    fn file_matches_sha256(path: &Path, expected_hex: &str) -> bool {
        std::fs::read(path)
            .ok()
            .is_some_and(|bytes| sha256_hex(&bytes) == expected_hex)
    }

    fn fetch_and_extract_verified_sdk(
        sdk_root: &Path,
        url: &str,
        expected_nupkg_sha: &str,
        required: &[(&str, &str)],
    ) {
        std::fs::create_dir_all(sdk_root).expect("create midi2-sdk-cache directory");
        let nupkg_path = sdk_root.join(format!(
            "Windows.Devices.Midi2.download.{}.nupkg",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&nupkg_path);

        let curl = if cfg!(windows) {
            system32_exe("curl.exe")
        } else {
            PathBuf::from("/usr/bin/curl")
        };
        let status = Command::new(&curl)
            .args([
                "-q",
                "--proto",
                "=https",
                "--tlsv1.2",
                "-fsSL",
                "--retry",
                "3",
                "--max-time",
                "120",
                "-o",
            ])
            .arg(&nupkg_path)
            .arg(url)
            .status()
            .unwrap_or_else(|e| panic!("failed to invoke {}: {e}", curl.display()));

        if !status.success() {
            let _ = std::fs::remove_file(&nupkg_path);
            panic!("failed to download Windows.Devices.Midi2 SDK from {url} (status: {status})");
        }

        let nupkg_bytes = std::fs::read(&nupkg_path).expect("read downloaded nupkg");
        let actual_nupkg_sha = sha256_hex(&nupkg_bytes);
        if actual_nupkg_sha != expected_nupkg_sha {
            let _ = std::fs::remove_file(&nupkg_path);
            panic!(
                "SHA-256 mismatch on downloaded Windows.Devices.Midi2 SDK archive!\n  expected: {expected_nupkg_sha}\n  actual:   {actual_nupkg_sha}"
            );
        }
        drop(nupkg_bytes);

        let unpack_ok = if cfg!(windows) {
            let ps = system32_exe(r"WindowsPowerShell\v1.0\powershell.exe");
            let extract_script = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::OpenRead($env:FLMP_NUPKG_PATH)
try {
    foreach ($rel in @('ref/native/Windows.Devices.Midi2.winmd', 'runtimes/win-x64/native/Windows.Devices.Midi2.dll', 'runtimes/win-x64/native/Windows.Devices.Midi2.pri')) {
        $entry = $zip.GetEntry($rel)
        if ($null -eq $entry) { throw "Missing entry $rel in nupkg" }
        $dst = Join-Path $env:FLMP_SDK_OUT ($rel -replace '/', '\')
        $parent = Split-Path -Parent $dst
        New-Item -ItemType Directory -Force -Path $parent | Out-Null
        [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $dst, $true)
    }
} finally {
    $zip.Dispose()
}
"#;
            Command::new(&ps)
                .args(["-NoProfile", "-NonInteractive", "-Command", extract_script])
                .env("FLMP_NUPKG_PATH", &nupkg_path)
                .env("FLMP_SDK_OUT", sdk_root)
                .status()
                .unwrap_or_else(|e| panic!("failed to invoke PowerShell to unpack SDK: {e}"))
                .success()
        } else {
            let py_extract = r#"
import os, pathlib, zipfile
zf = zipfile.ZipFile(os.environ["FLMP_NUPKG_PATH"])
out = pathlib.Path(os.environ["FLMP_SDK_OUT"])
for rel in ("ref/native/Windows.Devices.Midi2.winmd", "runtimes/win-x64/native/Windows.Devices.Midi2.dll", "runtimes/win-x64/native/Windows.Devices.Midi2.pri"):
    dst = out / rel
    dst.parent.mkdir(parents=True, exist_ok=True)
    dst.write_bytes(zf.read(rel))
"#;
            Command::new("python3")
                .args(["-c", py_extract])
                .env("FLMP_NUPKG_PATH", &nupkg_path)
                .env("FLMP_SDK_OUT", sdk_root)
                .status()
                .unwrap_or_else(|e| panic!("failed to invoke python3 to unpack SDK: {e}"))
                .success()
        };
        let _ = std::fs::remove_file(&nupkg_path);

        if !unpack_ok {
            panic!("failed to extract Windows.Devices.Midi2 SDK archive");
        }

        for (rel, expected_sha) in required {
            let p = sdk_root.join(rel);
            let bytes = std::fs::read(&p)
                .unwrap_or_else(|e| panic!("missing extracted SDK file {}: {e}", p.display()));
            let actual = sha256_hex(&bytes);
            if actual != *expected_sha {
                let _ = std::fs::remove_file(&p);
                panic!(
                    "SHA-256 mismatch on extracted SDK file {rel}!\n  expected: {expected_sha}\n  actual:   {actual}"
                );
            }
        }
    }

    /// Minimal, zero-dependency FIPS 180-4 SHA-256 implementation for cryptographic build-time pinning.
    fn sha256_hex(data: &[u8]) -> String {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
            0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
            0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
            0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
            0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
            0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
            0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
            0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
            0xc67178f2,
        ];
        let mut h: [u32; 8] = [
            0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
            0x5be0cd19,
        ];

        let bit_len = (data.len() as u64) * 8;
        let mut padded = Vec::with_capacity(data.len() + 72);
        padded.extend_from_slice(data);
        padded.push(0x80);
        while (padded.len() % 64) != 56 {
            padded.push(0x00);
        }
        padded.extend_from_slice(&bit_len.to_be_bytes());

        for chunk in padded.as_chunks::<64>().0 {
            let mut w = [0u32; 64];
            for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
                w[i] = u32::from_be_bytes(*word);
            }
            for i in 16..64 {
                let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
                let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
                w[i] = w[i - 16]
                    .wrapping_add(s0)
                    .wrapping_add(w[i - 7])
                    .wrapping_add(s1);
            }
            let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
            for i in 0..64 {
                let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
                let ch = (e & f) ^ ((!e) & g);
                let temp1 = hh
                    .wrapping_add(s1)
                    .wrapping_add(ch)
                    .wrapping_add(K[i])
                    .wrapping_add(w[i]);
                let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
                let maj = (a & b) ^ (a & c) ^ (b & c);
                let temp2 = s0.wrapping_add(maj);

                hh = g;
                g = f;
                f = e;
                e = d.wrapping_add(temp1);
                d = c;
                c = b;
                b = a;
                a = temp1.wrapping_add(temp2);
            }
            for (dst, add) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
                *dst = dst.wrapping_add(add);
            }
        }

        let mut out = String::with_capacity(64);
        for word in h {
            use std::fmt::Write;
            let _ = write!(&mut out, "{word:08x}");
        }
        out
    }
}
