//! Cross-language wire compatibility test verifying that Rust (`flmp-protocol`) and
//! Python (`scripts/fl_controller/device_FLMP.py`) encode and decode identical SysEx frames.

use flmp_protocol::sysex::{FLAG_NEEDS_ACK, SysExFrame, SysExMessage};
use flmp_protocol::{LiveOp, OpValue, TargetId};
use std::path::PathBuf;
use std::process::Command;

#[test]
fn rust_and_python_sysex_frames_match_bit_for_bit() {
    let ops = vec![
        LiveOp {
            target: TargetId::Tempo,
            value: OpValue::I32(138_500),
            gesture_end: true,
        },
        LiveOp {
            target: TargetId::MixerVolume { track: 3 },
            value: OpValue::F32(0.625),
            gesture_end: false,
        },
        LiveOp {
            target: TargetId::StepBit {
                pattern: 2,
                channel: 1,
                step: 11,
            },
            value: OpValue::Bool(true),
            gesture_end: true,
        },
        LiveOp {
            target: TargetId::ChannelName { channel: 0 },
            value: OpValue::Text("808 Sub".into()),
            gesture_end: true,
        },
        LiveOp {
            target: TargetId::PluginParam {
                index: 1,
                slot: -1,
                param: 77,
            },
            value: OpValue::F32(0.9125),
            gesture_end: true,
        },
        LiveOp {
            target: TargetId::MixerSlotMute { track: 1, slot: 2 },
            value: OpValue::Bool(false),
            gesture_end: true,
        },
        LiveOp {
            target: TargetId::MixerSlotMix { track: 1, slot: 2 },
            value: OpValue::F32(0.5),
            gesture_end: false,
        },
    ];

    let msg = SysExMessage::OpBatch(ops.clone());
    let (msg_type, payload) = msg.to_frame_parts();
    let rust_frame = SysExFrame {
        msg_type,
        seq: 321,
        ack: 123,
        flags: FLAG_NEEDS_ACK,
        payload,
    };
    let rust_hex: String = rust_frame
        .encode()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();

    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    let test_dir = repo_root.join("scripts").join("tests");

    let py_code = format!(
        r#"
import os, sys
sys.path.insert(0, os.environ["FLMP_TEST_DIR"])
import test_controller
ctrl, _ = test_controller.install_fl_mocks()
raw = bytes.fromhex("{rust_hex}")
parsed = ctrl.parse_frame(raw)
assert parsed is not None, "Python failed to parse Rust frame"
mtype, seq, ack, flags, payload = parsed
assert (mtype, seq, ack, flags) == (3, 321, 123, 1), (mtype, seq, ack, flags)
ops = ctrl.decode_op_batch(payload)
assert len(ops) == 7, len(ops)
assert ops[0] == ((1, 0, 0, 0), 138500, True), ops[0]
assert ops[1][0] == (10, 3, 0, 0) and abs(ops[1][1] - 0.625) < 1e-6 and ops[1][2] is False, ops[1]
assert ops[2] == ((40, 2, 1, 11), True, True), ops[2]
assert ops[3] == ((36, 0, 0, 0), "808 Sub", True), ops[3]
assert ops[4][0] == (50, 1, 65535, 77) and abs(ops[4][1] - 0.9125) < 1e-6 and ops[4][2] is True, ops[4]
assert ops[5] == ((26, 1, 2, 0), False, True), ops[5]
assert ops[6][0] == (27, 1, 2, 0) and abs(ops[6][1] - 0.5) < 1e-6 and ops[6][2] is False, ops[6]

# Now re-encode the exact same ops in Python and print hex for Rust to decode!
out_p = bytearray((len(ops),))
for k, v, ge in ops:
    out_p.extend(ctrl.encode_op(k, v, ge))
py_wire = ctrl.build_frame(ctrl.MSG_OP_BATCH, bytes(out_p), 321, 123, ctrl.FLAG_NEEDS_ACK)
print(py_wire.hex())
"#,
        rust_hex = rust_hex
    );

    #[cfg(windows)]
    let output = Command::new("python")
        .args(["-B", "-c", &py_code])
        .env("FLMP_TEST_DIR", &test_dir)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .or_else(|| {
            Command::new("py")
                .args(["-3", "-B", "-c", &py_code])
                .env("FLMP_TEST_DIR", &test_dir)
                .output()
                .ok()
        })
        .expect("run python on Windows");
    #[cfg(not(windows))]
    let output = Command::new("python3")
        .args(["-B", "-c", &py_code])
        .env("FLMP_TEST_DIR", &test_dir)
        .output()
        .expect("run python3");
    assert!(
        output.status.success(),
        "python interop failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let py_hex = String::from_utf8(output.stdout).unwrap().trim().to_string();
    assert_eq!(
        py_hex, rust_hex,
        "Rust and Python SysEx frames did not match bit-for-bit!"
    );
}
