#!/usr/bin/env bash
# screenshots.sh — regenerate the README screenshots from real `asp` runs.
#
# Every image in docs/screenshots/ is the actual output of the command it
# shows, captured under a pseudo-terminal against a local AgentSkillsPro stack:
# the same one tests/e2e/run.sh tests against (Postgres and MinIO on tmpfs, the
# API as a local process, sign-in through the real device flow). Nothing is
# typed into the images by hand; rerun this after any change to CLI output.
#
# The one substitution: the CLI runs with an isolated throwaway HOME, which the
# renderer prints as `~`, the way your own home directory would read.
#
# Needs what tests/e2e/run.sh needs (the AgentSkillsPro API source in API_DIR,
# docker, cargo, jq, curl, python3), plus `script` (util-linux) and `uv`.
#
# Usage: scripts/screenshots.sh            # writes docs/screenshots/*.svg
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
OUT_DIR=${OUT_DIR:-$ROOT/docs/screenshots}
export KUNGFU_DIR=${KUNGFU_DIR:-/nonexistent}          # cloud and offline scenes only
export STACK_PROJECT=${STACK_PROJECT:-asp-screenshots}
export STACK_CONSOLE_URL=https://console.agentskillspro.com   # what a real user is sent to
export PG_PORT=${PG_PORT:-55435}
# shellcheck source=tests/e2e/stack.sh
source "$ROOT/tests/e2e/stack.sh"

# Install where Claude Code really looks (the test stack puts skills outside
# HOME so runs never collide); rendered as ~/.claude/skills.
export CLAUDE_SKILLS_DIR="$HOME/.claude/skills"
mkdir -p "$CLAUDE_SKILLS_DIR"

CAP="$RUN_DIR/captures"
mkdir -p "$CAP"
: >"$CAP/manifest.tsv"
COLS=92

# shot <name> <title> -- <asp args...>: run `asp <args>` on a pty, save the output.
shot() {
  local name=$1 title=$2
  shift 3
  local cmd
  cmd=$(printf '%q ' "$ASP_BIN" "$@")
  set +e
  script -qefc "stty cols $COLS rows 60; $cmd" /dev/null >"$CAP/$name.out" 2>&1
  local rc=$?
  set -e
  printf '%s\t%s\t%s\t%s\n' "$name" "$title" "asp $*" "$rc" >>"$CAP/manifest.tsv"
  echo "  shot $name (rc=$rc): asp $*"
}

# A skill worth showing: a real one, not the scaffold placeholder.
write_skill() { # dir
  cat >"$1/SKILL.md" <<'MD'
---
name: release-notes
description: Turn a list of merged pull requests into user-facing release notes, grouped by feature, fix and breaking change. Use when someone asks for a changelog or release notes.
version: 1.0.0
---

# Release notes

1. Collect the merged pull requests since the last tag (`git log --merges <tag>..HEAD`).
2. Group them: **Features**, **Fixes**, **Breaking changes**. Drop chores and CI.
3. Write one line per change in the user's terms, not the commit's.
4. Lead with breaking changes and say exactly what a user must do.
MD
}

log "screenshots: offline authoring"
cd "$W"
shot new "Scaffold a skill" -- new release-notes
write_skill "$W/release-notes"
shot verify "Check it before publishing" -- verify ./release-notes
shot scan "Security-scan it locally" -- scan ./release-notes

log "screenshots: sign in (device flow)"
# Run `asp login` on a pty in the background and do the browser's half by hand,
# exactly as login_cloud() does for the e2e suite.
LOGIN_OUT="$CAP/login.out"
(script -qefc "stty cols $COLS rows 60; $(printf '%q' "$ASP_BIN") login" /dev/null >"$LOGIN_OUT" 2>&1) &
LP=$!
UC=""
for _ in $(seq 100); do UC=$(grep -oP 'Code:\s+\K[A-Z0-9-]+' "$LOGIN_OUT" 2>/dev/null || true); [[ -n $UC ]] && break; sleep 0.1; done
curl -sf -X POST "$API_URL/v1/auth/magic/request" -H 'content-type: application/json' -d '{"email":"you@example.com"}' >/dev/null
LINK=""
for _ in $(seq 100); do LINK=$(grep -A1 'sign-in link for you@example.com' "$API_LOG" | tail -1 | grep -o 'token=.*' || true); [[ -n $LINK ]] && break; sleep 0.1; done
SESSION=$(curl -sf -X POST "$API_URL/v1/auth/magic/redeem" -H 'content-type: application/json' -d "{\"token\":\"${LINK#token=}\"}" | jq -r .token)
curl -sf -X POST "$API_URL/v1/auth/device/approve" -H "authorization: Bearer $SESSION" \
  -H 'content-type: application/json' -d "{\"user_code\":\"$UC\"}" >/dev/null
wait "$LP"
printf '%s\t%s\t%s\t%s\n' login "Sign in from the terminal" "asp login" 0 >>"$CAP/manifest.tsv"
echo "  shot login: asp login (approved as you@example.com)"

log "screenshots: marketplace"
shot publish "Publish it" -- publish ./release-notes
shot search "Find skills" -- search release notes
shot show "Everything about one skill" -- show release-notes
shot install "Install, verified" -- install release-notes
shot list "What is installed" -- list

log "render"
uv run --quiet --script "$ROOT/scripts/render_screenshots.py" "$CAP" "$OUT_DIR" "$HOME"
