//! Pure, I/O-free protocol, framing, state synchronization, and conflict resolution core for FLMP.

pub mod journal;
pub mod mock_fl;
pub mod state;
pub mod sysex;
pub mod types;

pub const PROTOCOL_VERSION: u16 = 3;
pub const ALPN: &[u8] = b"flmp/1";

pub use journal::{JournalEntry, JournalError, OpJournal};
pub use mock_fl::MockFl;
pub use state::{HostEngine, Lease, RejectReason, StateMirror, UndoResult};
pub use sysex::{
    FL_SYSEX_MAX_FRAME_LEN, SYSEX_HEADER, SysExError, SysExFrame, SysExMessage, SysExMsgType,
    decode_7bit, encode_7bit,
};
pub use types::{
    AssetOffer, BulkStreamMsg, BundledSampleRef, ClientMsg, DatagramMsg, HostMsg, LiveOp,
    MAX_ASSET_CHUNK_BYTES, MAX_ASSET_CHUNKS, MAX_ASSET_TOTAL_BYTES, MAX_NOTES_PER_BATCH,
    MAX_OP_TEXT_BYTES, MAX_OPS_PER_BATCH, NoteBatch, NoteItem, OpValue, PeerId, PeerInfo,
    PresenceState, Role, SnapshotState, StampedOp, StructureNotice, TargetId, TopologySummary,
    is_fl_version_supported, sanitize_audio_filename, sanitize_display_name,
};
