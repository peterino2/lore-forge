#!/usr/bin/env bash
# Fetches the pinned Lore release (`lore` and `loreserver`) into .lore/<version>/.
#
#   scripts/fetch-lore.sh             download if needed, print the directory holding the binaries
#   scripts/fetch-lore.sh --pin vX.Y.Z  re-pin lore.lock to another release (needs `gh`)
#
# The version and the SHA-256 of every archive are pinned in lore.lock, so a download that does
# not match is refused. Needs curl, tar and shasum or sha256sum. Progress goes to stderr; the
# only line on stdout is the directory, so other scripts can run
# `LORE_BIN_DIR="$(scripts/fetch-lore.sh)"`.

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
LOCK="$ROOT/lore.lock"
REPO="EpicGames/lore"

say() { echo "$*" >&2; }
die() { say "fetch-lore: $*"; exit 1; }

sha256() {
  if command -v sha256sum >/dev/null; then
    sha256sum "$1" | cut -d' ' -f1
  elif command -v shasum >/dev/null; then
    shasum -a 256 "$1" | cut -d' ' -f1
  else
    die "need sha256sum or shasum to verify downloads"
  fi
}

# The release's platform name for this machine.
target() {
  case "$(uname -s)/$(uname -m)" in
    Darwin/arm64) echo aarch64-apple-darwin ;;
    Linux/x86_64) echo x86_64-unknown-linux-gnu ;;
    Linux/aarch64 | Linux/arm64) echo aarch64-unknown-linux-gnu ;;
    *) die "Lore publishes no release for $(uname -s)/$(uname -m). Build lore and loreserver from source and set LORE_BIN_DIR to their directory." ;;
  esac
}

pin() {
  local version=$1
  command -v gh >/dev/null || die "--pin needs the GitHub CLI (gh)"
  say "pinning $REPO $version"
  {
    echo "# The Lore release lore-forge is tested against, and the SHA-256 of each archive."
    echo "# Written by: scripts/fetch-lore.sh --pin $version"
    echo "# Re-run scripts/e2e-lore.sh after changing it."
    echo "version $version"
    gh release view "$version" --repo "$REPO" --json assets \
      --jq '.assets[] | select(.name | test("^lore(server)?-v.*\\.tar\\.gz$")) | select(.name | test("-debug\\.") | not) | "sha256 \(.name) \(.digest | ltrimstr("sha256:"))"'
  } >"$LOCK.tmp"
  grep -q '^sha256 loreserver-' "$LOCK.tmp" || { rm -f "$LOCK.tmp"; die "$version has no loreserver archives"; }
  mv "$LOCK.tmp" "$LOCK"
  say "wrote $LOCK"
}

fetch() {
  [ -f "$LOCK" ] || die "$LOCK is missing"
  local version target dir
  version=$(awk '$1 == "version" { print $2 }' "$LOCK")
  [ -n "$version" ] || die "no version in $LOCK"
  target=$(target)
  dir="$ROOT/.lore/$version"

  if [ -x "$dir/lore" ] && [ -x "$dir/loreserver" ]; then
    echo "$dir"
    return
  fi

  WORK_DIR=$(mktemp -d "${TMPDIR:-/tmp}/fetch-lore.XXXXXX")
  trap 'rm -rf "$WORK_DIR"' EXIT
  local work=$WORK_DIR
  for name in lore loreserver; do
    local archive="$name-$version-$target.tar.gz"
    local expected
    expected=$(awk -v a="$archive" '$1 == "sha256" && $2 == a { print $3 }' "$LOCK")
    [ -n "$expected" ] || die "$LOCK pins no $archive"
    say "downloading $archive"
    curl -fsSL --retry 3 -o "$work/$archive" \
      "https://github.com/$REPO/releases/download/$version/$archive"
    local actual
    actual=$(sha256 "$work/$archive")
    [ "$actual" = "$expected" ] || die "$archive has SHA-256 $actual, but lore.lock pins $expected"
    mkdir -p "$work/$name"
    tar -xzf "$work/$archive" -C "$work/$name"
    [ -x "$work/$name/$name" ] || die "$archive holds no $name binary"
  done

  mkdir -p "$dir"
  cp "$work/lore/lore" "$work/loreserver/loreserver" "$dir/"
  cp "$work/loreserver/LICENSE.txt" "$work/loreserver/THIRD-PARTY-NOTICES.txt" "$dir/" 2>/dev/null || true
  # The release's sample server configuration, for reference.
  [ -d "$work/loreserver/config" ] && cp -R "$work/loreserver/config" "$dir/config-examples"
  say "Lore $version is in $dir"
  echo "$dir"
}

case "${1:-}" in
  --pin) [ -n "${2:-}" ] || die "usage: $0 --pin vX.Y.Z"; pin "$2" ;;
  "") fetch ;;
  *) die "usage: $0 [--pin vX.Y.Z]" ;;
esac
