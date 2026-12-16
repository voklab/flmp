//! Lightweight rotating flight-recorder logs for diagnosing real-world Mac <-> Windows sessions.
//!
//! Writes timestamped `tracing` events and session timeline entries to
//! `<flmp_data_root>/logs/flmp-<unix_secs>-p<pid>.log`, keeping at most 12 files
//! and capping each file at 2 MiB so logs never grow unbounded or touch audio/UI latency.

use crate::prefs::ensure_private_dir;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tracing_subscriber::fmt::MakeWriter;

const MAX_LOG_FILES: usize = 12;
const MAX_LOG_FILE_BYTES: u64 = 2 * 1024 * 1024;

pub fn logs_dir() -> PathBuf {
    crate::session::flmp_data_root().join("logs")
}

struct FileSink {
    file: File,
    bytes_written: u64,
    capped: bool,
}

impl FileSink {
    fn write_bytes(&mut self, buf: &[u8]) {
        if self.capped {
            return;
        }
        let next = self.bytes_written.saturating_add(buf.len() as u64);
        if next > MAX_LOG_FILE_BYTES {
            let _ = self
                .file
                .write_all(b"\n[flmp-log] file size cap (2 MiB) reached; further lines omitted\n");
            let _ = self.file.flush();
            self.capped = true;
            return;
        }
        if self.file.write_all(buf).is_ok() {
            self.bytes_written = next;
        }
    }
}

#[derive(Clone)]
struct TeeMakeWriter {
    sink: Option<Arc<Mutex<FileSink>>>,
}

struct TeeWriter {
    sink: Option<Arc<Mutex<FileSink>>>,
}

impl<'a> MakeWriter<'a> for TeeMakeWriter {
    type Writer = TeeWriter;

    fn make_writer(&'a self) -> Self::Writer {
        TeeWriter {
            sink: self.sink.clone(),
        }
    }
}

impl Write for TeeWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // Best-effort stderr mirror (harmless no-op under GUI subsystem with no console).
        let _ = io::stderr().write_all(buf);
        if let Some(sink) = &self.sink
            && let Ok(mut guard) = sink.lock()
        {
            guard.write_bytes(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let _ = io::stderr().flush();
        if let Some(sink) = &self.sink
            && let Ok(mut guard) = sink.lock()
        {
            let _ = guard.file.flush();
        }
        Ok(())
    }
}

/// Remove the oldest `flmp-*.log` files in `dir` so at most `keep` remain.
fn prune_old_logs(dir: &Path, keep: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let name = path.file_name()?.to_str()?;
            if !name.starts_with("flmp-") || !name.ends_with(".log") {
                return None;
            }
            let mtime = e.metadata().ok()?.modified().unwrap_or(UNIX_EPOCH);
            Some((mtime, path))
        })
        .collect();
    if files.len() <= keep {
        return;
    }
    files.sort_by_key(|(t, _)| *t);
    let to_remove = files.len().saturating_sub(keep);
    for (_, path) in files.into_iter().take(to_remove) {
        let _ = fs::remove_file(path);
    }
}

fn open_session_log_in(dir: &Path) -> Option<(PathBuf, Arc<Mutex<FileSink>>)> {
    ensure_private_dir(dir).ok()?;
    prune_old_logs(dir, MAX_LOG_FILES.saturating_sub(1));
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let pid = std::process::id();
    let path = dir.join(format!("flmp-{ts}-p{pid}.log"));
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()?;
    let header = format!(
        "=== FLMP v{} | os={} arch={} | pid={} | unix={} ===\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        pid,
        ts
    );
    let _ = file.write_all(header.as_bytes());
    let _ = file.flush();
    let sink = Arc::new(Mutex::new(FileSink {
        file,
        bytes_written: header.len() as u64,
        capped: false,
    }));
    Some((path, sink))
}

/// Initialize global `tracing` logging writing both to stderr and a rotating file in `logs_dir()`.
pub fn init_logging() -> Option<PathBuf> {
    let dir = logs_dir();
    let (path, sink) = match open_session_log_in(&dir) {
        Some((p, s)) => (Some(p), Some(s)),
        None => (None, None),
    };
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        tracing_subscriber::EnvFilter::new(
            "flmp=info,flmp_net=info,flmp_midi=info,flmp_assets=info,flmp_protocol=info",
        )
    });
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_target(true)
        .with_writer(TeeMakeWriter { sink })
        .try_init();
    if let Some(p) = &path {
        tracing::info!(log_file = %p.display(), "FLMP session log initialized");
    }
    path
}

/// Open the FLMP logs directory in Finder (macOS), Explorer (Windows), or the default file manager.
pub fn open_logs_folder() {
    let dir = logs_dir();
    let _ = ensure_private_dir(&dir);
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(&dir).spawn();
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("explorer")
            .arg(&dir)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = std::process::Command::new("xdg-open").arg(&dir).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_keeps_newest_logs_and_ignores_other_files() {
        let tmp = std::env::temp_dir().join(format!("flmp_log_prune_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        fs::write(tmp.join("notes.txt"), b"keep me").unwrap();
        for i in 0..6 {
            let p = tmp.join(format!("flmp-10000{i}-p1.log"));
            fs::write(&p, format!("log {i}")).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(12));
        }
        prune_old_logs(&tmp, 3);
        let mut remaining: Vec<String> = fs::read_dir(&tmp)
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        remaining.sort();
        assert_eq!(remaining.len(), 4);
        assert!(remaining.contains(&"notes.txt".to_string()));
        assert!(remaining.contains(&"flmp-100005-p1.log".to_string()));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn open_session_log_writes_header_and_respects_size_cap() {
        let tmp = std::env::temp_dir().join(format!("flmp_log_cap_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let (path, sink) = open_session_log_in(&tmp).expect("open log");
        {
            let mut g = sink.lock().unwrap();
            g.write_bytes(b"hello session\n");
            let big = vec![b'x'; (MAX_LOG_FILE_BYTES as usize) + 16];
            g.write_bytes(&big);
            assert!(g.capped);
        }
        let body = fs::read_to_string(&path).unwrap();
        assert!(body.contains("=== FLMP v"));
        assert!(body.contains("hello session"));
        assert!(body.contains("file size cap"));
        let _ = fs::remove_dir_all(&tmp);
    }
}
