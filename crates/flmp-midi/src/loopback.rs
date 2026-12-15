//! Zero-touch virtual MIDI loopback provisioning.
//!
//! - Windows 11 (25H2+): creates an unelevated transient bidirectional loopback pair via
//!   Microsoft Windows MIDI Services (`Windows.Devices.Midi2.Transports.Loopback`).
//! - macOS / Linux: uses native CoreMIDI / ALSA virtual ports via `midir::os::unix`.

use crate::MidiBridgeError;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoopbackInfo {
    pub daemon_port: String,
    pub fl_port: String,
    pub association_id: Option<String>,
    pub created_now: bool,
}

#[derive(Debug, Clone)]
pub struct LoopbackStatus {
    pub transport_available: bool,
    pub daemon_port_exists: bool,
    pub fl_port_exists: bool,
    pub saved_association_id: Option<String>,
}

fn state_file_path() -> PathBuf {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    #[cfg(not(windows))]
    let base = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".local").join("share"))
        .unwrap_or_else(std::env::temp_dir);
    base.join("flmp").join("loopback.json")
}

#[cfg(windows)]
fn load_saved_info() -> Option<LoopbackInfo> {
    let text = std::fs::read_to_string(state_file_path()).ok()?;
    serde_json::from_str(&text).ok()
}

#[cfg(windows)]
fn save_info(info: &LoopbackInfo) {
    let path = state_file_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(info) {
        let _ = std::fs::write(path, json);
    }
}

fn clear_saved_info() {
    let _ = std::fs::remove_file(state_file_path());
}

#[cfg(windows)]
mod win {
    use super::*;

    #[allow(
        non_snake_case,
        non_camel_case_types,
        non_upper_case_globals,
        dead_code,
        clippy::all
    )]
    mod bindings {
        include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
    }

    use bindings::{
        MidiLoopbackCreationConfig, MidiLoopbackEndpointDefinition, MidiLoopbackManager,
        MidiLoopbackRemovalConfig, RoInitialize,
    };
    use windows_core::GUID;

    const RO_INIT_MULTITHREADED: i32 = 1;
    const RPC_E_CHANGED_MODE: i32 = 0x80010106u32 as i32;
    const DESCRIPTION: &str = "FLMP bridge virtual MIDI port";

    fn ensure_winrt_init() -> Result<(), MidiBridgeError> {
        // Verify app-local Windows.Devices.Midi2.dll is present next to the executable so we return
        // a clear error instead of a WinRT REGDB_E_CLASSNOTREG panic if packaging is incomplete.
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            let dll = dir.join("Windows.Devices.Midi2.dll");
            if !dll.exists() {
                return Err(MidiBridgeError::Loopback(format!(
                    "missing Windows.Devices.Midi2.dll next to {}",
                    exe.display()
                )));
            }
        }
        let hr = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
        if hr.is_err() && hr.0 != RPC_E_CHANGED_MODE {
            return Err(MidiBridgeError::Loopback(format!(
                "RoInitialize failed: {hr:?}"
            )));
        }
        Ok(())
    }

    fn unique_id(name: &str) -> String {
        name.chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_uppercase()
    }

    pub fn status(daemon_port: &str, fl_port: &str) -> Result<LoopbackStatus, MidiBridgeError> {
        ensure_winrt_init()?;
        let transport_available = MidiLoopbackManager::IsTransportAvailable();
        let daemon_port_exists =
            transport_available && MidiLoopbackManager::DoesLoopbackAExist(&unique_id(daemon_port));
        let fl_port_exists =
            transport_available && MidiLoopbackManager::DoesLoopbackBExist(&unique_id(fl_port));
        let saved_association_id = load_saved_info().and_then(|i| i.association_id);
        Ok(LoopbackStatus {
            transport_available,
            daemon_port_exists,
            fl_port_exists,
            saved_association_id,
        })
    }

    pub fn ensure(daemon_port: &str, fl_port: &str) -> Result<LoopbackInfo, MidiBridgeError> {
        ensure_winrt_init()?;
        if !MidiLoopbackManager::IsTransportAvailable() {
            return Err(MidiBridgeError::TransportUnavailable);
        }
        let daemon_id = unique_id(daemon_port);
        let fl_id = unique_id(fl_port);

        if MidiLoopbackManager::DoesLoopbackAExist(&daemon_id)
            && MidiLoopbackManager::DoesLoopbackBExist(&fl_id)
        {
            let saved_assoc = load_saved_info()
                .filter(|i| i.daemon_port == daemon_port && i.fl_port == fl_port)
                .and_then(|i| i.association_id);
            return Ok(LoopbackInfo {
                daemon_port: daemon_port.to_string(),
                fl_port: fl_port.to_string(),
                association_id: saved_assoc,
                created_now: false,
            });
        }

        let end_a =
            MidiLoopbackEndpointDefinition::CreateInstance3(daemon_port, DESCRIPTION, &daemon_id)
                .map_err(|e| MidiBridgeError::Loopback(format!("endpoint A definition: {e}")))?;
        let end_b =
            MidiLoopbackEndpointDefinition::CreateInstance3(fl_port, DESCRIPTION, &fl_id)
                .map_err(|e| MidiBridgeError::Loopback(format!("endpoint B definition: {e}")))?;
        let config = MidiLoopbackCreationConfig::CreateInstance(&end_a, &end_b)
            .map_err(|e| MidiBridgeError::Loopback(format!("creation config: {e}")))?;
        let response = MidiLoopbackManager::CreateTransientLoopback(&config)
            .ok_or_else(|| MidiBridgeError::Loopback("no creation response".into()))?;

        if !response.Success() {
            return Err(MidiBridgeError::Loopback(format!(
                "CreateTransientLoopback failed (code {}): {}",
                response.ErrorCode().0,
                response.ErrorMessage()
            )));
        }

        let entry = response
            .CreatedLoopbackEntry()
            .ok_or_else(|| MidiBridgeError::Loopback("missing CreatedLoopbackEntry".into()))?;
        let association_id = format!("{:?}", entry.AssociationId());

        let info = LoopbackInfo {
            daemon_port: daemon_port.to_string(),
            fl_port: fl_port.to_string(),
            association_id: Some(association_id),
            created_now: true,
        };
        save_info(&info);
        Ok(info)
    }

    pub fn remove_by_id(association_id: &str) -> Result<(), MidiBridgeError> {
        ensure_winrt_init()?;
        if !MidiLoopbackManager::IsTransportAvailable() {
            return Err(MidiBridgeError::TransportUnavailable);
        }
        let cleaned = association_id.trim().trim_matches(|c| c == '{' || c == '}');
        let guid = GUID::try_from(cleaned).map_err(|e| {
            MidiBridgeError::Loopback(format!("invalid association guid {cleaned:?}: {e}"))
        })?;
        let config = MidiLoopbackRemovalConfig::CreateInstance(guid)
            .map_err(|e| MidiBridgeError::Loopback(format!("removal config: {e}")))?;
        let response = MidiLoopbackManager::RemoveTransientLoopback(&config)
            .ok_or_else(|| MidiBridgeError::Loopback("no removal response".into()))?;
        if !response.Success() {
            return Err(MidiBridgeError::Loopback(format!(
                "RemoveTransientLoopback failed (code {}): {}",
                response.ErrorCode().0,
                response.ErrorMessage()
            )));
        }
        clear_saved_info();
        Ok(())
    }

    pub fn remove_saved() -> Result<bool, MidiBridgeError> {
        let Some(info) = load_saved_info() else {
            return Ok(false);
        };
        let Some(assoc) = info.association_id else {
            clear_saved_info();
            return Ok(false);
        };
        remove_by_id(&assoc)?;
        Ok(true)
    }
}

#[cfg(not(windows))]
mod unix {
    use super::*;

    pub fn status(daemon_port: &str, fl_port: &str) -> Result<LoopbackStatus, MidiBridgeError> {
        // CoreMIDI (macOS) and ALSA (Linux) support in-process virtual ports natively via midir.
        let (daemon_port_exists, fl_port_exists) = if let Ok((ins, outs)) =
            crate::bridge::list_midi_ports()
        {
            let has = |name: &str| ins.iter().any(|p| p == name) || outs.iter().any(|p| p == name);
            (has(daemon_port), has(fl_port))
        } else {
            (false, false)
        };
        Ok(LoopbackStatus {
            transport_available: true,
            daemon_port_exists,
            fl_port_exists,
            saved_association_id: None,
        })
    }

    pub fn ensure(daemon_port: &str, fl_port: &str) -> Result<LoopbackInfo, MidiBridgeError> {
        Ok(LoopbackInfo {
            daemon_port: daemon_port.to_string(),
            fl_port: fl_port.to_string(),
            association_id: None,
            created_now: false,
        })
    }

    pub fn remove_by_id(_association_id: &str) -> Result<(), MidiBridgeError> {
        clear_saved_info();
        Ok(())
    }

    pub fn remove_saved() -> Result<bool, MidiBridgeError> {
        clear_saved_info();
        Ok(false)
    }
}

pub fn loopback_status(
    daemon_port: &str,
    fl_port: &str,
) -> Result<LoopbackStatus, MidiBridgeError> {
    #[cfg(windows)]
    {
        win::status(daemon_port, fl_port)
    }
    #[cfg(not(windows))]
    {
        unix::status(daemon_port, fl_port)
    }
}

pub fn ensure_loopback(daemon_port: &str, fl_port: &str) -> Result<LoopbackInfo, MidiBridgeError> {
    #[cfg(windows)]
    {
        win::ensure(daemon_port, fl_port)
    }
    #[cfg(not(windows))]
    {
        unix::ensure(daemon_port, fl_port)
    }
}

pub fn remove_loopback(association_id: &str) -> Result<(), MidiBridgeError> {
    #[cfg(windows)]
    {
        win::remove_by_id(association_id)
    }
    #[cfg(not(windows))]
    {
        unix::remove_by_id(association_id)
    }
}

pub fn remove_saved_loopback() -> Result<bool, MidiBridgeError> {
    #[cfg(windows)]
    {
        win::remove_saved()
    }
    #[cfg(not(windows))]
    {
        unix::remove_saved()
    }
}
