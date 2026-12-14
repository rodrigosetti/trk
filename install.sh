#!/usr/bin/env bash
# Install or upgrade the trk binary from this checkout.
#
#   ./install.sh          build in release mode and install to ~/.cargo/bin/trk
#
# This only installs the executable. Initialize tracker state separately.
set -euo pipefail

cd "$(dirname "$0")"
REPO="$(pwd)"
BIN="${CARGO_HOME:-$HOME/.cargo}/bin/trk"

command -v cargo >/dev/null || { echo "cargo not found: install Rust from https://rustup.rs" >&2; exit 1; }

echo "==> building and installing trk from $REPO"
cargo install --path crates/trk-cli --locked --force --quiet
echo "==> installed $("$BIN" --version) at $BIN"

case ":$PATH:" in
  *":$(dirname "$BIN"):"*) ;;
  *) echo "warning: $(dirname "$BIN") is not on your PATH; add it to use \`trk\`" >&2 ;;
esac

echo "==> next: run \`trk install\` once from any directory (default: ~/.trk)"
echo "    For an existing installation, review \`trk upgrade\` first."
echo "    Project databases are not imported. Refresh optional integrations separately."
