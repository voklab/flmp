#!/usr/bin/env bash
# Builds FLMP.app and packages FLMP-macos-<arch>.dmg natively on macOS.
# Usage (run from repo root on macOS):
#   ./packaging/macos/build_dmg.sh
# Optional universal binary (Apple Silicon + Intel, requires both rustup targets):
#   UNIVERSAL=1 ./packaging/macos/build_dmg.sh

set -euo pipefail

if [[ -d "$HOME/.cargo/bin" ]]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "Error: build_dmg.sh must be run on macOS (requires CoreMIDI SDK and hdiutil)." >&2
    exit 1
fi

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$REPO_ROOT"

DIST_DIR="$REPO_ROOT/dist/macos"
APP_DIR="$DIST_DIR/FLMP.app"
STAGE_DIR="$DIST_DIR/dmg-stage"
ARCH="$(uname -m)"

rm -rf "$APP_DIR" "$STAGE_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources" "$STAGE_DIR"

# Read workspace version directly from Cargo.toml (single source of truth)
PKG_VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
if [[ -z "${PKG_VERSION}" ]]; then
    echo "Error: Could not read workspace version from Cargo.toml" >&2
    exit 1
fi

if [[ "${UNIVERSAL:-0}" == "1" ]]; then
    echo "Building universal binary (aarch64 + x86_64)..."
    cargo build --release --locked --bin flmp --target aarch64-apple-darwin
    cargo build --release --locked --bin flmp --target x86_64-apple-darwin
    lipo -create \
        target/aarch64-apple-darwin/release/flmp \
        target/x86_64-apple-darwin/release/flmp \
        -output "$APP_DIR/Contents/MacOS/flmp"
    DMG_NAME="FLMP-v${PKG_VERSION}-macos-universal.dmg"
else
    echo "Building native release binary ($ARCH)..."
    cargo build --release --locked --bin flmp
    cp target/release/flmp "$APP_DIR/Contents/MacOS/flmp"
    DMG_NAME="FLMP-v${PKG_VERSION}-macos-${ARCH}.dmg"
fi

chmod +x "$APP_DIR/Contents/MacOS/flmp"

# Stamp CFBundleShortVersionString and CFBundleVersion directly from Cargo.toml workspace version
sed "s/__FLMP_VERSION__/${PKG_VERSION}/g" \
    packaging/macos/Info.plist > "$APP_DIR/Contents/Info.plist"

if [[ -f packaging/macos/FLMP.icns ]]; then
    cp packaging/macos/FLMP.icns "$APP_DIR/Contents/Resources/FLMP.icns"
fi
for doc in LICENSE-MIT LICENSE-APACHE THIRD_PARTY_NOTICES.md; do
    if [[ -f "$doc" ]]; then
        cp "$doc" "$APP_DIR/Contents/Resources/$doc"
    fi
done

# Ad-hoc sign so local launch has valid Mach-O code signatures (replace "-" with your
# Developer ID identity when notarizing for public distribution).
SIGN_IDENTITY="${CODESIGN_IDENTITY:--}"
codesign --force --deep --sign "$SIGN_IDENTITY" "$APP_DIR"

cp -R "$APP_DIR" "$STAGE_DIR/FLMP.app"
ln -s /Applications "$STAGE_DIR/Applications"

DMG_PATH="$DIST_DIR/$DMG_NAME"
rm -f "$DMG_PATH"
for attempt in 1 2 3; do
    if hdiutil create \
        -volname "FLMP" \
        -srcfolder "$STAGE_DIR" \
        -ov \
        -format UDZO \
        "$DMG_PATH"; then
        break
    fi
    if [[ "$attempt" -eq 3 ]]; then
        echo "Error: hdiutil create failed after 3 attempts" >&2
        exit 1
    fi
    sleep 2
done

rm -rf "$STAGE_DIR"
DMG_SHA="$(shasum -a 256 "$DMG_PATH" | awk '{print $1}')"
printf "%s  %s\n" "$DMG_SHA" "$DMG_NAME" > "${DMG_PATH}.sha256"
echo "Built: $DMG_PATH (v${PKG_VERSION}, SHA-256: ${DMG_SHA})"
