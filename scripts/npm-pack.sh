#!/usr/bin/env bash
# npm-pack.sh -- turn asp binaries into the npm tarballs a release publishes:
# one @agentskillspro/asp-<platform> package per binary, plus the
# `agentskillspro` launcher with its optionalDependencies pinned to them. When
# the host's own platform is among them, the tarballs are then installed into a
# scratch project and `npx asp --version` is run through the launcher.
#
# Usage: scripts/npm-pack.sh OUT_DIR PLATFORM=BINARY...
#   PLATFORM  linux-x64 | linux-arm64 | darwin-x64 | darwin-arm64 | win32-x64
#   BINARY    path to that platform's asp (asp.exe for win32)
#
# The release runs this on all five release binaries; CI on the one it built, so
# both exercise the same code. The launcher must already be built (`npm ci &&
# npm run build` in packages/npm/agentskillspro). The version comes from
# scripts/release-version.sh and is never rewritten here; the one thing added is
# the launcher's optionalDependencies, which the repository cannot carry because
# the packages they name only exist once a release has published them.
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
LAUNCHER="$ROOT/packages/npm/agentskillspro"
# Keep in step with SUPPORTED in packages/npm/agentskillspro/src/index.ts.
ALL_PLATFORMS="linux-x64 linux-arm64 darwin-x64 darwin-arm64 win32-x64"

die() { echo "npm-pack: $*" >&2; exit 1; }
[ $# -ge 2 ] || die "usage: $0 OUT_DIR PLATFORM=BINARY..."

VERSION=$("$ROOT/scripts/release-version.sh")
mkdir -p "$1"
OUT=$(cd "$1" && pwd)
shift
[ -f "$LAUNCHER/dist/index.js" ] || die "build the launcher first: (cd $LAUNCHER && npm ci && npm run build)"

platforms=()
binaries=()
for arg in "$@"; do
  platform=${arg%%=*}
  binary=${arg#*=}
  case " $ALL_PLATFORMS " in
    *" $platform "*) ;;
    *) die "unknown platform '$platform' (expected one of: $ALL_PLATFORMS)" ;;
  esac
  [ -f "$binary" ] || die "$platform: no binary at $binary"
  platforms+=("$platform")
  binaries+=("$(cd "$(dirname "$binary")" && pwd)/$(basename "$binary")")
done

# From here on npm is only ever given paths relative to OUT: on Windows it is a
# native program and cannot take the POSIX paths Git Bash hands it.
cd "$OUT"
rm -rf .stage .smoke
mkdir .stage

packed=()
host=$(node -p 'process.platform + "-" + process.arch')
host_binary=
for i in "${!platforms[@]}"; do
  platform=${platforms[$i]}
  binary=${binaries[$i]}
  os=${platform%-*}
  cpu=${platform#*-}
  exe=asp
  [ "$os" = win32 ] && exe=asp.exe

  dir=".stage/asp-$platform"
  mkdir -p "$dir/bin"
  cp "$binary" "$dir/bin/$exe"
  # The launcher spawns the file directly, so it must be executable once npm
  # unpacks it; a binary that came out of a zip has no mode bit to carry.
  chmod 755 "$dir/bin/$exe"
  cp "$ROOT/LICENSE" "$dir/LICENSE"
  cat >"$dir/README.md" <<EOF
# @agentskillspro/asp-$platform

The \`asp\` $VERSION binary for $platform. Install
[\`agentskillspro\`](https://www.npmjs.com/package/agentskillspro) instead; it
selects this package for you. Source: <https://github.com/agentskillspro/asp>.
EOF
  cat >"$dir/package.json" <<EOF
{
  "name": "@agentskillspro/asp-$platform",
  "version": "$VERSION",
  "description": "The asp (AgentSkillsPro CLI) binary for $platform. Install agentskillspro instead.",
  "homepage": "https://agentskillspro.com",
  "repository": { "type": "git", "url": "git+https://github.com/agentskillspro/asp.git" },
  "license": "MIT",
  "os": ["$os"],
  "cpu": ["$cpu"],
  "files": ["bin", "LICENSE", "README.md"]
}
EOF
  (cd .stage && npm pack "./asp-$platform" --ignore-scripts --silent --pack-destination ..) >/dev/null
  tgz="agentskillspro-asp-$platform-$VERSION.tgz"
  listing=$(tar -tvzf "$tgz")
  for f in "bin/$exe" LICENSE README.md package.json; do
    grep -q " package/$f\$" <<<"$listing" || die "$tgz is missing $f"
  done
  if [ "$os" != win32 ]; then
    grep -Eq "^-rwx.* package/bin/$exe\$" <<<"$listing" || die "$tgz: bin/$exe is not executable"
  fi
  packed+=("$tgz")

  [ "$platform" = "$host" ] && host_binary=$binary
done

# The launcher, pinned to exactly this version of every platform package. All
# five, even when this run packed fewer: that is the manifest users install.
mkdir .stage/agentskillspro
cp -R "$LAUNCHER/dist" "$LAUNCHER/package.json" "$LAUNCHER/README.md" "$LAUNCHER/LICENSE" .stage/agentskillspro/
# shellcheck disable=SC2016 # the JavaScript is single-quoted on purpose
VERSION="$VERSION" PLATFORMS="$ALL_PLATFORMS" node -e '
  const fs = require("fs");
  const file = process.argv[1];
  const pkg = JSON.parse(fs.readFileSync(file, "utf8"));
  pkg.optionalDependencies = {};
  for (const p of process.env.PLATFORMS.split(" ")) {
    pkg.optionalDependencies[`@agentskillspro/asp-${p}`] = process.env.VERSION;
  }
  delete pkg.devDependencies;
  delete pkg.scripts;
  fs.writeFileSync(file, JSON.stringify(pkg, null, 2) + "\n");
' .stage/agentskillspro/package.json
(cd .stage && npm pack ./agentskillspro --ignore-scripts --silent --pack-destination ..) >/dev/null
tgz="agentskillspro-$VERSION.tgz"
listing=$(tar -tvzf "$tgz")
for f in dist/index.js LICENSE README.md package.json; do
  grep -q " package/$f\$" <<<"$listing" || die "$tgz is missing $f"
done
packed+=("$tgz")
rm -rf .stage

if [ -n "$host_binary" ]; then
  # Install the way a user would, from the tarballs, and run the launcher.
  # npm also looks up the other four platform packages; for a version that is
  # not published yet they 404 and, being optional, are skipped.
  mkdir .smoke
  (
    cd .smoke
    echo '{ "name": "asp-npm-smoke", "version": "0.0.0", "private": true }' >package.json
    npm install --no-audit --no-fund --ignore-scripts --loglevel=error \
      "../agentskillspro-$VERSION.tgz" "../agentskillspro-asp-$host-$VERSION.tgz"
    exe=asp
    case $host in win32-*) exe=asp.exe ;; esac
    # The launcher must find the binary just packed, not one npm fetched.
    cmp "node_modules/@agentskillspro/asp-$host/bin/$exe" "$host_binary" ||
      die "the installed $host binary is not the one that was packed"
    got=$(npx --no -- asp --version | tr -d '\r')
    [ "$got" = "asp $VERSION" ] || die "npx asp --version printed '$got', expected 'asp $VERSION'"
    echo "npm-pack: npx asp --version -> $got"
  )
  rm -rf .smoke
else
  echo "npm-pack: no binary for this host ($host); launcher not exercised"
fi

printf 'npm-pack: %s\n' "${packed[@]}"
