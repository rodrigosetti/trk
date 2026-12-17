#!/usr/bin/env bash
# Keep the caller's working directory until relative home paths are resolved.
set -eu
exec python3 "$(dirname "$0")/scripts/install_source.py" "$@"
