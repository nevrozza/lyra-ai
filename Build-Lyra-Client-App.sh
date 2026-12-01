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
# A normal development build stays dependency-free. A distribution build
# explicitly opts into a trusted, locally unpacked Sparkle 2.9+ release.
sparkle="${LYRA_SPARKLE_DIR:-}"
feed="${LYRA_UPDATE_FEED:-}"
public_key="${LYRA_UPDATE_PUBLIC_KEY:-}"
identity="${LYRA_CODESIGN_IDENTITY:--}"
version="${LYRA_CLIENT_VERSION:-0.1.0}"
build="${LYRA_CLIENT_BUILD:-1}"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && "$build" =~ ^[1-9][0-9]*$ ]] || {
    echo "Use a three-part release version and a positive, increasing build number." >&2; exit 1;
}
if [[ -n "$sparkle$feed$public_key" ]]; then
    [[ -n "$sparkle" && "$feed" == https://* && "$public_key" =~ ^[A-Za-z0-9+/]{43}=$ ]] || {
        echo "Updates require LYRA_SPARKLE_DIR, an HTTPS LYRA_UPDATE_FEED, and the base64 public EdDSA key." >&2; exit 1;
    }
    [[ "$identity" == "Developer ID Application:"* ]] || {
        echo "Update-enabled distribution requires a Developer ID Application signing identity." >&2; exit 1;
    }
    sparkle="$(cd -- "$sparkle" && pwd)"
    [[ -d "$sparkle/Sparkle.framework/Versions/B" && -x "$sparkle/bin/generate_appcast" ]] || {
        echo "Use an unpacked official Sparkle 2 distribution (framework and bin tools)." >&2; exit 1;
    }
    sparkle_version="$(/usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString' "$sparkle/Sparkle.framework/Resources/Info.plist")"
    [[ "$sparkle_version" =~ ^2\.([0-9]+)\.([0-9]+)$ ]] && (( 10#${BASH_REMATCH[1]} >= 9 )) || {
        echo "Use a current stable Sparkle 2 release, version 2.9 or later." >&2; exit 1;
    }
fi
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
plist="$app/Contents/Info.plist"
plistbuddy=/usr/libexec/PlistBuddy
"$plistbuddy" -c "Set :CFBundleShortVersionString $version" "$plist"
"$plistbuddy" -c "Set :CFBundleVersion $build" "$plist"
swift_flags=()
if [[ -n "$sparkle" ]]; then
    mkdir -p "$app/Contents/Frameworks"
    ditto "$sparkle/Sparkle.framework" "$app/Contents/Frameworks/Sparkle.framework"
    framework="$app/Contents/Frameworks/Sparkle.framework"
    swift_flags=(-D LYRA_SPARKLE -F "$app/Contents/Frameworks" -framework Sparkle -Xlinker -rpath -Xlinker '@executable_path/../Frameworks')
    # Write literal strings without interpolating them into PlistBuddy commands.
    plutil -insert SUFeedURL -string "$feed" "$plist"
    plutil -insert SUPublicEDKey -string "$public_key" "$plist"
    plutil -insert SUEnableAutomaticChecks -bool YES "$plist"
    plutil -insert SUAutomaticallyUpdate -bool NO "$plist"
    plutil -insert SUAllowsAutomaticUpdates -bool YES "$plist"
    plutil -insert SUVerifyUpdateBeforeExtraction -bool YES "$plist"
    plutil -insert SURequireSignedFeed -bool YES "$plist"
    plutil -insert SUSignedFeedFailureExpirationInterval -integer 0 "$plist"
fi
cp "$output/rust/$rust_target/release/lyra-client" "$app/Contents/MacOS/lyra-client"
xcrun swiftc -swift-version 5 -target "$arch-apple-macos13.0" -O \
    -framework AppKit -framework WebKit ${swift_flags[@]+"${swift_flags[@]}"} "$root/desktop/macos/main.swift" \
    -o "$app/Contents/MacOS/LyraClient"
chmod +x "$app/Contents/MacOS/lyra-client" "$app/Contents/MacOS/LyraClient"
# Local development signing only by default; optionally use an installed
# Apple-issued signing identity for more stable macOS privacy attribution.
sign_flags=(--force --sign "$identity")
if [[ "$identity" != "-" ]]; then sign_flags+=(--options runtime --timestamp); fi
if [[ -n "$sparkle" ]]; then
    # Sign nested components explicitly; do not deep-sign and lose their
    # entitlements. This app is not Apple App Sandbox-entitled.
    version_dir="$framework/Versions/B"
    codesign "${sign_flags[@]}" "$version_dir/XPCServices/Installer.xpc"
    codesign "${sign_flags[@]}" --preserve-metadata=entitlements "$version_dir/XPCServices/Downloader.xpc"
    codesign "${sign_flags[@]}" "$version_dir/Autoupdate"
    codesign "${sign_flags[@]}" "$version_dir/Updater.app"
    codesign "${sign_flags[@]}" "$framework"
fi
codesign "${sign_flags[@]}" "$app/Contents/MacOS/lyra-client"
codesign "${sign_flags[@]}" "$app"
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
