#!/bin/sh
# Mitts Build — install a verified GitHub Release binary.
# Copyright (c) 2026 Alexander Panasenko
# Contact: alex@prod.codes
# Author: https://prod.codes/about/
# Project: https://github.com/alex09x/mitts
# SPDX-License-Identifier: MIT OR Apache-2.0
set -eu

fail() { printf 'mitts installer: %s\n' "$*" >&2; exit 1; }
for command in curl tar awk grep mktemp; do
    command -v "$command" >/dev/null 2>&1 || fail "Required command is missing: $command"
done
version=${MITTS_VERSION:-}
if [ -n "$version" ]; then
    case "$version" in v*) ;; *) version=v$version ;; esac
    printf '%s\n' "$version" | grep -Eq '^v[0-9]+\.[0-9]+\.[0-9]+$' || fail 'Release must have a stable vX.Y.Z tag.'
fi
root=${MITTS_INSTALL_ROOT:-${CARGO_INSTALL_ROOT:-${CARGO_HOME:-${HOME:?HOME must be set}/.cargo}}}
destination=$root/bin

# Source build from crates.io: used when no verified prebuilt binary can be fetched
# (GitHub unavailable, or a platform without prebuilt binaries). Needs Cargo.
# MITTS_NO_SOURCE_FALLBACK=1 turns it off so a CI job fails fast instead of compiling.
source_install() {
    printf 'mitts installer: %s\n' "$1" >&2
    [ -z "${MITTS_NO_SOURCE_FALLBACK:-}" ] || fail 'Source fallback is disabled (MITTS_NO_SOURCE_FALLBACK).'
    command -v cargo >/dev/null 2>&1 ||
        fail 'Cargo is not installed. Install Rust (https://rustup.rs) and run: cargo install mitts --locked'
    printf 'mitts installer: building from crates.io with Cargo (this takes a few minutes)…\n' >&2
    if [ -n "$version" ]; then
        cargo install mitts --locked --force --root "$root" --version "=${version#v}" || fail 'cargo install failed.'
    else
        cargo install mitts --locked --force --root "$root" || fail 'cargo install failed.'
    fi
    installed_version=$("$destination/mitts" --version) || fail 'Installed binary does not run.'
    case "$installed_version" in
        "mitts ${version#v}"|"mitts ${version#v} ("*")") ;;
        "mitts "*) [ -z "$version" ] || fail "Unexpected binary version: $installed_version" ;;
        *) fail "Unexpected binary version: $installed_version" ;;
    esac
    printf '%s built from source and installed at %s/mitts\n' "$installed_version" "$destination"
    printf 'Ensure %s is on PATH. Rust and a native linker are needed to build Rust projects.\n' "$destination"
    exit 0
}

exe=mitts
case "$(uname -s)" in
    Darwin) system=apple-darwin ;;
    Linux) system=unknown-linux-gnu ;;
    # Git Bash, every MSYS2 environment (MSYS, MINGW64, UCRT64, CLANG64, CLANGARM64),
    # Cygwin and busybox-w32 on Windows (PowerShell: install.ps1).
    MINGW*|MSYS*|UCRT*|CLANG*|CYGWIN*|Windows_NT) system=pc-windows-msvc exe=mitts.exe ;;
    *) fail 'Supported systems: macOS, Linux and Windows.' ;;
esac
case "$(uname -m)" in
    arm64|aarch64) architecture=aarch64 ;;
    x86_64|amd64) architecture=x86_64 ;;
    riscv64) architecture=riscv64gc ;;
    *) source_install 'No prebuilt binary for this architecture (prebuilt: x86_64, ARM64 and, on Linux, RISC-V 64).' ;;
esac
target=$architecture-$system
if [ "$target" = x86_64-apple-darwin ]; then
    source_install 'macOS Intel prebuilt support ended with v0.3.19; current macOS prebuilt builds require Apple Silicon.'
fi
if [ "$target" = aarch64-pc-windows-msvc ]; then
    source_install 'No prebuilt binary for Windows on ARM64 (prebuilt: x86-64).'
fi
repository=https://github.com/alex09x/mitts
download() { curl --fail --location --silent --show-error --proto '=https' --tlsv1.2 "$1" -o "$2"; }
temporary=$(mktemp -d) || fail 'Could not create a temporary directory.'
pending=
pending_link=
previous_link=
trap 'rm -rf "$temporary"; if [ -n "$pending" ]; then rm -f "$pending"; fi; if [ -n "$pending_link" ]; then rm -f "$pending_link"; fi; if [ -n "$previous_link" ]; then rm -f "$previous_link"; fi' EXIT
trap 'exit 1' HUP INT TERM

if [ -z "$version" ]; then
    if latest=$(curl --head --fail --location --silent --show-error --proto '=https' --tlsv1.2 \
        "$repository/releases/latest" -o /dev/null --write-out '%{url_effective}'); then
        case "$latest" in
            "$repository/releases/tag/"*) version=${latest##*/} ;;
            *) fail 'Latest release did not resolve to a GitHub release tag.' ;;
        esac
    else
        source_install 'Cannot resolve the latest stable release from GitHub.'
    fi
    printf '%s\n' "$version" | grep -Eq '^v[0-9]+\.[0-9]+\.[0-9]+$' || fail 'Release must have a stable vX.Y.Z tag.'
fi
asset=mitts-$version-$target.tar.gz
base=$repository/releases/download/$version
printf 'Installing Mitts %s for %s…\n' "$version" "$target"
download "$base/$asset" "$temporary/$asset" || source_install "Cannot download $asset from GitHub."
download "$base/SHA256SUMS" "$temporary/SHA256SUMS" || source_install 'Cannot download release checksums from GitHub.'
expected=$(awk -v name="$asset" 'NF == 2 && $2 == name {print $1}' "$temporary/SHA256SUMS")
printf '%s\n' "$expected" | grep -Eq '^[a-f0-9]{64}$' || fail 'Missing or ambiguous archive checksum.'
if command -v sha256sum >/dev/null 2>&1; then
    actual=$(sha256sum "$temporary/$asset" | awk '{print $1}')
elif command -v shasum >/dev/null 2>&1; then
    actual=$(shasum -a 256 "$temporary/$asset" | awk '{print $1}')
else
    fail 'SHA-256 requires sha256sum or shasum.'
fi
[ "$actual" = "$expected" ] || fail 'Archive checksum mismatch; existing installation was preserved.'
tar -xzf "$temporary/$asset" -C "$temporary" "$exe" || fail "Archive does not contain $exe."
[ -f "$temporary/$exe" ] && [ ! -L "$temporary/$exe" ] || fail 'Release executable is not a regular file.'
# Older releases for these targets can still be installed without the sidecar.
sidecar=
sidecar_name=mitts-link
[ "$exe" = mitts.exe ] && sidecar_name=mitts-link.exe
case "$target" in
    aarch64-apple-darwin|*-unknown-linux-gnu|x86_64-pc-windows-msvc)
        members=$(tar -tzf "$temporary/$asset") || fail 'Cannot read the archive member list.'
        if printf '%s\n' "$members" | grep -Fxq "$sidecar_name"; then
            tar -xzf "$temporary/$asset" -C "$temporary" "$sidecar_name" || fail 'Archive does not contain the sidecar.'
            [ -f "$temporary/$sidecar_name" ] && [ ! -L "$temporary/$sidecar_name" ] || fail 'Release sidecar is not a regular file.'
            sidecar=$sidecar_name
        fi
        ;;
esac
mkdir -p "$destination" || fail "Cannot create $destination"
[ ! -d "$destination/$exe" ] || fail 'Install destination is a directory.'
pending=$(mktemp "$destination/.mitts-install.XXXXXX") || fail 'Cannot stage the installation.'
if [ -n "$sidecar" ]; then
    [ ! -d "$destination/$sidecar" ] || fail 'Sidecar install destination is a directory.'
    pending_link=$(mktemp "$destination/.mitts-link-install.XXXXXX") || fail 'Cannot stage the sidecar.'
    if [ "$exe" = mitts.exe ]; then
        mv "$pending_link" "$pending_link.exe" || fail 'Cannot stage the sidecar.'
        pending_link=$pending_link.exe
    fi
    cp "$temporary/$sidecar" "$pending_link"
    chmod 755 "$pending_link"
    link_version=$("$pending_link" --version) || fail 'Cannot execute mitts-link at destination.'
    case "$link_version" in
        "mitts-link "*) ;;
        *) rm -f "$pending_link"; fail "Unexpected sidecar version: $link_version" ;;
    esac
fi
# Windows runs only a file named `.exe`.
if [ "$exe" = mitts.exe ]; then
    mv "$pending" "$pending.exe" || fail 'Cannot stage the installation.'
    pending=$pending.exe
fi
cp "$temporary/$exe" "$pending"
chmod 755 "$pending"
installed_version=$("$pending" --version) ||
    fail 'Cannot execute release binary at destination; check mount permissions and OS/libc compatibility.'
case "$installed_version" in
    "mitts ${version#v}"|"mitts ${version#v} ("*")") ;;
    *) fail "Unexpected binary version: $installed_version" ;;
esac
if [ -n "$pending_link" ]; then
    link_destination="$destination/$sidecar"
    # Complete the renames (or rollback) before handling an interruption.
    trap '' HUP INT TERM
    if [ -e "$link_destination" ] || [ -L "$link_destination" ]; then
        [ -f "$link_destination" ] || [ -L "$link_destination" ] ||
            fail 'Existing sidecar must be a regular file or a symbolic link.'
        previous_link=$(mktemp "$destination/.mitts-link-backup.XXXXXX") || fail 'Cannot stage the previous sidecar.'
        rm "$previous_link"
        if [ "$exe" = mitts.exe ]; then
            mv "$link_destination" "$previous_link" || fail 'Cannot move the previous sidecar aside.'
        else
            cp -pP "$link_destination" "$previous_link" || fail 'Cannot back up the previous sidecar.'
        fi
    fi
    if ! mv -f "$pending_link" "$link_destination"; then
        if [ "$exe" = mitts.exe ] && [ -n "$previous_link" ]; then
            if ! mv -f "$previous_link" "$link_destination"; then
                recovery=$previous_link
                previous_link=
                fail "Cannot restore previous sidecar at $recovery."
            fi
            previous_link=
        fi
        fail 'Cannot install the new sidecar.'
    fi
    pending_link=
    old=
    if [ "$exe" = mitts.exe ] && [ -e "$destination/$exe" ]; then
        old="$destination/.mitts-old-$$.exe"
        if ! mv -f "$destination/$exe" "$old"; then
            if [ -n "$previous_link" ]; then
                if ! mv -f "$previous_link" "$link_destination"; then
                    recovery=$previous_link
                    previous_link=
                    fail "Cannot restore previous sidecar at $recovery."
                fi
                previous_link=
            else
                rm -f "$link_destination"
            fi
            fail 'Cannot move the existing binary aside.'
        fi
    fi
    if ! mv -f "$pending" "$destination/$exe"; then
        if [ -n "$old" ]; then mv -f "$old" "$destination/$exe" || fail "Cannot restore previous binary at $old."; fi
        if [ -n "$previous_link" ]; then
            if ! mv -f "$previous_link" "$link_destination"; then
                recovery=$previous_link
                previous_link=
                fail "Cannot install Mitts or restore its sidecar. The previous sidecar is at $recovery."
            fi
            previous_link=
        else
            rm -f "$link_destination"
        fi
        fail 'Cannot install the new binary.'
    fi
    if [ -n "$old" ]; then rm -f "$old" 2>/dev/null || true; fi
    trap 'exit 1' HUP INT TERM
elif [ "$exe" = mitts.exe ] && [ -e "$destination/$exe" ]; then
    # Windows refuses to overwrite a running mitts.exe but lets it be renamed.
    rm -f "$destination"/.mitts-old-*.exe 2>/dev/null || true
    old="$destination/.mitts-old-$$.exe"
    mv -f "$destination/$exe" "$old" || fail "Cannot move the existing $exe aside."
    mv -f "$pending" "$destination/$exe" || { mv -f "$old" "$destination/$exe"; fail 'Cannot install the new binary.'; }
    rm -f "$old" 2>/dev/null || true
else
    mv -f "$pending" "$destination/$exe"
fi
pending=
printf '%s installed at %s/%s\n' "$installed_version" "$destination" "$exe"
printf 'Ensure %s is on PATH. Rust and a native linker are needed to build Rust projects.\n' "$destination"
