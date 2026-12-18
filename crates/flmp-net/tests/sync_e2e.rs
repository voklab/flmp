use flmp_net::{
    ClientCommand, ClientConfig, ClientEvent, HostCommand, HostConfig, HostEvent, InviteTicket,
    NetMode, SessionClient, SessionHost,
};
use flmp_protocol::{LiveOp, OpValue, Role, TargetId};
use std::time::Duration;
use tokio::time::timeout;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_iroh_host_editor_readonly_and_rehost() {
    let mut host = SessionHost::start(HostConfig {
        session_name: "Collab Beat".into(),
        host_name: "Alice".into(),
        host_color: [255, 80, 80],
        net_mode: NetMode::LocalOnly,
        journal_path: None,
    })
    .await
    .expect("start host");

    // Seed initial host FL state (tempo + mixer master fader).
    host.cmd_tx
        .send(HostCommand::SeedState(vec![
            LiveOp {
                target: TargetId::Tempo,
                value: OpValue::I32(140_000),
                gesture_end: true,
            },
            LiveOp {
                target: TargetId::MixerVolume { track: 1 },
                value: OpValue::F32(0.75),
                gesture_end: true,
            },
        ]))
        .unwrap();

    // Wait for seed commit so snapshot is populated.
    let _ = timeout(Duration::from_secs(8), host.evt_rx.recv())
        .await
        .expect("seed commit event");

    // Encode and decode invite tickets exactly as users copy/paste them.
    let editor_str = host.editor_ticket.encode();
    let viewer_str = host.readonly_ticket.encode();
    let editor_ticket = InviteTicket::decode(&editor_str).unwrap();
    let viewer_ticket = InviteTicket::decode(&viewer_str).unwrap();
    assert_eq!(editor_ticket.role, Role::Editor);
    assert_eq!(viewer_ticket.role, Role::ReadOnly);

    // Connect Bob (Editor) and Eve (ReadOnly viewer).
    let mut bob = SessionClient::connect(
        &editor_ticket,
        ClientConfig {
            name: "Bob".into(),
            color: [80, 180, 255],
            fl_version: "26.2.0".into(),
            net_mode: NetMode::LocalOnly,
            journal_path: None,
        },
    )
    .await
    .expect("bob connect");

    assert_eq!(bob.peer_info.role, Role::Editor);
    assert_eq!(bob.initial_ops.len(), 2);

    let mut eve = SessionClient::connect(
        &viewer_ticket,
        ClientConfig {
            name: "Eve".into(),
            color: [160, 160, 160],
            fl_version: "26.2.0".into(),
            net_mode: NetMode::LocalOnly,
            journal_path: None,
        },
    )
    .await
    .expect("eve connect");
    assert_eq!(eve.peer_info.role, Role::ReadOnly);

    // Bob proposes a step sequencer hit and a mixer volume change.
    bob.cmd_tx
        .send(ClientCommand::ProposeOps(vec![
            LiveOp {
                target: TargetId::StepBit {
                    pattern: 1,
                    channel: 0,
                    step: 4,
                },
                value: OpValue::Bool(true),
                gesture_end: true,
            },
            LiveOp {
                target: TargetId::MixerVolume { track: 1 },
                value: OpValue::F32(0.55),
                gesture_end: true,
            },
        ]))
        .unwrap();

    // Host must receive ApplyToLocalFl for Bob's edit.
    let mut host_got_bob_ops = false;
    for _ in 0..10 {
        let evt = timeout(Duration::from_secs(8), host.evt_rx.recv())
            .await
            .expect("host recv timeout")
            .expect("host evt channel");
        if let HostEvent::ApplyToLocalFl(ops) = evt
            && ops.iter().any(|o| {
                o.target
                    == TargetId::StepBit {
                        pattern: 1,
                        channel: 0,
                        step: 4,
                    }
            })
        {
            host_got_bob_ops = true;
            break;
        }
    }
    assert!(host_got_bob_ops, "host never received Bob's ops");

    // Eve (ReadOnly) must also receive Bob's ops live.
    let mut eve_got_bob_ops = false;
    for _ in 0..10 {
        let evt = timeout(Duration::from_secs(8), eve.evt_rx.recv())
            .await
            .expect("eve recv timeout")
            .expect("eve evt channel");
        if let ClientEvent::ApplyToLocalFl(ops) = evt
            && ops
                .iter()
                .any(|o| o.target == TargetId::MixerVolume { track: 1 })
        {
            eve_got_bob_ops = true;
            break;
        }
    }
    assert!(eve_got_bob_ops, "read-only viewer never received Bob's ops");

    // Verify QUIC datagram preview propagates from Host -> Bob without stream blocking.
    host.cmd_tx
        .send(HostCommand::LocalPreview {
            seq: 1,
            op: LiveOp {
                target: TargetId::ChannelPan { channel: 0 },
                value: OpValue::F32(-0.42),
                gesture_end: false,
            },
        })
        .unwrap();

    // Wait until Bob has received BOTH the unordered QUIC datagram preview AND the reliable
    // stream Commit for his own proposed ops (datagrams can legally overtake reliable streams).
    let host_snap = host.snapshot().await.expect("host snapshot");
    let mut bob_got_preview = false;
    let mut bob_rev = bob.export_mirror().await.expect("bob mirror").rev();
    for _ in 0..20 {
        if bob_got_preview && bob_rev >= host_snap.rev {
            break;
        }
        let evt = timeout(Duration::from_secs(8), bob.evt_rx.recv())
            .await
            .expect("bob recv timeout")
            .expect("bob evt channel");
        match evt {
            ClientEvent::RemotePreview { op, .. }
                if op.target == (TargetId::ChannelPan { channel: 0 }) =>
            {
                bob_got_preview = true;
            }
            ClientEvent::Committed { rev, .. } => {
                bob_rev = bob_rev.max(rev);
            }
            _ => {}
        }
    }
    assert!(bob_got_preview, "bob did not receive host datagram preview");

    // Compare state root hashes across Host and Bob, then simulate Host crash + Bob manual re-host!
    let bob_mirror = bob.export_mirror().await.expect("bob mirror");
    assert_eq!(bob_mirror.rev(), host_snap.rev);
    assert_eq!(bob_mirror.root_hash(), host_snap.root_hash);

    // Host shuts down.
    host.shutdown().await;
    eve.shutdown().await;
    bob.shutdown().await;

    // Bob re-hosts from his local mirror!
    let rehosted = SessionHost::rehost(
        HostConfig {
            session_name: "Collab Beat (Re-hosted)".into(),
            host_name: "Bob".into(),
            host_color: [80, 180, 255],
            net_mode: NetMode::LocalOnly,
            journal_path: None,
        },
        bob_mirror,
    )
    .await
    .expect("rehost");

    let charlie = SessionClient::connect(
        &rehosted.editor_ticket,
        ClientConfig {
            name: "Charlie".into(),
            color: [100, 255, 100],
            fl_version: "26.2.0".into(),
            net_mode: NetMode::LocalOnly,
            journal_path: None,
        },
    )
    .await
    .expect("charlie join rehosted session");

    let charlie_mirror = charlie.export_mirror().await.unwrap();
    assert_eq!(charlie_mirror.root_hash(), host_snap.root_hash);
    assert_eq!(
        charlie_mirror.get(&TargetId::MixerVolume { track: 1 }),
        Some(&OpValue::F32(0.55))
    );

    charlie.shutdown().await;
    rehosted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn baton_checkpoint_delta_cas_stem_notes_and_fl26_2_gate() {
    use flmp_assets::{CasStore, CheckpointDelta, CheckpointStore};
    use flmp_protocol::{AssetOffer, NoteBatch, NoteItem};

    let tmp = std::env::temp_dir().join(format!("flmp_net_bulk_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let host_ckpt = CheckpointStore::open(tmp.join("host_ckpt")).unwrap();
    let bob_ckpt = CheckpointStore::open(tmp.join("bob_ckpt")).unwrap();
    let host_cas = CasStore::open(tmp.join("host_cas")).unwrap();
    let bob_cas = CasStore::open(tmp.join("bob_cas")).unwrap();

    let mut host = SessionHost::start(HostConfig {
        session_name: "Bulk & Notes".into(),
        host_name: "Alice".into(),
        host_color: [255, 100, 100],
        net_mode: NetMode::LocalOnly,
        journal_path: None,
    })
    .await
    .unwrap();

    // 1. Security gate: client running FL 26.1.7 MUST be rejected!
    let rejected = SessionClient::connect(
        &host.editor_ticket,
        ClientConfig {
            name: "OldFL".into(),
            color: [100, 100, 100],
            fl_version: "26.1.7".into(),
            net_mode: NetMode::LocalOnly,
            journal_path: None,
        },
    )
    .await;
    assert!(rejected.is_err(), "FL 26.1.7 must be rejected");

    // 2. Valid FL 26.2.0 editor connects.
    let mut bob = SessionClient::connect(
        &host.editor_ticket,
        ClientConfig {
            name: "Bob".into(),
            color: [80, 180, 255],
            fl_version: "26.2.0".into(),
            net_mode: NetMode::LocalOnly,
            journal_path: None,
        },
    )
    .await
    .unwrap();

    // 3. Host commits a .flp checkpoint -> Bob receives it over -100 priority bulk stream into quarantine.
    let mut flp_bytes = vec![0x5Au8; 64 * 1024];
    flp_bytes[..4].copy_from_slice(b"FLhd");
    let flp_file = tmp.join("beat.flp");
    std::fs::write(&flp_file, &flp_bytes).unwrap();
    let delta = host_ckpt
        .commit_local_flp(&flp_file, 1, "Added chorus")
        .unwrap();

    host.cmd_tx
        .send(HostCommand::CommitCheckpoint {
            checkpoint_rev: delta.checkpoint_rev,
            base_hash: delta.base_hash,
            parent_hash: None,
            mirror_rev: 0,
            new_hash: delta.new_hash,
            uncompressed_size: delta.uncompressed_size,
            summary: delta.summary.clone(),
            required_plugins: vec!["Serum 2".into()],
            bundled_samples: Vec::new(),
            payload: delta.payload.clone(),
        })
        .unwrap();

    let mut got_ckpt = false;
    for _ in 0..10 {
        let evt = timeout(Duration::from_secs(8), bob.evt_rx.recv())
            .await
            .unwrap()
            .unwrap();
        if let ClientEvent::CheckpointReceived {
            checkpoint_rev,
            base_hash,
            new_hash,
            uncompressed_size,
            summary,
            required_plugins,
            payload,
            ..
        } = evt
        {
            assert_eq!(required_plugins, vec!["Serum 2"]);
            let rx_delta = CheckpointDelta {
                checkpoint_rev,
                base_hash,
                new_hash,
                uncompressed_size,
                summary,
                payload,
            };
            let q = bob_ckpt.receive_into_quarantine(&rx_delta).unwrap();
            assert!(!bob_ckpt.approved_base_path().exists());
            let out = bob_ckpt.approve_quarantined(&q, None).unwrap();
            assert_eq!(std::fs::read(out).unwrap(), flp_bytes);
            got_ckpt = true;
            break;
        }
    }
    assert!(got_ckpt, "Bob never received checkpoint delta");
    // Confirm Bob loaded generation 1 so his subsequent note sync matches host generation.
    bob.cmd_tx
        .send(ClientCommand::ConfirmLocalGeneration(1))
        .unwrap();

    // 4. Owner-frozen stem CAS transfer from Host -> Bob.
    let stem_path = tmp.join("serum2_lead_stem.wav");
    let stem_data: Vec<u8> = (0..120_000u32)
        .map(|i| (i.wrapping_mul(17) & 0xFF) as u8)
        .collect();
    std::fs::write(&stem_path, &stem_data).unwrap();
    let manifest = host_cas
        .ingest_file(&stem_path, true, Some("Serum 2".into()))
        .unwrap();
    let offer = AssetOffer {
        file_hash: manifest.file_hash,
        file_name: manifest.file_name.clone(),
        total_bytes: manifest.total_bytes,
        is_stem: true,
        target_plugin: manifest.target_plugin.clone(),
        precompressed: manifest.precompressed,
        chunks: manifest.chunks.iter().map(|c| (c.hash, c.length)).collect(),
    };
    host.cmd_tx.send(HostCommand::AnnounceAsset(offer)).unwrap();

    // Bob receives offer, requests missing chunks, Host serves them over bulk uni stream.
    let mut got_offer = None;
    for _ in 0..10 {
        if let Ok(Some(ClientEvent::AssetAvailable { offer, .. })) =
            timeout(Duration::from_secs(8), bob.evt_rx.recv()).await
        {
            got_offer = Some(offer);
            break;
        }
    }
    let rx_offer = got_offer.expect("Bob did not receive AssetAvailable");
    for &(h, _) in &rx_offer.chunks {
        bob.cmd_tx
            .send(ClientCommand::RequestChunk { hash: h })
            .unwrap();
    }
    // Host handles ChunkRequested events and sends encoded chunks.
    let mut served = 0usize;
    while served < rx_offer.chunks.len() {
        if let Ok(Some(HostEvent::ChunkRequested { hash })) =
            timeout(Duration::from_secs(8), host.evt_rx.recv()).await
        {
            let (compressed, raw_len, data) = host_cas
                .encode_wire_chunk(&hash, rx_offer.precompressed)
                .unwrap();
            host.cmd_tx
                .send(HostCommand::SendCasChunk {
                    hash,
                    raw_len,
                    compressed,
                    data,
                })
                .unwrap();
            served += 1;
        }
    }
    // Bob stores received chunks and materializes the exact stem file!
    let mut rx_chunks = 0usize;
    while rx_chunks < rx_offer.chunks.len() {
        if let Ok(Some(ClientEvent::CasChunkReceived {
            hash,
            raw_len,
            compressed,
            data,
        })) = timeout(Duration::from_secs(8), bob.evt_rx.recv()).await
        {
            bob_cas
                .receive_wire_chunk(&hash, compressed, raw_len as usize, &data)
                .unwrap();
            rx_chunks += 1;
        }
    }
    let materialized = bob_cas
        .materialize_file(&manifest, &tmp.join("bob_samples"))
        .unwrap();
    assert_eq!(std::fs::read(materialized).unwrap(), stem_data);

    // 5. Tier-2 Piano Roll Note sync round-trip (Bob -> Host).
    let batch = NoteBatch {
        pattern: 1,
        channel: 0,
        ppq: 96,
        notes: vec![NoteItem {
            number: 60,
            time: 0,
            length: 48,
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
        }],
    };
    bob.cmd_tx
        .send(ClientCommand::ProposeNotes(batch.clone()))
        .unwrap();

    let mut host_got_notes = false;
    for _ in 0..10 {
        if let Ok(Some(HostEvent::NotesCommitted { batch: rx, .. })) =
            timeout(Duration::from_secs(8), host.evt_rx.recv()).await
        {
            assert_eq!(rx, batch);
            host_got_notes = true;
            break;
        }
    }
    assert!(host_got_notes, "Host never received Bob's Tier-2 NoteBatch");

    bob.shutdown().await;
    host.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn online_probe_starter_project_delivery_and_baton_free_editor_share() {
    use flmp_assets::CheckpointStore;
    use flmp_net::probe_ticket_online;

    let tmp = std::env::temp_dir().join(format!("flmp_net_probe_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let host_ckpt = CheckpointStore::open(tmp.join("host_ckpt")).unwrap();
    let bob_ckpt = CheckpointStore::open(tmp.join("bob_ckpt")).unwrap();

    let mut host = SessionHost::start(HostConfig {
        session_name: "Midnight 808".into(),
        host_name: "Alice".into(),
        host_color: [100, 160, 255],
        net_mode: NetMode::LocalOnly,
        journal_path: None,
    })
    .await
    .unwrap();

    let ticket = host.editor_ticket.clone();

    // 1. Cached session probe reports Online while host is running (and emits NO fake PeerJoined!).
    assert!(
        probe_ticket_online(&ticket, Duration::from_secs(6)).await,
        "live host should probe as Online"
    );

    // 2. Host stages a starter `.flp` project BEFORE any peer joins.
    let starter_bytes =
        b"FLhd\x00\x00\x00\x06\x00\x00\x00\x02\x00\x60FLdt\x00\x00\x00\x04test".to_vec();
    let starter_path = tmp.join("Midnight_808.flp");
    std::fs::write(&starter_path, &starter_bytes).unwrap();
    let d1 = host_ckpt
        .commit_local_flp(&starter_path, 1, "Midnight_808.flp")
        .unwrap();
    assert!(d1.base_hash.is_none());
    host.cmd_tx
        .send(HostCommand::CommitCheckpoint {
            checkpoint_rev: d1.checkpoint_rev,
            base_hash: d1.base_hash,
            parent_hash: None,
            mirror_rev: 0,
            new_hash: d1.new_hash,
            uncompressed_size: d1.uncompressed_size,
            summary: d1.summary,
            required_plugins: Vec::new(),
            bundled_samples: Vec::new(),
            payload: d1.payload,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;

    // 3. Bob joins afterwards and automatically receives the starter `.flp` project!
    let mut bob = SessionClient::connect(
        &ticket,
        ClientConfig {
            name: "Bob".into(),
            color: [80, 220, 150],
            fl_version: "26.2.1".into(),
            net_mode: NetMode::LocalOnly,
            journal_path: None,
        },
    )
    .await
    .unwrap();

    let mut bob_got_starter = false;
    for _ in 0..10 {
        if let Ok(Some(ClientEvent::CheckpointReceived {
            checkpoint_rev,
            base_hash,
            new_hash,
            uncompressed_size,
            summary,
            payload,
            ..
        })) = timeout(Duration::from_secs(8), bob.evt_rx.recv()).await
        {
            let rx = flmp_assets::CheckpointDelta {
                checkpoint_rev,
                base_hash,
                new_hash,
                uncompressed_size,
                summary,
                payload,
            };
            let q = bob_ckpt.receive_into_quarantine(&rx).unwrap();
            let saved = bob_ckpt.approve_quarantined(&q, None).unwrap();
            assert_eq!(std::fs::read(saved).unwrap(), starter_bytes);
            bob_got_starter = true;
            break;
        }
    }
    assert!(
        bob_got_starter,
        "late-joining peer should automatically receive the hosted .flp project"
    );

    // 4. Bob shares an updated `.flp` without manually acquiring any Baton!
    let mut updated_bytes = starter_bytes.clone();
    updated_bytes.extend_from_slice(b"_verse2");
    let updated_path = tmp.join("Midnight_808_v2.flp");
    std::fs::write(&updated_path, &updated_bytes).unwrap();
    let d2 = bob_ckpt
        .commit_local_flp(&updated_path, 2, "Midnight_808_v2.flp")
        .unwrap();
    bob.cmd_tx
        .send(ClientCommand::CommitCheckpoint {
            checkpoint_rev: d2.checkpoint_rev,
            base_hash: d2.base_hash,
            parent_hash: Some(d1.new_hash),
            mirror_rev: 0,
            new_hash: d2.new_hash,
            uncompressed_size: d2.uncompressed_size,
            summary: d2.summary,
            required_plugins: Vec::new(),
            bundled_samples: Vec::new(),
            payload: d2.payload,
        })
        .unwrap();

    let mut host_got_bob_flp = false;
    for _ in 0..10 {
        if let Ok(Some(HostEvent::CheckpointReceived {
            checkpoint_rev,
            is_fork,
            ..
        })) = timeout(Duration::from_secs(8), host.evt_rx.recv()).await
            && checkpoint_rev == 2
        {
            assert!(
                !is_fork,
                "descendant checkpoint with matching parent_hash must not be a fork"
            );
            host_got_bob_flp = true;
            break;
        }
    }
    assert!(
        host_got_bob_flp,
        "editor should be able to share .flp updates without manual baton steps"
    );

    // 5. After shutdown, cached session probe reports Offline (`false`).
    bob.shutdown().await;
    host.shutdown().await;
    assert!(
        !probe_ticket_online(&ticket, Duration::from_millis(700)).await,
        "closed host should probe as Offline"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn simultaneous_saves_never_swap_projects_between_peers_or_host() {
    use flmp_assets::CheckpointStore;

    let tmp = std::env::temp_dir().join(format!("flmp_sim_save_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let mut host = SessionHost::start(HostConfig {
        session_name: "SimSaveTest".into(),
        host_name: "Host".into(),
        host_color: [52, 211, 153],
        net_mode: NetMode::LocalOnly,
        journal_path: None,
    })
    .await
    .expect("start host");

    let host_ckpt = CheckpointStore::open(tmp.join("host_ckpt")).unwrap();
    let base_bytes =
        b"FLhd\x06\x00\x00\x00\x00\x00\x00\x00\x00\x00FLdt\x04\x00\x00\x00base".to_vec();
    let base_path = tmp.join("base.flp");
    std::fs::write(&base_path, &base_bytes).unwrap();
    let d1 = host_ckpt
        .commit_local_flp_portable(&base_path, 1, "base.flp")
        .unwrap();

    host.cmd_tx
        .send(HostCommand::CommitCheckpoint {
            checkpoint_rev: d1.checkpoint_rev,
            base_hash: d1.base_hash,
            parent_hash: None,
            mirror_rev: 0,
            new_hash: d1.new_hash,
            uncompressed_size: d1.uncompressed_size,
            summary: d1.summary.clone(),
            required_plugins: Vec::new(),
            bundled_samples: Vec::new(),
            payload: d1.payload.clone(),
        })
        .unwrap();
    // Wait for initial head promotion to `d1`.
    let mut head_ready = false;
    for _ in 0..10 {
        if let Ok(Some(HostEvent::GenerationChanged {
            head_checkpoint_hash,
            ..
        })) = timeout(Duration::from_secs(5), host.evt_rx.recv()).await
            && head_checkpoint_hash == Some(d1.new_hash)
        {
            head_ready = true;
            break;
        }
    }
    assert!(head_ready, "initial starter checkpoint must become head");

    // Connect two editor peers: Alice and Bob.
    let ticket = host.editor_ticket.clone();
    let mut alice = SessionClient::connect(
        &ticket,
        ClientConfig {
            name: "Alice".into(),
            color: [244, 114, 182],
            fl_version: "26.2.1".into(),
            net_mode: NetMode::LocalOnly,
            journal_path: None,
        },
    )
    .await
    .expect("alice connect");
    let mut bob = SessionClient::connect(
        &ticket,
        ClientConfig {
            name: "Bob".into(),
            color: [167, 139, 250],
            fl_version: "26.2.1".into(),
            net_mode: NetMode::LocalOnly,
            journal_path: None,
        },
    )
    .await
    .expect("bob connect");

    // Drain initial starter checkpoint on both Alice and Bob.
    for client in [&mut alice, &mut bob] {
        let mut got_starter = false;
        for _ in 0..12 {
            if let Ok(Some(ClientEvent::CheckpointReceived { new_hash, .. })) =
                timeout(Duration::from_secs(5), client.evt_rx.recv()).await
                && new_hash == d1.new_hash
            {
                got_starter = true;
                break;
            }
        }
        assert!(got_starter, "client should receive starter checkpoint");
    }

    // 1. Alice and Bob BOTH edit from `d1` without saving, then save simultaneously!
    let alice_ckpt = CheckpointStore::open(tmp.join("alice_ckpt")).unwrap();
    let bob_ckpt = CheckpointStore::open(tmp.join("bob_ckpt")).unwrap();

    let alice_path = tmp.join("alice.flp");
    std::fs::write(
        &alice_path,
        b"FLhd\x06\x00\x00\x00\x00\x00\x00\x00\x00\x00FLdt\x05\x00\x00\x00alice",
    )
    .unwrap();
    let d_alice = alice_ckpt
        .commit_local_flp_portable(&alice_path, 2, "alice.flp")
        .unwrap();

    let bob_path = tmp.join("bob.flp");
    std::fs::write(
        &bob_path,
        b"FLhd\x06\x00\x00\x00\x00\x00\x00\x00\x00\x00FLdt\x03\x00\x00\x00bob",
    )
    .unwrap();
    let d_bob = bob_ckpt
        .commit_local_flp_portable(&bob_path, 2, "bob.flp")
        .unwrap();

    // Alice saves first (parent = d1); host confirms Alice's checkpoint as the winning head.
    alice
        .cmd_tx
        .send(ClientCommand::CommitCheckpoint {
            checkpoint_rev: d_alice.checkpoint_rev,
            base_hash: d_alice.base_hash,
            parent_hash: Some(d1.new_hash),
            mirror_rev: 0,
            new_hash: d_alice.new_hash,
            uncompressed_size: d_alice.uncompressed_size,
            summary: d_alice.summary.clone(),
            required_plugins: Vec::new(),
            bundled_samples: Vec::new(),
            payload: d_alice.payload.clone(),
        })
        .unwrap();

    let mut alice_confirmed = false;
    for _ in 0..16 {
        if let Ok(Some(HostEvent::CheckpointReceived {
            checkpoint_rev,
            author,
            base_hash,
            parent_hash,
            mirror_rev,
            new_hash,
            uncompressed_size,
            summary,
            required_plugins,
            bundled_samples,
            payload,
            is_fork,
        })) = timeout(Duration::from_secs(5), host.evt_rx.recv()).await
            && new_hash == d_alice.new_hash
        {
            assert!(!is_fork);
            host.cmd_tx
                .send(HostCommand::ConfirmRemoteCheckpoint {
                    checkpoint_rev,
                    author,
                    base_hash,
                    parent_hash,
                    mirror_rev,
                    new_hash,
                    uncompressed_size,
                    summary,
                    required_plugins,
                    bundled_samples,
                    payload,
                    promote_head: false,
                })
                .unwrap();
            alice_confirmed = true;
            break;
        }
    }
    assert!(alice_confirmed, "host should receive Alice's checkpoint");

    // Wait until host head advances to `d_alice`.
    let mut alice_head = false;
    for _ in 0..12 {
        if let Ok(Some(HostEvent::GenerationChanged {
            head_checkpoint_hash,
            ..
        })) = timeout(Duration::from_secs(5), host.evt_rx.recv()).await
            && head_checkpoint_hash == Some(d_alice.new_hash)
        {
            alice_head = true;
            break;
        }
    }
    assert!(alice_head, "Alice's save should win as authoritative head");

    // Now Bob's simultaneous save (still claiming parent = d1!) arrives at the host.
    bob.cmd_tx
        .send(ClientCommand::CommitCheckpoint {
            checkpoint_rev: d_bob.checkpoint_rev,
            base_hash: d_bob.base_hash,
            parent_hash: Some(d1.new_hash),
            mirror_rev: 0,
            new_hash: d_bob.new_hash,
            uncompressed_size: d_bob.uncompressed_size,
            summary: d_bob.summary.clone(),
            required_plugins: Vec::new(),
            bundled_samples: Vec::new(),
            payload: d_bob.payload.clone(),
        })
        .unwrap();

    // Host MUST reject Bob's losing simultaneous save (`CheckpointRejected`), NOT emit `CheckpointReceived`!
    let mut bob_rejected = false;
    for _ in 0..12 {
        match timeout(Duration::from_secs(5), host.evt_rx.recv()).await {
            Ok(Some(HostEvent::CheckpointRejected {
                rejected_hash,
                head_checkpoint_hash,
                ..
            })) if rejected_hash == d_bob.new_hash => {
                assert_eq!(head_checkpoint_hash, Some(d_alice.new_hash));
                bob_rejected = true;
                break;
            }
            Ok(Some(HostEvent::CheckpointReceived { new_hash, .. }))
                if new_hash == d_bob.new_hash =>
            {
                panic!("losing simultaneous save from Bob must NEVER be queued on host");
            }
            Ok(Some(_)) => {}
            _ => break,
        }
    }
    assert!(
        bob_rejected,
        "host should emit CheckpointRejected for Bob's losing simultaneous save"
    );

    // 2. Host itself ALSO tries to commit a stale simultaneous save (parent = d1 != d_alice)!
    let host_stale_path = tmp.join("host_stale.flp");
    std::fs::write(
        &host_stale_path,
        b"FLhd\x06\x00\x00\x00\x00\x00\x00\x00\x00\x00FLdt\x04\x00\x00\x00host",
    )
    .unwrap();
    let d_host_stale = host_ckpt
        .commit_local_flp_portable(&host_stale_path, 2, "host_stale.flp")
        .unwrap();

    host.cmd_tx
        .send(HostCommand::CommitCheckpoint {
            checkpoint_rev: d_host_stale.checkpoint_rev,
            base_hash: d_host_stale.base_hash,
            parent_hash: Some(d1.new_hash),
            mirror_rev: 0,
            new_hash: d_host_stale.new_hash,
            uncompressed_size: d_host_stale.uncompressed_size,
            summary: d_host_stale.summary.clone(),
            required_plugins: Vec::new(),
            bundled_samples: Vec::new(),
            payload: d_host_stale.payload.clone(),
        })
        .unwrap();

    let mut host_stale_rejected = false;
    for _ in 0..12 {
        if let Ok(Some(HostEvent::CheckpointRejected {
            rejected_hash,
            head_checkpoint_hash,
            ..
        })) = timeout(Duration::from_secs(5), host.evt_rx.recv()).await
            && rejected_hash == d_host_stale.new_hash
        {
            assert_eq!(head_checkpoint_hash, Some(d_alice.new_hash));
            host_stale_rejected = true;
            break;
        }
    }
    assert!(
        host_stale_rejected,
        "stale simultaneous host commit must be rejected instead of swapping with Alice"
    );

    // 3. Verify Bob receives Alice's winning checkpoint, while Alice NEVER receives Bob's or Host's losing saves!
    let mut bob_got_alice = false;
    for _ in 0..16 {
        if let Ok(Some(ClientEvent::CheckpointReceived {
            new_hash, is_fork, ..
        })) = timeout(Duration::from_secs(5), bob.evt_rx.recv()).await
            && new_hash == d_alice.new_hash
        {
            assert!(!is_fork);
            bob_got_alice = true;
            break;
        }
    }
    assert!(bob_got_alice, "Bob must receive Alice's winning checkpoint");

    // Drain Alice's events for 400ms and assert Alice NEVER receives Bob's or Host's losing forks!
    let deadline = tokio::time::Instant::now() + Duration::from_millis(400);
    while let Ok(Some(ev)) = timeout(
        deadline.saturating_duration_since(tokio::time::Instant::now()),
        alice.evt_rx.recv(),
    )
    .await
    {
        if let ClientEvent::CheckpointReceived { new_hash, .. } = ev {
            assert_ne!(
                new_hash, d_bob.new_hash,
                "winner Alice must NEVER receive Bob's losing simultaneous save"
            );
            assert_ne!(
                new_hash, d_host_stale.new_hash,
                "winner Alice must NEVER receive Host's stale simultaneous save"
            );
        }
    }

    // Authoritative snapshot head must remain Alice's winning save.
    let snap = host.snapshot().await.expect("host snapshot");
    assert_eq!(snap.head_checkpoint_hash, Some(d_alice.new_hash));

    alice.shutdown().await;
    bob.shutdown().await;
    host.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_generation_change_keeps_client_mirror_in_step() {
    let mut host = SessionHost::start(HostConfig {
        session_name: "Generation Reset".into(),
        host_name: "Alice".into(),
        host_color: [255, 80, 80],
        net_mode: NetMode::LocalOnly,
        journal_path: None,
    })
    .await
    .expect("start host");

    host.cmd_tx
        .send(HostCommand::SeedState(vec![LiveOp {
            target: TargetId::Tempo,
            value: OpValue::I32(140_000),
            gesture_end: true,
        }]))
        .unwrap();
    let _ = timeout(Duration::from_secs(8), host.evt_rx.recv())
        .await
        .expect("seed commit event");

    let mut bob = SessionClient::connect(
        &host.editor_ticket,
        ClientConfig {
            name: "Bob".into(),
            color: [80, 180, 255],
            fl_version: "26.2.0".into(),
            net_mode: NetMode::LocalOnly,
            journal_path: None,
        },
    )
    .await
    .expect("bob connects");
    assert!(!bob.export_mirror().await.expect("bob mirror").is_empty());

    host.cmd_tx
        .send(HostCommand::CommitCheckpoint {
            checkpoint_rev: 1,
            base_hash: None,
            parent_hash: None,
            mirror_rev: 0,
            new_hash: [7u8; 32],
            uncompressed_size: 3,
            summary: "Added Sampler".into(),
            required_plugins: Vec::new(),
            bundled_samples: Vec::new(),
            payload: vec![1, 2, 3],
        })
        .unwrap();

    loop {
        let evt = timeout(Duration::from_secs(8), bob.evt_rx.recv())
            .await
            .expect("bob recv timeout")
            .expect("bob evt channel");
        if matches!(evt, ClientEvent::GenerationChanged { .. }) {
            break;
        }
    }

    // The host clears its mirror when a checkpoint starts a new generation; the client must
    // follow on the same message instead of drifting until a snapshot repair.
    let host_snap = host.snapshot().await.expect("host snapshot");
    let bob_mirror = bob.export_mirror().await.expect("bob mirror");
    assert_eq!(bob_mirror.rev(), host_snap.rev);
    assert_eq!(bob_mirror.root_hash(), host_snap.root_hash);

    bob.shutdown().await;
    host.shutdown().await;
}
