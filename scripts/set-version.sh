#!/usr/bin/env bash
# set-version.sh -- bump every version a release checks, in one go:
# Cargo.toml (and Cargo.lock), the npm wrapper's package.json and
# package-lock.json. Commit the result, then tag it v<version>.
#
# Usage: scripts/set-version.sh 0.2.0
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
[ $# -eq 1 ] || { echo "usage: $0 <version>" >&2; exit 2; }
new=$1

awk -v v="$new" '
  /^\[/ { section = $0 }
  section == "[package]" && !done && /^version[ \t]*=/ { print "version = \"" v "\""; done = 1; next }
  { print }' "$ROOT/Cargo.toml" >"$ROOT/Cargo.toml.tmp"
mv "$ROOT/Cargo.toml.tmp" "$ROOT/Cargo.toml"
# Rewrites only this package's own entry in Cargo.lock.
(cd "$ROOT" && cargo update --workspace)

(cd "$ROOT/packages/npm/agentskillspro" &&
  npm version "$new" --no-git-tag-version --allow-same-version >/dev/null)

"$ROOT/scripts/release-version.sh" "v$new" >/dev/null
echo "set version $new; now commit, then: git tag -a v$new -m v$new && git push origin v$new"
