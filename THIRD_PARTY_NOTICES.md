# Third-Party Notices

FLMP (FlowLink MultiPlayer) is dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).

---

## Bundled Runtime Components (Windows 11)

### Microsoft Windows MIDI Services App SDK (`Windows.Devices.Midi2` `0.99.107-preview.15`)
- **Files:** `Windows.Devices.Midi2.dll`, `Windows.Devices.Midi2.pri`, `Windows.Devices.Midi2.winmd` *(fetched at Windows build time from Microsoft's official release archive and verified against pinned SHA-256 digests in `crates/flmp-midi/build.rs`)*
- **Project:** https://github.com/microsoft/MIDI
- **License:** MIT License

```text
MIT License

Copyright (c) Microsoft Corporation.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

---

## Core Open-Source Rust Dependencies

FLMP builds upon open-source Rust crates licensed under MIT, Apache-2.0, BSD, or CC0-1.0, including:
- **`iroh`** (n0, Inc. — MIT OR Apache-2.0)
- **`egui` / `eframe`** (Emil Ernerfeldt — MIT OR Apache-2.0)
- **`midir`** (Bastian Kauschke — MIT)
- **`blake3`** (Jack O'Connor & Samuel Neves — CC0-1.0 OR Apache-2.0)
- **`fastcdc`** (Nathan Fiedler — MIT)
- **`zstd` / `zstd-sys`** (Alexandre Bury & Meta Platforms, Inc. — BSD-3-Clause AND BSD-2-Clause)
- **`tokio`** (Tokio Contributors — MIT)
- **`rfd`** (PolyMeilex — MIT)
