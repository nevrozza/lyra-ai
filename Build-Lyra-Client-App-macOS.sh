#!/usr/bin/env bash
# Build a local macOS app bundle. No model runtime or system install.
set -euo pipefail
if [[ "$(uname -s)" != Darwin ]]; then
    echo "Build this app on macOS." >&2
    exit 1
fi
root="$(cd -- "$(dirname -- "$0")" && pwd -P)"
cd "$root"
# An archive update supplies its exact revision; never pull inside it.
# Re-exec the current script after a successful pull, so changes to the
# build procedure itself take effect on this invocation.
if [[ "${1:-}" == --local-build ]]; then
    shift
elif [[ -e "$root/.git" && -z "${LYRA_CLIENT_REVISION:-}" ]]; then
    changes="$(git -C "$root" status --porcelain --untracked-files=no)"
    if [[ -n "$changes" ]]; then
        echo "Local tracked changes detected. Skipping pull and building the working copy." >&2
    else
        echo "Updating source (git pull --ff-only)..."
        git -C "$root" pull --ff-only --no-rebase --no-autostash || {
            echo "Git pull failed. Build stopped. Use --local-build to build the existing checkout." >&2
            exit 1
        }
        exec /bin/bash "$root/Build-Lyra-Client-App-macOS.sh" --local-build "$@"
    fi
fi
[[ $# == 0 ]] || { echo "Usage: $0 [--local-build]" >&2; exit 2; }
export PATH="$HOME/.cargo/bin:$PATH"
command -v cargo >/dev/null || { echo "Install Rust/Cargo first." >&2; exit 1; }
xcrun --find swiftc >/dev/null
arch="$(uname -m)"
case "$arch" in arm64) rust_target=aarch64-apple-darwin;; x86_64) rust_target=x86_64-apple-darwin;; *) echo "Unsupported Mac architecture" >&2; exit 1;; esac
# The installed app compares the exact source revision with GitHub main.
# Archive builds explicitly supply their downloaded revision.
identity="${LYRA_CODESIGN_IDENTITY:--}"
version="${LYRA_CLIENT_VERSION:-0.1.0}"
build="${LYRA_CLIENT_BUILD:-1}"
revision="${LYRA_CLIENT_REVISION:-}"
if [[ -z "$revision" && -e "$root/.git" ]]; then
    revision="$(git -C "$root" rev-parse --verify HEAD)"
    if [[ -n "$(git -C "$root" status --porcelain --untracked-files=no)" ]]; then revision=""; fi
fi
[[ -z "$revision" || "$revision" =~ ^[0-9a-f]{40}$ ]] || { echo "Invalid source revision." >&2; exit 1; }
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && "$build" =~ ^[1-9][0-9]*$ ]] || {
    echo "Use a three-part version and positive build number." >&2; exit 1;
}
export MACOSX_DEPLOYMENT_TARGET=13.0
# Cargo normally ships with its host target. If rustup is managing a
# different host architecture (e.g. Rosetta), the required target may be
# absent. Report it before attempting a long release build.
target_libdir="$(rustc --print target-libdir --target "$rust_target")"
if [[ ! -d "$target_libdir" ]]; then
    echo "Rust target $rust_target is missing. If using rustup, run: rustup target add $rust_target" >&2
    exit 1
fi
output="$root/target/macos-client"
# A private, marked folder is the installation unit, not the signed app.
umask 077
if [[ -L "$output" || ( -e "$output" && ! -d "$output" ) ]]; then
    echo "Unsafe portable build directory: $output" >&2; exit 1
fi
mkdir -p "$output"
[[ -O "$output" ]] || { echo "Portable folder must belong to this user." >&2; exit 1; }
chmod 700 "$output"
marker="$output/.lyra-client-portable"
if [[ -e "$marker" || -L "$marker" ]]; then
    [[ -f "$marker" && ! -L "$marker" && -O "$marker" && "$(stat -f '%Lp:%l:%z' "$marker")" == "600:1:21" && "$(cat "$marker")" == lyra-client-portable ]] ||
        { echo "Invalid portable folder marker." >&2; exit 1; }
else
    (set -o noclobber; printf 'lyra-client-portable\n' > "$marker")
fi
bash frontend/prepare.sh
cargo build --release --locked -p lyra-client --bin lyra-client --target "$rust_target" --target-dir "$output/rust"
stage="$(mktemp -d "$output/.bundle.XXXXXX")"
app="$stage/Lyra Client.app"
destination="$output/Lyra Client.app"
backup="$stage/previous.app"
cleanup() {
    # Restore a previous generated bundle if publication failed.
    if [[ -d "$backup" && ! -e "$destination" ]]; then
        if ! mv "$backup" "$destination"; then echo "Recovery copy retained: $backup" >&2; return; fi
    fi
    rm -rf -- "$stage"
}
trap cleanup EXIT
mkdir -p "$app/Contents/MacOS"
cp "$root/desktop/macos/Info.plist" "$app/Contents/Info.plist"
plist="$app/Contents/Info.plist"
plistbuddy=/usr/libexec/PlistBuddy
"$plistbuddy" -c "Set :CFBundleShortVersionString $version" "$plist"
"$plistbuddy" -c "Set :CFBundleVersion $build" "$plist"
plutil -insert LyraSourceRevision -string "$revision" "$plist"
mkdir -p "$app/Contents/Resources"
cp "$root/desktop/macos/update-source.sh" "$app/Contents/Resources/update-source.sh"
cp "$output/rust/$rust_target/release/lyra-client" "$app/Contents/MacOS/lyra-client"
xcrun swiftc -swift-version 5 -target "$arch-apple-macos13.0" -O \
    -framework AppKit "$root/desktop/macos/main.swift" "$root/desktop/macos/SourceUpdater.swift" \
    -o "$app/Contents/MacOS/LyraClient"
chmod +x "$app/Contents/MacOS/lyra-client" "$app/Contents/MacOS/LyraClient"
# Local development signing only by default; optionally use an installed
# Apple-issued signing identity for more stable macOS privacy attribution.
sign_flags=(--force --sign "$identity")
if [[ "$identity" != "-" ]]; then sign_flags+=(--options runtime --timestamp); fi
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
echo "Portable folder: $output (move the entire folder, not just the app)"
echo "Open the app in Finder, or run: open \"$destination\""

# A stable symlink follows the app's path across bundle replacements. Never
# create one for the source updater's temporary archive checkout, and never
# replace an existing application, alias or a link to another installation.
if [[ -e "$root/.git" && -z "${LYRA_CLIENT_REVISION:-}" ]]; then
    applications="$HOME/Applications"
    shortcut="$applications/Lyra Client.app"
    if ! mkdir -p "$applications"; then
        echo "Warning: could not create $applications; open the built app directly." >&2
    elif [[ -L "$shortcut" && "$(readlink "$shortcut")" == "$destination" ]]; then
        echo "Shortcut: $shortcut"
    elif [[ -e "$shortcut" || -L "$shortcut" ]]; then
        echo "Warning: $shortcut already exists and points to a different installation. It was left unchanged." >&2
    elif ln -s "$destination" "$shortcut"; then
        echo "Shortcut: $shortcut"
        echo "Open manually: open \"$shortcut\""
    else
        echo "Warning: could not create shortcut; open the built app directly." >&2
    fi
fi
