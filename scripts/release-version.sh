#!/usr/bin/env bash
# release-version.sh -- the one place a release version is read and checked.
#
#   scripts/release-version.sh          print the version; fail unless Cargo.toml,
#                                       packages/npm/agentskillspro/package.json
#                                       and its package-lock.json all agree
#   scripts/release-version.sh v1.2.3   additionally require the tag to be a
#                                       v-prefixed SemVer naming that version
#
# Nothing in the release pipeline rewrites a version: bump all three files in
# the release commit (scripts/set-version.sh), tag it, push the tag.
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
NPM_DIR="$ROOT/packages/npm/agentskillspro"
# semver.org's grammar, POSIX ERE spelling.
NUM='(0|[1-9][0-9]*)'
IDENT='(0|[1-9][0-9]*|[0-9]*[a-zA-Z-][0-9a-zA-Z-]*)'
SEMVER="^$NUM\.$NUM\.$NUM(-$IDENT(\.$IDENT)*)?(\+[0-9a-zA-Z-]+(\.[0-9a-zA-Z-]+)*)?\$"

die() { echo "release-version: $*" >&2; exit 1; }

cargo_version=$(awk '
  /^\[/ { section = $0 }
  section == "[package]" && /^version[ \t]*=/ {
    sub(/^version[ \t]*=[ \t]*"/, ""); sub(/".*/, ""); print; exit
  }' "$ROOT/Cargo.toml")
[ -n "$cargo_version" ] || die "no [package] version in Cargo.toml"
grep -Eq "$SEMVER" <<<"$cargo_version" || die "Cargo.toml version '$cargo_version' is not SemVer"

# shellcheck disable=SC2016 # the JavaScript is single-quoted on purpose
npm_versions=$(node -e '
  const [pkg, lock] = process.argv.slice(1).map((f) => require(f));
  console.log(pkg.version, lock.version, (lock.packages[""] || {}).version);
' "$NPM_DIR/package.json" "$NPM_DIR/package-lock.json")
for v in $npm_versions; do
  [ "$v" = "$cargo_version" ] ||
    die "Cargo.toml says $cargo_version but the npm wrapper's package.json/package-lock.json say: $npm_versions"
done

if [ $# -gt 0 ]; then
  tag=$1
  case $tag in
    v*) ;;
    *) die "tag '$tag' must start with v" ;;
  esac
  grep -Eq "$SEMVER" <<<"${tag#v}" || die "tag '$tag' is not v<SemVer>"
  [ "${tag#v}" = "$cargo_version" ] ||
    die "tag $tag does not match Cargo.toml version $cargo_version"
fi

echo "$cargo_version"
