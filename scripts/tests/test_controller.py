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
        "mixer_polarity": {0: False, 1: False, 2: False, 3: False},
        "mixer_swap_lr": {0: False, 1: False, 2: False, 3: False},
        "mixer_arm": {0: False, 1: False, 2: False, 3: False},
        "mixer_slots": {0: True, 1: True, 2: True, 3: True},
        "mixer_eq_gain": {},
        "mixer_eq_freq": {},
        "mixer_eq_bw": {},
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
        "chan_type": {0: 0, 1: 0},
        "plugin_names": {},  # (idx, slot) -> original plugin name
        "fx_slot_mute": {},  # (track, slot) -> bool
        "fx_slot_mix": {},  # (track, slot) -> float
        "hints": [],
        "grid": {},  # (pat, ch, step) -> 0/1
        "pattern": 1,
        "pattern_beats": {1: 4, 2: 4},
        "selected_channel": 0,
        "selected_mixer": 0,
        "focused_form": 0,
        "active_effect": None,
        "valid_plugins": set(),
        "popup_open": False,
        "menu_events": [],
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
    midi.PM_Stopped = 0
    midi.PM_Playing = 1
    midi.PM_Precount = 2
    midi.PL_Start = 0
    midi.PL_LoadOk = 100
    midi.PL_LoadError = 101
    midi.CE_New = 0
    midi.CE_Delete = 1
    midi.CE_Replace = 2
    midi.CE_Rename = 3
    midi.CE_Select = 4
    midi.CT_Sampler = 0
    midi.CT_GenPlug = 2
    midi.CT_AudioClip = 4
    midi.CR_HighlightChannels = 1
    midi.widMixer = 0
    midi.widChannelRack = 1
    midi.widPlaylist = 2
    midi.widPianoRoll = 3
    midi.widBrowser = 4
    midi.widPluginEffect = 6
    midi.widPluginGenerator = 7
    midi.FPT_Menu = 90
    midi.FPT_Save = 92
    midi.FPT_SaveNew = 93

    device = types.ModuleType("device")
    device.isAssigned = lambda: True
    device.getName = lambda: "FLMP Link"
    device.getPortNumber = lambda: 236
    device.midiOutSysex = lambda data: state["sysex_out"].append(bytes(data))

    general = types.ModuleType("general")
    general.getVersion = lambda: 45
    general.getRecPPQ = lambda: 96
    general.getRecPPB = lambda: 384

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
    mixer.isTrackRevPolarity = lambda t: state["mixer_polarity"][t]

    def revTrackPolarity(t, value=-1):
        if value == -1:
            state["mixer_polarity"][t] = not state["mixer_polarity"][t]
        else:
            state["mixer_polarity"][t] = bool(value)

    mixer.revTrackPolarity = revTrackPolarity
    mixer.isTrackSwapChannels = lambda t: state["mixer_swap_lr"][t]

    def swapTrackChannels(t, value=-1):
        # Official FL API: omitting value (default 0/False in FL 26 stubs) turns swap OFF;
        # passing explicit 0/1 sets exact state.
        if value == -1:
            state["mixer_swap_lr"][t] = False
        else:
            state["mixer_swap_lr"][t] = bool(value)

    mixer.swapTrackChannels = swapTrackChannels
    mixer.isTrackArmed = lambda t: state["mixer_arm"][t]
    mixer.armTrack = lambda t: state["mixer_arm"].__setitem__(t, not state["mixer_arm"][t])
    mixer.isTrackSlotsEnabled = lambda t: state["mixer_slots"][t]
    mixer.enableTrackSlots = lambda t, v=1: state["mixer_slots"].__setitem__(t, bool(v))
    mixer.getEqGain = lambda t, b: state["mixer_eq_gain"].get((t, b), 0.0)
    mixer.setEqGain = lambda t, b, v, pm=0: state["mixer_eq_gain"].__setitem__((t, b), v)
    mixer.getEqFrequency = lambda t, b: state["mixer_eq_freq"].get((t, b), 0.5)
    mixer.setEqFrequency = lambda t, b, v, pm=0: state["mixer_eq_freq"].__setitem__((t, b), v)
    mixer.getEqBandwidth = lambda t, b: state["mixer_eq_bw"].get((t, b), 0.5)
    mixer.setEqBandwidth = lambda t, b, v, pm=0: state["mixer_eq_bw"].__setitem__((t, b), v)
    mixer.getSlotCount = lambda: 10
    mixer.getPluginMuteState = lambda t, s: state["fx_slot_mute"].get((t, s), True)
    mixer.setPluginMuteState = lambda t, s, v: state["fx_slot_mute"].__setitem__((t, s), bool(v))
    mixer.getPluginMixLevel = lambda t, s: state["fx_slot_mix"].get((t, s), 1.0)
    mixer.setPluginMixLevel = lambda t, s, v: state["fx_slot_mix"].__setitem__((t, s), float(v))
    mixer.getActiveEffectIndex = lambda: state["active_effect"]
    mixer.getTrackName = lambda t: state["mixer_name"][t]
    mixer.setTrackName = lambda t, s: state["mixer_name"].__setitem__(t, s)
    mixer.getTrackColor = lambda t: state["mixer_color"][t]
    mixer.setTrackColor = lambda t, c: state["mixer_color"].__setitem__(t, c)
    mixer.setRouteTo = lambda s, d, v: None
    mixer.afterRoutingChanged = lambda: None

    # Official FL Studio channel signatures (enforcing mode / pickupMode / value / useGlobalIndex).
    channels = types.ModuleType("channels")
    channels.channelCount = lambda global_mode=0: len(state["chan_name"])
    channels.getChannelType = lambda c, g=False: state["chan_type"].get(c, 0)
    channels.selectedChannel = lambda a=0, b=0, g=1: state["selected_channel"]
    channels.selectOneChannel = lambda c, g=False: state.__setitem__("selected_channel", c)

    def getChannelVolume(c, mode=0, useGlobalIndex=False):
        if not useGlobalIndex:
            raise AssertionError("getChannelVolume called without useGlobalIndex=True")
        if mode:
            return -5.2  # dB representation when mode=1/True
        return state["chan_vol"][c]

    def setChannelVolume(c, v, pickupMode=0, useGlobalIndex=False):
        if not useGlobalIndex:
            raise AssertionError("setChannelVolume called without useGlobalIndex=True")
        state["chan_vol"][c] = v

    def getChannelPan(c, useGlobalIndex=False):
        if not useGlobalIndex:
            raise AssertionError("getChannelPan called without useGlobalIndex=True")
        return state["chan_pan"][c]

    def setChannelPan(c, v, pickupMode=0, useGlobalIndex=False):
        if not useGlobalIndex:
            raise AssertionError("setChannelPan called without useGlobalIndex=True")
        state["chan_pan"][c] = v

    def getChannelPitch(c, mode=0, useGlobalIndex=False):
        if not useGlobalIndex:
            raise AssertionError("getChannelPitch called without useGlobalIndex=True")
        if mode:
            return 200.0  # cents when mode=1/True
        return state["chan_pitch"][c]

    def setChannelPitch(c, v, mode=0, pickupMode=0, useGlobalIndex=False):
        if not useGlobalIndex:
            raise AssertionError("setChannelPitch called without useGlobalIndex=True")
        if mode != 0 or pickupMode != 0:
            raise AssertionError(f"unexpected mode={mode} pickupMode={pickupMode}")
        state["chan_pitch"][c] = v

    def isChannelMuted(c, useGlobalIndex=False):
        if not useGlobalIndex:
            raise AssertionError("isChannelMuted called without useGlobalIndex=True")
        return state["chan_mute"][c]

    def muteChannel(c, value=-1, useGlobalIndex=False):
        if not useGlobalIndex:
            raise AssertionError("muteChannel called without useGlobalIndex=True")
        if value == -1:
            state["chan_mute"][c] = not state["chan_mute"][c]
        else:
            state["chan_mute"][c] = bool(value)

    def isChannelSolo(c, useGlobalIndex=False):
        if not useGlobalIndex:
            raise AssertionError("isChannelSolo called without useGlobalIndex=True")
        return state["chan_solo"][c]

    def soloChannel(c, value=-1, useGlobalIndex=False):
        if not useGlobalIndex:
            raise AssertionError("soloChannel called without useGlobalIndex=True")
        if value == -1:
            state["chan_solo"][c] = not state["chan_solo"][c]
        else:
            state["chan_solo"][c] = bool(value)

    channels.getChannelVolume = getChannelVolume
    channels.setChannelVolume = setChannelVolume
    channels.getChannelPan = getChannelPan
    channels.setChannelPan = setChannelPan
    channels.getChannelPitch = getChannelPitch
    channels.setChannelPitch = setChannelPitch
    channels.isChannelMuted = isChannelMuted
    channels.muteChannel = muteChannel
    channels.isChannelSolo = isChannelSolo
    channels.soloChannel = soloChannel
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
    patterns.patternCount = lambda: 4
    patterns.patternMax = lambda: 999
    patterns.jumpToPattern = lambda p: state.__setitem__("pattern", p)
    patterns.getPatternLength = lambda p: state["pattern_beats"].get(p, 4)
    patterns.setPatternName = lambda p, s: None
    patterns.setPatternColor = lambda p, c: None

    plugins = types.ModuleType("plugins")
    plugins.isValid = lambda idx, slot=-1: (idx, slot) in state["valid_plugins"]
    plugins.getPluginName = lambda idx, slot=-1, userName=0: state["plugin_names"].get((idx, slot), "")

    transport = types.ModuleType("transport")

    def globalTransport(cmd, val):
        state["menu_events"].append(("transport", cmd, val))
        if cmd == midi.FPT_Menu:
            state["popup_open"] = True

    transport.globalTransport = globalTransport

    ui = types.ModuleType("ui")
    ui.getVersion = lambda flag: {0: 26, 1: 2, 2: 0}.get(flag, 0)
    ui.getFocused = lambda wid: state["focused_form"] == wid
    ui.getFocusedFormID = lambda: state["focused_form"]
    ui.isInPopupMenu = lambda: state["popup_open"]
    ui.showWindow = lambda wid: state["menu_events"].append(("showWindow", wid))
    ui.setFocused = lambda wid: state.__setitem__("focused_form", wid)
    ui.right = lambda: state["menu_events"].append(("right",))
    ui.down = lambda: state["menu_events"].append(("down",))
    ui.enter = lambda: state["menu_events"].append(("enter",))
    ui.crDisplayRect = lambda *args: state["highlights"].append(("cr", args))
    ui.miDisplayRect = lambda *args: state["highlights"].append(("mi", args))
    ui.setHintMsg = lambda msg: state["hints"].append(msg)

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

    def test_channel_and_mixer_api_signatures_and_steps_from_beats(self):
        ctrl, state = install_fl_mocks()
        ctrl.OnInit()
        req = ctrl.build_frame(ctrl.MSG_REQUEST_FULL_SYNC, b"", 1, 0, ctrl.FLAG_NEEDS_ACK)
        ctrl.OnSysEx(FakeEvent(req))

        # Full sync must read normalized channel volume/pitch (not dB/cents) and scan all 16 steps for 4 beats.
        self.assertAlmostEqual(ctrl._cache[(ctrl.TAG_CHAN_VOL, 0, 0, 0)], 0.78, places=5)
        self.assertAlmostEqual(ctrl._cache[(ctrl.TAG_CHAN_PITCH, 0, 0, 0)], 0.0, places=5)
        self.assertIn((ctrl.TAG_STEP_BIT, 1, 0, 15), ctrl._cache)

        # Remote apply: channel pitch, mute ON then OFF, mixer polarity ON then OFF, swap L/R ON then OFF.
        p1 = (
            bytes((4,))
            + ctrl.encode_op((ctrl.TAG_CHAN_PITCH, 0, 0, 0), 0.25, True)
            + ctrl.encode_op((ctrl.TAG_CHAN_MUTE, 0, 0, 0), True, True)
            + ctrl.encode_op((ctrl.TAG_MIXER_POLARITY, 1, 0, 0), True, True)
            + ctrl.encode_op((ctrl.TAG_MIXER_SWAP_LR, 1, 0, 0), True, True)
        )
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_OP_BATCH, p1, 2, 1, ctrl.FLAG_NEEDS_ACK)))
        self.assertAlmostEqual(state["chan_pitch"][0], 0.25, places=5)
        self.assertTrue(state["chan_mute"][0])
        self.assertTrue(state["mixer_polarity"][1])
        self.assertTrue(state["mixer_swap_lr"][1])

        p2 = (
            bytes((3,))
            + ctrl.encode_op((ctrl.TAG_CHAN_MUTE, 0, 0, 0), False, True)
            + ctrl.encode_op((ctrl.TAG_MIXER_POLARITY, 1, 0, 0), False, True)
            + ctrl.encode_op((ctrl.TAG_MIXER_SWAP_LR, 1, 0, 0), False, True)
        )
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_OP_BATCH, p2, 3, 2, ctrl.FLAG_NEEDS_ACK)))
        self.assertFalse(state["chan_mute"][0])
        self.assertFalse(state["mixer_polarity"][1])
        self.assertFalse(state["mixer_swap_lr"][1])

    def test_focused_effect_decode_uses_official_api_and_upper_bits(self):
        ctrl, state = install_fl_mocks()
        state["valid_plugins"].add((5, 2))
        state["focused_form"] = sys.modules["midi"].widPluginEffect
        state["active_effect"] = (5, 2)
        self.assertEqual(ctrl._active_focused_plugin(), (5, 2))

        # Fallback form-ID bit layout: (track << 22) | (slot << 16)
        state["active_effect"] = None
        sys.modules["ui"].getFocused = lambda wid: wid == sys.modules["midi"].widPluginEffect
        sys.modules["ui"].getFocusedFormID = lambda: (5 << 22) | (2 << 16)
        self.assertEqual(ctrl._active_focused_plugin(), (5, 2))

    def test_echo_suppression_does_not_publish_abandoned_value_on_return(self):
        ctrl, state = install_fl_mocks()
        ctrl.OnInit()
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_REQUEST_FULL_SYNC, b"", 1, 0, ctrl.FLAG_NEEDS_ACK)))
        state["sysex_out"].clear()

        # Remote sets mixer track 1 volume to 0.5.
        p = bytes((1,)) + ctrl.encode_op((ctrl.TAG_MIXER_VOL, 1, 0, 0), 0.5, True)
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_OP_BATCH, p, 2, 1, ctrl.FLAG_NEEDS_ACK)))
        state["sysex_out"].clear()

        # Local user drags to 0.6, then immediately returns to 0.5 during the echo suppression window.
        state["mixer_vol"][1] = 0.6
        ctrl.OnDirtyMixerTrack(1)
        ctrl.OnRefresh(sys.modules["midi"].HW_Dirty_Mixer_Controls)
        state["sysex_out"].clear()

        state["mixer_vol"][1] = 0.5
        ctrl.OnDirtyMixerTrack(1)
        ctrl.OnRefresh(sys.modules["midi"].HW_Dirty_Mixer_Controls)

        # Force settle delay to elapse and flush.
        for entry in ctrl._continuous_pending.values():
            entry[1] -= 1.0
        ctrl._flush_outbound(ctrl.time.monotonic())

        # Final settled value MUST be 0.5, never the abandoned 0.6!
        ops = []
        for w in state["sysex_out"]:
            mtype, _, _, _, dec_p = ctrl.parse_frame(w)
            if mtype == ctrl.MSG_OP_BATCH:
                ops.extend(ctrl.decode_op_batch(dec_p))
        self.assertTrue(ops)
        self.assertAlmostEqual(ops[-1][1], 0.5, places=5)

    def test_remote_step_on_other_pattern_does_not_hijack_active_pattern(self):
        ctrl, state = install_fl_mocks()
        ctrl.OnInit()
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_REQUEST_FULL_SYNC, b"", 1, 0, ctrl.FLAG_NEEDS_ACK)))
        state["pattern"] = 1

        # Remote step edit for pattern 2 must NOT jump the user away from pattern 1.
        p = bytes((1,)) + ctrl.encode_op((ctrl.TAG_STEP_BIT, 2, 0, 3), True, True)
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_OP_BATCH, p, 2, 1, ctrl.FLAG_NEEDS_ACK)))
        self.assertEqual(state["pattern"], 1)
        self.assertNotIn((2, 0, 3), state["grid"])

        # When the producer voluntarily switches to pattern 2, the deferred step applies cleanly.
        state["pattern"] = 2
        ctrl.OnRefresh(sys.modules["midi"].HW_Dirty_Patterns)
        self.assertEqual(state["grid"].get((2, 0, 3)), 1)

    def test_note_trigger_aborts_on_missing_channel_and_out_of_order_sysex_rejected(self):
        ctrl, state = install_fl_mocks()
        ctrl.OnInit()
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_REQUEST_FULL_SYNC, b"", 1, 0, ctrl.FLAG_NEEDS_ACK)))

        # Channel 2 does not exist (channelCount == 2 -> valid 0, 1). Must abort without opening menu!
        trig = struct.pack("<IHHB", 7, 1, 2, 2)
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_NOTE_TRIGGER, trig, 2, 1, ctrl.FLAG_NEEDS_ACK)))
        ctrl.OnIdle()
        self.assertEqual(state["menu_events"], [])
        self.assertIsNone(ctrl._note_trigger)

        # FL counts only modified patterns, so an empty project reports 0 while pattern 1 is usable.
        sys.modules["patterns"].patternCount = lambda: 0
        trig = struct.pack("<IHHB", 8, 1, 0, 2)
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_NOTE_TRIGGER, trig, 3, 1, ctrl.FLAG_NEEDS_ACK)))
        ctrl.OnIdle()
        self.assertIn(("transport", sys.modules["midi"].FPT_Menu, 1), state["menu_events"])

        # A pattern number FL Studio cannot hold never reaches the menu.
        state["menu_events"].clear()
        state["popup_open"] = False
        ctrl._note_trigger = None
        trig = struct.pack("<IHHB", 9, 1000, 0, 2)
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_NOTE_TRIGGER, trig, 4, 1, ctrl.FLAG_NEEDS_ACK)))
        ctrl.OnIdle()
        self.assertEqual(state["menu_events"], [])

        # Reliable sequence replay 10 -> 11 -> 10 must NOT revert fader from 0.75 back to 0.25!
        p10 = bytes((1,)) + ctrl.encode_op((ctrl.TAG_MIXER_VOL, 1, 0, 0), 0.25, True)
        p11 = bytes((1,)) + ctrl.encode_op((ctrl.TAG_MIXER_VOL, 1, 0, 0), 0.75, True)
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_OP_BATCH, p10, 10, 0, ctrl.FLAG_NEEDS_ACK)))
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_OP_BATCH, p11, 11, 0, ctrl.FLAG_NEEDS_ACK)))
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_OP_BATCH, p10, 10, 0, ctrl.FLAG_NEEDS_ACK)))
        self.assertAlmostEqual(state["mixer_vol"][1], 0.75, places=5)

        # OnInit must reset reliable seq state so frame 1 after restart is not treated as duplicate.
        ctrl.OnInit()
        p1 = bytes((1,)) + ctrl.encode_op((ctrl.TAG_MIXER_VOL, 1, 0, 0), 0.33, True)
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_OP_BATCH, p1, 11, 0, ctrl.FLAG_NEEDS_ACK)))
        self.assertAlmostEqual(state["mixer_vol"][1], 0.33, places=5)

    def test_note_trigger_is_dropped_when_its_target_is_no_longer_in_front(self):
        ctrl, state = install_fl_mocks()
        ctrl.OnInit()
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_REQUEST_FULL_SYNC, b"", 1, 0, ctrl.FLAG_NEEDS_ACK)))
        midi = sys.modules["midi"]
        trig = struct.pack("<IHHB", 7, 5, 0, 2)

        # Queued behind a popup, then another project loads: the trigger must not reach it.
        state["popup_open"] = True
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_NOTE_TRIGGER, trig, 2, 1, ctrl.FLAG_NEEDS_ACK)))
        ctrl.OnIdle()
        ctrl.OnProjectLoad(midi.PL_Start)
        state["popup_open"] = False
        ctrl.OnIdle()
        self.assertEqual(state["menu_events"], [])

        # The menu is open, but the pattern in front changed before the keys go out.
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_NOTE_TRIGGER, trig, 3, 1, ctrl.FLAG_NEEDS_ACK)))
        ctrl.OnIdle()
        self.assertEqual(state["pattern"], 5)
        state["pattern"] = 2
        ctrl._step_note_trigger(ctrl.time.monotonic() + 1.0)
        self.assertNotIn(("enter",), state["menu_events"])
        self.assertIsNone(ctrl._note_trigger)

        # Same for the selected channel.
        state["popup_open"] = False
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_NOTE_TRIGGER, trig, 4, 1, ctrl.FLAG_NEEDS_ACK)))
        ctrl.OnIdle()
        state["selected_channel"] = 1
        ctrl._step_note_trigger(ctrl.time.monotonic() + 1.0)
        self.assertNotIn(("enter",), state["menu_events"])

    def test_note_trigger_sends_menu_keys_only_when_the_piano_roll_has_focus(self):
        ctrl, state = install_fl_mocks()
        ctrl.OnInit()
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_REQUEST_FULL_SYNC, b"", 1, 0, ctrl.FLAG_NEEDS_ACK)))
        midi = sys.modules["midi"]
        trig = struct.pack("<IHHB", 7, 1, 0, 2)

        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_NOTE_TRIGGER, trig, 2, 1, ctrl.FLAG_NEEDS_ACK)))
        ctrl.OnIdle()
        ctrl._step_note_trigger(ctrl.time.monotonic() + 1.0)
        self.assertEqual(state["menu_events"].count(("enter",)), 1)

        # The Piano Roll did not take focus: a generator plugin window has it, and FL reports
        # that window's channel index as the form id, which is widPianoRoll (3) on channel 3.
        state["popup_open"] = False
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_NOTE_TRIGGER, trig, 3, 1, ctrl.FLAG_NEEDS_ACK)))
        ctrl.OnIdle()
        sys.modules["ui"].getFocused = lambda wid: wid == midi.widPluginGenerator
        sys.modules["ui"].getFocusedFormID = lambda: 3
        ctrl._step_note_trigger(ctrl.time.monotonic() + 1.0)
        self.assertEqual(state["menu_events"].count(("enter",)), 1)
        self.assertIsNone(ctrl._note_trigger)
        self.assertFalse(ctrl._is_piano_roll_focused())

    def test_mixer_eq_arm_and_fx_slots_roundtrip(self):
        ctrl, state = install_fl_mocks()
        ctrl.OnInit()
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_REQUEST_FULL_SYNC, b"", 1, 0, ctrl.FLAG_NEEDS_ACK)))

        p = (
            bytes((5,))
            + ctrl.encode_op((ctrl.TAG_MIXER_EQ_GAIN, 1, 0, 0), 0.35, True)
            + ctrl.encode_op((ctrl.TAG_MIXER_EQ_FREQ, 1, 1, 0), 0.62, True)
            + ctrl.encode_op((ctrl.TAG_MIXER_EQ_BW, 1, 2, 0), 0.44, True)
            + ctrl.encode_op((ctrl.TAG_MIXER_ARM, 1, 0, 0), True, True)
            + ctrl.encode_op((ctrl.TAG_MIXER_SLOTS_ENABLED, 1, 0, 0), False, True)
        )
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_OP_BATCH, p, 2, 1, ctrl.FLAG_NEEDS_ACK)))
        self.assertAlmostEqual(state["mixer_eq_gain"][(1, 0)], 0.35, places=5)
        self.assertAlmostEqual(state["mixer_eq_freq"][(1, 1)], 0.62, places=5)
        self.assertAlmostEqual(state["mixer_eq_bw"][(1, 2)], 0.44, places=5)
        self.assertTrue(state["mixer_arm"][1])
        self.assertFalse(state["mixer_slots"][1])

    def test_structure_change_reports_whether_channels_kept_their_rows(self):
        ctrl, state = install_fl_mocks()
        ctrl.OnInit()
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_REQUEST_FULL_SYNC, b"", 1, 0, ctrl.FLAG_NEEDS_ACK)))

        def rows_kept_flag(names):
            state["chan_name"] = dict(enumerate(names))
            state["chan_color"] = dict.fromkeys(range(len(names)), 0)
            state["sysex_out"].clear()
            ctrl._check_topology_and_playlist(ctrl.time.monotonic(), force=True)
            payloads = [
                ctrl.parse_frame(w)[4]
                for w in state["sysex_out"]
                if ctrl.parse_frame(w)[0] == ctrl.MSG_STRUCTURE_DIRTY
            ]
            self.assertEqual(len(payloads), 1)
            summary_end = 13 + payloads[0][12]
            return payloads[0][summary_end:]

        self.assertEqual(rows_kept_flag(["Kick", "Snare", "Hat"]), b"\x01")
        # A clone lands under its source and moves every later channel down a row.
        self.assertEqual(rows_kept_flag(["Kick", "Kick #2", "Snare", "Hat"]), b"\x00")
        self.assertEqual(rows_kept_flag(["Kick", "Kick #2", "Snare"]), b"\x00")

        # A rename is no structural change and must not make the next one look like a move.
        state["chan_name"][2] = "Clap"
        ctrl._check_topology_and_playlist(ctrl.time.monotonic(), force=True)
        self.assertEqual(rows_kept_flag(["Kick", "Kick #2", "Clap", "Hat"]), b"\x01")

    def test_v3_topology_guard_fx_slot_sync_hints_and_save_trigger(self):
        ctrl, state = install_fl_mocks()
        ctrl.OnInit()
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_REQUEST_FULL_SYNC, b"", 1, 0, ctrl.FLAG_NEEDS_ACK)))
        state["sysex_out"].clear()

        # 1. Renaming a channel (CE_Rename) must NOT emit MSG_STRUCTURE_DIRTY!
        state["chan_name"][0] = "Punchy Kick"
        ctrl.OnDirtyChannel(0, sys.modules["midi"].CE_Rename)
        dirty_msgs = [ctrl.parse_frame(w)[0] for w in state["sysex_out"] if ctrl.parse_frame(w)[0] == ctrl.MSG_STRUCTURE_DIRTY]
        self.assertEqual(dirty_msgs, [])

        # 2. Adding a generator (CE_New) immediately emits MSG_STRUCTURE_DIRTY with plugin name.
        state["chan_name"][2] = "FL Keys"
        state["chan_type"][2] = 2
        state["chan_vol"][2] = 0.78
        state["chan_pan"][2] = 0.0
        state["chan_pitch"][2] = 0.0
        state["chan_mute"][2] = False
        state["chan_solo"][2] = False
        state["chan_target"][2] = 0
        state["chan_color"][2] = 0
        state["valid_plugins"].add((2, -1))
        state["plugin_names"][(2, -1)] = "FL Keys"
        ctrl.OnDirtyChannel(2, sys.modules["midi"].CE_New)
        dirty_frames = [
            ctrl.parse_frame(w)[4]
            for w in state["sysex_out"]
            if ctrl.parse_frame(w)[0] == ctrl.MSG_STRUCTURE_DIRTY
        ]
        self.assertEqual(len(dirty_frames), 1)
        ch_cnt, fx_cnt, _topo_h, slen = struct.unpack_from("<HHQB", dirty_frames[0], 0)
        summary = dirty_frames[0][13 : 13 + slen].decode("utf-8")
        self.assertEqual(ch_cnt, 3)
        self.assertEqual(fx_cnt, 0)
        self.assertIn("FL Keys", summary)

        # 3. Adding a Mixer FX slot is caught on topology scan + FX mix/mute sync round-trips cleanly.
        state["sysex_out"].clear()
        state["valid_plugins"].add((1, 0))
        state["plugin_names"][(1, 0)] = "Fruity Delay 3"
        ctrl._check_topology_and_playlist(ctrl.time.monotonic(), force=True)
        fx_dirty = [
            ctrl.parse_frame(w)[4]
            for w in state["sysex_out"]
            if ctrl.parse_frame(w)[0] == ctrl.MSG_STRUCTURE_DIRTY
        ]
        self.assertEqual(len(fx_dirty), 1)
        self.assertIn(b"Fruity Delay 3", fx_dirty[0])

        fx_ops = (
            bytes((2,))
            + ctrl.encode_op((ctrl.TAG_MIXER_SLOT_MUTE, 1, 0, 0), False, True)
            + ctrl.encode_op((ctrl.TAG_MIXER_SLOT_MIX, 1, 0, 0), 0.42, True)
        )
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_OP_BATCH, fx_ops, 2, 1, ctrl.FLAG_NEEDS_ACK)))
        self.assertFalse(state["fx_slot_mute"][(1, 0)])
        self.assertAlmostEqual(state["fx_slot_mix"][(1, 0)], 0.42, places=5)

        # 4. Hint message & Save trigger & OnProjectLoad(PL_LoadOk) emit expected actions.
        hint_raw = b"Alex added Zenology"
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_HINT_MESSAGE, bytes((len(hint_raw),)) + hint_raw, 3, 1, 0)))
        self.assertEqual(state["hints"][-1], "Alex added Zenology")

        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_TRIGGER_SAVE, b"\x00", 4, 1, ctrl.FLAG_NEEDS_ACK)))
        self.assertIn(("transport", sys.modules["midi"].FPT_Save, 1), state["menu_events"])

        state["sysex_out"].clear()
        ctrl.OnProjectLoad(sys.modules["midi"].PL_LoadOk)
        loaded_frames = [
            ctrl.parse_frame(w)[4]
            for w in state["sysex_out"]
            if ctrl.parse_frame(w)[0] == ctrl.MSG_PROJECT_LOADED
        ]
        self.assertEqual(len(loaded_frames), 1)
        ok_byte, ch_cnt, fx_cnt, _h = struct.unpack_from("<BHHQ", loaded_frames[0], 0)
        self.assertEqual((ok_byte, ch_cnt, fx_cnt), (1, 3, 1))

    def test_save_requested_while_fl_is_busy_runs_once_fl_is_free(self):
        ctrl, state = install_fl_mocks()
        ctrl.OnInit()
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_REQUEST_FULL_SYNC, b"", 1, 0, ctrl.FLAG_NEEDS_ACK)))
        save = ("transport", sys.modules["midi"].FPT_Save, 1)
        trigger_save = ctrl.build_frame(ctrl.MSG_TRIGGER_SAVE, b"\x00", 2, 1, ctrl.FLAG_NEEDS_ACK)

        state["popup_open"] = True
        ctrl.OnSysEx(FakeEvent(trigger_save))
        ctrl.OnIdle()
        self.assertNotIn(save, state["menu_events"])

        state["popup_open"] = False
        sys.modules["transport"].isRecording = lambda: True
        ctrl.OnIdle()
        self.assertNotIn(save, state["menu_events"])

        sys.modules["transport"].isRecording = lambda: False
        ctrl.OnIdle()
        ctrl.OnIdle()
        self.assertEqual(state["menu_events"].count(save), 1)

        state["popup_open"] = True
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_TRIGGER_SAVE, b"\x00", 3, 1, ctrl.FLAG_NEEDS_ACK)))
        ctrl.OnProjectLoad(sys.modules["midi"].PL_Start)
        state["popup_open"] = False
        ctrl.OnIdle()
        self.assertEqual(state["menu_events"].count(save), 1, "a held save must not land in a project that is loading")

        # A save that arrives between the note trigger's menu request and its menu keys waits.
        trig = struct.pack("<IHHB", 7, 1, 0, 2)
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_NOTE_TRIGGER, trig, 4, 1, ctrl.FLAG_NEEDS_ACK)))
        ctrl.OnIdle()
        state["popup_open"] = False
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_TRIGGER_SAVE, b"\x00", 5, 1, ctrl.FLAG_NEEDS_ACK)))
        self.assertEqual(state["menu_events"].count(save), 1)
        ctrl._step_note_trigger(ctrl.time.monotonic() + 1.0)
        ctrl.OnIdle()
        self.assertEqual(state["menu_events"].count(save), 2)

    def test_cancelled_save_does_not_run_once_fl_is_free(self):
        ctrl, state = install_fl_mocks()
        ctrl.OnInit()
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_REQUEST_FULL_SYNC, b"", 1, 0, ctrl.FLAG_NEEDS_ACK)))
        save = ("transport", sys.modules["midi"].FPT_Save, 1)

        sys.modules["transport"].isRecording = lambda: True
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_TRIGGER_SAVE, b"\x00", 2, 1, ctrl.FLAG_NEEDS_ACK)))
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_CANCEL_SAVE, b"", 3, 1, ctrl.FLAG_NEEDS_ACK)))
        sys.modules["transport"].isRecording = lambda: False
        ctrl.OnIdle()
        self.assertNotIn(save, state["menu_events"])

        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_TRIGGER_SAVE, b"\x00", 4, 1, ctrl.FLAG_NEEDS_ACK)))
        self.assertEqual(state["menu_events"].count(save), 1, "a save requested after the cancel still runs")

    def test_reports_a_take_only_while_record_is_armed_and_the_transport_runs(self):
        ctrl, state = install_fl_mocks()
        midi = sys.modules["midi"]
        transport = sys.modules["transport"]
        transport.isRecording = lambda: True
        transport.isPlaying = lambda: midi.PM_Stopped
        ctrl.OnInit()
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_REQUEST_FULL_SYNC, b"", 1, 0, ctrl.FLAG_NEEDS_ACK)))

        def reported():
            frames = [ctrl.parse_frame(w) for w in state["sysex_out"]]
            return [bool(f[4][0]) for f in frames if f[0] == ctrl.MSG_RECORDING_STATE]

        ctrl.OnIdle()
        self.assertEqual(reported(), [False], "record armed with a stopped transport records nothing")

        transport.isPlaying = lambda: midi.PM_Precount
        ctrl.OnIdle()
        ctrl.OnIdle()
        self.assertEqual(reported(), [False, True])

        transport.isPlaying = lambda: midi.PM_Playing
        ctrl.OnIdle()
        self.assertEqual(reported(), [False, True])

        transport.isRecording = lambda: False
        ctrl.OnIdle()
        self.assertEqual(reported(), [False, True, False])

        # The state is repeated so a daemon that restarted or missed a frame catches up.
        ctrl._check_recording(ctrl.time.monotonic() + ctrl.RECORDING_REPEAT_S)
        self.assertEqual(reported(), [False, True, False, False])

    def test_presence_reports_focused_window_not_ambiguous_form_id(self):
        ctrl, state = install_fl_mocks()
        ctrl.OnInit()
        ctrl.OnSysEx(FakeEvent(ctrl.build_frame(ctrl.MSG_REQUEST_FULL_SYNC, b"", 1, 0, ctrl.FLAG_NEEDS_ACK)))
        state["sysex_out"].clear()

        # A focused generator plugin reports its channel index as the form id, which collides
        # with widPianoRoll (3) when it sits on channel 3.
        midi = sys.modules["midi"]
        sys.modules["ui"].getFocused = lambda wid: wid == midi.widPluginGenerator
        sys.modules["ui"].getFocusedFormID = lambda: 3
        ctrl._check_presence(ctrl.time.monotonic() + 1.0)

        presence = [
            ctrl.parse_frame(w)[4]
            for w in state["sysex_out"]
            if ctrl.parse_frame(w)[0] == ctrl.MSG_PRESENCE
        ]
        self.assertEqual(len(presence), 1)
        focused = struct.unpack_from("<h", presence[0], 0)[0]
        self.assertEqual(focused, midi.widPluginGenerator)


if __name__ == "__main__":
    unittest.main()
