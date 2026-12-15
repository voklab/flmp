"""Unit tests for scripts/fl_controller/device_FLMP.py with mocked FL Studio modules."""

import importlib.util
import pathlib
import struct
import sys
import types
import unittest


def install_fl_mocks():
    """Install realistic in-memory stubs for FL Studio's embedded Python modules."""
    state = {
        "tempo_rec": 130_000,
        "mixer_vol": {0: 0.8, 1: 0.8, 2: 0.8, 3: 0.8},
        "mixer_pan": {0: 0.0, 1: 0.0, 2: 0.0, 3: 0.0},
        "mixer_sep": {0: 0.0, 1: 0.0, 2: 0.0, 3: 0.0},
        "mixer_mute": {0: False, 1: False, 2: False, 3: False},
        "mixer_solo": {0: False, 1: False, 2: False, 3: False},
        "mixer_name": {0: "Master", 1: "Insert 1", 2: "Insert 2", 3: "Insert 3"},
        "mixer_color": {0: 0, 1: 0, 2: 0, 3: 0},
        "chan_vol": {0: 0.78, 1: 0.78},
        "chan_pan": {0: 0.0, 1: 0.0},
        "chan_pitch": {0: 0.0, 1: 0.0},
        "chan_mute": {0: False, 1: False},
        "chan_solo": {0: False, 1: False},
        "chan_target": {0: 0, 1: 1},
        "chan_name": {0: "Kick", 1: "Snare"},
        "chan_color": {0: 0, 1: 0},
        "grid": {},  # (pat, ch, step) -> 0/1
        "pattern": 1,
        "selected_channel": 0,
        "selected_mixer": 0,
        "focused_form": 0,
        "sysex_out": [],
        "highlights": [],
    }

    midi = types.ModuleType("midi")
    midi.REC_Tempo = 0x40000005
    midi.REC_GetValue = 1 << 1
    midi.REC_UpdateValue = 1 << 0
    midi.REC_UpdateControl = 1 << 4
    midi.REC_NoSaveUndo = 1 << 15
    midi.REC_InvalidID = 2147483647
    midi.PIM_None = 0
    midi.HW_Dirty_Mixer_Controls = 4
    midi.HW_Dirty_Mixer_Display = 2
    midi.HW_Dirty_Names = 16384
    midi.HW_Dirty_Colors = 8192
    midi.HW_Dirty_ChannelRack = 262144
    midi.HW_ChannelEvent = 65536
    midi.HW_Dirty_Patterns = 1024
    midi.HW_Dirty_ControlValues = 4096
    midi.HW_Dirty_FocusedWindow = 32
    midi.VER_Major = 0
    midi.VER_Minor = 1
    midi.VER_Release = 2
    midi.PL_LoadOk = 100
    midi.CR_HighlightChannels = 1
    midi.widPianoRoll = 3
    midi.widPluginEffect = 6
    midi.widPluginGenerator = 7
    midi.FPT_Menu = 90

    device = types.ModuleType("device")
    device.isAssigned = lambda: True
    device.getName = lambda: "FLMP Link"
    device.getPortNumber = lambda: 236
    device.midiOutSysex = lambda data: state["sysex_out"].append(bytes(data))

    general = types.ModuleType("general")
    general.getVersion = lambda: 45

    def processRECEvent(ev_id, val, flags):
        if ev_id == midi.REC_Tempo:
            if flags & midi.REC_GetValue:
                return state["tempo_rec"]
            if flags & midi.REC_UpdateValue:
                state["tempo_rec"] = int(val)
                return state["tempo_rec"]
        return 0

    general.processRECEvent = processRECEvent

    mixer = types.ModuleType("mixer")
    mixer.trackCount = lambda: 4
    mixer.trackNumber = lambda: state["selected_mixer"]
    mixer.getCurrentTempo = lambda as_int=0: state["tempo_rec"]
    mixer.getTrackVolume = lambda t: state["mixer_vol"][t]
    mixer.setTrackVolume = lambda t, v, pm=0: state["mixer_vol"].__setitem__(t, v)
    mixer.getTrackPan = lambda t: state["mixer_pan"][t]
    mixer.setTrackPan = lambda t, v, pm=0: state["mixer_pan"].__setitem__(t, v)
    mixer.getTrackStereoSep = lambda t: state["mixer_sep"][t]
    mixer.setTrackStereoSep = lambda t, v, pm=0: state["mixer_sep"].__setitem__(t, v)
    mixer.isTrackMuted = lambda t: state["mixer_mute"][t]
    mixer.muteTrack = lambda t: state["mixer_mute"].__setitem__(t, not state["mixer_mute"][t])
    mixer.isTrackSolo = lambda t: state["mixer_solo"][t]
    mixer.soloTrack = lambda t: state["mixer_solo"].__setitem__(t, not state["mixer_solo"][t])
    mixer.getTrackName = lambda t: state["mixer_name"][t]
    mixer.setTrackName = lambda t, s: state["mixer_name"].__setitem__(t, s)
    mixer.getTrackColor = lambda t: state["mixer_color"][t]
    mixer.setTrackColor = lambda t, c: state["mixer_color"].__setitem__(t, c)
    mixer.setRouteTo = lambda s, d, v: None
    mixer.afterRoutingChanged = lambda: None

    channels = types.ModuleType("channels")
    channels.channelCount = lambda global_mode=0: 2
    channels.selectedChannel = lambda a=0, b=0, g=1: state["selected_channel"]
    channels.getChannelVolume = lambda c, g=False: state["chan_vol"][c]
    channels.setChannelVolume = lambda c, v, pm=0, g=False: state["chan_vol"].__setitem__(c, v)
    channels.getChannelPan = lambda c, g=False: state["chan_pan"][c]
    channels.setChannelPan = lambda c, v, pm=0, g=False: state["chan_pan"].__setitem__(c, v)
    channels.getChannelPitch = lambda c, g=False: state["chan_pitch"][c]
    channels.setChannelPitch = lambda c, v, pm=0, g=False: state["chan_pitch"].__setitem__(c, v)
    channels.isChannelMuted = lambda c, g=False: state["chan_mute"][c]
    channels.muteChannel = lambda c, g=False: state["chan_mute"].__setitem__(c, not state["chan_mute"][c])
    channels.isChannelSolo = lambda c, g=False: state["chan_solo"][c]
    channels.soloChannel = lambda c, g=False: state["chan_solo"].__setitem__(c, not state["chan_solo"][c])
    channels.getTargetFxTrack = lambda c, g=False: state["chan_target"][c]
    channels.setTargetFxTrack = lambda c, t, g=False: state["chan_target"].__setitem__(c, t)
    channels.getChannelName = lambda c, g=False: state["chan_name"][c]
    channels.setChannelName = lambda c, s, g=False: state["chan_name"].__setitem__(c, s)
    channels.getChannelColor = lambda c, g=False: state["chan_color"][c]
    channels.setChannelColor = lambda c, v, g=False: state["chan_color"].__setitem__(c, v)
    channels.getGridBit = lambda c, s, g=False: state["grid"].get((state["pattern"], c, s), 0)
    channels.setGridBit = lambda c, s, v, g=False: state["grid"].__setitem__((state["pattern"], c, s), int(v))

    patterns = types.ModuleType("patterns")
    patterns.patternNumber = lambda: state["pattern"]
    patterns.jumpToPattern = lambda p: state.__setitem__("pattern", p)
    patterns.getPatternLength = lambda p: 16
    patterns.setPatternName = lambda p, s: None
    patterns.setPatternColor = lambda p, c: None

    plugins = types.ModuleType("plugins")
    plugins.isValid = lambda idx, slot=-1: False

    transport = types.ModuleType("transport")
    transport.globalTransport = lambda cmd, val: None

    ui = types.ModuleType("ui")
    ui.getVersion = lambda flag: {0: 26, 1: 2, 2: 0}.get(flag, 0)
    ui.getFocused = lambda wid: state["focused_form"] == wid
    ui.getFocusedFormID = lambda: state["focused_form"]
    ui.isInPopupMenu = lambda: False
    ui.crDisplayRect = lambda *args: state["highlights"].append(("cr", args))
    ui.miDisplayRect = lambda *args: state["highlights"].append(("mi", args))

    for name, mod in [
        ("midi", midi),
        ("device", device),
        ("general", general),
        ("mixer", mixer),
        ("channels", channels),
        ("patterns", patterns),
        ("plugins", plugins),
        ("transport", transport),
        ("ui", ui),
    ]:
        sys.modules[name] = mod

    script_path = pathlib.Path(__file__).resolve().parents[1] / "fl_controller" / "device_FLMP.py"
    spec = importlib.util.spec_from_file_location("device_FLMP", script_path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod, state


class FakeEvent:
    def __init__(self, sysex):
        self.sysex = sysex
        self.handled = False


class ControllerTests(unittest.TestCase):
    def test_7bit_and_frame_roundtrip(self):
        ctrl, _ = install_fl_mocks()
        raw = bytes(range(256))
        enc = ctrl.encode_7bit(raw)
        self.assertTrue(all(b < 0x80 for b in enc))
        self.assertEqual(ctrl.decode_7bit(enc), raw)

        payload = b"\x01" + ctrl.encode_op((ctrl.TAG_MIXER_VOL, 2, 0, 0), 0.65, True)
        wire = ctrl.build_frame(ctrl.MSG_OP_BATCH, payload, 42, 11, ctrl.FLAG_NEEDS_ACK)
        self.assertLessEqual(len(wire), 240)
        parsed = ctrl.parse_frame(wire)
        self.assertIsNotNone(parsed)
        mtype, seq, ack, flags, dec_payload = parsed
        self.assertEqual((mtype, seq, ack, flags), (ctrl.MSG_OP_BATCH, 42, 11, ctrl.FLAG_NEEDS_ACK))
        ops = ctrl.decode_op_batch(dec_payload)
        self.assertEqual(len(ops), 1)
        self.assertEqual(ops[0][0], (ctrl.TAG_MIXER_VOL, 2, 0, 0))
        self.assertAlmostEqual(ops[0][1], 0.65, places=5)
        self.assertTrue(ops[0][2])

    def test_full_sync_remote_apply_and_echo_suppression(self):
        ctrl, state = install_fl_mocks()
        ctrl.OnInit()
        state["sysex_out"].clear()

        # Daemon sends RequestFullSync -> FL replies with Ack, Hello (initial connect), and OpBatch snapshot.
        req = ctrl.build_frame(ctrl.MSG_REQUEST_FULL_SYNC, b"", 1, 0, ctrl.FLAG_NEEDS_ACK)
        ev = FakeEvent(req)
        ctrl.OnSysEx(ev)
        self.assertTrue(ev.handled)
        self.assertGreaterEqual(len(state["sysex_out"]), 3)
        first_types = [ctrl.parse_frame(w)[0] for w in state["sysex_out"]]
        self.assertIn(ctrl.MSG_HELLO, first_types)

        # A subsequent RequestFullSync while already connected must NOT re-emit MSG_HELLO
        # (prevents Hello <-> RequestFullSync feedback loop on fast CoreMIDI virtual ports).
        state["sysex_out"].clear()
        req2 = ctrl.build_frame(ctrl.MSG_REQUEST_FULL_SYNC, b"", 2, 0, ctrl.FLAG_NEEDS_ACK)
        ctrl.OnSysEx(FakeEvent(req2))
        second_types = [ctrl.parse_frame(w)[0] for w in state["sysex_out"]]
        self.assertNotIn(ctrl.MSG_HELLO, second_types)
        self.assertIn(ctrl.MSG_OP_BATCH, second_types)

        # Now Daemon sends a remote mixer volume edit (Track 1 -> 0.42) and step bit (Pat 1, Ch 0, Step 4 -> True).
        state["sysex_out"].clear()
        p = (
            bytes((2,))
            + ctrl.encode_op((ctrl.TAG_MIXER_VOL, 1, 0, 0), 0.42, True)
            + ctrl.encode_op((ctrl.TAG_STEP_BIT, 1, 0, 4), True, True)
        )
        remote_frame = ctrl.build_frame(ctrl.MSG_OP_BATCH, p, 3, 1, ctrl.FLAG_NEEDS_ACK)
        ctrl.OnSysEx(FakeEvent(remote_frame))

        self.assertAlmostEqual(state["mixer_vol"][1], 0.42, places=5)
        self.assertEqual(state["grid"][(1, 0, 4)], 1)

        # Clear ACK output, then simulate FL firing OnDirtyMixerTrack + OnRefresh for our own apply!
        state["sysex_out"].clear()
        ctrl.OnDirtyMixerTrack(1)
        ctrl.OnRefresh(sys.modules["midi"].HW_Dirty_Mixer_Controls | sys.modules["midi"].HW_Dirty_ChannelRack)
        # Echo suppression must prevent bouncing the remote apply back to the daemon!
        self.assertEqual(state["sysex_out"], [])

        # Now simulate a genuine LOCAL user edit: move Track 2 volume to 0.25!
        state["mixer_vol"][2] = 0.25
        ctrl.OnDirtyMixerTrack(2)
        ctrl.OnRefresh(sys.modules["midi"].HW_Dirty_Mixer_Controls)
        self.assertEqual(len(state["sysex_out"]), 1)
        mtype, _seq, _ack, _flags, dec_p = ctrl.parse_frame(state["sysex_out"][0])
        self.assertEqual(mtype, ctrl.MSG_OP_BATCH)
        ops = ctrl.decode_op_batch(dec_p)
        self.assertEqual(ops[0][0], (ctrl.TAG_MIXER_VOL, 2, 0, 0))
        self.assertAlmostEqual(ops[0][1], 0.25, places=5)

    def test_piano_roll_edits_do_not_emit_c5_step_bits_and_emit_piano_roll_dirty(self):
        ctrl, state = install_fl_mocks()
        ctrl.OnInit()
        req = ctrl.build_frame(ctrl.MSG_REQUEST_FULL_SYNC, b"", 1, 0, ctrl.FLAG_NEEDS_ACK)
        ctrl.OnSysEx(FakeEvent(req))
        state["sysex_out"].clear()

        # Focus Piano Roll (widPianoRoll = 3) and place notes on Channel 1 (grid bits flip 0 -> 1).
        state["focused_form"] = sys.modules["midi"].widPianoRoll
        state["selected_channel"] = 1
        state["grid"][(1, 1, 0)] = 1
        state["grid"][(1, 1, 6)] = 1

        ctrl.OnDirtyChannel(1, 0)
        ctrl.OnRefresh(sys.modules["midi"].HW_ChannelEvent | sys.modules["midi"].HW_Dirty_Patterns)
        ctrl.OnIdle()

        # Must NOT emit TAG_STEP_BIT (which would create middle-C hits on collaborators)!
        for w in state["sysex_out"]:
            mtype, _seq, _ack, _flags, dec_p = ctrl.parse_frame(w)
            if mtype == ctrl.MSG_OP_BATCH:
                for key, _val, _ge in ctrl.decode_op_batch(dec_p):
                    self.assertNotEqual(key[0], ctrl.TAG_STEP_BIT)

        # Backdate debounce timestamp and run OnIdle -> must emit MSG_PIANO_ROLL_DIRTY(pat=1, ch=1)!
        for k in list(ctrl._piano_roll_dirty.keys()):
            ctrl._piano_roll_dirty[k] -= 1.0
        state["sysex_out"].clear()
        ctrl.OnIdle()

        dirty_msgs = [
            ctrl.parse_frame(w)
            for w in state["sysex_out"]
            if ctrl.parse_frame(w)[0] == ctrl.MSG_PIANO_ROLL_DIRTY
        ]
        self.assertEqual(len(dirty_msgs), 1)
        pat, ch = struct.unpack("<HH", dirty_msgs[0][4])
        self.assertEqual((pat, ch), (1, 1))


if __name__ == "__main__":
    unittest.main()
