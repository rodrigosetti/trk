#!/bin/bash
# Opt in from the checkout: bash scripts/rex-terminal/run.sh
# Requires Rex 1.0.1, Rust >=1.92, node/npm, Chrome and /usr/bin/python3 (macOS).
set -euo pipefail
umask 077
cd "$(dirname "$0")/../.."
rex=$(command -v rex)
mkdir -p target
work=$(mktemp -d "$PWD/target/r.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/bridge"
cp scripts/rex-terminal/{Cargo.toml,bridge.rs,index.html,view.js} "$work/bridge/"
cp scripts/rex-terminal/{trial.mjs,fixture.py} "$work/"
cd "$work"
# Keep the installed compiler, not the user's Cargo cache or build output.
export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$work" TRK_HOME="$work/trk" CARGO_HOME="$work/cargo" CARGO_TARGET_DIR="$work/build"
export TMPDIR="$work/" npm_config_cache="$work/npm"
fetch() {
  curl -qfsSL "$1" -o "$2"
  echo "$3  $2" | shasum -a 256 -c -
}
fetch https://release.files.ghostty.org/libghostty-vt/1.1.0/ghostty-vt-1.1.0-small.wasm bridge/vt.wasm \
  88a0576be140e0e2202b8308973f72dc4a218a0802f3223593fadcb816a2101b
fetch https://codeload.github.com/grikomsn/rex-gnome/tar.gz/a189bad720223142f31fe0f0e1ab14f885ef5d2d rex.tgz \
  f947320550f9f5a59e5e33080ceaf67860dd7a7e58ccbb0c75d6503165d34f09
mkdir rex-gnome
tar -xzf rex.tgz -C rex-gnome --strip-components 1
cargo build --quiet --manifest-path bridge/Cargo.toml
npm install --no-audit --no-fund --ignore-scripts --no-save playwright-core@1.66.0
shots=$(mktemp -d ../rex-shots.XXXXXX)
echo "Screenshots: target/${shots#../}"
env -i HOME="$work" TRK_HOME="$TRK_HOME" TMPDIR="$TMPDIR" XDG_CONFIG_HOME="$work" \
  PATH=/usr/bin:/bin LANG=en_US.UTF-8 "$(command -v node)" trial.mjs "$rex" "$shots"
