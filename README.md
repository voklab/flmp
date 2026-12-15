<div align="center">
  <img src="packaging/icons/flmp_512.png" alt="FLMP Logo" width="96" />

  <h1>FLMP</h1>
  <p><strong>FlowLink MultiPlayer</strong>: Real-time peer-to-peer multiplayer for FL Studio.</p>
  <p>Make beats together inside your own local FL Studio at the same time. No screen sharing, no accounts, no cloud storage.</p>

  <p>
    <a href="https://github.com/voklab/flmp/releases/latest"><strong>Download Latest Release</strong></a>
    &nbsp;·&nbsp;
    <a href="#visual-click-guide"><strong>Visual Click Guide</strong></a>
    &nbsp;·&nbsp;
    <a href="docs/ARCHITECTURE.md"><strong>Visual Architecture</strong></a>
  </p>
</div>

<br />

<div align="center">
  <img src="docs/images/flmp-showcase.png" alt="FLMP Lobby and Active Studio Session" width="100%" />
</div>

> **Early Release (`v0.1.0`):** Early preview; expect bugs or plugin quirks. Bug reports and contributions are welcome. Requires **FL Studio 2026.2+** on **Windows 11 (25H2+)** or **macOS 14+ (Apple Silicon)**.

---

## Download & Install

| Platform | How to Install | First-Launch Note (Unsigned Open-Source Preview) |
| :--- | :--- | :--- |
| **Windows 11 (25H2+)** | Download **`FLMP-windows-x64.zip`** from [**Releases**](https://github.com/voklab/flmp/releases/latest), right-click -> **Extract All...**, open **`FLMP.exe`** *(or use [Scoop](packaging/scoop/flmp.json))*. | SmartScreen prompt: click **More info** -> **Run anyway**. Keep the `.dll` files next to `FLMP.exe`. |
| **macOS 14+ (Apple Silicon)** | Download **`FLMP-macos-arm64.dmg`** from [**Releases**](https://github.com/voklab/flmp/releases/latest), drag **FLMP** to **Applications**, open it *(or use [Homebrew Cask](packaging/homebrew/flmp.rb))*. | Gatekeeper block: click **Done**, then **System Settings -> Privacy & Security -> Open Anyway**. Click **Allow** for Documents & Local Network. |

*Every release includes `.sha256` checksum files for verifying downloads.*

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

| Action in FL Studio | How It Syncs |
| :--- | :--- |
| **Faders, Mixer, Panning, Tempo & Steps** | Syncs **live automatically** *(each person keeps independent Play/Pause)*. |
| **Piano Roll Melodies & Chords** | Syncs **automatically** after edits *(or click **Send Pattern ... Notes**)*. |
| **New Plugins or Playlist Clips** | Press **`Ctrl+S`** (Win) / **`Cmd+S`** (Mac). FLMP sends the `.flp` automatically for 1-click **Update & Open in FL** *(old copy backed up to `FLMP_Backups/`)*. |
| **Custom Samples & Audio Bounces** | Click **Share Audio / Sample...** to send `.wav` / `.flac` / `.ogg` / `.mp3` files to everyone's `FLMP_Samples` folder. |

---

## Details, Limitations & Uninstall

<details>
<summary><strong>Current Limitations & Caveats (click to expand)</strong></summary>

- **Plugins & Playlist clips require Save (`Ctrl+S` / `Cmd+S`):** FL Studio's scripting API cannot add/delete plugins or move Playlist clips live, so those sync on Save.
- **Missing VST plugins:** If a collaborator doesn't own a VST you used, bounce the track to audio and send it with **Share Audio / Sample...**.
- **No live audio streaming:** Each producer runs FL Studio locally with independent Play/Pause transport rather than lock-stepped internet audio playback.
- **Piano Roll sync briefly focuses FL Studio:** FL Studio must be focused for a split second to read/write notes; unfocused incoming notes are queued safely until you click back in.
- **FL Studio Trial:** Live controls & Piano Roll notes work in Trial, but saving/reopening `.flp` files requires a licensed FL Studio edition.
- **Host must stay online:** Pure P2P with no cloud server. Closing FLMP as host ends the session until you click **Resume** under **Previous Sessions**.
- **Platforms:** Supports **Windows 11 (25H2+)** and **macOS 14+ (Apple Silicon)** with **FL Studio 2026.2+**. Intel Macs require building from source.

</details>

<details>
<summary><strong>Quick Troubleshooting & FAQ (click to expand)</strong></summary>

- **Badge says *"FL Studio Open"* or *"Link Needed"* instead of green *"FL Studio Connected"*:** Close FL Studio completely, then click **Open** (or **Open in FL**) inside FLMP once.
- **What is *"Copy Listen-Only Invite"*?** Lets a friend join and watch/listen in their own FL Studio without being able to change any controls or notes.
- **Where are my files stored?** Strictly on your computers (no accounts, no cloud storage). Internet mode uses encrypted peer-to-peer connections (with public relays only forwarding encrypted packets when home routers block direct connections).

</details>

### Automated Uninstall
Open **FLMP**, click **Uninstall** in the bottom bar (while not in a session), and confirm **Uninstall & Quit** *(or run `flmp uninstall --yes`)*. It removes FLMP's FL Studio scripts, virtual MIDI link, local settings, and app automatically while leaving your `.flp` projects and audio samples untouched.

---

## Developers, Architecture & License

- **Visual Architecture Diagrams, Crate Map, CLI & Build from Source:** [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
- **License:** Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE). See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

*FLMP (FlowLink MultiPlayer) is an independent open-source project and is not affiliated with, endorsed by, or sponsored by Image-Line Software. FL Studio is a registered trademark of Image-Line Software.*
