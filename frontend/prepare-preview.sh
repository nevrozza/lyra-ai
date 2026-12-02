#!/usr/bin/env bash
# Explicit developer preview. Installed release updates will use the
# locked build after migration; never implicitly install Node itself.
set -euo pipefail
cd -- "$(dirname -- "$0")"
export PATH="$PATH:/opt/homebrew/bin:/usr/local/bin"
command -v npm >/dev/null 2>&1 || { echo "Install Node.js LTS and npm before building React UI." >&2; exit 1; }
exec npm run prepare:ui
