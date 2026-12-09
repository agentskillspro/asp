#!/usr/bin/env bash
# stack.sh — bring up a local AgentSkillsPro stack for the asp CLI to talk to.
#
# Sourced, not executed, by tests/e2e/run.sh (the end-to-end suite) and
# scripts/screenshots.sh (the README screenshots), so both run against exactly
# the same stack: Postgres and MinIO on tmpfs, the API as a local process on a
# free port, an optional kungfu server, and an isolated HOME for the CLI.
# Everything it starts is torn down by the EXIT trap it installs.
#
# Inputs: API_DIR (required), and optionally CLI_DIR, KUNGFU_DIR, PG_PORT, E2E_S3, E2E_SIGN,
# SKIP_BUILD, KEEP, STACK_PROJECT (compose project name, default asp-e2e).
# See tests/e2e/run.sh for what each one means.

set -euo pipefail

STACK_HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
CLI_DIR=${CLI_DIR:-$(cd "$STACK_HERE/../.." && pwd)}
API_DIR=${API_DIR:-} # the AgentSkillsPro API source; required (not public)
KUNGFU_DIR=${KUNGFU_DIR:-/tmp/kungfu-e2e}
PG_PORT=${PG_PORT:-55434}
SKIP_BUILD=${SKIP_BUILD:-0}
KEEP=${KEEP:-0}
PROJECT=${STACK_PROJECT:-asp-e2e}
if [[ -z "${E2E_S3:-}" ]]; then
  if docker image inspect minio/minio:latest >/dev/null 2>&1; then E2E_S3=minio; else E2E_S3=none; fi
fi

for tool in cargo docker curl jq python3 zstd tar openssl; do
  command -v "$tool" >/dev/null || { echo "missing required tool: $tool" >&2; exit 2; }
done
[[ -n "$API_DIR" ]] || { echo "set API_DIR to a checkout of the AgentSkillsPro API source (maintainers only)" >&2; exit 2; }
[[ -d "$API_DIR" ]] || { echo "API_DIR not found: $API_DIR (the AgentSkillsPro API source; set API_DIR)" >&2; exit 2; }
if [[ -d "$KUNGFU_DIR" ]]; then
  HAVE_KUNGFU=1
else
  HAVE_KUNGFU=0
  echo "SKIP kungfu (KUNGFU_DIR not found: $KUNGFU_DIR)"
  echo "  to include it: git -C <kungfu repo> worktree add --detach $KUNGFU_DIR release/v0.1"
fi

RUN_ID=$(date +%Y%m%d%H%M%S)_$$
RUN_DIR=$(mktemp -d "/tmp/asp-e2e-run.XXXXXX")
DB_NAME="asp_e2e_${RUN_ID}"
COMPOSE_FILE="$API_DIR/docker-compose.dev.yml"
# Layered over the API's dev compose file: Postgres data on a tmpfs, replacing
# its named volume.
COMPOSE_TMPFS="$RUN_DIR/docker-compose.tmpfs.yml"
cat >"$COMPOSE_TMPFS" <<'YAML'
services:
  postgres:
    volumes: !reset []
    tmpfs:
      - /var/lib/postgresql/data:size=1g
YAML
STARTED_PG=0
VOLUME_EXISTED=0
API_PID=""
KF_PID=""
MINIO_NAME=""

log() { printf '\n\033[1m== %s\033[0m\n' "$*"; }

compose() { docker compose -p "$PROJECT" -f "$COMPOSE_FILE" -f "$COMPOSE_TMPFS" "$@"; }

psql_admin() { compose exec -T postgres psql -v ON_ERROR_STOP=1 -U asp -d asp -qAt -c "$1"; }

teardown() {
  local rc=$?
  set +e
  log "teardown"
  [[ -n "$API_PID" ]] && kill "$API_PID" 2>/dev/null && wait "$API_PID" 2>/dev/null
  [[ -n "$KF_PID" ]] && kill "$KF_PID" 2>/dev/null && wait "$KF_PID" 2>/dev/null
  [[ -n "$MINIO_NAME" ]] && docker rm -f "$MINIO_NAME" >/dev/null 2>&1
  if [[ $STARTED_PG == 1 && $VOLUME_EXISTED == 1 ]]; then
    # Started here, but a volume by that name predates this run. The data was
    # on a tmpfs, so the volume was never used; leave it alone all the same.
    psql_admin "DROP DATABASE IF EXISTS \"$DB_NAME\" WITH (FORCE)" >/dev/null 2>&1
    compose down >/dev/null 2>&1
    echo "postgres: stopped (this run started it); kept the pre-existing volume"
  elif [[ $STARTED_PG == 1 ]]; then
    compose down -v >/dev/null 2>&1
    echo "postgres: stopped and removed (its data was on a tmpfs)"
  else
    psql_admin "DROP DATABASE IF EXISTS \"$DB_NAME\" WITH (FORCE)" >/dev/null 2>&1
    echo "postgres: left running (it was already up); dropped database $DB_NAME"
  fi
  if [[ $KEEP == 1 ]]; then echo "kept: $RUN_DIR"; else rm -rf "$RUN_DIR"; fi
  exit $rc
}
trap teardown EXIT INT TERM

free_port() { python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()'; }

wait_http() { # url, seconds
  local i
  for ((i = 0; i < $2 * 10; i++)); do
    curl -sf -o /dev/null "$1" && return 0
    sleep 0.1
  done
  echo "timed out waiting for $1" >&2
  return 1
}

# ---------------------------------------------------------------- results

PASS=0 FAIL=0 XFAIL=0
RESULTS="$RUN_DIR/results.tsv"
: >"$RESULTS"
OUT="$RUN_DIR/last.out"
ERR="$RUN_DIR/last.err"
RC=0

record() { # status, core, name, note
  printf '%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "$4" >>"$RESULTS"
  case $1 in
    PASS) PASS=$((PASS + 1)); printf '  \033[32mPASS\033[0m  %-6s %s\n' "$2" "$3" ;;
    XFAIL) XFAIL=$((XFAIL + 1)); printf '  \033[33mXFAIL\033[0m %-6s %s -- %s\n' "$2" "$3" "$4" ;;
    *) FAIL=$((FAIL + 1)); printf '  \033[31mFAIL\033[0m  %-6s %s -- %s\n' "$2" "$3" "$4"
       sed 's/^/        | /' "$OUT" | head -20; sed 's/^/        ! /' "$ERR" | head -10 ;;
  esac
}

# asp <args...>: run the CLI, capturing stdout, stderr and the exit code.
asp() {
  set +e
  "$ASP_BIN" "$@" >"$OUT" 2>"$ERR"
  RC=$?
  set -e
  { echo "\$ asp $*"; cat "$OUT" "$ERR"; echo "[rc=$RC]"; echo; } >>"$RUN_DIR/transcript.txt"
}

# check <core> <name> <expected rc> [--out REGEX] [--err REGEX] [--json JQ] [--no REGEX] -- <cli args...>
check() {
  local core=$1 name=$2 want=$3
  shift 3
  local -a outs=() errs=() jqs=() nots=()
  while [[ $1 != -- ]]; do
    case $1 in
      --out) outs+=("$2") ;;
      --err) errs+=("$2") ;;
      --json) jqs+=("$2") ;;
      --no) nots+=("$2") ;;
      *) echo "check: bad option $1" >&2; exit 2 ;;
    esac
    shift 2
  done
  shift
  asp "$@"
  if [[ $RC != "$want" ]]; then record FAIL "$core" "$name" "exit $RC, wanted $want"; return 0; fi
  local r
  for r in "${outs[@]+"${outs[@]}"}"; do
    grep -Eq -- "$r" "$OUT" || { record FAIL "$core" "$name" "stdout lacks /$r/"; return 0; }
  done
  for r in "${errs[@]+"${errs[@]}"}"; do
    grep -Eq -- "$r" "$ERR" || { record FAIL "$core" "$name" "stderr lacks /$r/"; return 0; }
  done
  for r in "${nots[@]+"${nots[@]}"}"; do
    if grep -Eq -- "$r" "$OUT" "$ERR"; then record FAIL "$core" "$name" "output has /$r/"; return 0; fi
  done
  for r in "${jqs[@]+"${jqs[@]}"}"; do
    jq -e "$r" "$OUT" >/dev/null 2>&1 || { record FAIL "$core" "$name" "JSON check failed: $r"; return 0; }
  done
  record PASS "$core" "$name" ""
}

# ---------------------------------------------------------------- build

if [[ $SKIP_BUILD != 1 ]]; then
  if [[ $HAVE_KUNGFU == 1 ]]; then log "build (cli, api, kungfu)"; else log "build (cli, api)"; fi
  (cd "$CLI_DIR" && cargo build -q)
  (cd "$API_DIR" && cargo build -q --bin api)
  if [[ $HAVE_KUNGFU == 1 ]]; then (cd "$KUNGFU_DIR" && cargo build -q --bin kungfu); fi
fi
ASP_BIN="$CLI_DIR/target/debug/asp"
API_BIN="$API_DIR/target/debug/api"
KF_BIN="$KUNGFU_DIR/target/debug/kungfu"
BINS=("$ASP_BIN" "$API_BIN")
if [[ $HAVE_KUNGFU == 1 ]]; then BINS+=("$KF_BIN"); fi
for b in "${BINS[@]}"; do [[ -x $b ]] || { echo "missing binary $b" >&2; exit 2; }; done

# ---------------------------------------------------------------- postgres

log "postgres (compose project $PROJECT)"
if [[ -n "$(compose ps -q --status running postgres 2>/dev/null)" ]]; then
  echo "reusing the running $PROJECT postgres"
else
  if [[ $PG_PORT != 5432 ]]; then
    sed "s/\"5432:5432\"/\"$PG_PORT:5432\"/" "$API_DIR/docker-compose.dev.yml" >"$RUN_DIR/docker-compose.yml"
    COMPOSE_FILE="$RUN_DIR/docker-compose.yml"
  fi
  if (exec 3<>"/dev/tcp/127.0.0.1/$PG_PORT") 2>/dev/null; then
    echo "port $PG_PORT is taken by something other than $PROJECT; set PG_PORT" >&2
    exit 2
  fi
  docker volume inspect "${PROJECT}_asp_pgdata" >/dev/null 2>&1 && VOLUME_EXISTED=1
  STARTED_PG=1
  compose up -d --wait postgres >/dev/null
fi
PG_HOST_PORT=$(compose port postgres 5432 | awk -F: '{print $NF}')
psql_admin "CREATE DATABASE \"$DB_NAME\""
DB_URL="postgres://asp:asp@127.0.0.1:$PG_HOST_PORT/$DB_NAME"
echo "database $DB_NAME on port $PG_HOST_PORT"

# ---------------------------------------------------------------- minio (optional)

S3_ENV=()
if [[ $E2E_S3 == minio ]]; then
  log "minio (local object storage)"
  MINIO_NAME="asp-e2e-minio-$RUN_ID"
  docker run -d --rm --name "$MINIO_NAME" -p 127.0.0.1::9000 --tmpfs /data:rw,size=512m \
    -e MINIO_ROOT_USER=e2eaccess -e MINIO_ROOT_PASSWORD=e2esecretkey \
    minio/minio:latest server /data >/dev/null
  MINIO_PORT=$(docker port "$MINIO_NAME" 9000/tcp | head -1 | awk -F: '{print $NF}')
  wait_http "http://127.0.0.1:$MINIO_PORT/minio/health/ready" 30
  curl -sf -X PUT --aws-sigv4 "aws:amz:us-east-1:s3" -u e2eaccess:e2esecretkey \
    "http://127.0.0.1:$MINIO_PORT/asp-e2e" >/dev/null
  S3_ENV=(HETZNER_S3_ENDPOINT="http://127.0.0.1:$MINIO_PORT" HETZNER_S3_BUCKET=asp-e2e
    HETZNER_S3_KEY=e2eaccess HETZNER_S3_SECRET=e2esecretkey HETZNER_S3_REGION=us-east-1
    HETZNER_S3_VHOST=false)
  echo "minio on port $MINIO_PORT, bucket asp-e2e"
fi

# ---------------------------------------------------------------- api

log "asp api"
API_PORT=$(free_port)
API_URL="http://127.0.0.1:$API_PORT"
API_LOG="$RUN_DIR/api.log"
mkdir -p "$RUN_DIR/api-cwd" # no .env here: the API reads exactly the env below
# Strip every ASP_* variable from the caller's shell: the API reads only the
# ones set below, so a stray Stripe key or search URL cannot leak into a run.
UNSET_ENV=()
while IFS= read -r v; do UNSET_ENV+=(-u "$v"); done < <(compgen -e | grep -E '^ASP_' || true)
# Sign bundles the way production does: a throwaway Ed25519 key for this run,
# so installs go through signature verification (`asp` requires a valid
# signature whenever the core publishes keys). E2E_SIGN=0 runs unsigned.
SIGN_ENV=()
if [[ ${E2E_SIGN:-1} == 1 ]]; then
  openssl genpkey -algorithm Ed25519 -out "$RUN_DIR/sign-ed25519.pem" 2>/dev/null
  SIGN_ENV=(ASP_SIGN_KEYPAIR_PATH="$RUN_DIR/sign-ed25519.pem")
fi
(
  cd "$RUN_DIR/api-cwd"
  exec env "${UNSET_ENV[@]+"${UNSET_ENV[@]}"}" -u HETZNER_S3_ENDPOINT \
    ASP_ENV=dev RUST_LOG=info ASP_DATABASE_URL="$DB_URL" ASP_API_BIND="127.0.0.1:$API_PORT" \
    ASP_API_PUBLIC_URL="$API_URL" ASP_EMAIL_DRIVER=console ASP_CONSOLE_URL="${STACK_CONSOLE_URL:-http://localhost:3000}" \
    ASP_DRAIN_SECS=0 "${S3_ENV[@]+"${S3_ENV[@]}"}" "${SIGN_ENV[@]+"${SIGN_ENV[@]}"}" "$API_BIN"
) >"$API_LOG" 2>&1 &
API_PID=$!
wait_http "$API_URL/ready" 120
echo "api on $API_URL (pid $API_PID)"

# ---------------------------------------------------------------- kungfu

if [[ $HAVE_KUNGFU == 1 ]]; then
  log "kungfu"
  KF_PORT=$(free_port)
  KF_URL="http://127.0.0.1:$KF_PORT"
  KF_ROOT="$RUN_DIR/kungfu"
  mkdir -p "$KF_ROOT/skills" "$KF_ROOT/data" "$KF_ROOT/home"
  (cd "$KUNGFU_DIR/skills" && tar --exclude=target -cf - .) | tar -xf - -C "$KF_ROOT/skills"
  KF_KEY=$(head -c 24 /dev/urandom | base64 | tr -d '/+=')
  (
    cd "$KF_ROOT"
    exec env HOME="$KF_ROOT/home" "$KF_BIN" serve --port "$KF_PORT" --skills-dir "$KF_ROOT/skills" \
      --data-dir "$KF_ROOT/data" --api-key "$KF_KEY" --log-format json
  ) >>"$KF_ROOT/kungfu.log" 2>&1 &
  KF_PID=$!
  wait_http "$KF_URL/ready" 30
  echo "kungfu on $KF_URL (pid $KF_PID)"
fi

# ---------------------------------------------------------------- the CLI's world

export HOME="$RUN_DIR/home"
export XDG_CONFIG_HOME="$HOME/.config"
export CLAUDE_SKILLS_DIR="$RUN_DIR/skills"
export ASP_API_URL="$API_URL"
unset ASP_API_KEY ASP_CORE
# shellcheck disable=SC2034 # CONFIG and W are for the scripts that source this file
CONFIG="$XDG_CONFIG_HOME/agentskillspro/config.toml"
mkdir -p "$HOME" "$RUN_DIR/work"
cd "$RUN_DIR/work"
# shellcheck disable=SC2034
W="$RUN_DIR/work"

# Sign in to the local API through the real device flow, doing the console's
# half by hand: request a magic link (the console mail driver prints it to the
# API log), redeem it for a session, approve the CLI's user code with it.
login_cloud() { # email
  local email=$1 out="$RUN_DIR/login.out" uc="" link="" i
  "$ASP_BIN" login >"$out" 2>&1 &
  local lp=$!
  for ((i = 0; i < 100; i++)); do uc=$(grep -oP 'Code:\s+\K\S+' "$out" 2>/dev/null || true); [[ -n $uc ]] && break; sleep 0.1; done
  curl -sf -X POST "$API_URL/v1/auth/magic/request" -H 'content-type: application/json' \
    -d "{\"email\":\"$email\"}" >/dev/null
  for ((i = 0; i < 100; i++)); do
    link=$(grep -A1 "sign-in link for $email" "$API_LOG" | tail -1 | grep -o 'token=.*' || true)
    [[ -n $link ]] && break
    sleep 0.1
  done
  local session
  session=$(curl -sf -X POST "$API_URL/v1/auth/magic/redeem" -H 'content-type: application/json' \
    -d "{\"token\":\"${link#token=}\"}" | jq -r .token)
  curl -sf -X POST "$API_URL/v1/auth/device/approve" -H "authorization: Bearer $session" \
    -H 'content-type: application/json' -d "{\"user_code\":\"$uc\"}" >/dev/null
  set +e; wait "$lp"; RC=$?; set -e
  cp "$out" "$OUT"; : >"$ERR"
  { echo "\$ asp login   # approved as $email"; cat "$out"; echo "[rc=$RC]"; echo; } >>"$RUN_DIR/transcript.txt"
  [[ $RC == 0 ]] && grep -q 'Signed in to workspace' "$out"
}

skill() { # dir name description [version] [body]
  mkdir -p "$1"
  {
    printf -- '---\nname: %s\ndescription: %s\n' "$2" "$3"
    [[ -n ${4:-} ]] && printf 'version: %s\n' "$4"
    printf -- '---\n\n# %s\n\n%s\n' "$2" "${5:-Follow the steps.}"
  } >"$1/SKILL.md"
}
