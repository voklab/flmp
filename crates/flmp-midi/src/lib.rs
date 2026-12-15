//! Local FL Studio 2026 MIDI SysEx bridge, Windows 11 zero-touch loopback provisioning,
//! macOS CoreMIDI virtual port support, and FL script installation.

pub mod bridge;
pub mod loopback;
pub mod notes;
pub mod setup;

use thiserror::Error;

pub const DEFAULT_DAEMON_PORT: &str = "FLMP Daemon";
pub const DEFAULT_FL_PORT: &str = "FLMP Link";
pub const SCRIPT_FOLDER_NAME: &str = "FLMP";

#[derive(Debug, Error)]
pub enum MidiBridgeError {
    #[error(
        "Windows MIDI Services loopback transport is not available (requires Windows 11 25H2+ with MIDI Services enabled)"
    )]
    TransportUnavailable,
    #[error("loopback error: {0}")]
    Loopback(String),
    #[error("MIDI port {0:?} not found")]
    PortNotFound(String),
    #[error("MIDI I/O error: {0}")]
    Midi(String),
    #[error("FL Studio setup error: {0}")]
    Setup(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
