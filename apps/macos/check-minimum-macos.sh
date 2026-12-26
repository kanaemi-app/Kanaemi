#!/usr/bin/env bash
# Fail when a built binary needs a newer macOS than its app declares
# (LSMinimumSystemVersion): macOS would offer the app to users it cannot run
# for. Cross-building can raise it unnoticed, since cargo-zigbuild may ignore
# MACOSX_DEPLOYMENT_TARGET and take the default of its Zig.
#
#   check-minimum-macos.sh <folder of the built binaries>
#
# Needs llvm-objdump, which the cross shell has.
set -euo pipefail

binaries="$1"
bundle="$(cd "$(dirname "$0")" && pwd)/assets/bundle"

check() {
  local binary="$binaries/$1" plist="$bundle/$2" declared needed
  declared="$(perl -0ne 'print $1 if m{<key>LSMinimumSystemVersion</key>\s*<string>([^<]+)</string>}' "$plist")"
  needed="$(llvm-objdump --macho --private-headers "$binary" | awk '$1 == "minos" { print $2 }')"
  if [ -z "$declared" ] || [ -z "$needed" ]; then
    echo "$binary: cannot tell the macOS it needs (\"$needed\") or $2 declares (\"$declared\")" >&2
    exit 1
  fi
  if [ "$(printf '%s\n' "$declared" "$needed" | sort -V | tail -1)" != "$declared" ]; then
    echo "$binary needs macOS $needed, but $2 declares $declared" >&2
    exit 1
  fi
  echo "$1 needs macOS $needed; $2 declares $declared"
}

check kanaemi Info.plist
check kanaemi-settings SettingsInfo.plist
