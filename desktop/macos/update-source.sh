#!/bin/bash
# Called only by native startup or the owner's update action. No remote/MCP entrypoint.
set -euo pipefail
[[ $# == 2 && "$1" =~ ^[0-9a-f]{40}$ && -d "$2" ]] || exit 2
revision="$1"
stage="$2"
trap 'rm -rf -- "$stage/source" "$stage/source.zip"' EXIT
trap 'echo "Update step failed at line $LINENO (exit $?)." >&2' ERR
phase() { printf '%s\n' "$1" > "$stage/phase.tmp"; mv "$stage/phase.tmp" "$stage/phase.txt"; echo "$1"; }
phase "Checking local build tools…"
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
# Do not inherit release signing overrides, developer build flags or alternate
# Cargo targets from the running app's launch environment.
unset LYRA_CODESIGN_IDENTITY LYRA_CLIENT_VERSION LYRA_CLIENT_BUILD CARGO_TARGET_DIR
export LYRA_CLIENT_REVISION="$revision"
command -v cargo >/dev/null || { echo "Install Rust/Cargo first." >&2; exit 1; }
echo "Checking local build tools"
cargo --version
rustc --version
if ! xcode-select -p >/dev/null 2>&1 || ! xcrun --find swiftc >/dev/null 2>&1; then
    echo "Install Apple Command Line Tools with: xcode-select --install" >&2
    exit 1
fi
phase "Downloading source from GitHub…"
# Same source trust model as the Windows archive updater: the fixed GitHub
# repository's HTTPS main revision. No release server or signing key needed.
curl --disable --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
    --connect-timeout 15 --max-time 180 --retry 2 --retry-max-time 180 --max-filesize 104857600 \
    "https://codeload.github.com/nevrozza/lyra-ai/zip/$revision" -o "$stage/source.zip"
mkdir "$stage/source"
/usr/bin/ditto -x -k "$stage/source.zip" "$stage/source"
source="$stage/source/lyra-ai-$revision"
[[ -d "$source" && ! -L "$source" && -f "$source/Cargo.toml" && -f "$source/Cargo.lock" && -f "$source/crates/lyra-client/Cargo.toml" && -f "$source/crates/lyra-agent/Cargo.toml" && -f "$source/crates/lyra-protocol/Cargo.toml" && -f "$source/crates/lyra-workspace/Cargo.toml" && -f "$source/Build-Lyra-Client-App-macOS.sh" ]] || {
    echo "Invalid Lyra source archive." >&2; exit 1;
}
cd "$source"
phase "Building React UI and Rust Client…"
/bin/bash Build-Lyra-Client-App-macOS.sh
app="$source/target/macos-client/Lyra Client.app"
phase "Verifying signed application…"
/usr/bin/codesign --verify --deep --strict "$app"
[[ "$(/usr/libexec/PlistBuddy -c 'Print :LyraSourceRevision' "$app/Contents/Info.plist")" == "$revision" ]] || {
    echo "Built application has the wrong source revision." >&2; exit 1;
}
phase "Preparing verified application…"
/usr/bin/ditto "$app" "$stage/Lyra Client.app"
