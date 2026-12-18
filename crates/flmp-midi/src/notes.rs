//! Tier-2 Piano Roll note exchange via FL Studio's `(FLMP notes).pyscript`.
//!
//! Because FL Studio's piano roll script sandbox only permits file access inside its own
//! `Piano roll scripts` folder, note payloads travel via `flmp_request.json` and
//! `flmp_reply.json` triggered by the controller script's menu state machine.

use crate::MidiBridgeError;
use crate::bridge::{BridgeCommand, BridgeHandle};
use flmp_protocol::{NoteBatch, NoteItem};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

static NEXT_NOTE_REQ_ID: AtomicU32 = AtomicU32::new(1);

/// Number of `Down` presses in FL Studio's Piano Roll Tools -> Scripts menu. It selects the
/// first `(FLMP notes)` copy once a script has run since FL Studio started, and the second
/// copy before that.
pub const DEFAULT_SCRIPT_MENU_DOWNS: u8 = 2;

#[derive(Debug, Serialize)]
struct NoteScriptRequest {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_ppq: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<Vec<serde_json::Value>>,
}

#[derive(Debug, Deserialize)]
pub struct NoteScriptReply {
    pub id: String,
    pub ppq: u16,
    pub count: usize,
    pub applied_ms: f64,
    pub total_ms: f64,
    pub notes: Vec<Vec<serde_json::Value>>,
}

#[derive(Debug, Deserialize)]
struct NoteScriptErrorReply {
    id: String,
    error: String,
}

pub fn note_to_row(n: &NoteItem) -> serde_json::Value {
    serde_json::json!([
        n.number, n.time, n.length, n.group, n.pan, n.velocity, n.release, n.color, n.fcut, n.fres,
        n.pitchofs, n.slide, n.porta, n.muted, n.selected, n.repeats,
    ])
}

fn val_as_bool(v: &serde_json::Value) -> Option<bool> {
    v.as_bool().or_else(|| v.as_i64().map(|n| n != 0))
}

pub fn row_to_note(row: &[serde_json::Value]) -> Option<NoteItem> {
    if row.len() < 16 {
        return None;
    }
    let note = NoteItem {
        number: row[0].as_i64()? as i32,
        time: row[1].as_i64()? as i32,
        length: row[2].as_i64()? as i32,
        group: row[3].as_i64()? as i32,
        pan: row[4].as_f64()? as f32,
        velocity: row[5].as_f64()? as f32,
        release: row[6].as_f64()? as f32,
        color: row[7].as_i64()? as i32,
        fcut: row[8].as_f64()? as f32,
        fres: row[9].as_f64()? as f32,
        pitchofs: row[10].as_f64()? as f32,
        slide: val_as_bool(&row[11])?,
        porta: val_as_bool(&row[12])?,
        muted: val_as_bool(&row[13])?,
        selected: val_as_bool(&row[14])?,
        repeats: row[15].as_i64()? as i32,
    };
    note.is_valid().then_some(note)
}

/// Write `flmp_request.json` inside FL Studio's `Piano roll scripts` folder before sending
/// `BridgeCommand::TriggerNoteSync`.
pub fn write_note_request(
    piano_roll_scripts_dir: &Path,
    request_id: u32,
    replacement: Option<&[NoteItem]>,
    source_ppq: Option<u16>,
) -> Result<(), MidiBridgeError> {
    if let Some(items) = replacement
        && (items.len() > flmp_protocol::MAX_NOTES_PER_BATCH
            || !items.iter().all(NoteItem::is_valid))
    {
        return Err(MidiBridgeError::Setup(
            "rejected invalid or non-finite Piano Roll note batch".into(),
        ));
    }
    let _ = std::fs::remove_file(piano_roll_scripts_dir.join("flmp_reply.json"));
    let req = NoteScriptRequest {
        id: request_id.to_string(),
        source_ppq: source_ppq.filter(|&p| p > 0),
        notes: replacement.map(|items| items.iter().map(note_to_row).collect()),
    };
    let json = serde_json::to_string(&req).map_err(|e| MidiBridgeError::Setup(e.to_string()))?;
    std::fs::write(piano_roll_scripts_dir.join("flmp_request.json"), json)?;
    Ok(())
}

/// Read `flmp_reply.json` if it matches `request_id`.
pub fn read_note_reply(
    piano_roll_scripts_dir: &Path,
    request_id: u32,
    pattern: u16,
    channel: u16,
) -> Result<Option<NoteBatch>, MidiBridgeError> {
    let path = piano_roll_scripts_dir.join("flmp_reply.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(None);
    };
    let req_str = request_id.to_string();
    if let Ok(err_reply) = serde_json::from_str::<NoteScriptErrorReply>(&text)
        && err_reply.id == req_str
    {
        return Err(MidiBridgeError::Setup(format!(
            "piano roll script error: {}",
            err_reply.error
        )));
    }
    let Ok(reply) = serde_json::from_str::<NoteScriptReply>(&text) else {
        return Ok(None);
    };
    if reply.id != req_str {
        return Ok(None);
    }
    let mut notes = Vec::with_capacity(reply.notes.len());
    for row in &reply.notes {
        let Some(note) = row_to_note(row) else {
            return Err(MidiBridgeError::Setup(
                "rejected malformed Piano Roll note row in script reply".into(),
            ));
        };
        notes.push(note);
    }
    Ok(Some(NoteBatch {
        pattern,
        channel,
        ppq: reply.ppq,
        notes,
    }))
}

/// Trigger `(FLMP notes).pyscript` inside FL Studio via the live MIDI controller bridge and
/// wait up to `timeout` for the reply.
///
/// Returns `Ok(None)` if FL Studio is currently unfocused (the menu trigger aborts safely
/// without sending stray keys) so the caller can mark `(pattern, channel)` as pending.
pub async fn run_note_sync_roundtrip(
    bridge: &BridgeHandle,
    piano_roll_scripts_dir: &Path,
    pattern: u16,
    channel: u16,
    replacement: Option<&[NoteItem]>,
    timeout: Duration,
) -> Result<Option<NoteBatch>, MidiBridgeError> {
    run_note_sync_with_sender(
        &bridge.cmd_tx,
        piano_roll_scripts_dir,
        pattern,
        channel,
        replacement,
        None,
        timeout,
    )
    .await
}

/// Owned-sender variant of [`run_note_sync_roundtrip`] so background tasks can run Piano Roll
/// roundtrips without blocking the main real-time session event loop.
pub async fn run_note_sync_with_sender(
    cmd_tx: &tokio::sync::mpsc::UnboundedSender<BridgeCommand>,
    piano_roll_scripts_dir: &Path,
    pattern: u16,
    channel: u16,
    replacement: Option<&[NoteItem]>,
    source_ppq: Option<u16>,
    timeout: Duration,
) -> Result<Option<NoteBatch>, MidiBridgeError> {
    let request_id = NEXT_NOTE_REQ_ID.fetch_add(1, Ordering::Relaxed);
    write_note_request(piano_roll_scripts_dir, request_id, replacement, source_ppq)?;
    let _ = cmd_tx.send(BridgeCommand::TriggerNoteSync {
        request_id,
        pattern,
        channel,
        downs: DEFAULT_SCRIPT_MENU_DOWNS,
    });

    let deadline = Instant::now() + timeout;
    let poll_res: Result<Option<NoteBatch>, MidiBridgeError> = async {
        while Instant::now() < deadline {
            if let Some(batch) =
                read_note_reply(piano_roll_scripts_dir, request_id, pattern, channel)?
            {
                return Ok(Some(batch));
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        Ok(None)
    }
    .await;

    // Unconditionally clean up request & reply files (even on early error, unfocused abort, or timeout)
    // so a later manual "Run last script" click inside FL Studio can never replay stale notes.
    let _ = std::fs::remove_file(piano_roll_scripts_dir.join("flmp_request.json"));
    let _ = std::fs::remove_file(piano_roll_scripts_dir.join("flmp_reply.json"));

    let found = poll_res?;
    if found.is_some() {
        // Allow FL Studio's popup menu teardown to settle before any back-to-back trigger.
        tokio::time::sleep(Duration::from_millis(45)).await;
    }
    Ok(found)
}
