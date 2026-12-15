//! Opt-in live end-to-end test against a real FL Studio 2026.2+ installation (Windows 11 & macOS).
//!
//! Run explicitly after `flmp setup`:
//!   cargo test -p flmp-daemon --test live_fl_smoke -- --ignored --nocapture

use flmp_assets::scan_installed_plugins;
use flmp_midi::bridge::{BridgeEvent, spawn_live_midi_bridge};
use flmp_midi::loopback::loopback_status;
use flmp_midi::notes::run_note_sync_roundtrip;
use flmp_midi::setup::{
    default_fl_settings_dir, default_fl_user_data_dir, is_fl_studio_running, piano_roll_scripts_dir,
};
use flmp_midi::{DEFAULT_DAEMON_PORT, DEFAULT_FL_PORT};
use flmp_net::{
    ClientCommand, ClientConfig, HostCommand, HostConfig, HostEvent, NetMode, SessionClient,
    SessionHost,
};
use flmp_protocol::{LiveOp, NoteItem, OpValue, TargetId};
use std::collections::BTreeMap;
use std::process::Command;
use std::time::{Duration, Instant};
use tokio::time::timeout;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "launches real FL Studio 2026 and verifies live bidirectional sync + Piano Roll notes"]
async fn live_fl_studio_2026_bidirectional_sync_smoke() {
    let mut bridge = spawn_live_midi_bridge(DEFAULT_DAEMON_PORT, DEFAULT_FL_PORT)
        .expect("open live MIDI bridge (run `flmp setup` first)");

    if let Ok(st) = loopback_status(DEFAULT_DAEMON_PORT, DEFAULT_FL_PORT) {
        println!(
            "[LIVE] Virtual MIDI status: transport={} daemon_port={} fl_port={}",
            st.transport_available, st.daemon_port_exists, st.fl_port_exists
        );
    }

    if let Ok(user_dir) = default_fl_user_data_dir() {
        let plugins = scan_installed_plugins(&user_dir);
        println!(
            "[LIVE] scan_installed_plugins({}) found {} plugin entries",
            user_dir.display(),
            plugins.len()
        );
        assert!(
            plugins.contains("fruity limiter") || plugins.contains("sampler"),
            "expected built-in FL Studio plugins in scan_installed_plugins"
        );
    }

    let already_running = is_fl_studio_running();
    let allow_attach = std::env::var("FLMP_LIVE_TEST_ALLOW_ATTACH")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    assert!(
        !already_running || allow_attach,
        "Refusing to attach live smoke test to an already-running FL Studio instance (risk of modifying open user work). Close FL Studio first or set FLMP_LIVE_TEST_ALLOW_ATTACH=1 explicitly."
    );
    let t_launch = Instant::now();
    let mut fl_child = if already_running {
        println!(
            "[LIVE] Attaching to already-running FL Studio 2026 instance via CoreMIDI hotplug..."
        );
        None
    } else {
        #[cfg(windows)]
        let fl_exe = r"C:\Program Files\Image-Line\FL Studio 2026\FL64.exe";
        #[cfg(target_os = "macos")]
        let fl_exe = "/Applications/FL Studio 2026.app/Contents/MacOS/OsxFL";
        #[cfg(not(any(windows, target_os = "macos")))]
        let fl_exe = "FL64.exe";

        Some(Command::new(fl_exe).spawn().expect("launch FL Studio 2026"))
    };

    // 1. Wait for zero-touch automatic connection from FL Studio's device_FLMP.py.
    let fl_info = loop {
        let evt = timeout(Duration::from_secs(30), bridge.evt_rx.recv())
            .await
            .expect("timed out waiting for FL Studio 2026 to connect")
            .expect("bridge event channel closed");
        if let BridgeEvent::FlConnected {
            api_version,
            fl_version,
            channel_count,
            mixer_track_count,
        } = evt
        {
            break (api_version, fl_version, channel_count, mixer_track_count);
        }
    };
    println!(
        "[LIVE] FL Studio connected automatically in {:.2}s: version={} api={} channels={} mixer_tracks={}",
        t_launch.elapsed().as_secs_f64(),
        fl_info.1,
        fl_info.0,
        fl_info.2,
        fl_info.3
    );

    // 2. Request full sync snapshot from real FL Studio and collect ops.
    let t_sync = Instant::now();
    bridge.request_full_sync();
    let mut initial_state: BTreeMap<TargetId, OpValue> = BTreeMap::new();
    let sync_deadline = Instant::now() + Duration::from_millis(800);
    while Instant::now() < sync_deadline {
        match timeout(Duration::from_millis(150), bridge.evt_rx.recv()).await {
            Ok(Some(BridgeEvent::LocalOps(ops))) => {
                for op in ops {
                    initial_state.insert(op.target, op.value);
                }
            }
            Ok(Some(_)) => {}
            _ => {
                if !initial_state.is_empty() {
                    break;
                }
            }
        }
    }
    println!(
        "[LIVE] Full sync received {} live targets in {} ms (tempo={:?}, mixer1_vol={:?})",
        initial_state.len(),
        t_sync.elapsed().as_millis(),
        initial_state.get(&TargetId::Tempo),
        initial_state.get(&TargetId::MixerVolume { track: 1 })
    );
    assert!(
        !initial_state.is_empty(),
        "expected initial state snapshot from real FL Studio"
    );

    let orig_tempo = initial_state.get(&TargetId::Tempo).cloned();
    let orig_mixer1_vol = initial_state
        .get(&TargetId::MixerVolume { track: 1 })
        .cloned()
        .unwrap_or(OpValue::F32(0.8));
    let orig_step = initial_state
        .get(&TargetId::StepBit {
            pattern: 1,
            channel: 0,
            step: 0,
        })
        .cloned()
        .unwrap_or(OpValue::Bool(false));

    // 3. Spin up real iroh Host + Guest and push remote edits from Guest -> Host -> real FL Studio!
    let mut host = SessionHost::start(HostConfig {
        session_name: "Live Smoke".into(),
        host_name: "RealFL".into(),
        host_color: [255, 80, 80],
        net_mode: NetMode::LocalOnly,
        journal_path: None,
    })
    .await
    .expect("start iroh host");

    let seed_ops: Vec<LiveOp> = initial_state
        .iter()
        .map(|(&target, value)| LiveOp {
            target,
            value: value.clone(),
            gesture_end: true,
        })
        .collect();
    host.cmd_tx.send(HostCommand::SeedState(seed_ops)).unwrap();
    let _ = timeout(Duration::from_secs(2), host.evt_rx.recv()).await;

    let guest = SessionClient::connect(
        &host.editor_ticket,
        ClientConfig {
            name: "RemoteGuest".into(),
            color: [80, 180, 255],
            fl_version: "26.2.0".into(),
            net_mode: NetMode::LocalOnly,
            journal_path: None,
        },
    )
    .await
    .expect("connect iroh guest");

    let target_vol = match orig_mixer1_vol {
        OpValue::F32(v) if (v - 0.42).abs() < 0.05 => 0.68f32,
        _ => 0.42f32,
    };
    let target_tempo = if orig_tempo == Some(OpValue::I32(128_500)) {
        130_000i32
    } else {
        128_500i32
    };
    let target_step = !matches!(orig_step, OpValue::Bool(true));
    let t_remote = Instant::now();
    guest
        .cmd_tx
        .send(ClientCommand::ProposeOps(vec![
            LiveOp {
                target: TargetId::Tempo,
                value: OpValue::I32(target_tempo),
                gesture_end: true,
            },
            LiveOp {
                target: TargetId::MixerVolume { track: 1 },
                value: OpValue::F32(target_vol),
                gesture_end: true,
            },
            LiveOp {
                target: TargetId::StepBit {
                    pattern: 1,
                    channel: 0,
                    step: 0,
                },
                value: OpValue::Bool(target_step),
                gesture_end: true,
            },
        ]))
        .unwrap();

    // Forward Host's ApplyToLocalFl into real FL Studio bridge!
    let mut forwarded = false;
    for _ in 0..10 {
        if let Ok(Some(HostEvent::ApplyToLocalFl(ops))) =
            timeout(Duration::from_secs(2), host.evt_rx.recv()).await
        {
            bridge.apply_ops(ops);
            forwarded = true;
            break;
        }
    }
    assert!(forwarded, "host did not receive guest edits");
    println!(
        "[LIVE] Guest -> iroh QUIC -> Host -> MIDI dispatch took {} us",
        t_remote.elapsed().as_micros()
    );

    // Give FL 250ms to apply & trigger any OnDirty callbacks, verifying ZERO echo bounce!
    let mut echo_bounces = 0usize;
    let quiet_until = Instant::now() + Duration::from_millis(250);
    while Instant::now() < quiet_until {
        if let Ok(Some(BridgeEvent::LocalOps(ops))) =
            timeout(Duration::from_millis(50), bridge.evt_rx.recv()).await
        {
            for op in ops {
                if op.target == TargetId::Tempo
                    || op.target == (TargetId::MixerVolume { track: 1 })
                    || op.target
                        == (TargetId::StepBit {
                            pattern: 1,
                            channel: 0,
                            step: 0,
                        })
                {
                    println!("[LIVE] Unexpected echo op: {op:?}");
                    echo_bounces += 1;
                }
            }
        }
    }
    println!("[LIVE] Echo bounces observed after remote apply: {echo_bounces}");
    assert_eq!(echo_bounces, 0, "echo suppression failed!");

    // 4. Re-query full sync from real FL Studio to PROVE the values actually changed inside FL!
    bridge.request_full_sync();
    let mut after_state: BTreeMap<TargetId, OpValue> = BTreeMap::new();
    let verify_deadline = Instant::now() + Duration::from_millis(800);
    while Instant::now() < verify_deadline {
        match timeout(Duration::from_millis(150), bridge.evt_rx.recv()).await {
            Ok(Some(BridgeEvent::LocalOps(ops))) => {
                for op in ops {
                    after_state.insert(op.target, op.value);
                }
            }
            Ok(Some(_)) => {}
            _ => {
                if !after_state.is_empty() {
                    break;
                }
            }
        }
    }

    let actual_tempo = after_state.get(&TargetId::Tempo);
    let actual_vol = after_state.get(&TargetId::MixerVolume { track: 1 });
    let actual_step = after_state.get(&TargetId::StepBit {
        pattern: 1,
        channel: 0,
        step: 0,
    });
    println!(
        "[LIVE] Verified inside real FL Studio 2026: tempo={actual_tempo:?}, mixer1_vol={actual_vol:?}, step(1,0,0)={actual_step:?}"
    );
    assert_eq!(
        actual_tempo,
        Some(&OpValue::I32(target_tempo)),
        "FL tempo did not update to {target_tempo}"
    );
    match actual_vol {
        Some(OpValue::F32(v)) => assert!(
            (*v - target_vol).abs() < 0.01,
            "FL mixer 1 volume was {v}, expected ~{target_vol}"
        ),
        other => panic!("unexpected mixer 1 volume from FL: {other:?}"),
    }
    assert_eq!(
        actual_step,
        Some(&OpValue::Bool(target_step)),
        "FL step sequencer bit did not update"
    );

    // Restore live parameters immediately before testing Piano Roll notes so FL stays clean.
    let restore = vec![
        LiveOp {
            target: TargetId::MixerVolume { track: 1 },
            value: OpValue::F32(0.8),
            gesture_end: true,
        },
        LiveOp {
            target: TargetId::StepBit {
                pattern: 1,
                channel: 0,
                step: 0,
            },
            value: OpValue::Bool(false),
            gesture_end: true,
        },
        LiveOp {
            target: TargetId::Tempo,
            value: OpValue::I32(130_000),
            gesture_end: true,
        },
    ];
    bridge.apply_ops(restore);
    tokio::time::sleep(Duration::from_millis(150)).await;

    // 5. Verify Tier-2 Piano Roll note sync roundtrip (`(FLMP notes).pyscript`).
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("osascript")
            .args([
                "-e",
                "tell application id \"com.image-line.flstudio\" to activate",
            ])
            .output();
        // Allow macOS full-screen Space transition (~700ms) to complete before menu trigger.
        tokio::time::sleep(Duration::from_millis(900)).await;
    }
    let pr_dir = piano_roll_scripts_dir(&default_fl_settings_dir().expect("FL settings dir"));
    let orig_notes = run_note_sync_roundtrip(&bridge, &pr_dir, 1, 1, None, Duration::from_secs(3))
        .await
        .expect("read initial piano roll notes");
    if let Some(orig_batch) = orig_notes {
        let test_notes = vec![
            NoteItem {
                number: 60,
                time: 0,
                length: 24,
                group: 0,
                pan: 0.5,
                velocity: 0.8,
                release: 0.5,
                color: 0,
                fcut: 0.5,
                fres: 0.5,
                pitchofs: 0.0,
                slide: false,
                porta: false,
                muted: false,
                selected: false,
                repeats: 0,
            },
            NoteItem {
                number: 64,
                time: 24,
                length: 24,
                group: 0,
                pan: 0.5,
                velocity: 0.85,
                release: 0.5,
                color: 0,
                fcut: 0.5,
                fres: 0.5,
                pitchofs: 0.0,
                slide: false,
                porta: false,
                muted: false,
                selected: false,
                repeats: 0,
            },
            NoteItem {
                number: 67,
                time: 48,
                length: 48,
                group: 0,
                pan: 0.5,
                velocity: 0.9,
                release: 0.5,
                color: 0,
                fcut: 0.5,
                fres: 0.5,
                pitchofs: 0.0,
                slide: false,
                porta: false,
                muted: false,
                selected: false,
                repeats: 0,
            },
        ];
        let t_note = Instant::now();
        let applied = run_note_sync_roundtrip(
            &bridge,
            &pr_dir,
            1,
            1,
            Some(&test_notes),
            Duration::from_secs(3),
        )
        .await
        .expect("write piano roll notes")
        .expect("piano roll write roundtrip returned None (was FL focused?)");
        let write_ms = t_note.elapsed().as_secs_f64() * 1000.0;

        let t_read = Instant::now();
        let readback =
            run_note_sync_roundtrip(&bridge, &pr_dir, 1, 1, None, Duration::from_secs(3))
                .await
                .expect("readback piano roll notes")
                .expect("piano roll readback returned None");
        let read_ms = t_read.elapsed().as_secs_f64() * 1000.0;
        println!(
            "[LIVE] Piano Roll Tier-2 sync verified: wrote {} notes in {:.1}ms, read back {} notes (ppq={}) in {:.1}ms",
            applied.notes.len(),
            write_ms,
            readback.notes.len(),
            readback.ppq,
            read_ms
        );
        assert_eq!(readback.notes.len(), 3);
        assert_eq!(readback.notes[0].number, 60);
        assert_eq!(readback.notes[1].number, 64);
        assert_eq!(readback.notes[2].number, 67);

        // Restore original notes cleanly.
        let _ = run_note_sync_roundtrip(
            &bridge,
            &pr_dir,
            1,
            1,
            Some(&orig_batch.notes),
            Duration::from_secs(3),
        )
        .await;
    } else {
        panic!("Piano Roll Tier-2 note sync returned None even with FL Studio active!");
    }

    // 6. Shut down test peer/host/bridge cleanly.
    guest.shutdown().await;
    host.shutdown().await;
    bridge.shutdown();
    if let Some(mut child) = fl_child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}
