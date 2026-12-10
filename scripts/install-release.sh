#!/bin/sh
# Install only a release binary. Never execute trk or modify project/user config.
set -eu

fail() { printf 'trk installer: %s\n' "$*" >&2; exit 1; }
usage() {
    cat <<'EOF'
Usage: sh install-release.sh --version VERSION [--bin-dir DIRECTORY]
Install an explicit release (VERSION may start with v) to ~/.local/bin/trk.
Requires curl, tar, and sha256sum or shasum. No sudo or project setup.
Inspect before running: download install-release.sh from the selected GitHub
release, read it with less, then run sh install-release.sh --version VERSION.
EOF
}
version=
bin_dir=${HOME:?HOME must be set}/.local/bin
while [ "$#" -gt 0 ]; do
    case "$1" in
        --version|--bin-dir)
            [ "$#" -ge 2 ] || fail "missing value for $1"
            case "$1" in --version) version=${2#v} ;; --bin-dir) bin_dir=$2 ;; esac
            shift 2 ;;
        --help|-h) usage; exit 0 ;;
        *) usage >&2; fail "unknown argument: $1" ;;
    esac
done
[ -n "$version" ] || fail 'select a release with --version VERSION'
case "$version" in *[!0-9A-Za-z.+-]*|[!0-9]*) fail 'invalid version' ;; esac
case "$bin_dir" in /*) ;; *) fail '--bin-dir must be an absolute path' ;; esac

system=$(uname -s)
machine=$(uname -m)
case "$system/$machine" in
    Darwin/arm64)
        target=aarch64-apple-darwin
        os_version=$(sw_vers -productVersion)
        major=${os_version%%.*}
        [ "$major" -ge 15 ] || fail 'macOS 15+ is required' ;;
    Linux/x86_64)
        target=x86_64-unknown-linux-gnu
        libc=$(getconf GNU_LIBC_VERSION 2>/dev/null) || fail 'glibc 2.35+ is required (not musl)'
        case "$libc" in 'glibc '*) ;; *) fail 'glibc 2.35+ is required' ;; esac
        libc=${libc#glibc }
        major=${libc%%.*}
        minor=${libc#*.}
        minor=${minor%%.*}
        if ! { [ "$major" -gt 2 ] || { [ "$major" -eq 2 ] && [ "$minor" -ge 35 ]; }; }; then
            fail 'glibc 2.35+ is required'
        fi ;;
    *) fail "unsupported target: $system/$machine (macOS arm64 or Linux x86-64 required)" ;;
esac
for command in curl tar mktemp awk; do
    command -v "$command" >/dev/null 2>&1 || fail "missing command: $command"
done
if command -v sha256sum >/dev/null 2>&1; then
    hash=sha256sum
elif command -v shasum >/dev/null 2>&1; then
    hash=shasum
else
    fail 'sha256sum or shasum is required'
fi

archive="trk-$version-$target.tar.gz"
url="https://github.com/rodrigosetti/trk/releases/download/v$version"
installer_url="$url/install-release.sh"
destination="$bin_dir/trk"
printf 'Destination: %s\n' "$destination"
[ ! -d "$destination" ] || fail "destination is a directory: $destination"
mkdir -p "$bin_dir"
# Staging beside the destination ensures the final rename stays on one filesystem.
stage=$(mktemp -d "$bin_dir/.trk-install.XXXXXXXX")
trap 'rm -rf "$stage"' 0
trap 'exit 1' HUP INT TERM
fetch() { curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' "$1" -o "$2"; }
fetch "$url/SHA256SUMS" "$stage/SHA256SUMS"
# Exactly one well-formed manifest entry; no substring/regex filename matching.
digest=$(awk -v name="$archive" '
    $2 == name { count++; digest=$1; if (NF != 2) bad=1 }
    END { if (count != 1 || bad || length(digest) != 64 || digest ~ /[^0-9a-f]/) exit 1; print digest }
' "$stage/SHA256SUMS") || fail "missing or invalid checksum entry for $archive"
fetch "$url/$archive" "$stage/$archive"
if [ "$hash" = sha256sum ]; then
    actual=$(sha256sum "$stage/$archive")
else
    actual=$(shasum -a 256 "$stage/$archive")
fi
actual=${actual%% *}
[ "$actual" = "$digest" ] || fail 'checksum mismatch; previous binary unchanged'
# Extract only the expected binary to our own regular file, never archive paths.
tar -xzOf "$stage/$archive" "${archive%.tar.gz}/trk" > "$stage/trk"
[ -s "$stage/trk" ] || fail 'archive has no binary'
chmod 755 "$stage/trk"
mv -f "$stage/trk" "$destination"

# Quote arbitrary destination paths for the printed shell commands.
quote() { printf "'"; printf '%s' "$1" | sed "s/'/'\\\\''/g"; printf "'"; }
printf 'Installed trk %s to %s\nPATH (this shell only): export PATH=' "$version" "$destination"
quote "$bin_dir"
printf ':"$PATH"\nCheck for other copies: command -v trk\nRemove binary: rm -f '
quote "$destination"
printf '\nInspect before running next time:\n  curl --fail --location '
quote "$installer_url"
printf ' -o install-release.sh\n  less install-release.sh\n  sh install-release.sh --version '
quote "$version"
printf '\nNo shell rc, project setup, migration, or Herdr changes were made.\n'
