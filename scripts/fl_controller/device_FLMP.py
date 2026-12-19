# name=FLMP
# supportedDevices=FLMP Link
# url=https://github.com/voklab/flmp
"""FLMP (FlowLink MultiPlayer) Controller Script.

Stdlib-only Python 3.12 bridge running inside FL Studio's MIDI scripting sandbox.
Communicates with the local Rust `flmp` daemon over a zero-touch virtual MIDI port
using reliable, CRC-protected <=240-byte 7-bit SysEx frames (zero disk writes on the
live hot path).
"""

import math
import struct
import sys
import time

import channels
import device
import general
import midi
import mixer
import patterns
import plugins
import transport
import ui

# ---- Wire protocol constants (must match crates/flmp-protocol/src/sysex.rs) ----
SYSEX_START = 0xF0
SYSEX_END = 0xF7
SYSEX_HEADER = bytes((0xF0, 0x7D, 0x46, 0x4C))
SYSEX_VERSION = 1
MAX_RAW_PAYLOAD = 196

MSG_HELLO = 0x01
MSG_ACK = 0x02
MSG_OP_BATCH = 0x03
MSG_PRESENCE = 0x04
MSG_REQUEST_FULL_SYNC = 0x05
MSG_HEARTBEAT = 0x06
MSG_NOTE_TRIGGER = 0x07
MSG_HIGHLIGHT_PEER = 0x08
MSG_PIANO_ROLL_DIRTY = 0x09
MSG_TOPOLOGY = 0x0A
MSG_STRUCTURE_DIRTY = 0x0B
MSG_HINT_MESSAGE = 0x0C
MSG_TRIGGER_SAVE = 0x0D
MSG_PROJECT_LOADED = 0x0E
MSG_CANCEL_SAVE = 0x0F
MSG_RECORDING_STATE = 0x10

FLAG_NEEDS_ACK = 0x01

# Target tags (must match crates/flmp-protocol/src/types.rs)
TAG_TEMPO = 1
TAG_MAIN_VOL = 2
TAG_MAIN_SHUFFLE = 3
TAG_MAIN_PITCH = 4

TAG_MIXER_VOL = 10
TAG_MIXER_PAN = 11
TAG_MIXER_STEREO_SEP = 12
TAG_MIXER_MUTE = 13
TAG_MIXER_SOLO = 14
TAG_MIXER_POLARITY = 15
TAG_MIXER_SWAP_LR = 16
TAG_MIXER_NAME = 17
TAG_MIXER_COLOR = 18
TAG_MIXER_ROUTE = 19
TAG_MIXER_ROUTE_LEVEL = 20
TAG_MIXER_EQ_GAIN = 21
TAG_MIXER_EQ_FREQ = 22
TAG_MIXER_EQ_BW = 23
TAG_MIXER_ARM = 24
TAG_MIXER_SLOTS_ENABLED = 25
TAG_MIXER_SLOT_MUTE = 26
TAG_MIXER_SLOT_MIX = 27

TAG_CHAN_VOL = 30
TAG_CHAN_PAN = 31
TAG_CHAN_PITCH = 32
TAG_CHAN_MUTE = 33
TAG_CHAN_SOLO = 34
TAG_CHAN_TARGET_MIXER = 35
TAG_CHAN_NAME = 36
TAG_CHAN_COLOR = 37

TAG_STEP_BIT = 40
TAG_PLUGIN_PARAM = 50
TAG_PATTERN_NAME = 60
TAG_PATTERN_COLOR = 61

CONTINUOUS_TAGS = frozenset((
    TAG_TEMPO,
    TAG_MAIN_VOL,
    TAG_MAIN_SHUFFLE,
    TAG_MAIN_PITCH,
    TAG_MIXER_VOL,
    TAG_MIXER_PAN,
    TAG_MIXER_STEREO_SEP,
    TAG_MIXER_ROUTE_LEVEL,
    TAG_MIXER_EQ_GAIN,
    TAG_MIXER_EQ_FREQ,
    TAG_MIXER_EQ_BW,
    TAG_MIXER_SLOT_MIX,
    TAG_CHAN_VOL,
    TAG_CHAN_PAN,
    TAG_CHAN_PITCH,
    TAG_PLUGIN_PARAM,
))

VAL_F32 = 0
VAL_I32 = 1
VAL_BOOL = 2
VAL_TEXT = 3

# Tuning parameters
MAX_MIXER_TRACKS_SCAN = 128
MAX_STEPS_SCAN = 128
RX_RELIABLE_WINDOW = 64
FLOAT_EPS = 1e-4
ECHO_SUPPRESS_TTL_S = 0.35
COALESCE_INTERVAL_S = 0.033
SETTLE_DELAY_S = 0.120
DAEMON_SILENCE_S = 5.0
RETRANSMIT_INTERVAL_S = 0.100
MAX_RETRIES = 6
PLUGIN_SCAN_CHUNK = 48
PIANO_ROLL_DEBOUNCE_S = 0.65
NOTE_SYNC_SUPPRESS_S = 1.40
TOPOLOGY_POLL_INTERVAL_S = 0.55
RECORDING_REPEAT_S = 2.0
MAX_MIXER_TOPOLOGY_TRACKS = 64
# Plugin windows first: they are the most specific answer to "where is this producer".
PRESENCE_WINDOWS = (
    midi.widPluginGenerator,
    midi.widPluginEffect,
    midi.widPianoRoll,
    midi.widPlaylist,
    midi.widChannelRack,
    midi.widMixer,
    midi.widBrowser,
)

# ---- Runtime state (rebuilt cleanly whenever FL reloads scripts) ----
_started_mono = time.monotonic()
_daemon_connected = False
_last_daemon_rx = 0.0
_tx_seq = 0
_last_rx_seq = 0
_last_rx_reliable_seq = None
_rx_seen_reliable = []
_pending_steps = {}  # (pat, ch, step) -> bool (applied when user switches to pat)

# Reliable outbound tracking: seq -> [wire_bytes, last_sent_mono, retries]
_in_flight = {}

# Local shadow cache: (tag, a, b, c) -> value
_cache = {}
# Echo suppression: (tag, a, b, c) -> (value, expire_mono)
_echo_suppress = {}

# Dirty tracking sets populated by FL callbacks
_dirty_mixer = set()
_dirty_channels = set()
_dirty_steps = False
_dirty_tempo = False
_dirty_plugin = False
_deferred_tempo = None
_mixer_sweep_cursor = 0
_full_mixer_sweep_needed = False

# Coalescing state for continuous controls: key -> [value, last_change_mono, last_sent_mono]
_continuous_pending = {}
_discrete_queue = []

# Presence tracking
_last_presence = None
_last_presence_sent = 0.0

# Focused plugin tracking
_plugin_scan_cursor = 0
_plugin_hot_params = {}  # (idx, slot) -> set(param_idx)

# Tier-2 Piano Roll note sync trigger state machine & settled edit debounce
_note_trigger = None  # dict: {stage, pattern, channel, downs, requested_at}
_piano_roll_dirty = {}  # (pat, ch) -> last_edit_mono
_note_sync_suppress_until = 0.0
_pending_save = None  # FPT_Save / FPT_SaveNew the daemon asked for, held while FL cannot take it
_last_take_reported = None  # recording state the daemon was last told
_last_take_sent = 0.0

# Live structural topology tracking (detects added/removed plugins, FX slots, samples & Playlist edits)
_last_topology = None  # (ch_count, fx_count, topo_hash)
_last_channels_sig = []  # [(ch_type, orig_name), ...]
_last_fx_sig = {}  # (track, slot) -> orig_name
_last_channel_rows = []  # per channel row: (channels_sig entry, name, color)
_last_topology_scan = 0.0
_last_undo_count = None
_pending_structure_hint = None  # str or None


# ---- Pure wire encoding / decoding helpers ----
def crc16_ccitt(data):
    crc = 0xFFFF
    for b in data:
        crc ^= b << 8
        for _ in range(8):
            if crc & 0x8000:
                crc = ((crc << 1) ^ 0x1021) & 0xFFFF
            else:
                crc = (crc << 1) & 0xFFFF
    return crc


def encode_7bit(raw):
    out = bytearray()
    n = len(raw)
    i = 0
    while i < n:
        end = i + 7 if i + 7 < n else n
        msbs = 0
        for bit in range(end - i):
            if raw[i + bit] & 0x80:
                msbs |= 1 << bit
        out.append(msbs)
        for j in range(i, end):
            out.append(raw[j] & 0x7F)
        i = end
    return bytes(out)


def decode_7bit(encoded):
    out = bytearray()
    n = len(encoded)
    i = 0
    while i < n:
        msbs = encoded[i]
        i += 1
        if i >= n:
            return None
        count = 7 if (n - i) >= 7 else (n - i)
        for bit in range(count):
            low = encoded[i + bit]
            if low >= 0x80:
                return None
            out.append(low | (0x80 if (msbs & (1 << bit)) else 0))
        i += count
    return bytes(out)


def _next_seq():
    global _tx_seq
    _tx_seq = (_tx_seq + 1) & 0x3FFF
    if _tx_seq == 0:
        _tx_seq = 1
    return _tx_seq


def build_frame(msg_type, payload, seq, ack, flags):
    packed = encode_7bit(payload)
    body = bytearray()
    body.append(SYSEX_VERSION)
    body.append(msg_type & 0x7F)
    body.append(seq & 0x7F)
    body.append((seq >> 7) & 0x7F)
    body.append(ack & 0x7F)
    body.append((ack >> 7) & 0x7F)
    body.append(flags & 0x7F)
    body.extend(packed)
    crc = crc16_ccitt(body)
    out = bytearray(SYSEX_HEADER)
    out.extend(body)
    out.append(crc & 0x7F)
    out.append((crc >> 7) & 0x7F)
    out.append((crc >> 14) & 0x03)
    out.append(SYSEX_END)
    return bytes(out)


def parse_frame(raw):
    n = len(raw)
    if n < 15:
        return None
    if bytes(raw[:4]) != SYSEX_HEADER or raw[-1] != SYSEX_END:
        return None
    ver = raw[4]
    if ver != SYSEX_VERSION:
        return None
    msg_type = raw[5]
    seq = raw[6] | (raw[7] << 7)
    ack = raw[8] | (raw[9] << 7)
    flags = raw[10]
    crc_pos = n - 4
    expected_crc = crc16_ccitt(raw[4:crc_pos])
    actual_crc = raw[crc_pos] | (raw[crc_pos + 1] << 7) | (raw[crc_pos + 2] << 14)
    if expected_crc != actual_crc:
        return None
    payload = decode_7bit(raw[11:crc_pos])
    if payload is None:
        return None
    return (msg_type, seq, ack, flags, payload)


def encode_op(key, value, gesture_end):
    tag, a, b, c = key
    gflag = 1 if gesture_end else 0
    if isinstance(value, bool):
        return struct.pack("<BHHHBBB", tag, a, b, c, gflag, VAL_BOOL, 1 if value else 0)
    if isinstance(value, int):
        return struct.pack("<BHHHBBi", tag, a, b, c, gflag, VAL_I32, value)
    if isinstance(value, float):
        if not math.isfinite(value):
            return b""
        return struct.pack("<BHHHBBf", tag, a, b, c, gflag, VAL_F32, value)
    if isinstance(value, str):
        # Truncate cleanly on a valid UTF-8 codepoint boundary <= 120 bytes.
        encoded = value.encode("utf-8")[:120].decode("utf-8", "ignore").encode("utf-8")
        return struct.pack("<BHHHBBB", tag, a, b, c, gflag, VAL_TEXT, len(encoded)) + encoded
    return b""


def decode_op_batch(payload):
    if not payload:
        return []
    count = payload[0]
    pos = 1
    n = len(payload)
    ops = []
    for _ in range(count):
        if pos + 9 > n:
            break
        tag, a, b, c, flags, vkind = struct.unpack_from("<BHHHBB", payload, pos)
        pos += 9
        gesture_end = bool(flags & 0x01)
        if vkind == VAL_F32:
            if pos + 4 > n:
                break
            val = struct.unpack_from("<f", payload, pos)[0]
            pos += 4
        elif vkind == VAL_I32:
            if pos + 4 > n:
                break
            val = struct.unpack_from("<i", payload, pos)[0]
            pos += 4
        elif vkind == VAL_BOOL:
            if pos + 1 > n:
                break
            val = payload[pos] != 0
            pos += 1
        elif vkind == VAL_TEXT:
            if pos + 1 > n:
                break
            slen = payload[pos]
            pos += 1
            if pos + slen > n:
                break
            val = payload[pos : pos + slen].decode("utf-8", errors="replace")
            pos += slen
        else:
            break
        ops.append(((tag, a, b, c), val, gesture_end))
    return ops


def _values_approx_eq(a, b):
    if type(a) is float and type(b) is float:
        return abs(a - b) < FLOAT_EPS
    return a == b


def _send_sysex(msg_type, payload, reliable=False):
    try:
        if not device.isAssigned():
            return
    except Exception:
        return
    seq = _next_seq()
    flags = FLAG_NEEDS_ACK if reliable else 0
    wire = build_frame(msg_type, payload, seq, _last_rx_seq, flags)
    try:
        device.midiOutSysex(wire)
    except Exception:
        return
    if reliable:
        _in_flight[seq] = [wire, time.monotonic(), 0]


def _send_ack(ack_seq):
    try:
        if not device.isAssigned():
            return
    except Exception:
        return
    seq = _next_seq()
    wire = build_frame(MSG_ACK, b"", seq, ack_seq, 0)
    try:
        device.midiOutSysex(wire)
    except Exception:
        pass


def _send_op_list(op_tuples, reliable=True):
    """Chunk and transmit [(key, val, gesture_end), ...] within <=240B frames."""
    if not op_tuples:
        return
    cur = bytearray((0,))
    count = 0
    for key, val, gesture_end in op_tuples:
        enc = encode_op(key, val, gesture_end)
        if not enc:
            continue
        if count > 0 and (len(cur) + len(enc) > MAX_RAW_PAYLOAD or count >= 255):
            cur[0] = count
            _send_sysex(MSG_OP_BATCH, bytes(cur), reliable=reliable)
            cur = bytearray((0,))
            count = 0
        cur.extend(enc)
        count += 1
    if count > 0:
        cur[0] = count
        _send_sysex(MSG_OP_BATCH, bytes(cur), reliable=reliable)


def _send_hello():
    api_ver = 0
    maj = mn = rel = 0
    try:
        api_ver = int(general.getVersion())
    except Exception:
        pass
    try:
        maj = int(ui.getVersion(midi.VER_Major))
        mn = int(ui.getVersion(midi.VER_Minor))
        rel = int(ui.getVersion(midi.VER_Release))
    except Exception:
        pass
    ch_count = _channel_count()
    mx_count = _mixer_track_count()
    payload = struct.pack("<HHHHHH", api_ver, maj, mn, rel, ch_count, mx_count)
    _send_sysex(MSG_HELLO, payload, reliable=False)


# ---- Safe FL Studio API wrappers ----
def _channel_count():
    try:
        return int(channels.channelCount(1))
    except TypeError:
        return int(channels.channelCount())
    except Exception:
        return 0


def _mixer_track_count():
    try:
        return min(int(mixer.trackCount()), MAX_MIXER_TRACKS_SCAN)
    except Exception:
        return 0


def _mixer_slot_count():
    try:
        if hasattr(mixer, "getSlotCount"):
            cnt = int(mixer.getSlotCount())
            if 1 <= cnt <= 64:
                return cnt
    except Exception:
        pass
    return 10


def _orig_plugin_name(idx, slot):
    """Read immutable original plugin name (`userName=0`) so channel/slot renames never look structural."""
    try:
        if not plugins.isValid(idx, slot):
            return ""
        try:
            name = plugins.getPluginName(idx, slot, 0)
        except TypeError:
            name = plugins.getPluginName(idx, slot)
        return str(name).strip() if name else ""
    except Exception:
        return ""


def _fnv1a_64_update(h, data):
    for b in data:
        h ^= b
        h = (h * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def _compute_topology():
    """Return ((ch_count, fx_count, topo_hash), channels_sig, fx_sig)."""
    ch_count = _channel_count()
    channels_sig = []
    h = 0xCBF29CE484222325
    for ch in range(ch_count):
        ctype = -1
        try:
            ctype = int(channels.getChannelType(ch, True))
        except Exception:
            pass
        pname = _orig_plugin_name(ch, -1) if ctype == getattr(midi, "CT_GenPlug", 2) else ""
        channels_sig.append((ctype, pname))
        rec = f"C:{ch}:{ctype}:{pname}\n".encode("utf-8", "ignore")
        h = _fnv1a_64_update(h, rec)

    mx_limit = min(_mixer_track_count(), MAX_MIXER_TOPOLOGY_TRACKS)
    slot_limit = _mixer_slot_count()
    fx_sig = {}
    for t in range(mx_limit):
        for s in range(slot_limit):
            try:
                if plugins.isValid(t, s):
                    pname = _orig_plugin_name(t, s)
                    fx_sig[(t, s)] = pname
                    rec = f"F:{t}:{s}:{pname}\n".encode("utf-8", "ignore")
                    h = _fnv1a_64_update(h, rec)
            except Exception:
                pass
    if h == 0:
        h = 1
    return ((ch_count & 0xFFFF, len(fx_sig) & 0xFFFF, h), channels_sig, fx_sig)


def _send_topology(topo):
    ch_count, fx_count, topo_hash = topo
    payload = struct.pack("<HHQ", ch_count, fx_count, topo_hash)
    _send_sysex(MSG_TOPOLOGY, payload, reliable=True)


def _channel_rows(channels_sig):
    """Per row, what tells its channel from the others. Names and colors are no structure, so the topology leaves them out."""
    rows = []
    for ch, sig in enumerate(channels_sig):
        try:
            rows.append((sig, str(channels.getChannelName(ch, True)), int(channels.getChannelColor(ch, True))))
        except Exception:
            rows.append((sig, None, None))
    return rows


def _send_structure_dirty(topo, summary, rows_kept):
    """`rows_kept`: every channel that was there is still on its row, so notes addressed by row still fit."""
    ch_count, fx_count, topo_hash = topo
    enc = summary.encode("utf-8")[:120].decode("utf-8", "ignore").encode("utf-8")
    payload = struct.pack("<HHQB", ch_count, fx_count, topo_hash, len(enc)) + enc + bytes((int(rows_kept),))
    _send_sysex(MSG_STRUCTURE_DIRTY, payload, reliable=True)


def _describe_topology_diff(prev_ch, new_ch, prev_fx, new_fx, fallback_hint):
    if fallback_hint:
        return fallback_hint
    if len(new_ch) > len(prev_ch):
        idx = len(new_ch) - 1
        ctype, pname = new_ch[idx]
        if pname:
            return f"Added {pname}"
        if ctype in (getattr(midi, "CT_Sampler", 0), getattr(midi, "CT_AudioClip", 4)):
            try:
                cname = channels.getChannelName(idx, True)
                if cname:
                    return f"Added sample {cname}"
            except Exception:
                pass
            return "Added audio sample"
        return f"Added channel #{idx + 1}"
    if len(new_ch) < len(prev_ch):
        return "Removed a channel"
    for i, (old_c, new_c) in enumerate(zip(prev_ch, new_ch)):
        if old_c != new_c:
            _, pname = new_c
            return f"Replaced Ch #{i + 1} with {pname}" if pname else f"Replaced Ch #{i + 1}"
    for key, pname in new_fx.items():
        if key not in prev_fx:
            t, _s = key
            label = pname if pname else "FX"
            return f"Added {label} on Mixer {t}"
    for key, pname in prev_fx.items():
        if key not in new_fx:
            t, _s = key
            label = pname if pname else "FX"
            return f"Removed {label} on Mixer {t}"
    for key, pname in new_fx.items():
        if prev_fx.get(key) != pname:
            t, _s = key
            return f"Changed FX on Mixer {t} to {pname or 'plugin'}"
    return "Updated project structure"


def _seed_topology_baseline():
    global _last_topology, _last_channels_sig, _last_fx_sig, _last_channel_rows, _last_undo_count, _pending_structure_hint
    topo, ch_sig, fx_sig = _compute_topology()
    _last_topology = topo
    _last_channels_sig = ch_sig
    _last_fx_sig = fx_sig
    _last_channel_rows = _channel_rows(ch_sig)
    _pending_structure_hint = None
    try:
        if hasattr(general, "getUndoHistoryCount"):
            _last_undo_count = int(general.getUndoHistoryCount())
    except Exception:
        _last_undo_count = None
    return topo


def _check_topology_and_playlist(now, force=False):
    global _last_topology, _last_channels_sig, _last_fx_sig, _last_channel_rows, _last_topology_scan, _last_undo_count, _pending_structure_hint
    if not force and (now - _last_topology_scan) < TOPOLOGY_POLL_INTERVAL_S:
        return
    _last_topology_scan = now
    topo, ch_sig, fx_sig = _compute_topology()
    rows = _channel_rows(ch_sig)
    if _last_topology is None:
        _last_topology = topo
        _last_channels_sig = ch_sig
        _last_fx_sig = fx_sig
        _last_channel_rows = rows
        _send_topology(topo)
        return
    if topo != _last_topology:
        summary = _describe_topology_diff(
            _last_channels_sig, ch_sig, _last_fx_sig, fx_sig, _pending_structure_hint
        )
        rows_kept = rows[: len(_last_channel_rows)] == _last_channel_rows
        _pending_structure_hint = None
        _last_topology = topo
        _last_channels_sig = ch_sig
        _last_fx_sig = fx_sig
        _last_channel_rows = rows
        _send_structure_dirty(topo, summary, rows_kept)
        return
    _pending_structure_hint = None
    _last_channel_rows = rows
    # Detect Playlist clip edits / audio drops via FL Studio's official undo history hint.
    try:
        if hasattr(general, "getUndoHistoryCount") and hasattr(general, "getUndoLevelHint"):
            cnt = int(general.getUndoHistoryCount())
            if _last_undo_count is None:
                _last_undo_count = cnt
            elif cnt != _last_undo_count:
                _last_undo_count = cnt
                pos = int(general.getUndoHistoryPos()) if hasattr(general, "getUndoHistoryPos") else 0
                hint = str(general.getUndoLevelHint(pos) or "").strip()
                low = hint.lower()
                if any(tok in low for tok in ("playlist", "audio clip", "drop ", "add clip", "slice clip", "consolidat")):
                    _send_structure_dirty(topo, f"Playlist: {hint[:72]}", True)
    except Exception:
        pass


def _steps_per_beat():
    try:
        if hasattr(general, "getRecPPB") and hasattr(general, "getRecPPQ"):
            ppb = int(general.getRecPPB())
            ppq = int(general.getRecPPQ())
            if ppb > 0 and ppq > 0:
                return max(1, min(16, ppb // ppq))
    except Exception:
        pass
    return 4


def _pattern_max():
    try:
        if hasattr(patterns, "patternMax"):
            return int(patterns.patternMax())
    except Exception:
        pass
    return 999


def _read_tempo():
    try:
        val = int(general.processRECEvent(midi.REC_Tempo, 0, midi.REC_GetValue))
        if val != midi.REC_InvalidID and val > 0:
            return val
    except Exception:
        pass
    try:
        return int(round(mixer.getCurrentTempo(0)))
    except Exception:
        return None


def _write_tempo(val):
    try:
        flags = midi.REC_UpdateValue | midi.REC_UpdateControl | midi.REC_NoSaveUndo
        general.processRECEvent(midi.REC_Tempo, int(val), flags)
    except Exception:
        pass


def _active_focused_plugin():
    """Return (index, slot) if a plugin window is focused (slot=-1 for generator)."""
    try:
        if ui.getFocused(midi.widPluginEffect):
            for mod in (mixer, ui):
                if hasattr(mod, "getActiveEffectIndex"):
                    active = mod.getActiveEffectIndex()
                    if active is not None and len(active) == 2:
                        track, slot = int(active[0]), int(active[1])
                        if plugins.isValid(track, slot):
                            return (track, slot)
            fid = int(ui.getFocusedFormID())
            if fid >= 0:
                track = (fid >> 22) & 0x1FF
                slot = (fid >> 16) & 0x3F
                if plugins.isValid(track, slot):
                    return (track, slot)
        if ui.getFocused(midi.widPluginGenerator):
            fid = int(ui.getFocusedFormID())
            ch = fid if 0 <= fid < _channel_count() else _selected_channel()
            if plugins.isValid(ch, -1):
                return (ch, -1)
    except Exception:
        pass
    return None


def _selected_channel():
    try:
        if hasattr(channels, "selectedChannel"):
            ch = int(channels.selectedChannel(0, 0, 1))
            if ch >= 0:
                return ch
        if hasattr(channels, "channelNumber"):
            ch = int(channels.channelNumber())
            if ch >= 0:
                return ch
    except Exception:
        pass
    return 0


def _focused_window():
    """Return the `midi.widXXX` id of FL's focused window, or -1 when none of them has focus.

    `ui.getFocusedFormID()` is not usable for this: a generator plugin reports its channel
    index, which collides with the widXXX ids.
    """
    try:
        for wid in PRESENCE_WINDOWS:
            if ui.getFocused(wid):
                return wid
    except Exception:
        pass
    return -1


def _is_piano_roll_focused():
    try:
        if ui.getFocused(midi.widPianoRoll):
            return True
        # A focused generator plugin reports its channel index as the form id (3 on channel 3).
        return int(ui.getFocusedFormID()) == midi.widPianoRoll and not ui.getFocused(midi.widPluginGenerator)
    except Exception:
        return False


def _is_recording():
    try:
        return bool(hasattr(transport, "isRecording") and transport.isRecording())
    except Exception:
        return False


def _is_recording_a_take():
    """Record armed and the transport running or counting in. Armed alone records nothing."""
    try:
        return _is_recording() and int(transport.isPlaying()) != midi.PM_Stopped
    except Exception:
        return False


def _check_recording(now):
    """Report the recording state on change, and repeat it for a daemon that missed it."""
    global _last_take_reported, _last_take_sent
    taking = _is_recording_a_take()
    changed = taking != _last_take_reported
    if changed or now - _last_take_sent >= RECORDING_REPEAT_S:
        _last_take_reported = taking
        _last_take_sent = now
        _send_sysex(MSG_RECORDING_STATE, bytes((int(taking),)), reliable=changed)


# ---- Change detection & echo suppression ----
def _observe_local(key, new_val):
    """Compare FL's live value against cache; queue an outbound op if locally changed."""
    if new_val is None:
        return
    now = time.monotonic()

    # Suppress echo from our own recent remote apply unless local user already started moving it.
    sup = _echo_suppress.get(key)
    if sup is not None:
        sup_val, exp = sup
        if now >= exp:
            del _echo_suppress[key]
        elif _values_approx_eq(sup_val, new_val):
            _cache[key] = new_val
            return
        else:
            # Genuine local interaction diverged from the remote value; drop suppression so
            # returning back to `sup_val` is recorded instead of swallowed as an echo.
            del _echo_suppress[key]

    old_val = _cache.get(key)
    if old_val is not None and _values_approx_eq(old_val, new_val):
        return
    _cache[key] = new_val
    if old_val is None:
        # Initial observation populates cache without emitting spurious edits.
        return

    tag = key[0]
    if tag in CONTINUOUS_TAGS:
        entry = _continuous_pending.get(key)
        if entry is None:
            # Leading edge: send immediately for sub-20ms feel.
            _continuous_pending[key] = [new_val, now, now]
            _discrete_queue.append((key, new_val, False))
        else:
            entry[0] = new_val
            entry[1] = now
    else:
        _discrete_queue.append((key, new_val, True))


def _scan_tempo():
    try:
        if ui.isInPopupMenu():
            return
    except Exception:
        pass
    t = _read_tempo()
    if t is not None:
        _observe_local((TAG_TEMPO, 0, 0, 0), t)


def _scan_mixer_track(track):
    try:
        _observe_local((TAG_MIXER_VOL, track, 0, 0), float(mixer.getTrackVolume(track)))
        _observe_local((TAG_MIXER_PAN, track, 0, 0), float(mixer.getTrackPan(track)))
        if hasattr(mixer, "getTrackStereoSep"):
            _observe_local((TAG_MIXER_STEREO_SEP, track, 0, 0), float(mixer.getTrackStereoSep(track)))
        _observe_local((TAG_MIXER_MUTE, track, 0, 0), bool(mixer.isTrackMuted(track)))
        _observe_local((TAG_MIXER_SOLO, track, 0, 0), bool(mixer.isTrackSolo(track)))
        if hasattr(mixer, "isTrackRevPolarity"):
            _observe_local((TAG_MIXER_POLARITY, track, 0, 0), bool(mixer.isTrackRevPolarity(track)))
        if hasattr(mixer, "isTrackSwapChannels"):
            _observe_local((TAG_MIXER_SWAP_LR, track, 0, 0), bool(mixer.isTrackSwapChannels(track)))
        name = mixer.getTrackName(track)
        if isinstance(name, str):
            _observe_local((TAG_MIXER_NAME, track, 0, 0), name)
        _observe_local((TAG_MIXER_COLOR, track, 0, 0), int(mixer.getTrackColor(track)))
        if hasattr(mixer, "isTrackArmed"):
            _observe_local((TAG_MIXER_ARM, track, 0, 0), bool(mixer.isTrackArmed(track)))
        if hasattr(mixer, "isTrackSlotsEnabled"):
            _observe_local((TAG_MIXER_SLOTS_ENABLED, track, 0, 0), bool(mixer.isTrackSlotsEnabled(track)))
        if hasattr(mixer, "getEqGain"):
            for band in range(3):
                _observe_local((TAG_MIXER_EQ_GAIN, track, band, 0), float(mixer.getEqGain(track, band)))
        if hasattr(mixer, "getEqFrequency"):
            for band in range(3):
                _observe_local((TAG_MIXER_EQ_FREQ, track, band, 0), float(mixer.getEqFrequency(track, band)))
        if hasattr(mixer, "getEqBandwidth"):
            for band in range(3):
                _observe_local((TAG_MIXER_EQ_BW, track, band, 0), float(mixer.getEqBandwidth(track, band)))
        if hasattr(mixer, "getPluginMuteState") or hasattr(mixer, "getPluginMixLevel"):
            slot_count = _mixer_slot_count()
            for slot in range(slot_count):
                if plugins.isValid(track, slot):
                    if hasattr(mixer, "getPluginMuteState"):
                        _observe_local(
                            (TAG_MIXER_SLOT_MUTE, track, slot, 0),
                            bool(mixer.getPluginMuteState(track, slot)),
                        )
                    if hasattr(mixer, "getPluginMixLevel"):
                        _observe_local(
                            (TAG_MIXER_SLOT_MIX, track, slot, 0),
                            float(mixer.getPluginMixLevel(track, slot)),
                        )
    except Exception:
        pass


def _scan_active_pattern_meta():
    try:
        pat = int(patterns.patternNumber())
        if hasattr(patterns, "getPatternName"):
            name = patterns.getPatternName(pat)
            if isinstance(name, str):
                _observe_local((TAG_PATTERN_NAME, pat, 0, 0), name)
        if hasattr(patterns, "getPatternColor"):
            _observe_local((TAG_PATTERN_COLOR, pat, 0, 0), int(patterns.getPatternColor(pat)))
    except Exception:
        pass


def _scan_channel(ch):
    try:
        _observe_local((TAG_CHAN_VOL, ch, 0, 0), float(channels.getChannelVolume(ch, 0, True)))
        _observe_local((TAG_CHAN_PAN, ch, 0, 0), float(channels.getChannelPan(ch, True)))
        if hasattr(channels, "getChannelPitch"):
            _observe_local((TAG_CHAN_PITCH, ch, 0, 0), float(channels.getChannelPitch(ch, 0, True)))
        _observe_local((TAG_CHAN_MUTE, ch, 0, 0), bool(channels.isChannelMuted(ch, True)))
        _observe_local((TAG_CHAN_SOLO, ch, 0, 0), bool(channels.isChannelSolo(ch, True)))
        _observe_local((TAG_CHAN_TARGET_MIXER, ch, 0, 0), int(channels.getTargetFxTrack(ch, True)))
        name = channels.getChannelName(ch, True)
        if isinstance(name, str):
            _observe_local((TAG_CHAN_NAME, ch, 0, 0), name)
        _observe_local((TAG_CHAN_COLOR, ch, 0, 0), int(channels.getChannelColor(ch, True)))
    except Exception:
        pass


def _apply_pending_steps_for_active_pattern():
    if not _pending_steps:
        return
    try:
        cur_pat = int(patterns.patternNumber())
        ch_count = _channel_count()
        now = time.monotonic()
        applied = []
        for (pat, ch, step), val in list(_pending_steps.items()):
            if pat != cur_pat:
                continue
            applied.append((pat, ch, step))
            if ch >= ch_count:
                continue
            key = (TAG_STEP_BIT, pat, ch, step)
            _cache[key] = val
            _echo_suppress[key] = (val, now + ECHO_SUPPRESS_TTL_S)
            if bool(channels.getGridBit(ch, step, True)) != bool(val):
                channels.setGridBit(ch, step, 1 if val else 0, True)
        for k in applied:
            _pending_steps.pop(k, None)
    except Exception:
        pass


def _scan_steps_active_pattern(silent=False):
    """Scan step bits for the active pattern.

    When `silent` is True (e.g. while the producer is editing pitched notes in the Piano Roll,
    or right after `(FLMP notes).pyscript` ran), we update `_cache` WITHOUT emitting `TAG_STEP_BIT`
    so pitched/sustained Piano Roll notes are never flattened into middle-C (`C5`) step hits!
    Instead, Piano Roll edits schedule `MSG_PIANO_ROLL_DIRTY` so full polyphonic notes sync.
    """
    try:
        _apply_pending_steps_for_active_pattern()
        pat = int(patterns.patternNumber())
        beats = max(1, int(patterns.getPatternLength(pat)))
        step_count = min(beats * _steps_per_beat(), MAX_STEPS_SCAN)
        ch_count = _channel_count()
        now = time.monotonic()
        pr_focused = _is_piano_roll_focused()
        in_suppress = now < _note_sync_suppress_until
        for ch in range(ch_count):
            ch_changed = False
            for step in range(step_count):
                bit = bool(channels.getGridBit(ch, step, True))
                key = (TAG_STEP_BIT, pat, ch, step)
                if silent or pr_focused or in_suppress:
                    old = _cache.get(key)
                    if old is not None and old != bit:
                        ch_changed = True
                    _cache[key] = bit
                else:
                    _observe_local(key, bit)
            if ch_changed and pr_focused and not in_suppress:
                _piano_roll_dirty[(pat, ch)] = now
    except Exception:
        pass


def _scan_focused_plugin_slice():
    global _plugin_scan_cursor
    target = _active_focused_plugin()
    if target is None:
        return
    idx, slot = target
    try:
        pcount = int(plugins.getParamCount(idx, slot))
    except Exception:
        return
    if pcount <= 0:
        return
    slot_u16 = slot & 0xFFFF
    hot = _plugin_hot_params.setdefault(target, set())
    # Always scan hot params first.
    for p in list(hot):
        if 0 <= p < pcount:
            try:
                val = float(plugins.getParamValue(p, idx, slot))
                _observe_local((TAG_PLUGIN_PARAM, idx, slot_u16, p), val)
            except Exception:
                pass
    # Round-robin slice of remaining params.
    start = _plugin_scan_cursor % pcount
    end = min(start + PLUGIN_SCAN_CHUNK, pcount)
    for p in range(start, end):
        if p in hot:
            continue
        try:
            val = float(plugins.getParamValue(p, idx, slot))
            key = (TAG_PLUGIN_PARAM, idx, slot_u16, p)
            old = _cache.get(key)
            _observe_local(key, val)
            if old is not None and not _values_approx_eq(old, val):
                if len(hot) < 32:
                    hot.add(p)
        except Exception:
            pass
    _plugin_scan_cursor = end % pcount


def _build_full_sync_snapshot():
    """Populate cache from current FL state and return all live ops to send to daemon."""
    _cache.clear()
    _scan_tempo()
    mx_count = min(_mixer_track_count(), 32)
    for t in range(mx_count):
        _scan_mixer_track(t)
    ch_count = _channel_count()
    for ch in range(ch_count):
        _scan_channel(ch)
    _scan_active_pattern_meta()
    _scan_steps_active_pattern()
    # Emit every cached value as a settled op so HostEngine seeds cleanly.
    return [(k, v, True) for k, v in _cache.items()]


# ---- Remote op application ----
def _apply_remote_op(key, val):
    if isinstance(val, float) and not math.isfinite(val):
        return
    tag, a, b, c = key
    now = time.monotonic()
    _cache[key] = val
    _echo_suppress[key] = (val, now + ECHO_SUPPRESS_TTL_S)
    # Clear any pending local drag on the same target to prevent echo overwrite.
    _continuous_pending.pop(key, None)

    try:
        if tag == TAG_TEMPO:
            global _deferred_tempo
            if ui.isInPopupMenu():
                _deferred_tempo = int(val)
            else:
                _deferred_tempo = None
                _write_tempo(val)
        elif tag == TAG_MIXER_VOL:
            mixer.setTrackVolume(a, float(val), midi.PIM_None)
        elif tag == TAG_MIXER_PAN:
            mixer.setTrackPan(a, float(val), midi.PIM_None)
        elif tag == TAG_MIXER_STEREO_SEP and hasattr(mixer, "setTrackStereoSep"):
            mixer.setTrackStereoSep(a, float(val), midi.PIM_None)
        elif tag == TAG_MIXER_MUTE:
            if bool(mixer.isTrackMuted(a)) != bool(val):
                mixer.muteTrack(a)
        elif tag == TAG_MIXER_SOLO:
            if bool(mixer.isTrackSolo(a)) != bool(val):
                mixer.soloTrack(a)
        elif tag == TAG_MIXER_POLARITY and hasattr(mixer, "revTrackPolarity"):
            if bool(mixer.isTrackRevPolarity(a)) != bool(val):
                mixer.revTrackPolarity(a, 1 if val else 0)
        elif tag == TAG_MIXER_SWAP_LR and hasattr(mixer, "swapTrackChannels"):
            if bool(mixer.isTrackSwapChannels(a)) != bool(val):
                mixer.swapTrackChannels(a, 1 if val else 0)
        elif tag == TAG_MIXER_NAME:
            mixer.setTrackName(a, str(val))
        elif tag == TAG_MIXER_COLOR:
            mixer.setTrackColor(a, int(val))
        elif tag == TAG_MIXER_ROUTE:
            mixer.setRouteTo(a, b, 1 if val else 0)
            if hasattr(mixer, "afterRoutingChanged"):
                mixer.afterRoutingChanged()
        elif tag == TAG_MIXER_ROUTE_LEVEL and hasattr(mixer, "setRouteToLevel"):
            mixer.setRouteToLevel(a, b, float(val))
        elif tag == TAG_MIXER_EQ_GAIN and hasattr(mixer, "setEqGain"):
            mixer.setEqGain(a, b, float(val), midi.PIM_None)
        elif tag == TAG_MIXER_EQ_FREQ and hasattr(mixer, "setEqFrequency"):
            mixer.setEqFrequency(a, b, float(val), midi.PIM_None)
        elif tag == TAG_MIXER_EQ_BW and hasattr(mixer, "setEqBandwidth"):
            mixer.setEqBandwidth(a, b, float(val), midi.PIM_None)
        elif tag == TAG_MIXER_ARM and hasattr(mixer, "armTrack"):
            if bool(mixer.isTrackArmed(a)) != bool(val):
                mixer.armTrack(a)
        elif tag == TAG_MIXER_SLOTS_ENABLED and hasattr(mixer, "enableTrackSlots"):
            mixer.enableTrackSlots(a, 1 if val else 0)
        elif tag == TAG_MIXER_SLOT_MUTE and hasattr(mixer, "setPluginMuteState"):
            if plugins.isValid(a, b):
                mixer.setPluginMuteState(a, b, 1 if val else 0)
        elif tag == TAG_MIXER_SLOT_MIX and hasattr(mixer, "setPluginMixLevel"):
            if plugins.isValid(a, b):
                mixer.setPluginMixLevel(a, b, float(val))
        elif tag == TAG_CHAN_VOL:
            channels.setChannelVolume(a, float(val), midi.PIM_None, True)
        elif tag == TAG_CHAN_PAN:
            channels.setChannelPan(a, float(val), midi.PIM_None, True)
        elif tag == TAG_CHAN_PITCH and hasattr(channels, "setChannelPitch"):
            channels.setChannelPitch(a, float(val), 0, midi.PIM_None, True)
        elif tag == TAG_CHAN_MUTE:
            if bool(channels.isChannelMuted(a, True)) != bool(val):
                channels.muteChannel(a, 1 if val else 0, True)
        elif tag == TAG_CHAN_SOLO:
            if bool(channels.isChannelSolo(a, True)) != bool(val):
                try:
                    channels.soloChannel(a, 1 if val else 0, True)
                except TypeError:
                    channels.soloChannel(a, True)
        elif tag == TAG_CHAN_TARGET_MIXER:
            channels.setTargetFxTrack(a, int(val), True)
        elif tag == TAG_CHAN_NAME:
            channels.setChannelName(a, str(val), True)
        elif tag == TAG_CHAN_COLOR:
            channels.setChannelColor(a, int(val), True)
        elif tag == TAG_STEP_BIT:
            cur_pat = int(patterns.patternNumber())
            if cur_pat != a:
                # Never hijack the producer's active pattern; defer until they switch to pattern `a`.
                _pending_steps[(a, b, c)] = bool(val)
            else:
                _pending_steps.pop((a, b, c), None)
                # Only write when the grid bit actually differs — re-setting `1` on a step that
                # already holds a pitched Piano Roll note would overwrite its pitch to middle C!
                if bool(channels.getGridBit(b, c, True)) != bool(val):
                    channels.setGridBit(b, c, 1 if val else 0, True)
        elif tag == TAG_PLUGIN_PARAM:
            slot = b - 0x10000 if b >= 0x8000 else b
            if plugins.isValid(a, slot):
                plugins.setParamValue(float(val), c, a, slot)
        elif tag == TAG_PATTERN_NAME:
            patterns.setPatternName(a, str(val))
        elif tag == TAG_PATTERN_COLOR:
            patterns.setPatternColor(a, int(val))
    except Exception:
        pass


def _flush_outbound(now):
    """Flush discrete edits, 30 Hz coalesced drags, and settled gesture_end commits."""
    batch = []
    if _discrete_queue:
        batch.extend(_discrete_queue)
        _discrete_queue.clear()

    settled_keys = []
    for key, entry in _continuous_pending.items():
        val, last_change, last_sent = entry
        if now - last_change >= SETTLE_DELAY_S:
            batch.append((key, val, True))
            settled_keys.append(key)
        elif now - last_sent >= COALESCE_INTERVAL_S and last_change > last_sent:
            batch.append((key, val, False))
            entry[2] = now

    for key in settled_keys:
        del _continuous_pending[key]

    if batch:
        _send_op_list(batch, reliable=True)


def _check_presence(now):
    global _last_presence, _last_presence_sent
    if now - _last_presence_sent < 0.15:
        return
    try:
        focused = _focused_window()
        pat = int(patterns.patternNumber()) & 0xFFFF
        ch = int(channels.selectedChannel(0, 0, 1)) & 0xFFFF if hasattr(channels, "selectedChannel") else 0
        mx = int(mixer.trackNumber()) & 0xFFFF
        cur = (focused, pat, ch, mx)
        if cur != _last_presence:
            _last_presence = cur
            _last_presence_sent = now
            payload = struct.pack("<hHHH", focused, pat, ch, mx)
            _send_sysex(MSG_PRESENCE, payload, reliable=False)
    except Exception:
        pass


def _step_note_trigger(now):
    """Focus-safe Piano Roll script menu trigger (verified on FL Studio 26.2 Win & macOS)."""
    global _note_trigger
    if _note_trigger is None:
        return
    stage = _note_trigger["stage"]
    if stage == 0:
        if ui.isInPopupMenu():
            # Wait briefly if user currently has another popup menu open.
            if now - _note_trigger["requested_at"] > 3.0:
                _note_trigger = None
            return
        try:
            pat = _note_trigger["pattern"]
            ch = _note_trigger["channel"]
            # Safety gate: never open Piano Roll or trigger clearNotes() if target channel/pattern doesn't exist.
            # patterns.patternCount() counts only modified patterns, so it cannot bound the pattern number.
            if ch < 0 or ch >= _channel_count() or pat <= 0 or pat > _pattern_max():
                _note_trigger = None
                return
            if int(patterns.patternNumber()) != pat:
                patterns.jumpToPattern(pat)
            channels.selectOneChannel(ch, True)
            if int(patterns.patternNumber()) != pat or _selected_channel() != ch:
                _note_trigger = None
                return
            ui.showWindow(midi.widPianoRoll)
            ui.setFocused(midi.widPianoRoll)
            transport.globalTransport(midi.FPT_Menu, 1)
            _note_trigger["stage"] = 1
            _note_trigger["menu_opened_at"] = now
        except Exception:
            _note_trigger = None
    elif stage == 1:
        if now - _note_trigger.get("menu_opened_at", now) < 0.05:
            return
        try:
            if not ui.isInPopupMenu() or not _is_piano_roll_focused():
                # Menu did not open (e.g. FL is unfocused); abort safely without sending keys!
                _note_trigger = None
                return
            if int(patterns.patternNumber()) != _note_trigger["pattern"] or _selected_channel() != _note_trigger["channel"]:
                _note_trigger = None
                return
            ui.right()
            ui.down()
            ui.right()
            for _ in range(_note_trigger["downs"]):
                ui.down()
            ui.enter()
        except Exception:
            pass
        _note_trigger = None


def _run_pending_save():
    global _pending_save
    if _pending_save is None or _note_trigger is not None or ui.isInPopupMenu() or _is_recording():
        return
    cmd = _pending_save
    _pending_save = None
    transport.globalTransport(cmd, 1)


def _retransmit_in_flight(now):
    if not _in_flight:
        return
    try:
        if not device.isAssigned():
            return
    except Exception:
        return
    to_drop = []
    for seq, entry in _in_flight.items():
        if now - entry[1] >= RETRANSMIT_INTERVAL_S:
            if entry[2] >= MAX_RETRIES:
                to_drop.append(seq)
                continue
            entry[2] += 1
            entry[1] = now
            try:
                device.midiOutSysex(entry[0])
            except Exception:
                pass
    for seq in to_drop:
        del _in_flight[seq]


# ---- FL Studio MIDI Scripting Callbacks ----
def OnInit():
    global _daemon_connected, _deferred_tempo, _note_sync_suppress_until
    global _last_rx_seq, _last_rx_reliable_seq, _note_trigger, _pending_save
    _cache.clear()
    _echo_suppress.clear()
    _in_flight.clear()
    _piano_roll_dirty.clear()
    _pending_steps.clear()
    _rx_seen_reliable.clear()
    _last_rx_seq = 0
    _last_rx_reliable_seq = None
    _note_trigger = None
    _pending_save = None
    _deferred_tempo = None
    _note_sync_suppress_until = 0.0
    _daemon_connected = False
    _seed_topology_baseline()
    _send_hello()
    print("FLMP controller loaded on", device.getName(), "port", device.getPortNumber(), "assigned", device.isAssigned())


def OnDeInit():
    _in_flight.clear()


def OnSysEx(event):
    global _daemon_connected, _last_daemon_rx, _last_rx_seq, _last_rx_reliable_seq, _note_trigger, _pending_save
    raw = event.sysex
    if not raw or len(raw) < 15 or bytes(raw[:4]) != SYSEX_HEADER:
        return
    event.handled = True

    parsed = parse_frame(raw)
    if parsed is None:
        return
    msg_type, seq, ack, flags, payload = parsed
    now = time.monotonic()
    _last_daemon_rx = now
    was_connected = _daemon_connected
    _daemon_connected = True

    # Clear acked outbound frames.
    if ack != 0 and ack in _in_flight:
        del _in_flight[ack]

    needs_ack = bool(flags & FLAG_NEEDS_ACK)
    is_dup = needs_ack and seq != 0 and seq in _rx_seen_reliable
    if needs_ack and seq != 0:
        _last_rx_seq = seq
        _last_rx_reliable_seq = seq
        if not is_dup:
            _rx_seen_reliable.append(seq)
            if len(_rx_seen_reliable) > RX_RELIABLE_WINDOW:
                del _rx_seen_reliable[0]
        _send_ack(seq)
    if is_dup:
        return

    if not was_connected:
        _send_hello()

    if msg_type == MSG_ACK:
        return
    if msg_type == MSG_HEARTBEAT:
        uptime_ms = int((now - _started_mono) * 1000) & 0xFFFFFFFF
        _send_sysex(MSG_HEARTBEAT, struct.pack("<I", uptime_ms), reliable=False)
        return
    if msg_type == MSG_REQUEST_FULL_SYNC:
        topo = _seed_topology_baseline()
        _send_topology(topo)
        ops = _build_full_sync_snapshot()
        _send_op_list(ops, reliable=True)
        return
    if msg_type == MSG_OP_BATCH:
        for key, val, _gesture_end in decode_op_batch(payload):
            _apply_remote_op(key, val)
        return
    if msg_type == MSG_HIGHLIGHT_PEER and len(payload) >= 10:
        _color_bgr, ch_idx, mx_idx, dur_ms = struct.unpack_from("<IhhH", payload, 0)
        try:
            if ch_idx >= 0 and hasattr(ui, "crDisplayRect"):
                ui.crDisplayRect(0, ch_idx, 1, 1, dur_ms, midi.CR_HighlightChannels)
            if mx_idx >= 0 and hasattr(ui, "miDisplayRect"):
                ui.miDisplayRect(mx_idx, mx_idx, dur_ms, 0)
        except Exception:
            pass
        return
    if msg_type == MSG_NOTE_TRIGGER and len(payload) >= 9:
        global _note_sync_suppress_until
        req_id, pat, ch, downs = struct.unpack_from("<IHHB", payload, 0)
        _note_sync_suppress_until = now + NOTE_SYNC_SUPPRESS_S
        _piano_roll_dirty.pop((pat, ch), None)
        _note_trigger = {
            "stage": 0,
            "request_id": req_id,
            "pattern": pat,
            "channel": ch,
            "downs": downs,
            "requested_at": now,
        }
        return
    if msg_type == MSG_HINT_MESSAGE and len(payload) >= 1:
        slen = payload[0]
        if len(payload) >= 1 + slen:
            text = payload[1 : 1 + slen].decode("utf-8", errors="replace")
            try:
                ui.setHintMsg(text)
            except Exception:
                pass
        return
    if msg_type == MSG_TRIGGER_SAVE and len(payload) >= 1:
        _pending_save = midi.FPT_SaveNew if payload[0] != 0 else midi.FPT_Save
        _run_pending_save()
        return
    if msg_type == MSG_CANCEL_SAVE:
        _pending_save = None
        return


def OnDirtyMixerTrack(index):
    global _full_mixer_sweep_needed
    if not _daemon_connected:
        return
    if index < 0:
        _full_mixer_sweep_needed = True
    elif index < MAX_MIXER_TRACKS_SCAN:
        _dirty_mixer.add(index)


def OnDirtyChannel(index, flag):
    global _pending_structure_hint
    if not _daemon_connected:
        return
    if index >= 0:
        _dirty_channels.add(index)
    # Inspect FL Studio's exact structural channel flags (CE_New=0, CE_Delete=1, CE_Replace=2);
    # ignore CE_Rename=3 and CE_Select=4 so renaming a channel never trips topology fencing!
    if flag in (getattr(midi, "CE_New", 0), getattr(midi, "CE_Delete", 1), getattr(midi, "CE_Replace", 2)):
        if flag == getattr(midi, "CE_New", 0):
            pname = _orig_plugin_name(index, -1) if index >= 0 else ""
            if pname:
                _pending_structure_hint = f"Added {pname}"
            else:
                cname = ""
                try:
                    cname = str(channels.getChannelName(index, True) or "").strip() if index >= 0 else ""
                except Exception:
                    pass
                _pending_structure_hint = f"Added {cname}" if cname else "Added a channel"
        elif flag == getattr(midi, "CE_Delete", 1):
            _pending_structure_hint = "Removed a channel"
        else:
            pname = _orig_plugin_name(index, -1) if index >= 0 else ""
            _pending_structure_hint = f"Replaced with {pname}" if pname else "Replaced a channel"
        _check_topology_and_playlist(time.monotonic(), force=True)


def OnRefresh(flags):
    global _dirty_steps, _dirty_tempo, _dirty_plugin
    if not _daemon_connected:
        return
    if flags & (midi.HW_Dirty_Mixer_Controls | midi.HW_Dirty_Mixer_Display | midi.HW_Dirty_Names | midi.HW_Dirty_Colors):
        if _dirty_mixer:
            for t in list(_dirty_mixer):
                _scan_mixer_track(t)
            _dirty_mixer.clear()
        else:
            # Always check selected mixer track & tempo quickly (~0.02 ms).
            try:
                _scan_mixer_track(int(mixer.trackNumber()))
            except Exception:
                pass
        _dirty_tempo = True
    if flags & (midi.HW_Dirty_ChannelRack | midi.HW_ChannelEvent | midi.HW_Dirty_Patterns):
        _apply_pending_steps_for_active_pattern()
        now_r = time.monotonic()
        pr_focused = _is_piano_roll_focused()
        dirty_ch_snapshot = list(_dirty_channels)
        if _dirty_channels:
            for ch in dirty_ch_snapshot:
                _scan_channel(ch)
            _dirty_channels.clear()
        else:
            for ch in range(_channel_count()):
                _scan_channel(ch)
        if pr_focused and (flags & (midi.HW_ChannelEvent | midi.HW_Dirty_Patterns)) and now_r >= _note_sync_suppress_until:
            try:
                pat = int(patterns.patternNumber()) & 0xFFFF
                targets = dirty_ch_snapshot if dirty_ch_snapshot else [_selected_channel()]
                for ch in targets:
                    if 0 <= ch < _channel_count():
                        _piano_roll_dirty[(pat, ch & 0xFFFF)] = now_r
            except Exception:
                pass
        _dirty_steps = True
    if flags & midi.HW_Dirty_ControlValues:
        _dirty_tempo = True
        _dirty_plugin = True
    if flags & midi.HW_Dirty_FocusedWindow:
        _check_presence(time.monotonic())

    if _dirty_tempo:
        _scan_tempo()
        _dirty_tempo = False
    _flush_outbound(time.monotonic())


def OnProjectLoad(status):
    global _pending_save, _note_trigger
    _pending_save = None
    _note_trigger = None
    if not _daemon_connected:
        return
    if status == midi.PL_LoadOk:
        _cache.clear()
        _echo_suppress.clear()
        _pending_steps.clear()
        _continuous_pending.clear()
        _discrete_queue.clear()
        _piano_roll_dirty.clear()
        topo = _seed_topology_baseline()
        ch_count, fx_count, topo_hash = topo
        _send_sysex(
            MSG_PROJECT_LOADED,
            struct.pack("<BHHQ", 1, ch_count, fx_count, topo_hash),
            reliable=True,
        )
        _send_hello()
    elif status == getattr(midi, "PL_LoadError", 101):
        topo, _, _ = _compute_topology()
        ch_count, fx_count, topo_hash = topo
        _send_sysex(
            MSG_PROJECT_LOADED,
            struct.pack("<BHHQ", 0, ch_count, fx_count, topo_hash),
            reliable=True,
        )


def OnIdle():
    global _daemon_connected, _dirty_steps, _dirty_plugin, _mixer_sweep_cursor, _full_mixer_sweep_needed
    global _pending_save, _note_trigger
    now = time.monotonic()

    if _daemon_connected and (now - _last_daemon_rx) > DAEMON_SILENCE_S:
        _daemon_connected = False
        _in_flight.clear()
        _pending_save = None
        _note_trigger = None
        return
    if not _daemon_connected:
        return

    # 1. Step note trigger state machine if active.
    if _note_trigger is not None:
        _step_note_trigger(now)
    _run_pending_save()

    global _deferred_tempo
    if _deferred_tempo is not None and not ui.isInPopupMenu():
        val = _deferred_tempo
        _deferred_tempo = None
        _cache[(TAG_TEMPO, 0, 0, 0)] = val
        _echo_suppress[(TAG_TEMPO, 0, 0, 0)] = (val, now + ECHO_SUPPRESS_TTL_S)
        _write_tempo(val)

    # 2. Drain any remaining dirty mixer/channel/step/plugin slices within sub-ms budget.
    if _dirty_mixer:
        for t in list(_dirty_mixer):
            _scan_mixer_track(t)
        _dirty_mixer.clear()
    elif _full_mixer_sweep_needed:
        total = _mixer_track_count()
        end = min(_mixer_sweep_cursor + 16, total)
        for t in range(_mixer_sweep_cursor, end):
            _scan_mixer_track(t)
        if end >= total:
            _mixer_sweep_cursor = 0
            _full_mixer_sweep_needed = False
        else:
            _mixer_sweep_cursor = end

    if _dirty_channels:
        for ch in list(_dirty_channels):
            _scan_channel(ch)
        _dirty_channels.clear()

    if _dirty_steps:
        _scan_active_pattern_meta()
        _scan_steps_active_pattern(
            silent=(_is_piano_roll_focused() or now < _note_sync_suppress_until)
        )
        _dirty_steps = False

    if _piano_roll_dirty and _note_trigger is None and now >= _note_sync_suppress_until:
        try:
            popup_open = bool(ui.isInPopupMenu())
        except Exception:
            popup_open = False
        if not popup_open and not _is_recording():
            ready = [
                (key, ts)
                for key, ts in _piano_roll_dirty.items()
                if (now - ts) >= PIANO_ROLL_DEBOUNCE_S
            ]
            for (pat, ch), _ts in ready:
                del _piano_roll_dirty[(pat, ch)]
                _send_sysex(
                    MSG_PIANO_ROLL_DIRTY,
                    struct.pack("<HH", pat & 0xFFFF, ch & 0xFFFF),
                    reliable=True,
                )

    if _dirty_plugin:
        _scan_focused_plugin_slice()
        _dirty_plugin = False

    _scan_tempo()
    _check_topology_and_playlist(now)
    _check_presence(now)
    _check_recording(now)
    _flush_outbound(now)
    _retransmit_in_flight(now)
