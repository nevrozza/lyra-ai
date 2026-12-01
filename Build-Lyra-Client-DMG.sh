#!/usr/bin/env bash
# Package the locally built client; never installs or launches anything.
set -euo pipefail
[[ "$(uname -s)" == Darwin ]] || { echo "Run on macOS." >&2; exit 1; }
root="$(cd -- "$(dirname -- "$0")" && pwd)"
cd "$root"
bash Build-Lyra-Client-App.sh
output="$root/target/macos-client"
app="$output/Lyra Client.app"
plist="$app/Contents/Info.plist"
version="$(/usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString' "$plist")"
build="$(/usr/libexec/PlistBuddy -c 'Print CFBundleVersion' "$plist")"
arch="$(uname -m)"
dmg="$output/Lyra-Client-$version-$build-$arch.dmg"
[[ ! -e "$dmg" && ! -L "$dmg" ]] || { echo "DMG already exists: $dmg; use a new build number." >&2; exit 1; }
stage="$(mktemp -d "$output/.dmg.XXXXXX")"
trap 'rm -rf -- "$stage"' EXIT
mkdir "$stage/image"
ditto "$app" "$stage/image/Lyra Client.app"
ln -s /Applications "$stage/image/Applications"
identity="${LYRA_CODESIGN_IDENTITY:--}"
profile="${LYRA_NOTARY_PROFILE:-}"
if [[ -n "${LYRA_UPDATE_FEED:-}" && -z "$profile" ]]; then
    echo "Update-enabled DMG releases require LYRA_NOTARY_PROFILE (notarytool Keychain profile)." >&2; exit 1
fi
if [[ -n "$profile" ]]; then
    [[ "$identity" == "Developer ID Application:"* ]] || { echo "Notarization requires Developer ID." >&2; exit 1; }
    # Notarize and staple the actual app first so extraction by an updater
    # retains its ticket. Credentials live in notarytool's Keychain profile.
    ditto -c -k --keepParent "$stage/image/Lyra Client.app" "$stage/app.zip"
    xcrun notarytool submit "$stage/app.zip" --keychain-profile "$profile" --wait
    xcrun stapler staple "$stage/image/Lyra Client.app"
    xcrun stapler validate "$stage/image/Lyra Client.app"
fi
hdiutil create -volname "Lyra Client" -srcfolder "$stage/image" -format UDZO -ov "$stage/installer.dmg"
if [[ "$identity" != "-" ]]; then
    codesign --force --sign "$identity" --timestamp "$stage/installer.dmg"
    codesign --verify "$stage/installer.dmg"
fi
if [[ -n "$profile" ]]; then
    xcrun notarytool submit "$stage/installer.dmg" --keychain-profile "$profile" --wait
    xcrun stapler staple "$stage/installer.dmg"
    xcrun stapler validate "$stage/installer.dmg"
fi
hdiutil verify "$stage/installer.dmg"
mv -n "$stage/installer.dmg" "$dmg"
[[ ! -e "$stage/installer.dmg" ]] || { echo "Refusing to overwrite an existing DMG." >&2; exit 1; }
echo "Built: $dmg"
