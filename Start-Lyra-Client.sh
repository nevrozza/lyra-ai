#!/usr/bin/env bash
# Launch the standalone workspace client (macOS/Linux), without Pi or model engines.
set -euo pipefail
cd -- "$(dirname -- "$0")"
if ! command -v cargo >/dev/null 2>&1; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi
bash frontend/prepare.sh
exec cargo run --locked -p lyra-client --bin lyra-client -- serve "$@"
