#!/bin/sh
# Install a release binary and its skill. Never execute trk or modify project/user config.
set -eu

fail() { printf 'trk installer: %s\n' "$*" >&2; exit 1; }
usage() {
    cat <<'EOF'
Usage: sh install-release.sh --version VERSION [--bin-dir DIRECTORY]
Install an explicit release (VERSION may start with v) to ~/.local/bin, with
the binary at trk and the upgradeable skill at .trk-package/skill.
Requires curl, tar, and sha256sum or shasum. No sudo or tracker initialization.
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
root=${archive%.tar.gz}
installer_url="$url/install-release.sh"
destination="$bin_dir/trk"
printf 'Destination: %s\n' "$destination"
[ ! -d "$destination" ] || fail "destination is a directory: $destination"
mkdir -p "$bin_dir"
bin_dir=$(CDPATH= cd -P "$bin_dir" && pwd -P)
destination="$bin_dir/trk"
package_dir="$bin_dir/.trk-package"
pointer="$package_dir/skill"
lock="$package_dir/install.lock"
# Staging beside the destination ensures the final rename stays on one filesystem.
stage=$(mktemp -d "$bin_dir/.trk-install.XXXXXXXX")
locked=
generation=
cleanup() {
    if [ -n "$generation" ] && [ "$(readlink "$pointer" 2>/dev/null || :)" != "${generation##*/}/tree" ]; then
        rm -rf "$generation"
    fi
    if [ -n "$locked" ]; then rmdir "$lock"; fi
    rm -rf "$stage"
}
trap cleanup 0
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
[ "$actual" = "$digest" ] || fail 'checksum mismatch; previous installation unchanged'

# Never extract archive paths onto disk. Only stream exact named members into
# regular files we create, and validate every skill path before using it.
extract() {
    tar -xzOf "$stage/$archive" "$root/$1" > "$2" &&
        [ -s "$2" ] || fail "missing or invalid archive member: $1"
}
extract trk "$stage/trk"
extract SKILLFILES "$stage/SKILLFILES"
LC_ALL=C awk '
    $0 == "skill/SKILL.md" { main++; next }
    /^skill\/references\/[A-Za-z0-9][A-Za-z0-9_.-]*\.md$/ { refs++; if (seen[$0]++) bad=1; next }
    { bad=1 }
    END { if (main != 1 || !refs || bad) exit 1 }
' "$stage/SKILLFILES" || fail 'invalid skill inventory'
mkdir -p "$stage/skill/references"
while IFS= read -r member || [ -n "$member" ]; do
    extract "$member" "$stage/$member"
done < "$stage/SKILLFILES"
chmod 755 "$stage/trk"

# GNU mv needs -T and BSD mv needs -h to replace a symlink to a directory
# rather than moving into it. Probe mv itself, not the release target's OS.
: > "$stage/mv-probe"
if mv -T "$stage/mv-probe" "$stage/mv-result" 2>/dev/null; then
    rename_option=-T
else
    mv -h "$stage/mv-probe" "$stage/mv-result" || fail 'mv cannot replace symlinks safely'
    rename_option=-h
fi
replace() { mv -f "$rename_option" "$1" "$2"; }

[ ! -L "$package_dir" ] || fail "package directory is a symlink: $package_dir"
mkdir -p "$package_dir"
mkdir "$lock" || fail "another installation may be publishing in $package_dir"
locked=yes
[ ! -d "$destination" ] || fail "destination is a directory: $destination"
previous=
if [ -L "$pointer" ]; then
    previous=$(readlink "$pointer")
    case "$previous" in skill.????????/tree) ;; *) fail "unmanaged skill link: $pointer" ;; esac
    suffix=${previous#skill.}
    case "${suffix%/tree}" in *[!0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz]*)
        fail "unmanaged skill link: $pointer" ;; esac
    ln -s "$previous" "$stage/previous"
elif [ -e "$pointer" ]; then
    fail "unmanaged skill path: $pointer"
fi

# Each generation is immutable after publication. Keep the old tree until both
# renames succeed; only remove an installer-shaped tree with its inventory.
generation=$(mktemp -d "$package_dir/skill.XXXXXXXX")
chmod 755 "$generation"
mv "$stage/skill" "$generation/tree"
mv "$stage/SKILLFILES" "$generation/SKILLFILES"
ln -s "${generation##*/}/tree" "$stage/pointer"
# Do not interrupt the two publication renames, or the rollback between them.
trap '' HUP INT TERM
replace "$stage/pointer" "$pointer"
if ! replace "$stage/trk" "$destination"; then
    if [ -n "$previous" ]; then
        replace "$stage/previous" "$pointer"
    else
        rm -f "$pointer"
    fi
    fail 'binary publication failed'
fi
trap 'exit 1' HUP INT TERM
if [ -n "$previous" ]; then
    old="$package_dir/${previous%/tree}"
    if [ ! -L "$old" ] && [ -f "$old/SKILLFILES" ] && [ ! -L "$old/SKILLFILES" ]; then
        rm -rf "$old" || printf 'trk installer: could not remove old skill: %s\n' "$old" >&2
    fi
fi

# Quote arbitrary destination paths for the printed shell commands.
quote() { printf "'"; printf '%s' "$1" | sed "s/'/'\\\\''/g"; printf "'"; }
printf 'Installed trk %s to %s\nInstalled skill to %s\nPATH (this shell only): export PATH=' "$version" "$destination" "$pointer"
quote "$bin_dir"
printf ':"$PATH"\nCheck for other copies: command -v trk\nRemove release: rm -f '
quote "$destination"
printf ' '
quote "$pointer"
printf ' && rm -rf '
quote "$generation"
printf ' && rmdir '
quote "$package_dir"
printf '\nUninstalling leaves shared skill links dangling until you reinstall or replace them.\n'
printf 'Inspect before running next time:\n  curl --fail --location '
quote "$installer_url"
printf ' -o install-release.sh\n  less install-release.sh\n  sh install-release.sh --version '
quote "$version"
printf '\nNo shell rc, tracker setup, migration, or Herdr changes were made.\n'
printf 'New user: run trk install once to initialize ~/.trk (or TRK_HOME) and shared agent guidance.\n'
printf 'Existing project trackers require separate offline migration; retain their original CLI and data.\n'
