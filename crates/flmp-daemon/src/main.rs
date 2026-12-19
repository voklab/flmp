#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! FLMP (`flmp` — FlowLink MultiPlayer) daemon, desktop UI, and CLI.

mod changelog;
mod icon;
mod log_file;
mod prefs;
mod project_removal;
mod session;
mod ui;
mod uninstall;
mod updater;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use flmp_midi::bridge::{
    BridgeEvent, BridgeHandle, list_midi_ports, spawn_live_midi_bridge, spawn_mock_bridge,
};
use flmp_midi::loopback::{ensure_loopback, loopback_status};
use flmp_midi::setup::{install_and_provision, is_fl_studio_running, teardown};
use flmp_midi::{DEFAULT_DAEMON_PORT, DEFAULT_FL_PORT};
use flmp_net::{
    ClientCommand, ClientConfig, ClientEvent, HostCommand, HostConfig, HostEvent, InviteTicket,
    NetMode, SessionClient, SessionHost,
};
use flmp_protocol::OpJournal;
use iroh::RelayUrl;
use std::path::PathBuf;
use std::str::FromStr;
use tracing::{info, warn};

#[derive(Parser)]
#[command(
    name = "flmp",
    version,
    about = "FLMP (FlowLink MultiPlayer) — fast, local-first P2P studio collaboration"
)]
struct Cli {
    /// Custom virtual MIDI daemon port name (Windows loopback A).
    #[arg(long, global = true, default_value = DEFAULT_DAEMON_PORT)]
    daemon_port: String,

    /// Custom virtual MIDI FL port name (Windows loopback B / CoreMIDI virtual port).
    #[arg(long, global = true, default_value = DEFAULT_FL_PORT)]
    fl_port: String,

    /// Launch desktop UI when omitted.
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Open the lightweight FLMP desktop companion window (default when run with no arguments).
    Ui,

    /// Install FL Studio scripts, create the zero-touch virtual MIDI port, and bind FL settings.
    Setup {
        /// Skip writing FL Studio registry / reg.xml settings even when FL Studio is closed.
        #[arg(long)]
        no_registry: bool,
    },

    /// Host a new live multiplayer session headlessly and print shareable invite tickets.
    Host {
        #[arg(long, default_value = "FLMP Session")]
        name: String,

        #[arg(long, default_value = "Host")]
        user: String,

        #[arg(long, default_value = "#ff5555")]
        color: String,

        /// Self-hosted iroh-relay HTTPS URL (optional; zero external servers by default).
        #[arg(long)]
        relay: Option<String>,

        /// Opt in to public encrypted iroh relays for strict NATs / internet play.
        #[arg(long)]
        public_relay: bool,

        /// Use an in-memory simulated FL Studio instead of connecting to real FL Studio.
        #[arg(long)]
        mock_fl: bool,

        /// Path for dirty-only crash-recovery journal.
        #[arg(long)]
        journal: Option<PathBuf>,
    },

    /// Join an existing session headlessly using an `flmp1...` invite ticket.
    Join {
        ticket: String,

        #[arg(long, default_value = "Guest")]
        user: String,

        #[arg(long, default_value = "#55aaff")]
        color: String,

        #[arg(long)]
        relay: Option<String>,

        #[arg(long)]
        public_relay: bool,

        #[arg(long)]
        mock_fl: bool,

        #[arg(long)]
        journal: Option<PathBuf>,
    },

    /// Re-host a session from a saved local op journal after a host crash or disconnect.
    Rehost {
        journal: PathBuf,

        #[arg(long, default_value = "FLMP Re-hosted Session")]
        name: String,

        #[arg(long, default_value = "Host")]
        user: String,

        #[arg(long, default_value = "#55dd88")]
        color: String,

        #[arg(long)]
        relay: Option<String>,

        #[arg(long)]
        public_relay: bool,

        #[arg(long)]
        mock_fl: bool,
    },

    /// Show virtual MIDI transport status, detected ports, and FL Studio script state.
    Status,

    /// Remove the transient virtual MIDI port (and optionally remove installed FL scripts).
    Teardown {
        #[arg(long)]
        remove_scripts: bool,
    },

    /// Instantly revert FLMP to the pre-update working binary & scripts if an update broke anything.
    Rollback,

    /// Automatically remove FLMP's FL Studio scripts, virtual MIDI link, local settings, and app.
    Uninstall {
        /// Confirm uninstallation without prompting.
        #[arg(long)]
        yes: bool,

        /// Keep the FLMP binary/app bundle and only remove scripts, MIDI link, and local settings.
        #[arg(long)]
        keep_app: bool,
    },
}

fn parse_hex_color(s: &str) -> Result<[u8; 3]> {
    let hex = s.trim().trim_start_matches('#');
    if hex.len() != 6 {
        bail!("color must be 6 hex digits (e.g. #ff5555), got {s:?}");
    }
    let r = u8::from_str_radix(&hex[0..2], 16)?;
    let g = u8::from_str_radix(&hex[2..4], 16)?;
    let b = u8::from_str_radix(&hex[4..6], 16)?;
    Ok([r, g, b])
}

fn resolve_net_mode(relay: Option<String>, public_relay: bool) -> Result<NetMode> {
    if let Some(url_str) = relay {
        let url = RelayUrl::from_str(&url_str)
            .map_err(|e| anyhow::anyhow!("invalid relay URL {url_str:?}: {e}"))?;
        Ok(NetMode::CustomRelay(url))
    } else if public_relay {
        Ok(NetMode::PublicRelay)
    } else {
        Ok(NetMode::LocalOnly)
    }
}

fn open_bridge(mock_fl: bool, daemon_port: &str, fl_port: &str) -> Result<BridgeHandle> {
    if mock_fl {
        let (handle, _mock, _inject) = spawn_mock_bridge("MockFL");
        return Ok(handle);
    }
    let info = ensure_loopback(daemon_port, fl_port)
        .context("provisioning virtual MIDI loopback (run `flmp setup` first if needed)")?;
    if info.created_now {
        info!(
            daemon_port,
            fl_port, "created transient Windows MIDI Services loopback pair"
        );
    }
    #[cfg(windows)]
    flmp_midi::bridge::wait_for_port(daemon_port, std::time::Duration::from_secs(3))
        .with_context(|| format!("waiting for MIDI port {daemon_port:?} to appear"))?;
    let handle = spawn_live_midi_bridge(daemon_port, fl_port)?;
    Ok(handle)
}

fn main() -> Result<()> {
    #[cfg(windows)]
    if std::env::args_os().len() > 1 {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn AttachConsole(dw_process_id: u32) -> i32;
        }
        // ATTACH_PARENT_PROCESS = u32::MAX (-1) so CLI commands print cleanly in PowerShell/cmd.
        unsafe {
            let _ = AttachConsole(u32::MAX);
        }
    }

    updater::cleanup_stale_old_binary();

    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os("FLMP_CAPTURE_SCREENSHOTS") {
        return ui::capture_doc_screenshots(std::path::Path::new(&dir));
    }
    let _session_log = log_file::init_logging();

    let cli = Cli::parse();

    // Launch desktop UI on the main OS thread (required by Windows/macOS windowing) with a
    // background multi-threaded Tokio runtime.
    if matches!(cli.command, None | Some(Commands::Ui)) {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        return ui::run_desktop_ui(rt.handle().clone(), cli.daemon_port, cli.fl_port);
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(run_cli(cli))
}

async fn run_cli(cli: Cli) -> Result<()> {
    match cli.command.unwrap() {
        Commands::Ui => unreachable!(),
        Commands::Setup { no_registry } => {
            let report = install_and_provision(
                None,
                Some(&cli.daemon_port),
                Some(&cli.fl_port),
                !no_registry,
            )?;
            println!("FLMP setup complete:");
            println!(
                "  Controller script : {}",
                report.controller_script_path.display()
            );
            println!(
                "  Piano roll script : {}",
                report.pianoroll_script_path.display()
            );
            println!(
                "  Virtual MIDI pair : {:?} <-> {:?} ({})",
                report.loopback.daemon_port,
                report.loopback.fl_port,
                if report.loopback.created_now {
                    "created"
                } else {
                    "already active"
                }
            );
            if report.registry_bound {
                println!("  FL Studio binding : bound automatically");
            } else if report.fl_was_running {
                println!(
                    "  FL Studio binding : FL Studio is running; restart FL once so it discovers the script automatically"
                );
            } else {
                println!(
                    "  FL Studio binding : FL Studio will auto-bind via supportedDevices on startup"
                );
            }
        }
        Commands::Status => {
            let st = loopback_status(&cli.daemon_port, &cli.fl_port)?;
            let (ins, outs) = list_midi_ports().unwrap_or_default();
            println!("FLMP Status:");
            println!(
                "  Virtual MIDI transport         : {}",
                st.transport_available
            );
            println!(
                "  Daemon port ({:?}) exists       : {}",
                cli.daemon_port, st.daemon_port_exists
            );
            println!(
                "  FL port ({:?}) exists           : {}",
                cli.fl_port, st.fl_port_exists
            );
            println!(
                "  FL Studio running              : {}",
                is_fl_studio_running()
            );
            println!("  MIDI inputs  ({:2})              : {:?}", ins.len(), ins);
            println!(
                "  MIDI outputs ({:2})              : {:?}",
                outs.len(),
                outs
            );
        }
        Commands::Teardown { remove_scripts } => {
            let removed = teardown(None, Some(&cli.fl_port), remove_scripts)?;
            println!(
                "FLMP teardown complete (loopback removed: {removed}, scripts removed: {remove_scripts})."
            );
        }
        Commands::Rollback => {
            let root = session::flmp_data_root();
            let fl_port = cli.fl_port.clone();
            match updater::rollback_to_previous_version(
                &root,
                |ctrl_src, pr_src| {
                    session::restore_backed_up_fl_scripts(&fl_port, ctrl_src, pr_src);
                },
                false,
            ) {
                Ok(meta) => {
                    println!(
                        "Reverted FLMP cleanly to previous version ({}).",
                        meta.prev_short_sha
                    );
                }
                Err(msg) => {
                    bail!("{msg}");
                }
            }
        }
        Commands::Uninstall { yes, keep_app } => {
            if !yes {
                println!(
                    "This removes FLMP's FL Studio scripts, virtual MIDI link, local settings, and the FLMP app."
                );
                println!("Your .flp projects and FLMP_Samples audio files are never deleted.");
                println!("Re-run with `flmp uninstall --yes` to proceed.");
                return Ok(());
            }
            let root = session::flmp_data_root();
            match uninstall::run_full_uninstall(&root, &cli.fl_port, !keep_app) {
                Ok(report) => {
                    println!(
                        "FLMP uninstall complete (loopback removed: {}, settings removed: {}, app removal scheduled: {}).",
                        report.loopback_removed, report.data_removed, report.app_removal_scheduled
                    );
                    if let Some(target) = report.app_target_display {
                        println!("  App target: {target}");
                    }
                    if report.fl_was_running {
                        println!(
                            "  Note: FL Studio was running during uninstall; restart FL Studio once."
                        );
                    }
                    if let Some(warn_msg) = report.warning {
                        println!("  Warning: {warn_msg}");
                    }
                }
                Err(msg) => bail!("{msg}"),
            }
        }
        Commands::Host {
            name,
            user,
            color,
            relay,
            public_relay,
            mock_fl,
            journal,
        } => {
            let color_rgb = parse_hex_color(&color)?;
            let net_mode = resolve_net_mode(relay, public_relay)?;
            let journal_path = journal.unwrap_or_else(|| session::default_journal_path("host"));
            let bridge = open_bridge(mock_fl, &cli.daemon_port, &cli.fl_port)?;
            let host = SessionHost::start(HostConfig {
                session_name: name,
                host_name: user,
                host_color: color_rgb,
                net_mode,
                journal_path: Some(journal_path.clone()),
            })
            .await?;
            run_host_loop(host, bridge, journal_path).await?;
        }
        Commands::Rehost {
            journal,
            name,
            user,
            color,
            relay,
            public_relay,
            mock_fl,
        } => {
            let (mirror, op_count, note_count) = OpJournal::replay_into_mirror(&journal)
                .with_context(|| format!("replaying journal {}", journal.display()))?;
            println!(
                "Recovered {op_count} ops and {note_count} piano roll batches (rev {}) from {}",
                mirror.rev(),
                journal.display()
            );
            let color_rgb = parse_hex_color(&color)?;
            let net_mode = resolve_net_mode(relay, public_relay)?;
            let bridge = open_bridge(mock_fl, &cli.daemon_port, &cli.fl_port)?;
            let host = SessionHost::rehost(
                HostConfig {
                    session_name: name,
                    host_name: user,
                    host_color: color_rgb,
                    net_mode,
                    journal_path: Some(journal.clone()),
                },
                mirror,
            )
            .await?;
            run_host_loop(host, bridge, journal).await?;
        }
        Commands::Join {
            ticket,
            user,
            color,
            relay,
            public_relay,
            mock_fl,
            journal,
        } => {
            let parsed = InviteTicket::decode(&ticket)?;
            let color_rgb = parse_hex_color(&color)?;
            let net_mode = resolve_net_mode(relay, public_relay)?;
            let journal_path = journal
                .unwrap_or_else(|| session::session_journal_path("guest", &parsed.host_id_hex()));
            let fl_version = if mock_fl {
                "26.2.0".to_string()
            } else {
                let ver = flmp_midi::setup::detect_installed_fl_version(None)
                    .unwrap_or_else(|| "26.2.0".into());
                if !flmp_protocol::is_fl_version_supported(&ver) {
                    anyhow::bail!(
                        "FL Studio 2026.2 or newer is required for security (detected {ver}). Please update FL Studio."
                    );
                }
                ver
            };
            let bridge = open_bridge(mock_fl, &cli.daemon_port, &cli.fl_port)?;
            let client = SessionClient::connect(
                &parsed,
                ClientConfig {
                    name: user,
                    color: color_rgb,
                    fl_version,
                    net_mode,
                    journal_path: Some(journal_path.clone()),
                },
            )
            .await?;
            run_client_loop(client, bridge, journal_path).await?;
        }
    }

    Ok(())
}

async fn run_host_loop(
    mut host: SessionHost,
    mut bridge: BridgeHandle,
    journal_path: PathBuf,
) -> Result<()> {
    println!("============================================================");
    println!("FLMP Host running  (peer id: {})", host.host_id);
    println!("Journal path     : {}", journal_path.display());
    println!("Editor ticket    :\n  {}", host.editor_ticket.encode());
    println!("Read-only ticket :\n  {}", host.readonly_ticket.encode());
    println!("============================================================");
    println!("Press Ctrl+C to stop hosting cleanly.");

    let mut preview_seq: u32 = 0;
    let mut seeded = false;

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                println!("\nShutting down host...");
                bridge.shutdown();
                host.shutdown().await;
                break;
            }
            Some(bevt) = bridge.evt_rx.recv() => {
                match bevt {
                    BridgeEvent::FlConnected { fl_version, api_version, channel_count, mixer_track_count } => {
                        println!("[FL] Connected: FL Studio {fl_version} (API {api_version}, {channel_count} ch, {mixer_track_count} mixer tracks)");
                        bridge.request_full_sync();
                    }
                    BridgeEvent::FlDisconnected => {
                        println!("[FL] Disconnected (waiting for FL Studio...)");
                    }
                    BridgeEvent::LocalOps(ops) => {
                        if !seeded {
                            seeded = true;
                            let _ = host.cmd_tx.send(HostCommand::SeedState(ops));
                        } else {
                            let mut reliable = Vec::new();
                            for op in ops {
                                if !op.gesture_end && op.target.is_continuous() {
                                    preview_seq = preview_seq.wrapping_add(1);
                                    let _ = host.cmd_tx.send(HostCommand::LocalPreview {
                                        seq: preview_seq,
                                        op: op.clone(),
                                    });
                                }
                                reliable.push(op);
                            }
                            if !reliable.is_empty() {
                                let _ = host.cmd_tx.send(HostCommand::LocalOps(reliable));
                            }
                        }
                    }
                    BridgeEvent::LocalPresence { focused_window, active_pattern, selected_channel, selected_mixer } => {
                        let _ = host.cmd_tx.send(HostCommand::LocalPresence {
                            focused_window: focused_window as i32,
                            active_pattern,
                            selected_channel,
                            selected_mixer,
                        });
                    }
                    BridgeEvent::LocalPianoRollDirty { .. }
                    | BridgeEvent::LocalTopology(_)
                    | BridgeEvent::LocalStructureDirty { .. }
                    | BridgeEvent::ProjectLoaded { .. }
                    | BridgeEvent::LocalRecording(_) => {}
                }
            }
            Some(hevt) = host.evt_rx.recv() => {
                match hevt {
                    HostEvent::PeerJoined(p) => {
                        println!("[NET] Peer joined: {} ({}, role={:?})", p.name, p.id, p.role);
                    }
                    HostEvent::PeerLeft(id) => {
                        println!("[NET] Peer left: {id}");
                    }
                    HostEvent::ApplyToLocalFl(ops) => {
                        bridge.apply_ops(ops);
                    }
                    HostEvent::RemotePreview { op, .. } => {
                        bridge.apply_ops(vec![op]);
                    }
                    HostEvent::RemotePresence(pres) => {
                        bridge.highlight_peer(
                            0x00FFAA55,
                            pres.selected_channel as i16,
                            pres.selected_mixer as i16,
                            1500,
                        );
                    }
                    HostEvent::BatonChanged(holder) => {
                        println!("[NET] Structural baton holder: {holder:?}");
                    }
                    HostEvent::NotesCommitted { actor, batch, .. } => {
                        println!("[NOTES] Received {} notes from {actor} (Pat {}, Ch {})", batch.notes.len(), batch.pattern, batch.channel);
                    }
                    HostEvent::CheckpointReceived { checkpoint_rev, author, summary, .. } => {
                        println!("[CKPT] Quarantined checkpoint #{checkpoint_rev} from {author}: {summary:?}");
                    }
                    HostEvent::CheckpointRejected { author, summary, .. } => {
                        println!("[CKPT] Rejected simultaneous diverged checkpoint from {author}: {summary:?}");
                    }
                    HostEvent::AssetAvailable { offer, .. } => {
                        println!("[ASSET] {} ({} bytes)", offer.file_name, offer.total_bytes);
                    }
                    HostEvent::StructureActivity(n) => {
                        println!("[STRUCT] {} changed structure: {}", n.peer, n.summary);
                    }
                    HostEvent::GenerationChanged { project_generation, .. } => {
                        println!("[NET] Project generation -> {project_generation}");
                    }
                    HostEvent::ChunkRequested { .. }
                    | HostEvent::CasChunkReceived { .. }
                    | HostEvent::Committed { .. } => {}
                }
            }
        }
    }
    Ok(())
}

async fn run_client_loop(
    mut client: SessionClient,
    mut bridge: BridgeHandle,
    journal_path: PathBuf,
) -> Result<()> {
    println!("============================================================");
    println!(
        "Joined session {:?} as {} ({:?})",
        client.session_name, client.peer_info.name, client.peer_info.role
    );
    println!("Recovery journal : {}", journal_path.display());
    println!("============================================================");
    println!("Press Ctrl+C to disconnect cleanly.");

    let mut pending_initial = Some(client.initial_ops.clone());
    let mut preview_seq: u32 = 0;

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                println!("\nDisconnecting...");
                bridge.shutdown();
                client.shutdown().await;
                break;
            }
            Some(bevt) = bridge.evt_rx.recv() => {
                match bevt {
                    BridgeEvent::FlConnected { fl_version, api_version, .. } => {
                        println!("[FL] Connected: FL Studio {fl_version} (API {api_version})");
                        if let Some(init_ops) = pending_initial.take() {
                            if !init_ops.is_empty() {
                                println!("[SYNC] Applying {} initial state entries to FL Studio...", init_ops.len());
                                bridge.apply_ops(init_ops);
                            }
                        } else {
                            let _ = client.cmd_tx.send(ClientCommand::RequestSnapshot);
                        }
                    }
                    BridgeEvent::FlDisconnected => {
                        println!("[FL] Disconnected (waiting for FL Studio...)");
                    }
                    BridgeEvent::LocalOps(ops) => {
                        let mut reliable = Vec::new();
                        for op in ops {
                            if !op.gesture_end && op.target.is_continuous() {
                                preview_seq = preview_seq.wrapping_add(1);
                                let _ = client.cmd_tx.send(ClientCommand::SendPreview {
                                    seq: preview_seq,
                                    op: op.clone(),
                                });
                            }
                            reliable.push(op);
                        }
                        if !reliable.is_empty() {
                            let _ = client.cmd_tx.send(ClientCommand::ProposeOps(reliable));
                        }
                    }
                    BridgeEvent::LocalPresence { focused_window, active_pattern, selected_channel, selected_mixer } => {
                        let _ = client.cmd_tx.send(ClientCommand::SendPresence {
                            focused_window: focused_window as i32,
                            active_pattern,
                            selected_channel,
                            selected_mixer,
                        });
                    }
                    BridgeEvent::LocalPianoRollDirty { .. }
                    | BridgeEvent::LocalTopology(_)
                    | BridgeEvent::LocalStructureDirty { .. }
                    | BridgeEvent::ProjectLoaded { .. }
                    | BridgeEvent::LocalRecording(_) => {}
                }
            }
            Some(cevt) = client.evt_rx.recv() => {
                match cevt {
                    ClientEvent::PeerJoined(p) => {
                        println!("[NET] Peer joined: {} ({}, role={:?})", p.name, p.id, p.role);
                    }
                    ClientEvent::PeerLeft(id) => {
                        println!("[NET] Peer left: {id}");
                    }
                    ClientEvent::ApplyToLocalFl(ops) => {
                        bridge.apply_ops(ops);
                    }
                    ClientEvent::RemotePreview { op, .. } => {
                        bridge.apply_ops(vec![op]);
                    }
                    ClientEvent::RemotePresence(pres) => {
                        bridge.highlight_peer(
                            0x0055AAFF,
                            pres.selected_channel as i16,
                            pres.selected_mixer as i16,
                            1500,
                        );
                    }
                    ClientEvent::OpRejected { target, reason } => {
                        warn!(?target, %reason, "edit rejected by host (reverted)");
                    }
                    ClientEvent::BatonChanged(holder) => {
                        println!("[NET] Structural baton holder: {holder:?}");
                    }
                    ClientEvent::NotesCommitted { actor, batch, .. } => {
                        println!("[NOTES] Received {} notes from {actor} (Pat {}, Ch {})", batch.notes.len(), batch.pattern, batch.channel);
                    }
                    ClientEvent::CheckpointReceived { checkpoint_rev, author, summary, .. } => {
                        println!("[CKPT] Quarantined checkpoint #{checkpoint_rev} from {author}: {summary:?}");
                    }
                    ClientEvent::AssetAvailable { offer, .. } => {
                        println!("[ASSET] {} ({} bytes)", offer.file_name, offer.total_bytes);
                    }
                    ClientEvent::StructureActivity(n) => {
                        println!("[STRUCT] {} changed structure: {}", n.peer, n.summary);
                    }
                    ClientEvent::GenerationChanged { project_generation, .. } => {
                        println!("[NET] Project generation -> {project_generation}");
                    }
                    ClientEvent::ChunkRequested { .. }
                    | ClientEvent::CasChunkReceived { .. }
                    | ClientEvent::Committed { .. } => {}
                    ClientEvent::Disconnected(reason) => {
                        println!(
                            "[NET] Disconnected from host: {reason}\n      To re-host from your latest local state, run:\n      flmp rehost \"{}\"",
                            journal_path.display()
                        );
                        bridge.shutdown();
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}
