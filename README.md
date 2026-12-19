<div align="center">
  <img src="packaging/icons/flmp_512.png" alt="FLMP Logo" width="96" />

  <h1>FLMP</h1>
  <p><strong>FlowLink MultiPlayer</strong>: Real-time peer-to-peer multiplayer for FL Studio.</p>
  <p>Make beats together inside your own local FL Studio at the same time. <strong>Completely free, with no subscriptions or paywalls</strong>, no screen sharing, no accounts, and no cloud storage.</p>

  <p>
    <a href="https://github.com/voklab/flmp/releases/latest">
      <img src="https://img.shields.io/github/v/release/voklab/flmp?label=Latest%20Release&color=10b981&style=flat-square" alt="Latest Release" />
    </a>
  </p>

  <p>
    <a href="https://flmp.app"><strong>flmp.app</strong></a>
    &nbsp;&middot;&nbsp;
    <a href="https://github.com/voklab/flmp/releases/latest"><strong>Download Latest Release</strong></a>
    &nbsp;&middot;&nbsp;
    <a href="#visual-click-guide"><strong>Visual Click Guide</strong></a>
    &nbsp;&middot;&nbsp;
    <a href="#compatibility"><strong>Compatibility</strong></a>
    &nbsp;&middot;&nbsp;
    <a href="docs/ARCHITECTURE.md"><strong>Visual Architecture</strong></a>
  </p>
</div>

<br />

<div align="center">
  <img src="docs/images/flmp-lobby.png" alt="FLMP Start Page" width="440" />
</div>

<br />

> **Early Preview (beta):** Keep backups of your projects. Expect occasional bugs or plugin quirks while we iterate rapidly — bug reports and contributions are welcome. Built-in 1-click updates keep you on the latest release automatically. Requires **FL Studio 2026.2+** on **macOS 14+ (Apple Silicon)** or **Windows 11 (25H2+)**.

---

## Download & Install

| Platform | How to Install | First-Launch Note (Unsigned Open-Source Preview) |
| :--- | :--- | :--- |
| **macOS 14+ (Apple Silicon)** | Download **`FLMP-v*-macos-arm64.dmg`** from [**Releases**](https://github.com/voklab/flmp/releases/latest), drag **FLMP** to **Applications**, and open it *(or install via [Homebrew Cask](packaging/homebrew/flmp.rb))*. | Gatekeeper prompt: click **Done**, open **System Settings -> Privacy & Security -> Open Anyway**, and click **Allow** for Documents & Local Network. |
| **Windows 11 (25H2+ x64)** | Download **`FLMP-v*-windows-x64.zip`** from [**Releases**](https://github.com/voklab/flmp/releases/latest), right-click -> **Extract All...**, and open **`FLMP.exe`** *(or install via [Scoop](packaging/scoop/flmp.json))*. | SmartScreen prompt: click **More info** -> **Run anyway**. Keep the `.dll` files next to `FLMP.exe`. |

**Package manager one-liners:**

```bash
# macOS (Homebrew Cask)
curl -fsSLO https://github.com/voklab/flmp/releases/latest/download/flmp.rb && brew install --cask ./flmp.rb
```

```powershell
# Windows 11 (Scoop)
scoop install https://github.com/voklab/flmp/releases/latest/download/flmp.json
```

*Every release includes `.sha256` checksum files for verifying downloads (`shasum -a 256 -c FLMP-v*-macos-arm64.dmg.sha256` on macOS, or `Get-FileHash FLMP-v*-windows-x64.zip -Algorithm SHA256` on Windows).*

---

## Visual Click Guide

### Host a Session (3 Clicks)

<div align="center">
  <img src="docs/images/guide-host.png" alt="Host a Session in 3 Clicks" width="100%" />
</div>

### Join a Session (4 Clicks)

<div align="center">
  <img src="docs/images/guide-join.png" alt="Join a Session in 4 Clicks" width="100%" />
</div>

### Inside FL Studio (First-Time Popup)

<div align="center">
  <img src="docs/images/guide-fl-popup.png" alt="Reset project data folder in FL Studio" width="600" />
</div>

---

## What Syncs

| Action in FL Studio | Tier | How It Syncs |
| :--- | :--- | :--- |
| **Mixer, Faders, FX Mix/Bypass, Tempo & Steps** | `LIVE` | Syncs automatically in real time *(each producer keeps independent Play/Pause)*. |
| **Piano Roll Melodies & Chords** | `AUTO` | Syncs automatically right after edits *(or click **Send Pattern Notes**)*. |
| **New Plugins, Mixer FX, Samples & Playlist Clips** | `1-CLICK DROP` | New plugins, Mixer FX and samples are saved and shared about 3 seconds after the change; Playlist edits are shared when you press **`Cmd+S`** / **`Ctrl+S`**. FLMP bundles new local `.wav` samples, and collaborators' FL Studio reloads the `.flp` automatically once idle. Switch **Auto-Load** to 1-Click to approve each update yourself *(old copy backed up to `FLMP_Backups/`)*. |
| **Custom Samples & Audio Bounces** | `P2P FILE` | Auto-bundled with project saves, or click **Share Audio / Sample...** to send `.wav` / `.flac` / `.ogg` / `.mp3` files straight into everyone's `FLMP_Samples` folder. |

---

## Compatibility

Windows and macOS producers can collaborate together seamlessly in the same session.

### Operating Systems

| Platform | Status | Notes |
| :--- | :--- | :--- |
| **macOS 14+ (Apple Silicon)** | `SUPPORTED` | Prebuilt `.dmg` & Homebrew Cask. Uses built-in CoreMIDI (no extra drivers). |
| **Windows 11 (25H2+ x64)** | `SUPPORTED` | Portable `.zip` & Scoop. Uses native Windows MIDI Services loopback. |
| **macOS (Intel x86_64)** | `SOURCE ONLY` | Not prebuilt yet; build locally from source with Rust. |
| **Windows 10 / Earlier Win 11** | `UNSUPPORTED` | Missing Windows 11 25H2+ native MIDI 2.0 loopback APIs. |

### FL Studio Versions

| FL Studio Edition | Status | Notes |
| :--- | :--- | :--- |
| **FL Studio 2026.2+ (Licensed)** | `FULL SYNC` | Full live controls, Piano Roll notes, saved `.flp` checkpoints & audio sample sync. |
| **FL Studio 2026.2+ (Trial)** | `PARTIAL` | Live controls & Piano Roll work; reopening saved `.flp` files requires a license. |
| **FL Studio 2025 or Older** | `UNSUPPORTED` | Requires FL Studio 2026.2+ Python scripting floor & project version parity. |
| **Third-Party VST Plugins** | `LOCAL AUDIO` | Both peers need the VST installed, or bounce the track to audio and send it via **Share Audio / Sample...**. |

---

## Known Limits

FLMP is an early preview. Keep backups of your projects.

- **An update reloads the project.** New plugins, Mixer FX, samples and Playlist edits reach collaborators as a saved `.flp` that their FL Studio reloads. Local edits FLMP does not track, such as unsaved Playlist changes, are not merged into it. The file it replaces is kept in `FLMP_Backups/`.
- **Playlist edits are not detected.** They are shared when you press **`Cmd+S`** / **`Ctrl+S`**, not automatically.
- **Two saves at the same moment.** The first save wins. The other producer's save stays on their disk, and they load the winning update and redo their change.
- **Notes and a moved channel at the same time.** If you clone, delete or replace a channel and Piano Roll notes arrive before that change is shared, the notes wait, and so does your own share, until you click **Apply Notes to FL Studio**. A plugin or sample added at the end of the Channel Rack does not hold them up.
- **Piano Roll sync presses keys in FL Studio.** FLMP opens the Piano Roll's script menu and sends key presses to run its note script. FL Studio must be in front for that, and an open menu or dialog delays it.
- **Windows gets less hands-on testing.** Every release runs the automated tests on Windows, but most testing with a real FL Studio happens on macOS.

---

## Good to Know & Uninstall

<details>
<summary><strong>Honest Trade-Offs & Caveats (click to expand)</strong></summary>

- **Early preview & unsigned builds:** Community builds are not yet Apple notarized or Windows Authenticode signed; verify every download against its published `.sha256` checksum.
- **No live audio streaming:** Each producer runs FL Studio locally with independent Play/Pause transport rather than compressed internet audio playback.
- **Host stays online (no cloud server):** Pure P2P encrypted via `iroh`. Closing FLMP as host pauses the room until you click **Resume** under **Previous Sessions** (or a collaborator rehosts from their local journal).
- **Plugins & Playlist clips sync on Save (`Cmd+S` / `Ctrl+S`):** FL Studio's scripting API cannot add/delete plugins or move Playlist clips live, so those sync when saved.
- **Piano Roll sync briefly focuses FL Studio:** FL Studio must be focused for a split second to read/write notes; unfocused incoming notes are queued safely until you click back in.

</details>

<details>
<summary><strong>Quick Troubleshooting & FAQ (click to expand)</strong></summary>

- **Badge says *"FL Studio Open"* or *"Link Needed"* instead of green *"FL Studio Connected"*:** Close FL Studio completely, then click **Open** (or **Open in FL**) inside FLMP once.
- **What is *"Copy Listen-Only Invite"*?** Lets a friend join and watch/listen in their own FL Studio without being able to change any controls or notes.
- **How do I get rid of a project?** The **×** next to a project or session only takes it off the list. The trash icon beside it asks first, then moves the `.flp` to the Trash (Recycle Bin on Windows) together with the update copies and backups FLMP saved next to it, and removes its previous sessions. Samples stay on disk. It is not available while a session is running.
- **Where are my files stored?** Strictly on your computers (no accounts, no cloud storage). Internet mode uses encrypted peer-to-peer connections (public relays only forward encrypted packets when home routers block direct NAT traversal).

</details>

### Automated Uninstall
Open **FLMP**, click **Uninstall** in the bottom bar (while not in a session), and confirm **Uninstall & Quit** *(or run `flmp uninstall --yes`)*. It removes FLMP's FL Studio scripts, virtual MIDI link, local settings, and app automatically while leaving your `.flp` projects and audio samples untouched.

---

## Developers, Architecture & License

- **Website:** [flmp.app](https://flmp.app)
- **Visual Architecture Diagrams, Crate Map, CLI & Build from Source:** [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
- **Security Policy:** [SECURITY.md](SECURITY.md)
- **License:** Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE). See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

*FLMP (FlowLink MultiPlayer) is an independent open-source project and is not affiliated with, endorsed by, or sponsored by Image-Line Software. FL Studio is a registered trademark of Image-Line Software.*
