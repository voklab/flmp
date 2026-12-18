# FLMP: Visual Architecture & Developer Guide

This document visualizes how **FLMP (FlowLink MultiPlayer)** connects local FL Studio instances peer-to-peer without cloud servers or DAW patching, and covers local paths, CLI commands, and building from source. For end-user installation and visual click guides, see [flmp.app](https://flmp.app) or [README.md](../README.md).

---

## 1. End-to-End Architecture

Each producer runs FL Studio locally. FLMP bridges FL Studio's official Python scripting interface to a peer-to-peer QUIC mesh (`iroh 1.7`) with end-to-end TLS encryption pinned to the host's Ed25519 identity key.

```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'darkMode': true, 'background': '#09090b', 'primaryColor': '#18181b', 'primaryTextColor': '#f5f5f7', 'primaryBorderColor': '#3f3f46', 'lineColor': '#52525b', 'textColor': '#f5f5f7', 'clusterBkg': '#111114', 'clusterBorder': '#27272a', 'edgeLabelBackground': '#111114'}}}%%
flowchart TB
    subgraph HostPC["Host Machine (Windows 11 or macOS)"]
        HFL["FL Studio 2026.2+"]
        HPY["device_FLMP.py + (FLMP notes).pyscript"]
        HMIDI["Virtual MIDI Loopback (FLMP Link)"]
        HAPP["flmp-daemon (Rust UI + Session Engine)"]
        HSTORE["Local Storage (~/.local/share/flmp or %LOCALAPPDATA%/flmp)"]
        HFL <-->|"Official FL Python API"| HPY
        HPY <-->|"7-bit CRC-16 SysEx (<= 240 B)"| HMIDI
        HMIDI <-->|"midir"| HAPP
        HAPP <-->|"Journals, CAS, Quarantine"| HSTORE
    end

    subgraph Net["Encrypted P2P Transport (iroh 1.7 QUIC)"]
        DIRECT["Direct LAN / NAT Hole-Punch (UDP)"]
        RELAY["Encrypted Public Relay (fallback only, sees ciphertext)"]
    end

    subgraph GuestPC["Collaborator Machine (Windows 11 or macOS)"]
        GAPP["flmp-daemon (Rust UI + Session Engine)"]
        GMIDI["Virtual MIDI Loopback (FLMP Link)"]
        GPY["device_FLMP.py + (FLMP notes).pyscript"]
        GFL["FL Studio 2026.2+"]
        GSTORE["Local Storage + FLMP_Samples"]
        GAPP <-->|"midir"| GMIDI
        GMIDI <-->|"7-bit CRC-16 SysEx (<= 240 B)"| GPY
        GPY <-->|"Official FL Python API"| GFL
        GAPP <-->|"Journals, CAS, Quarantine"| GSTORE
    end

    HAPP <==>|"Pinned Ed25519 TLS + QUIC Streams & Datagrams"| DIRECT
    DIRECT <==>|"Zero Cloud Storage"| GAPP
    HAPP -.->|"Optional Internet Mode"| RELAY
    RELAY -.->|"Encrypted Packets Only"| GAPP

    classDef carbon fill:#18181b,stroke:#3f3f46,stroke-width:1.2px,color:#f5f5f7
    classDef emerald fill:#0d2820,stroke:#10b981,stroke-width:1.5px,color:#ecfdf5
    classDef violet fill:#1e192d,stroke:#a78bfa,stroke-width:1.4px,color:#ede9fe
    classDef amber fill:#27200e,stroke:#eab308,stroke-width:1.4px,color:#fef9c3

    class HFL,GFL,HSTORE,GSTORE carbon
    class HPY,GPY,HMIDI,GMIDI violet
    class HAPP,GAPP,DIRECT emerald
    class RELAY amber

    style HostPC fill:#111114,stroke:#27272a,color:#f5f5f7
    style GuestPC fill:#111114,stroke:#27272a,color:#f5f5f7
    style Net fill:#0b1f1a,stroke:#10b981,color:#6ee7b7
```

---

## 2. Three-Tier Sync Engine

FL Studio exposes different capabilities for live parameters, Piano Roll notes, and full project files. FLMP automatically routes each kind of edit through the fastest safe tier:

```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'darkMode': true, 'background': '#09090b', 'primaryColor': '#18181b', 'primaryTextColor': '#f5f5f7', 'primaryBorderColor': '#3f3f46', 'lineColor': '#52525b', 'textColor': '#f5f5f7', 'clusterBkg': '#111114', 'clusterBorder': '#27272a', 'edgeLabelBackground': '#111114'}}}%%
flowchart LR
    EDIT["Producer Edit in FL Studio"] --> T1
    EDIT --> T2
    EDIT --> T3

    subgraph T1["Tier 1: Live Control Sync (Instant)"]
        T1A["Mixer Faders, Pan, Mute, Solo, FX Slot Mix/Bypass, Tempo, Step Sequencer"]
        T1B["device_FLMP.py -> 240 B SysEx Frame + Generation Fence"]
        T1C["QUIC Control Stream (+100 priority) & Datagrams"]
        T1A --> T1B --> T1C
    end

    subgraph T2["Tier 2: Piano Roll Note Sync (Menu Script)"]
        T2A["Melodies, Chords, Velocity, Pan, Slide Notes"]
        T2B["(FLMP notes).pyscript via Tools -> Scripts Menu"]
        T2C["Focus-Safe Queue (LWW per pattern + channel)"]
        T2A --> T2B --> T2C
    end

    subgraph T3["Tier 3: Project & Audio Sync (1-Click Drop)"]
        T3A["Plugins, Mixer FX, Samples & Playlist Clips (Sync / Ctrl+S)"]
        T3B["zstd Binary Patch Delta + Bundled .wav Manifest -> Quarantine"]
        T3C["Auto-Bundled Samples & Stems -> FastCDC + BLAKE3 CAS"]
        T3A --> T3B
        T3A --> T3C
    end

    T1C --> PEERS["All Connected Collaborators"]
    T2C --> PEERS
    T3B --> PEERS
    T3C --> PEERS

    classDef carbon fill:#18181b,stroke:#52525b,stroke-width:1.2px,color:#f5f5f7
    classDef emerald fill:#0d2820,stroke:#10b981,stroke-width:1.5px,color:#ecfdf5
    classDef violet fill:#1e192d,stroke:#a78bfa,stroke-width:1.4px,color:#ede9fe
    classDef platinum fill:#1f1f24,stroke:#a1a1aa,stroke-width:1.3px,color:#f5f5f7

    class EDIT,PEERS carbon
    class T1A,T1B,T1C emerald
    class T2A,T2B,T2C violet
    class T3A,T3B,T3C platinum

    style T1 fill:#0b1f1a,stroke:#10b981,color:#6ee7b7
    style T2 fill:#171326,stroke:#a78bfa,color:#ddd6fe
    style T3 fill:#151519,stroke:#71717a,color:#e4e4e7
```

---

## 3. Live Session Lifecycle

From starting a session to editing knobs live and sharing a saved `.flp` checkpoint:

```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'darkMode': true, 'background': '#09090b', 'actorBkg': '#18181b', 'actorBorder': '#10b981', 'actorTextColor': '#f5f5f7', 'actorLineColor': '#3f3f46', 'signalColor': '#34d399', 'signalTextColor': '#f5f5f7', 'noteBkgColor': '#0d2820', 'noteBorderColor': '#10b981', 'noteTextColor': '#ecfdf5', 'labelBoxBkgColor': '#18181b', 'labelBoxBorderColor': '#3f3f46', 'labelTextColor': '#f5f5f7', 'activationBkgColor': '#1f1f24', 'activationBorderColor': '#34d399'}}}%%
sequenceDiagram
    participant HFL as Host FL Studio
    participant H as Host FLMP
    participant G as Guest FLMP
    participant GFL as Guest FL Studio

    H->>H: Start Session (Ed25519 Host ID + disk-anchored session .flp)
    H-->>G: User shares flmp1... invite code privately
    G->>H: QUIC Connect (TLS pins Host EndpointId) + Hello(protocol v3, secret, FL >= 26.2)
    H->>H: Derive role strictly from secret (Host / Producer / Listen-Only)
    H-->>G: Welcome(PeerId, full StateMirror snapshot, project_generation, topology)
    G->>GFL: Open Beat in FL Studio -> OnProjectLoad(PL_LoadOk) -> SyncPhase::Live

    Note over HFL,GFL: Live Collaboration (Tier 1)
    GFL->>G: User moves Mixer Track 1 fader or FX mix -> SysEx OpBatch
    G->>H: ProposeOps(project_generation, MixerVolume track=1)
    H->>H: Verify generation + per-peer rate limit + 500 ms control lease
    H-->>G: Committed(rev, root_hash)
    H->>HFL: ApplyToLocalFl(MixerVolume track=1)

    Note over HFL,GFL: Structural Change (Tier 3)
    HFL->>H: Host adds plugin / Mixer FX / .wav sample -> OnDirtyChannel(CE_New)
    H-->>G: Instant StructureActivity notice + auto-claim soft baton + fence live ops
    HFL->>H: Host clicks "Sync New Sounds" (FPT_Save) or presses Ctrl+S / Cmd+S
    H->>H: Auto-bundle new local .wav samples into CAS + compute zstd .flp delta
    H-->>G: Bulk Stream (-100) CAS audio chunks + CheckpointDelta + GenerationChanged
    G->>G: Verify FLhd + BLAKE3 + hold Load button until bundled .wav chunks materialize next to .flp
    G->>GFL: Auto-Load when idle (or user clicks "Load Update in FL") -> LoadingCheckpoint -> OnProjectLoad(PL_LoadOk) -> Live
```

---

## 4. Security & Trust Boundaries

FLMP treats every network peer, invite ticket, `.flp` payload, and audio file as untrusted until verified:

```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'darkMode': true, 'background': '#09090b', 'primaryColor': '#18181b', 'primaryTextColor': '#f5f5f7', 'primaryBorderColor': '#3f3f46', 'lineColor': '#52525b', 'textColor': '#f5f5f7', 'clusterBkg': '#111114', 'clusterBorder': '#27272a', 'edgeLabelBackground': '#111114'}}}%%
flowchart TD
    NET["Untrusted Network Traffic"] --> TLS["iroh Raw-Public-Key TLS (Pinned Host EndpointId)"]
    TLS --> AUTH["Constant-Time Role Secret Check (Producer vs Listen-Only)"]
    AUTH --> LIMITS["Per-Peer Rate Limits + Bounded Network Queues + Frame/Text Caps"]

    LIMITS -->|"Live Ops (Gen-Fenced)"| ENGINE["HostEngine (Read-Only Blocked, Stale Gen Rejected)"]
    LIMITS -->|"Checkpoint .flp"| QUAR["Quarantine Staging (Verified Before Host Promotion)"]
    LIMITS -->|"Audio Asset"| CAS["FastCDC + BLAKE3 CAS Store"]

    subgraph FLPCheck["Project File Safety Gate"]
        QUAR --> MAGIC["Verify FLhd Header + 128 MiB zstd Cap + BLAKE3"]
        MAGIC --> PREFLIGHT["Read-Only Plugin Inspection (Never Probes UNC / SMB / Symlinks)"]
        PREFLIGHT --> GATE["Auto-Load When Idle or Explicit User Load + FL 26.2+ Floor + Backup in FLMP_Backups/"]
    end

    subgraph AudioCheck["Audio File Safety Gate"]
        CAS --> ALLOW["Strict Audio Extension Allowlist (.wav/.flac/.ogg/.mp3/.aif/.m4a)"]
        ALLOW --> NOCLOBBER["Reject Path Traversal/ADS + Non-Clobbering Atomic Write"]
    end

    classDef amber fill:#27200e,stroke:#eab308,stroke-width:1.4px,color:#fef9c3
    classDef emerald fill:#0d2820,stroke:#10b981,stroke-width:1.5px,color:#ecfdf5
    classDef violet fill:#1e192d,stroke:#a78bfa,stroke-width:1.4px,color:#ede9fe
    classDef carbon fill:#18181b,stroke:#52525b,stroke-width:1.2px,color:#f5f5f7

    class NET,QUAR amber
    class TLS,AUTH,ENGINE,GATE,NOCLOBBER emerald
    class LIMITS,MAGIC,PREFLIGHT,CAS,ALLOW violet

    style FLPCheck fill:#151519,stroke:#eab308,color:#fef08a
    style AudioCheck fill:#0b1f1a,stroke:#10b981,color:#6ee7b7
```

---

## 5. Virtual MIDI Loopback Topology (Windows 11 vs macOS)

FLMP avoids third-party virtual MIDI drivers on both operating systems:

```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'darkMode': true, 'background': '#09090b', 'primaryColor': '#18181b', 'primaryTextColor': '#f5f5f7', 'primaryBorderColor': '#3f3f46', 'lineColor': '#52525b', 'textColor': '#f5f5f7', 'clusterBkg': '#111114', 'clusterBorder': '#27272a', 'edgeLabelBackground': '#111114'}}}%%
flowchart LR
    subgraph WIN["Windows 11 (25H2+)"]
        WDAEMON["flmp-daemon"] <-->|"midir"| WPORTA["Windows MIDI Services Loopback A (FLMP Daemon)"]
        WPORTA <-->|"Kernel Loopback Pair"| WPORTB["Windows MIDI Services Loopback B (FLMP Link)"]
        WPORTB <-->|"Controller Port"| WFL["FL Studio 2026.2+"]
    end

    subgraph MAC["macOS 14+ (Apple Silicon)"]
        MDAEMON["flmp-daemon"] <-->|"midir VirtualInput/Output"| MPORT["CoreMIDI In-Process Virtual Port (FLMP Link)"]
        MPORT <-->|"Auto-Bound in reg.xml"| MFL["FL Studio 2026.2+"]
    end

    classDef emerald fill:#0d2820,stroke:#10b981,stroke-width:1.5px,color:#ecfdf5
    classDef violet fill:#1e192d,stroke:#a78bfa,stroke-width:1.4px,color:#ede9fe
    classDef carbon fill:#18181b,stroke:#52525b,stroke-width:1.2px,color:#f5f5f7

    class WDAEMON,MDAEMON emerald
    class WPORTA,WPORTB,MPORT violet
    class WFL,MFL carbon

    style WIN fill:#111114,stroke:#3f3f46,color:#f5f5f7
    style MAC fill:#111114,stroke:#3f3f46,color:#f5f5f7
```

---

## 6. Session State Machine, Topology Fencing & Crash Recovery

Every committed live op and Piano Roll note batch is buffered and flushed lazily (dirty-only, zero idle disk writes, flushed every 10 s and on clean shutdown with `sync_data()` / `fsync`) to a v2 `.flmj` write-ahead log and included in `StateMirror::root_hash` for 1 Hz drift detection.

To prevent silent cross-plugin overwrites (e.g., two collaborators adding different instruments on Channel Rack row #2 before saving), FLMP tracks an explicit per-session `SyncPhase` (`Live`, `AwaitingProjectLoad`, `LoadingCheckpoint`, `OutOfStep`) alongside a host-assigned `project_generation` and an FNV-1a structural topology fingerprint over global channels and Mixer FX slots. Stale-generation live ops and notes are rejected on the host and fenced locally until both machines reload onto the same `.flp` generation (`OnProjectLoad(PL_LoadOk)`).

### Known Tradeoffs & Platform Limits (Honest Boundaries)

- **FL Studio official API limits (structural edits):** FL Studio's official MIDI Controller API does not expose functions to instantiate/delete generators or Mixer FX, load `.wav` files into Sampler/Playlist, or read a sampler's disk path live. FLMP never uses undocumented/private APIs or binary `.flp` mutation; instead, it detects structural edits via `OnDirtyChannel` / topology fingerprinting, auto-bundles new local `.wav` samples from the saved `.flp`, and delivers verified 1-click `.flp` reloads.
- **Piano Roll sync tradeoff:** Because FL Studio exposes Piano Roll notes exclusively to `flpianoroll` menu scripts, Tier-2 note sync invokes `(FLMP notes).pyscript` via FL Studio's Tools -> Scripts menu automation (a fixed key sequence that cannot read which entry is highlighted, so two identical copies of the script are installed next to each other to cover the one-entry shift before any script has run in a fresh FL Studio; waits until FL is focused and idle, switches to the target pattern/channel, and uses last-writer-wins per `(pattern, channel)`).
- **Rate limits & bounded queues:** All network-facing queues on both Host (`PEER_OUTBOUND_QUEUE_CAP = 512`, `PEER_INBOUND_QUEUE_CAP = 2048`) and Client (`1024` stream / `256` datagram / `64` bulk / `512` outbound) are bounded, and the host enforces per-peer rate limits across snapshots (`1 / 2 s`), live op batches (`60 / s`, `512 ops / s`), Piano Roll notes (`10 / s`), asset offers (`30 / s`), chunk requests (`400 / s`), control messages (`20 / s`), and datagrams (`120 / s`). Local in-process UI/controller channels remain unbounded for responsiveness.
- **Release signing:** Community GitHub Releases binaries are currently **unsigned** (macOS ad-hoc signed, Windows unsigned) with SHA-256 checksums published on the release page until Apple Developer ID and Windows Authenticode certificates are provisioned.

```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'darkMode': true, 'background': '#09090b', 'primaryColor': '#0d2820', 'primaryTextColor': '#ecfdf5', 'primaryBorderColor': '#10b981', 'lineColor': '#34d399', 'textColor': '#f5f5f7', 'edgeLabelBackground': '#111114'}}}%%
stateDiagram-v2
    [*] --> Idle
    Idle --> Hosting: Start Session / Resume
    Idle --> Joined: Join with flmp1... Invite

    Hosting --> Hosting: Order Ops & Notes + Flush fsync'd .flmj WAL
    Joined --> Joined: Mirror Ops & Notes + Flush fsync'd .flmj WAL

    Hosting --> Idle: End Session
    Joined --> Idle: Leave / Host Offline

    Idle --> Hosting: Rehost from saved .flmj journal
    Idle --> [*]: Built-in Uninstall (removes scripts, MIDI link, data & app)
```

---

## 7. Workspace Crate Dependency Graph

```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'darkMode': true, 'background': '#09090b', 'primaryColor': '#18181b', 'primaryTextColor': '#f5f5f7', 'primaryBorderColor': '#3f3f46', 'lineColor': '#52525b', 'textColor': '#f5f5f7', 'edgeLabelBackground': '#111114'}}}%%
graph LR
    DAEMON["flmp-daemon (UI, CLI, Session Runtime, Updater, Uninstaller)"]
    MIDI["flmp-midi (Windows MIDI2, CoreMIDI, Setup, Note Runner)"]
    NET["flmp-net (iroh QUIC, Tickets, Host/Client, Probes)"]
    ASSETS["flmp-assets (FastCDC CAS, zstd .flp Deltas, Inspector)"]
    PROTO["flmp-protocol (I/O-Free StateMirror, HostEngine, SysEx, WAL)"]
    PY["scripts/ (device_FLMP.py + (FLMP notes).pyscript)"]

    DAEMON --> MIDI
    DAEMON --> NET
    DAEMON --> ASSETS
    DAEMON --> PROTO
    MIDI --> PROTO
    MIDI -.->|"include_str! embedded"| PY
    NET --> PROTO

    classDef emerald fill:#0d2820,stroke:#10b981,stroke-width:1.5px,color:#ecfdf5
    classDef violet fill:#1e192d,stroke:#a78bfa,stroke-width:1.4px,color:#ede9fe
    classDef platinum fill:#1f1f24,stroke:#a1a1aa,stroke-width:1.3px,color:#f5f5f7

    class DAEMON,NET,PROTO emerald
    class MIDI,PY violet
    class ASSETS platinum
```

### Crate Responsibilities

| Crate / Folder | Responsibility |
| :--- | :--- |
| **`crates/flmp-protocol`** | I/O-free protocol v3 core: wire types, 7-bit CRC-16 SysEx framing (`<= 240 B`), deterministic `StateMirror` with incremental BLAKE3 hashing over ops and Piano Roll notes, host-ordered `HostEngine` (generation fencing, 500 ms control leases, read-only enforcement, per-user undo), fsync'd `.flmj` v2 WAL journal, FL 26.2+ version floor, and `MockFl`. |
| **`crates/flmp-assets`** | Write-once BLAKE3 + FastCDC content-addressed store (`16-256 KiB` chunks), zstd `.flp` checkpoints with hash-indexed base caching and `FLMP_Backups/` pre-overwrite backups, quarantine staging, local `.wav` macro/sample path resolution (rejecting UNC/SMB and symlink escapes), and read-only `.flp` plugin inspection. |
| **`crates/flmp-midi`** | Local FL Studio MIDI bridge: Windows 11 25H2+ transient Windows MIDI Services loopbacks (with SHA-256-pinned Microsoft SDK fetch at build time), macOS CoreMIDI virtual ports + `reg.xml` binding, FL Studio auto-discovery + starter template lookup, and focus-safe Tier-2 Piano Roll note sync. |
| **`crates/flmp-net`** | Peer-to-peer QUIC transport over `iroh 1.7`: `PublicRelay` hole-punching or strict `LocalOnly` LAN mode, bounded queues and per-peer rate limiters, resumable `HostCredentials`, multi-attempt join with stage progress, `flmp1...` invite tickets with separate Producer and Listen-Only secrets, prioritized streams (`+100` control / `-100` bulk), and datagrams. |
| **`crates/flmp-daemon`** | Single `flmp` binary embedding both FL Studio Python scripts, procedural `2048px` supersampled icon renderer, GitHub Releases update checker, built-in safe uninstaller, modular session runtime & animated `egui`/`eframe` (`glow`) desktop UI. |
| **`scripts/`** | Stdlib-only Python 3.12 FL Studio controller (`device_FLMP.py`, including topology fingerprinting, `OnDirtyChannel` / `OnProjectLoad`, hint bar coaching, Mixer FX slot sync) and Piano Roll note script (`(FLMP notes).pyscript`). |

---

## Local Data Paths

FLMP stores all state locally on the user's machine:

- **App preferences, cached sessions, CAS chunks & checkpoint quarantine:**
  - **Windows:** `%LOCALAPPDATA%\flmp\`
  - **macOS:** `~/.local/share/flmp/`
- **Session project folders (disk-anchored fresh beats + co-located bundled samples):**
  - `Documents/Image-Line/FL Studio/Projects/FLMP_Sessions/<SessionName>/`
- **Materialized shared audio stems & samples:**
  - `Documents/Image-Line/FL Studio/Projects/FLMP_Samples/` (plus co-located beside the active `.flp`)
- **Automatic `.flp` safety backups (before overwriting an existing local project):**
  - `<your-project-folder>/FLMP_Backups/`
- **Installed FL Studio scripts:**
  - `Documents/Image-Line/FL Studio/Settings/Hardware/FLMP/device_FLMP.py`
  - `Documents/Image-Line/FL Studio/Settings/Piano roll scripts/(FLMP notes).pyscript`
  - `Documents/Image-Line/FL Studio/Settings/Piano roll scripts/(FLMP notes) 2.pyscript` (identical copy)

---

## Building from Source (Windows 11 & macOS)

### Prerequisites
- **Rust** (`stable`, edition 2024 via [rustup.rs](https://rustup.rs))
- **Python 3.12+** *(only required to run controller unit tests)*
- **macOS:** Xcode Command Line Tools (`xcode-select --install`)
- **Windows 11:** Visual Studio C++ Build Tools (*Desktop development with C++*)

### Package Desktop Releases

```bash
# macOS (.app bundle + ad-hoc signed .dmg -> dist/macos/)
./packaging/macos/build_dmg.sh

# Optional universal macOS binary (Apple Silicon + Intel, requires both rustup targets):
UNIVERSAL=1 ./packaging/macos/build_dmg.sh
```

```powershell
# Windows 11 (FLMP.exe + MIDI2 runtime + portable ZIP -> dist\windows\FLMP-windows-x64.zip)
.\packaging\windows\build_windows.ps1
```

---

## Headless CLI Reference

Running `flmp` with no arguments launches the desktop UI. Terminal commands:

```bash
flmp setup
flmp host --name "Beat Session" --user "Alice" --public-relay
flmp join <flmp1-ticket> --user "Bob"
flmp rehost <path-to-guest.flmj> --user "Bob"
flmp status
flmp rollback
flmp teardown --remove-scripts
flmp uninstall --yes
```

---

## Testing & Linting

```bash
# Python FL Studio controller unit tests
python3 -B -m unittest scripts/tests/test_controller.py -v

# Strict Clippy lints across all 5 crates
cargo clippy --workspace --all-targets --locked -- -D warnings

# All 5 Rust crates + live iroh multi-peer, checkpoint, CAS, notes & Python interop tests
cargo test --workspace --locked

# Opt-in live end-to-end smoke test against a real local FL Studio 2026.2+ installation
cargo test -p flmp-daemon --test live_fl_smoke -- --ignored --nocapture
```
