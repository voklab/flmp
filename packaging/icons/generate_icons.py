#!/usr/bin/env python3
"""Packages high-resolution 2x2-supersampled FlowLink MultiPlayer icon buffers into:
  - packaging/icons/flmp.svg          (vector master)
  - packaging/icons/flmp_2048.png     (2048x2048 ultra-HD master PNG)
  - packaging/icons/flmp_1024.png     (1024x1024 Retina master PNG)
  - packaging/icons/flmp_512.png      (512x512 PNG)
  - packaging/icons/flmp_256.png      (256x256 PNG)
  - packaging/windows/flmp.ico        (multi-size 16/24/32/48/64/128/256 Windows .ico)
  - packaging/macos/FLMP.icns         (multi-resolution Retina macOS .icns up to 1024px)

Run via compiled Rust shader (fastest, 2048x2048 4x-supersampled in <0.5s):
  cargo test --release -p flmp-daemon export_hd_icon_assets -- --ignored --nocapture
Or directly:
  python3 packaging/icons/generate_icons.py
"""

from __future__ import annotations

import pathlib
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
ICONS_DIR = REPO_ROOT / "packaging" / "icons"
MACOS_DIR = REPO_ROOT / "packaging" / "macos"
WINDOWS_DIR = REPO_ROOT / "packaging" / "windows"

SVG_SOURCE = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" width="1024" height="1024">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="0.85" y2="1">
      <stop offset="0%" stop-color="#1E1F25"/>
      <stop offset="48%" stop-color="#0D0E11"/>
      <stop offset="100%" stop-color="#070709"/>
    </linearGradient>
    <radialGradient id="beaconGlow" cx="76%" cy="24%" r="48%">
      <stop offset="0%" stop-color="#34D399" stop-opacity="0.24"/>
      <stop offset="55%" stop-color="#10B981" stop-opacity="0.07"/>
      <stop offset="100%" stop-color="#10B981" stop-opacity="0"/>
    </radialGradient>
    <linearGradient id="rim" x1="0" y1="0" x2="0.6" y2="1">
      <stop offset="0%" stop-color="#FFFFFF" stop-opacity="0.38"/>
      <stop offset="40%" stop-color="#FFFFFF" stop-opacity="0.12"/>
      <stop offset="100%" stop-color="#34D399" stop-opacity="0.16"/>
    </linearGradient>
    <linearGradient id="whiteFlow" x1="0" y1="0" x2="0.2" y2="1">
      <stop offset="0%" stop-color="#FFFFFF"/>
      <stop offset="100%" stop-color="#DFE1E7"/>
    </linearGradient>
    <linearGradient id="emeraldLink" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#5EEAD4"/>
      <stop offset="42%" stop-color="#34D399"/>
      <stop offset="100%" stop-color="#059669"/>
    </linearGradient>
    <radialGradient id="ledLens" cx="38%" cy="38%" r="62%">
      <stop offset="0%" stop-color="#ECFDF5"/>
      <stop offset="38%" stop-color="#34D399"/>
      <stop offset="100%" stop-color="#10B981"/>
    </radialGradient>
  </defs>

  <!-- Anodized Carbon-Glass Squircle -->
  <rect x="56" y="56" width="912" height="912" rx="206" fill="url(#bg)"/>
  <rect x="56" y="56" width="912" height="912" rx="206" fill="url(#beaconGlow)"/>
  <rect x="60" y="60" width="904" height="904" rx="202" fill="none" stroke="url(#rim)" stroke-width="7"/>

  <!-- Etched Acoustic Radar Rings -->
  <circle cx="776" cy="248" r="124" fill="none" stroke="#34D399" stroke-opacity="0.10" stroke-width="2.5"/>
  <circle cx="776" cy="248" r="204" fill="none" stroke="#34D399" stroke-opacity="0.07" stroke-width="2.5"/>
  <circle cx="776" cy="248" r="292" fill="none" stroke="#34D399" stroke-opacity="0.045" stroke-width="2.5"/>

  <!-- Scaled-Up Sculpted White Upper Flow Bar -->
  <path d="M 232 712 L 232 322 A 74 74 0 0 1 306 248 L 632 248"
        fill="none" stroke="url(#whiteFlow)" stroke-width="98" stroke-linecap="round" stroke-linejoin="round"/>
  <line x1="232" y1="444" x2="468" y2="444"
        stroke="url(#whiteFlow)" stroke-width="98" stroke-linecap="round"/>

  <!-- Scaled-Up Sculpted Emerald Interlocking Link Bar -->
  <path d="M 776 412 L 776 702 A 74 74 0 0 1 702 776 L 392 776"
        fill="none" stroke="url(#emeraldLink)" stroke-width="98" stroke-linecap="round" stroke-linejoin="round"/>
  <line x1="556" y1="580" x2="776" y2="580"
        stroke="url(#emeraldLink)" stroke-width="98" stroke-linecap="round"/>

  <!-- Hardware Console Sync Beacon -->
  <circle cx="776" cy="248" r="68" fill="none" stroke="#6EE7B7" stroke-opacity="0.42" stroke-width="3"/>
  <circle cx="776" cy="248" r="52" fill="url(#ledLens)"/>
</svg>
"""


def encode_png(width: int, height: int, rgba: bytes) -> bytes:
    def chunk(tag: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(tag + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)

    raw = bytearray()
    stride = width * 4
    for y in range(height):
        raw.append(0)
        raw.extend(rgba[y * stride : (y + 1) * stride])

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(raw), level=9)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", idat) + chunk(b"IEND", b"")


def encode_ico(png_entries: list[tuple[int, bytes]]) -> bytes:
    count = len(png_entries)
    header = struct.pack("<HHH", 0, 1, count)
    offset = 6 + count * 16
    directory = bytearray()
    payloads = bytearray()
    for size, png_bytes in png_entries:
        dim_byte = 0 if size >= 256 else size
        directory.extend(
            struct.pack(
                "<BBBBHHII",
                dim_byte,
                dim_byte,
                0,
                0,
                1,
                32,
                len(png_bytes),
                offset,
            )
        )
        payloads.extend(png_bytes)
        offset += len(png_bytes)
    return header + bytes(directory) + bytes(payloads)


def package_from_raw_dir(raw_dir: pathlib.Path) -> None:
    ICONS_DIR.mkdir(parents=True, exist_ok=True)
    MACOS_DIR.mkdir(parents=True, exist_ok=True)
    WINDOWS_DIR.mkdir(parents=True, exist_ok=True)

    (ICONS_DIR / "flmp.svg").write_text(SVG_SOURCE, encoding="utf-8")

    mac_sizes = [16, 32, 64, 128, 256, 512, 1024, 2048]
    mac_pngs: dict[int, bytes] = {}
    for sz in mac_sizes:
        rgba = (raw_dir / f"mac_{sz}.rgba").read_bytes()
        mac_pngs[sz] = encode_png(sz, sz, rgba)

    (ICONS_DIR / "flmp_2048.png").write_bytes(mac_pngs[2048])
    (ICONS_DIR / "flmp_1024.png").write_bytes(mac_pngs[1024])
    (ICONS_DIR / "flmp_512.png").write_bytes(mac_pngs[512])
    (ICONS_DIR / "flmp_256.png").write_bytes(mac_pngs[256])

    win_sizes = [16, 24, 32, 48, 64, 128, 256]
    win_entries: list[tuple[int, bytes]] = []
    for sz in win_sizes:
        rgba = (raw_dir / f"win_{sz}.rgba").read_bytes()
        win_entries.append((sz, encode_png(sz, sz, rgba)))
    (WINDOWS_DIR / "flmp.ico").write_bytes(encode_ico(win_entries))

    if sys.platform == "darwin" and shutil.which("iconutil"):
        with tempfile.TemporaryDirectory() as tmp:
            iconset = pathlib.Path(tmp) / "FLMP.iconset"
            iconset.mkdir()
            mapping = {
                "icon_16x16.png": 16,
                "icon_16x16@2x.png": 32,
                "icon_32x32.png": 32,
                "icon_32x32@2x.png": 64,
                "icon_128x128.png": 128,
                "icon_128x128@2x.png": 256,
                "icon_256x256.png": 256,
                "icon_256x256@2x.png": 512,
                "icon_512x512.png": 512,
                "icon_512x512@2x.png": 1024,
            }
            for fname, sz in mapping.items():
                (iconset / fname).write_bytes(mac_pngs[sz])
            icns_out = MACOS_DIR / "FLMP.icns"
            subprocess.run(
                ["iconutil", "-c", "icns", str(iconset), "-o", str(icns_out)],
                check=True,
            )
            print(f"Generated Retina macOS icon : {icns_out}")

    print(f"Generated Windows .ico      : {WINDOWS_DIR / 'flmp.ico'}")
    print(f"Generated 2048px master PNG : {ICONS_DIR / 'flmp_2048.png'}")
    print(f"Generated 1024px master PNG : {ICONS_DIR / 'flmp_1024.png'}")


def main() -> None:
    if len(sys.argv) == 3 and sys.argv[1] == "--from-raw":
        package_from_raw_dir(pathlib.Path(sys.argv[2]))
        return
    subprocess.run(
        [
            "cargo",
            "test",
            "--release",
            "-p",
            "flmp-daemon",
            "export_hd_icon_assets",
            "--",
            "--ignored",
            "--nocapture",
        ],
        cwd=str(REPO_ROOT),
        check=True,
    )


if __name__ == "__main__":
    main()
