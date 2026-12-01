#!/usr/bin/env bash
# Build a local macOS app bundle. No model runtime, npm, or system install.
set -euo pipefail
if [[ "$(uname -s)" != Darwin ]]; then
    echo "Build this app on macOS." >&2
    exit 1
fi
root="$(cd -- "$(dirname -- "$0")" && pwd)"
cd "$root"
export PATH="$HOME/.cargo/bin:$PATH"
command -v cargo >/dev/null || { echo "Install Rust/Cargo first." >&2; exit 1; }
xcrun --find swiftc >/dev/null
arch="$(uname -m)"
case "$arch" in arm64) rust_target=aarch64-apple-darwin;; x86_64) rust_target=x86_64-apple-darwin;; *) echo "Unsupported Mac architecture" >&2; exit 1;; esac
export MACOSX_DEPLOYMENT_TARGET=13.0
output="$root/target/macos-client"
mkdir -p "$output"
cargo build --release --bin lyra-client --target "$rust_target" --target-dir "$output/rust"
stage="$(mktemp -d "$output/.bundle.XXXXXX")"
app="$stage/Lyra Client.app"
destination="$output/Lyra Client.app"
backup="$stage/previous.app"
cleanup() {
    # Restore a previous generated bundle if publication failed.
    if [[ -d "$backup" && ! -e "$destination" ]]; then mv "$backup" "$destination"; fi
    rm -rf -- "$stage"
}
trap cleanup EXIT
mkdir -p "$app/Contents/MacOS"
cp "$root/desktop/macos/Info.plist" "$app/Contents/Info.plist"
cp "$output/rust/$rust_target/release/lyra-client" "$app/Contents/MacOS/lyra-client"
xcrun swiftc -swift-version 5 -target "$arch-apple-macos13.0" -O \
    -framework AppKit -framework WebKit "$root/desktop/macos/main.swift" \
    -o "$app/Contents/MacOS/LyraClient"
chmod +x "$app/Contents/MacOS/lyra-client" "$app/Contents/MacOS/LyraClient"
# Local development signing only by default; optionally use an installed
# Apple-issued signing identity for more stable macOS privacy attribution.
identity="${LYRA_CODESIGN_IDENTITY:--}"
codesign --force --sign "$identity" "$app/Contents/MacOS/lyra-client"
codesign --force --sign "$identity" "$app"
codesign --verify --deep --strict "$app"
if [[ -e "$destination" || -L "$destination" ]]; then
    if [[ -L "$destination" || ! -d "$destination" ]] ||
        [[ "$(/usr/libexec/PlistBuddy -c 'Print CFBundleIdentifier' "$destination/Contents/Info.plist" 2>/dev/null || true)" != "io.github.nevrozza.lyra-client" ]]; then
        echo "Refusing to overwrite an unrelated app: $destination" >&2
        exit 1
    fi
    mv "$destination" "$backup"
fi
mv "$app" "$destination"
echo "Built: $destination"
echo "Open the app in Finder, or run: open \"$destination\""
