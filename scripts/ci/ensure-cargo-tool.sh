#!/usr/bin/env bash
# Install a pinned cargo tool into CARGO_HOME (the shared /cargo volume) when it is missing or at another
# version. Used inside the CI container. After the first run the shared volume has it and this is instant.
#   scripts/ci/ensure-cargo-tool.sh <crate> <version> [binary-name]
# Example: scripts/ci/ensure-cargo-tool.sh cargo-audit 0.22.2 cargo-audit
set -euo pipefail
crate="${1:?crate}"; ver="${2:?version}"; bin="${3:-$crate}"
want="$crate $ver"
listed="$(cargo install --list 2>/dev/null | grep -E "^$crate v" || true)"
if printf '%s' "$listed" | grep -q "^$crate v$ver"; then
  echo "ensure-cargo-tool: $want already installed"; exit 0
fi
echo "ensure-cargo-tool: installing $want (found: ${listed:-none})"
cargo install --locked "$crate" --version "=$ver"
command -v "$bin" >/dev/null || { echo "ensure-cargo-tool: $bin is not on PATH after install" >&2; exit 1; }
