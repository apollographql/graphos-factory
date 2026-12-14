#!/usr/bin/env bash
# live.sh — tests/live.yaml through a real router against the real API.
#
#   live.sh [workspace-dir] [--record]
#   live.sh [workspace-dir] --check [--json]
#   live.sh [workspace-dir] --draft [--record] [--dry-run]
#   live.sh [workspace-dir] --writes [--side-effects] [--record | --dry-run]
#   live.sh [workspace-dir] --cleanup [--side-effects]
#
# Layer 6. The only layer that proves the connector works against the API as
# it exists today, and the only one that catches a silent null: a mapped
# field the payload does not carry yields null with no error anywhere else.
#
# tests/live.yaml:
#   cases:
#     - name: draw_two            # tests/live/draw_two.graphql
#       safety: read              # read | write | write-safe (documentation;
#                                 # the class this script acts on is computed)
#       require: >                # optional jq expression over the full
#         .data.x_draw.cards      # response; must evaluate to boolean true
#         | length == 2
#     - name: project             # a case may take GraphQL variables from an
#       variables:                # EARLIER case's response: `from` names the
#         projectId:              # case, `path` is a jq path into its response.
#           from: list_projects   # A path that yields null, or a case that has
#           path: .data.x_listProjects.results[0].id   # not run or failed,
#                                 # fails this case (never a silent skip).
#   exclusions:                   # what this layer cannot exercise, and why
#     - operation: "get:/users/me"  # a selected operation
#       reason: "accepts only a user-scoped token; the CI key is account-level"
#     - field: "X_Payment.card"     # a relationship field, <Type>.<field>
#       reason: "its only parent is a write with no lifecycle, so it is never sent"
#
# Each entry names exactly one of `operation` or `field`. An operation
# exclusion is printed as `EXCLUDED: <operation> — <reason>` and lands in
# evidence as that operation's live status `excluded` with the reason, so an
# operation nobody could test live is visible, not an anonymous `n/a`. A
# field exclusion is printed as `EXCLUDED FIELD: <Type>.<field> — <reason>`
# and lands in the live layer's findings: a relationship field has no
# operations row, and an excluded one is never reported as passed.
#
# Baseline per case: no `errors`, non-empty `data`. `require:` is for the
# nullable fields the baseline cannot see (references/testing.md).
#
# Credentials: the one value AUTH_EXPR reads (the variable `auth-env` names)
# comes from the first configured provider: the environment, a gitignored
# smoke.env found from the workspace up to its checkout's top (or
# $GRAPHOS_FACTORY_CORE_LIVE_ENV, see live-env.sh), a command (<VAR>_CMD), or
# an OAuth refresh_token / client_credentials grant (<VAR>_OAUTH_TOKEN_URL
# and its siblings). See live-credential.sh for the order, the one fallback
# and the refresh-token write-back. Unset everywhere: `live: credential-unset:
# … (not_run)`, exit 3. A configured provider that fails:
# `live: credential-provider-failed: … (not_run)`, exit 3 as well — the
# connector was never exercised, so the layer did not run; it did not fail.
#
# --check is the preflight: no test case, no tests/live.yaml, rover, router
# or Java. It names the variable, the provider that supplied it (never the
# value), the credentials file and how far it is trusted (live-env.sh), the
# base URL and, on its own line before anything is sent, the destination
# (scheme://host:port); it refuses to send a credential over plain http to
# a host other than localhost, 127.0.0.1 or [::1]. Then it sends one
# request through curl, the cheapest selected GET that needs
# no input (`live-check candidate`), and prints its status, a scrubbed
# excerpt of the body and a HINT (accepted · rejected · forbidden (likely
# scope) · rate-limited · unreachable · unclassified) that never replaces the
# status. Its last line is `live: check: <outcome>: <detail>`, outcome one of
# accepted (0) · unset (3) · unchecked (3: present, but no request could
# test it) · provider-failed (1) · non-2xx (1) · unreachable (1) ·
# insecure-destination (1) · config-error (1: a line break in a header or
# the URL). The provider is resolved and reported even when no request can
# be sent. With
# --json those lines go to stderr and stdout holds one JSON object. A
# template that names no credential variable is checked with no credential.
#
# --record keeps what the run sent and received. A WireMock from the pinned
# toolchain jar proxies every request to the real base URL, the live schema
# is rendered with the service's BASE_URL override pointed at it (in this
# process only), and after each case its request journal is piped straight
# into `samples import`, which scrubs each exchange and writes it under
# .factory/samples/ as probe's sample format. The journal holds the
# credential the router sent, so it is never written to a file and never
# offered to the network: WireMock listens on 127.0.0.1 only, runs without
# its record or snapshot feature and without request logging, and its output
# is discarded. A case counts as recorded only when it saved a sample or met
# one it had already saved. Then `samples status` names, per selected operation,
# whether its e2e stub is recorded or still spec-derived. Without --record
# nothing below changes: the direct run is the reference verdict.
#
# --draft writes the first live suite, and only behind a credential that has
# just worked, and runs it at once. Before anything is sent it makes sure the
# run can follow: rover, APOLLO_ELV2_LICENSE, the cached router, free ports,
# with --record java, the WireMock jar and the real base URL, and the
# schema rendered and composed (composition does not depend on the cases).
# A missing tool keeps the plain run's code (127, 3) with its own `live:
# draft: not drafted: …` line; any other failure there prints `live: draft:
# not drafted: the run could not be prepared (above), so nothing was drafted
# or sent`. Then --check's preflight (the same lines): unless its outcome is
# `accepted`, and the 2xx carried JSON (a JSON content type, or a body that
# parses as JSON; a sign-in page answers 200 too), nothing is drafted, one
# `live: draft: not drafted: …` line says why, and the exit is the
# preflight's code (3 for unset and unchecked, 1 otherwise, 1 for a 2xx that
# is not JSON). curl is never told to follow a redirect, so a 3xx is
# non-2xx and a credential never follows one to another host. On `accepted`
# the binary drafts (`scaffold --live`, which refuses unless this script set
# GRAPHOS_FACTORY_CORE_LIVE_DRAFT for that one command; an inherited value is
# dropped at start). The run follows: every drafted case is exercised (and
# recorded, with --record). Should the run stop before its first case (the
# router or WireMock not starting), the files this invocation drafted are
# removed and tests/live.yaml is put back byte for byte, with one line
# naming the cases that never ran, so no drafted case survives unrun. The
# summary names each drafted case that failed on its first run (kept: the
# failure is information) apart from each one that did not run because the
# case it chains from failed. --dry-run prints what would be drafted, still
# only after `accepted`, and writes and runs nothing. --draft does not take
# --check or --json.
#
# A tests/live.yaml with no case is `not_run` (exit 3), never a pass: the
# layer exercised nothing.
#
# Writes. Each case is classified by the binary (`live-writes classify`): a
# write when its document is a mutation or a root field it selects is an
# operation the live read test refuses; `safety:` is never what decides.
# Without --writes a write is not sent: `NOT RUN: <case> (write) — writes
# are not enabled for this run`, and a case that chains from a case not run
# is `NOT RUN` too, naming it. Neither counts as a pass or a failure; a run
# in which nothing but NOT RUN cases remained is `not_run` (exit 3). The
# --check request is never a write.
#
# --writes sends the writes, and only under tests/live.yaml's contract and
# the user's consent in the decision log:
#   writes:
#     target: scratch          # sandbox | scratch
#     identity: {from: current_user, path: .data.x_currentUser.login}
#     scope: [{argument: owner, value: sf-scratch}]   # required for scratch
#     max_writes: 20           # the default
#   lifecycles:
#     - name: issue
#       create: create_issue   # one resource per lifecycle per run
#       id: .data.x_createIssue.number
#       steps: [rename_issue]  # each takes the id from the create, or from
#                              # a step chained from it; never a literal
#       cleanup: delete_issue  # or residue: "<what stays, and why>", or
#                              # refused: "<why nothing is created>" (the
#                              # create's require holds for the refusal, no
#                              # steps, and its id path must yield null)
# In this order, and nothing is sent until all hold: the binary checks the
# contract (`live-writes plan`; any violation: `live: writes refused:
# write-contract-invalid`, exit 1); a decision resolved by the user records
# the target (`decisions add --write-target`; none: `write-target-undeclared`,
# exit 3) and another approves this plan's hash (`--write-plan`; none:
# `write-plan-unapproved <hash>`, exit 3); .factory/live-ledger.jsonl is not
# tracked and, in a git checkout, ignored (`write-ledger-tracked`, exit 1),
# and holds nothing from an earlier run (`write-ledger-not-empty`, exit 1:
# run --cleanup). Then the run is prepared as for --draft, the --check
# preflight must end `accepted`, the identity case runs, and the real base
# URL's host and the identity it read must equal the target decision's
# (`write-target-mismatch`, exit 1, nothing written). The credential is never
# printed; the identity value is. Cleanup cases do not run in the main loop.
# Right after a create passes, before the next case, its lifecycle, the run
# id, the target, the created id and the cleanup case's document and fully
# resolved variables are appended to the ledger. At the end, and on every
# exit path including INT and TERM and a failed step, each cleanup runs in
# reverse creation order; one that fails prints `LEFT BEHIND: <lifecycle>
# <id> — <reason>`, keeps its entry and makes the run exit 1. A `residue:`
# lifecycle prints `RESIDUE: <lifecycle> <id> — <text>` and drops its entry. A
# `refused:` lifecycle prints `REFUSED: <lifecycle> — <text>` when its create
# answered as required with nothing at the id path; a value there FAILs the
# case, goes to the ledger and is reported LEFT BEHIND (it has no cleanup).
# --writes --dry-run sends nothing, not even the preflight, and prints each
# write case in run order (document, variables, method and path template,
# body mapping) and `plan hash: <sha256>`.
#
# Side effects. tests/live.yaml's `effects:` names each selected operation
# whose request does something the run cannot take back or keep to itself:
#   effects:
#     - operation: "post:/repos/{owner}/{repo}/issues/{index}/comments"
#       effect: external       # external | irreversible | residue
#       what: "posts a comment; watchers of the scratch repo are emailed"
# A case that selects such an operation is a write whatever its verb, may
# stand outside every lifecycle, and is sent only by --writes --side-effects
# and only when a decision the user resolved with approve permits it
# (`decisions add --write-effect 'OPERATION|EFFECT' --effect-argument
# PATH=VALUE …`): the same operation and effect, and every literal the case
# sends, by argument path and as GraphQL writes it. Each of its arguments
# is such a literal, or a variable chained from a lifecycle's create at its
# id path or from the identity case at the identity path. Every plan and report prints
# `SIDE EFFECT — <effect>: <what>` on the line above the case. --writes
# without --side-effects does not send it: `NOT RUN: <case> (write) — SIDE
# EFFECT — …; side effects are not enabled for this run`, and the create of
# a lifecycle whose cleanup has a side effect is NOT RUN too, so nothing is
# created that the run could not remove. With --side-effects, one case
# without such a decision refuses the whole run before anything is sent
# (`write-effect-unapproved`, exit 3). The run ends with `live: side
# effects: S sent, N not run`.
#
# --cleanup replays the ledger behind the same preflight and target check:
# each entry made for this target runs its recorded cleanup, and is dropped
# when it passes; an entry for another target is kept and named. An empty
# ledger sends nothing (exit 0). A cleanup with a side effect runs only with
# --cleanup --side-effects and its decision; otherwise its entry is kept and
# named. It takes no flag but that one.
#
# Exit codes: 0 pass · 1 fail (or a write refused for the reasons above) ·
# 2 an unknown flag, --check given with --record, --draft or --writes,
# --dry-run without --draft or --writes, --draft with --json or --writes
# (drafting writes is not built), --writes with --json, --side-effects
# without --writes or --cleanup, or --cleanup with any other flag · 3 not_run
# (credential unset, its provider failed, no tests/live.yaml, no case in it,
# no case that could run without --writes, no write target decision, an
# unapproved plan or an unapproved side effect, or APOLLO_ELV2_LICENSE not
# `accept`, see elv2.sh) · 4
# (--record only) every case passed but a recording was refused or failed,
# or a passing case left neither a saved sample nor a duplicate of one ·
# 127 tool missing. 3 is a first-class result: evidence
# records it as `not_run` with the reason, never as a pass.
set -euo pipefail
# The drafter's guard: set by this script for one command, never inherited.
unset GRAPHOS_FACTORY_CORE_LIVE_DRAFT

WORKSPACE=""
RECORD=0
CHECK=0
JSON=0
DRAFT=0
DRY_RUN=0
WRITES=0
CLEANUP=0
SIDE_EFFECTS=0
for arg in "$@"; do
  case "$arg" in
    --record) RECORD=1 ;;
    --check) CHECK=1 ;;
    --json) JSON=1 ;;
    --draft) DRAFT=1 ;;
    --dry-run) DRY_RUN=1 ;;
    --writes) WRITES=1 ;;
    --cleanup) CLEANUP=1 ;;
    --side-effects) SIDE_EFFECTS=1 ;;
    -*) echo "live: unknown flag $arg (flags: --record, --check, --json, --draft, --dry-run, --writes, --side-effects, --cleanup)" >&2; exit 2 ;;
    *) [ -n "$WORKSPACE" ] || WORKSPACE="$arg" ;;
  esac
done
WORKSPACE="${WORKSPACE:-.}"
# --writes and --cleanup start the router and WireMock in process groups of
# their own, so a terminal's INT leaves them to serve the cleanups.
OWN_GROUP=$((WRITES + CLEANUP))
if [ "$CLEANUP" -eq 1 ] && [ $((RECORD + CHECK + JSON + DRAFT + DRY_RUN + WRITES)) -gt 0 ]; then
  echo "live: --cleanup replays the ledger behind the credential and target checks; the only flag it takes is --side-effects" >&2
  exit 2
fi
if [ "$SIDE_EFFECTS" -eq 1 ] && [ $((WRITES + CLEANUP)) -eq 0 ]; then
  echo "live: --side-effects belongs to --writes (send the writes tests/live.yaml gives a side effect) or --cleanup (run a cleanup that has one)" >&2
  exit 2
fi
if [ "$WRITES" -eq 1 ] && [ "$DRAFT" -eq 1 ]; then
  echo "live: --draft --writes (drafting lifecycles) is not built; draft the reads with --draft, and write lifecycles by hand" >&2
  exit 2
fi
if [ "$CHECK" -eq 1 ] && [ "$WRITES" -eq 1 ]; then
  echo "live: --writes runs the credential check itself; it does not combine with --check" >&2
  exit 2
fi
if [ "$CHECK" -eq 1 ] && [ "$RECORD" -eq 1 ]; then
  echo "live: --check sends one request and runs no case; it does not combine with --record" >&2
  exit 2
fi
if [ "$CHECK" -eq 1 ] && [ "$DRAFT" -eq 1 ]; then
  echo "live: --draft runs the credential check itself; it does not combine with --check" >&2
  exit 2
fi
if [ "$DRY_RUN" -eq 1 ] && [ "$DRAFT" -eq 0 ] && [ "$WRITES" -eq 0 ]; then
  echo "live: --dry-run belongs to --draft (what would be drafted) or --writes (the write plan)" >&2
  exit 2
fi
if [ "$DRAFT" -eq 1 ] && [ "$JSON" -eq 1 ]; then
  echo "live: --json belongs to --check; --draft prints lines only" >&2
  exit 2
fi
if [ "$WRITES" -eq 1 ] && [ "$JSON" -eq 1 ]; then
  echo "live: --json belongs to --check; --writes prints lines only" >&2
  exit 2
fi
if [ "$WRITES" -eq 1 ] && [ "$DRY_RUN" -eq 1 ] && [ "$RECORD" -eq 1 ]; then
  echo "live: --writes --dry-run sends nothing, so there is nothing to --record" >&2
  exit 2
fi
ROUTER_VERSION="${ROUTER_VERSION:-2.17.0}"
ROUTER_PORT="${ROUTER_PORT:-4000}"
ROUTER_HEALTH_PORT="${ROUTER_HEALTH_PORT:-8088}"
WIREMOCK_VERSION="${WIREMOCK_VERSION:-3.13.2}"
WIREMOCK_PORT="${WIREMOCK_PORT:-8080}"

# refuse_draft CODE WHY — before anything is drafted: one line, and exit.
PHASE=""
refuse_draft() {
  PHASE=""
  echo "live: draft: not drafted: $2"
  exit "$1"
}

for tool in curl jq; do
  command -v "$tool" >/dev/null 2>&1 || { echo "live: $tool is not installed" >&2; exit 127; }
done
# A draft's dry run composes and runs nothing.
if [ "$CHECK" -eq 0 ] && [ "$DRY_RUN" -eq 0 ]; then
  command -v rover >/dev/null 2>&1 || {
    echo "live: rover is not installed" >&2
    [ "$DRAFT" -eq 0 ] || refuse_draft 127 "the run that follows a draft needs rover, so nothing was drafted or sent"
    exit 127
  }
fi

# shellcheck source=SCRIPTDIR/cache.sh
. "$(dirname "$0")/cache.sh"
CACHE="$GRAPHOS_FACTORY_CORE_CACHE_DIR"
ROUTER_BIN="$CACHE/router-$ROUTER_VERSION"
WIREMOCK_JAR="$CACHE/wiremock-standalone-$WIREMOCK_VERSION.jar"
ADMIN="http://127.0.0.1:${WIREMOCK_PORT}/__admin"
# The product binary, and a refusal (exit 78) when it is older than
# the version these scripts pin — see resolve-bin.sh for the order and why.
# shellcheck source=SCRIPTDIR/resolve-bin.sh
. "$(dirname "$0")/resolve-bin.sh"

# The live layer's credentials file (smoke.env, or $GRAPHOS_FACTORY_CORE_LIVE_ENV),
# loaded into this process only — see live-env.sh for why no other layer does.
# shellcheck source=SCRIPTDIR/live-env.sh
. "$(dirname "$0")/live-env.sh"
# The credential's providers and the --check request.
# shellcheck source=SCRIPTDIR/live-credential.sh
. "$(dirname "$0")/live-credential.sh"
# shellcheck source=SCRIPTDIR/elv2.sh
. "$(dirname "$0")/elv2.sh"

# The credential: the env var named by AUTH_EXPR's test_default. Known before
# the credentials file is loaded, so its VAR_CMD and VAR_OAUTH_* names are
# taken out of the exported environment before any child process starts.
AUTH_VAR="$("$RC" auth-env "$WORKSPACE")"

if [ "$CHECK" -eq 1 ]; then
  if [ "$JSON" -eq 1 ]; then live_env_load "$WORKSPACE" >&2 || exit 1
  else live_env_load "$WORKSPACE" || exit 1; fi
  [ -z "$AUTH_VAR" ] || live_cred_hide "$AUTH_VAR"
  rc=0
  live_check "$WORKSPACE" "$JSON" "$AUTH_VAR" || rc=$?
  exit "$rc"
fi

LIVE="$WORKSPACE/tests/live.yaml"
OUT="$(mktemp -d)"
ROUTER_PID=""
WIREMOCK_PID=""
# PHASE (--draft): `prepare` until the drafter runs, `drafted` until the
# first case is sent. Leaving in `prepare` says nothing was drafted; leaving
# in `drafted` removes what was drafted, since it never ran.
DRAFTED=""
cleanup() {
  local code="$1"
  if [ -n "$ROUTER_PID" ]; then kill "$ROUTER_PID" 2>/dev/null || true; fi
  if [ -n "$WIREMOCK_PID" ]; then kill "$WIREMOCK_PID" 2>/dev/null || true; fi
  if [ "$PHASE" = prepare ] && [ "$code" -ne 0 ]; then
    echo "live: draft: not drafted: the run could not be prepared (above), so nothing was drafted or sent"
  elif [ "$PHASE" = drafted ] && [ -n "$DRAFTED" ]; then
    draft_undo
  fi
  [ -z "${LOCK:-}" ] || rmdir "$LOCK" 2>/dev/null || true
  rm -rf "$OUT"
}
trap 'cleanup $?' EXIT

# draft_undo — put the workspace back as it was before the drafter ran:
# tests/live.yaml from its copy (or removed, when there was none), every
# document that was not there before removed, and directories the draft
# created removed when empty.
draft_undo() {
  local f base
  if [ -L "$LIVE" ]; then
    :
  elif [ -f "$OUT/draft/live.yaml" ]; then
    cat "$OUT/draft/live.yaml" > "$LIVE"
  else
    rm -f "$LIVE"
  fi
  for f in "$WORKSPACE"/tests/live/*.graphql; do
    [ -f "$f" ] && [ ! -L "$f" ] || continue
    base="${f##*/}"
    grep -qxF "$base" "$OUT/draft/docs" || rm -f "$f"
  done
  [ -e "$OUT/draft/had-live-dir" ] || rmdir "$WORKSPACE/tests/live" 2>/dev/null || true
  [ -e "$OUT/draft/had-tests-dir" ] || rmdir "$WORKSPACE/tests" 2>/dev/null || true
  echo "live: draft: removed: the run stopped before its first case (above), so the drafted case(s) ${DRAFTED% } never ran; the files this invocation drafted are deleted and tests/live.yaml is as it was"
}

check_ports() {
  local port
  for port in "$ROUTER_PORT" "$ROUTER_HEALTH_PORT"; do
    if curl -s "http://localhost:$port/" >/dev/null 2>&1; then echo "live: port $port is busy" >&2; exit 1; fi
  done
  if [ "$RECORD" -eq 1 ] && curl -s "http://localhost:$WIREMOCK_PORT/" >/dev/null 2>&1; then
    echo "live: port $WIREMOCK_PORT is busy" >&2; exit 1
  fi
  return 0
}

need_router() {
  if [ ! -x "$ROUTER_BIN" ]; then
    echo "live: Apollo Router $ROUTER_VERSION is not cached at $ROUTER_BIN — run e2e.sh once, or the SessionStart hook" >&2
    [ "$PHASE" != prepare ] || refuse_draft 127 "the run that follows a draft needs the router, so nothing was drafted or sent"
    exit 127
  fi
}

need_wiremock() {
  [ "$RECORD" -eq 1 ] || return 0
  if ! command -v java >/dev/null 2>&1; then
    echo "live: java is not installed (--record runs WireMock)" >&2
    [ "$PHASE" != prepare ] || refuse_draft 127 "--record needs java, so nothing was drafted or sent"
    exit 127
  fi
  if [ ! -f "$WIREMOCK_JAR" ]; then
    echo "live: WireMock $WIREMOCK_VERSION is not cached at $WIREMOCK_JAR — run toolchain.sh or e2e.sh once" >&2
    [ "$PHASE" != prepare ] || refuse_draft 127 "--record needs WireMock, so nothing was drafted or sent"
    exit 127
  fi
}

# render_and_compose — the live schema (with --record, its BASE_URL pointed
# at WireMock, in this process only) and the supergraph.
render_and_compose() {
  local base_env render_env
  if [ "$RECORD" -eq 1 ]; then
    # BASE_URL_VAR (<SERVICE>_BASE_URL) and REAL_BASE_URL: what render would
    # put in the schema, which is where WireMock forwards.
    # Captured first: a failure inside `eval "$(…)"` would not stop the run.
    base_env="$("$RC" base-url "$WORKSPACE")" || { echo "live: --record needs the real base URL (above)" >&2; exit 1; }
    eval "$base_env"
    render_env="$(env "$BASE_URL_VAR=http://127.0.0.1:${WIREMOCK_PORT}" "$RC" render "$WORKSPACE" --out "$OUT")" \
      || { echo "live: render failed (above)" >&2; exit 1; }
  else
    render_env="$("$RC" render "$WORKSPACE" --out "$OUT")" || { echo "live: render failed (above)" >&2; exit 1; }
  fi
  eval "$render_env"
  NO_COLOR=1 rover supergraph compose --config "$COMPOSE_CONFIG" > "$OUT/supergraph.graphql" 2> "$OUT/compose.err" \
    || { cat "$OUT/compose.err" >&2; echo "live: compose failed" >&2; exit 1; }
}

start_wiremock() {
  [ "$RECORD" -eq 1 ] || return 0
  mkdir -p "$OUT/wiremock/mappings" "$OUT/wiremock/__files"
  [ "$OWN_GROUP" -eq 0 ] || set -m
  java -jar "$WIREMOCK_JAR" --port "$WIREMOCK_PORT" --bind-address 127.0.0.1 --root-dir "$OUT/wiremock" --disable-banner --disable-request-logging >/dev/null 2>&1 &
  WIREMOCK_PID=$!
  set +m
  local deadline=$(( $(date +%s) + 30 ))
  until curl -sf "$ADMIN/" >/dev/null 2>&1; do
    kill -0 "$WIREMOCK_PID" 2>/dev/null || { echo "live: WireMock exited before it answered (its output is discarded: it can carry the credential)" >&2; exit 1; }
    [ "$(date +%s)" -ge "$deadline" ] && { echo "live: WireMock did not start within 30s" >&2; exit 1; }
    sleep 0.5
  done
  # One catch-all proxy stub. A path on proxyBaseUrl is prepended upstream,
  # so a base URL carrying a path (https://host/api/v1) keeps it.
  jq -n --arg base "$REAL_BASE_URL" '{priority: 10, request: {urlPattern: ".*"}, response: {proxyBaseUrl: $base}}' \
    | curl -sf -X POST "$ADMIN/mappings" -H 'Content-Type: application/json' --data-binary @- >/dev/null \
    || { echo "live: WireMock refused the proxy stub" >&2; exit 1; }
}

# live_answer_is_json — the check request's 2xx carried JSON: a JSON
# content type, or a body that parses as JSON.
live_answer_is_json() {
  case "$(printf '%s' "${LIVE_HTTP_CTYPE:-}" | tr '[:upper:]' '[:lower:]')" in *json*) return 0 ;; esac
  [ -n "${LIVE_HTTP_BODY:-}" ] || return 1
  printf '%s' "$LIVE_HTTP_BODY" | jq empty >/dev/null 2>&1
}

# ── writes: the contract, the consent and the ledger, all offline ──────────
# writes_refuse CODE KIND WHY — one line, and exit before anything is sent.
writes_refuse() {
  echo "live: writes refused: $2 — $3"
  exit "$1"
}

LEDGER_REL=".factory/live-ledger.jsonl"
# live_ledger_trust — 0 when the ledger may be written here: outside a git
# checkout, or ignored and untracked inside one (as live-env.sh holds a
# credentials file). Sets LEDGER_WHY otherwise.
LEDGER_WHY=""
live_ledger_trust() {
  local ws f
  ws="$(cd "$WORKSPACE" && pwd -P)" || { LEDGER_WHY="the workspace cannot be read"; return 1; }
  f="$ws/$LEDGER_REL"
  git -C "$ws" rev-parse --show-toplevel >/dev/null 2>&1 || return 0
  if git -C "$ws" ls-files --error-unmatch -- "$f" >/dev/null 2>&1; then
    LEDGER_WHY="git tracks $f"; return 1
  fi
  if ! git -C "$ws" check-ignore -q -- "$f" 2>/dev/null; then
    LEDGER_WHY="git does not ignore $f, so it could be committed"; return 1
  fi
  return 0
}

# --draft, --writes and --cleanup load the credentials file before anything
# reads the base URL: the host the checks validate is the host the router
# sends to.
ENV_LOADED=0
if [ "$DRAFT" -eq 1 ] || [ "$WRITES" -eq 1 ] || [ "$CLEANUP" -eq 1 ]; then
  live_env_load "$WORKSPACE" || exit 1
  [ -z "$AUTH_VAR" ] || live_cred_hide "$AUTH_VAR"
  ENV_LOADED=1
fi

# ujq ARGS… — jq for a program tests/live.yaml wrote (an id, an identity, a
# chain path, a require): run with an emptied environment, so `env.X` and
# `$ENV` read nothing, the credential least of all.
ujq() { env -i PATH="$PATH" jq "$@"; }

# holds_secret VALUE — 0 when VALUE carries any spelling of the credential.
holds_secret() {
  [ -n "$AUTH_VAR" ] || return 1
  [ "$(live_redact "$1" "$AUTH_VAR")" != "$1" ]
}

# printable_id VALUE — one line of printable characters, at most 200 bytes.
printable_id() {
  local LC_ALL=C
  [ -n "$1" ] && [ "${#1}" -le 200 ] && [[ "$1" != *[![:print:]]* ]]
}

PLAN=""
DOCS="$WORKSPACE/tests/live"
LOCK=""
LEDGER_LIST=""
# ledger_list [--run ID] — the ledger's entries in LEDGER_LIST; 1 when it
# cannot be read, which is never taken for an empty ledger.
ledger_list() {
  LEDGER_LIST="$("$RC" live-writes ledger-list "$WORKSPACE" "$@")"
}
if [ "$WRITES" -eq 1 ] || [ "$CLEANUP" -eq 1 ]; then
  if [ ! -f "$LIVE" ]; then
    echo "live: no tests/live.yaml — nothing to run (not_run)"
    exit 3
  fi
  if ! live_ledger_trust; then
    writes_refuse 1 write-ledger-tracked "$LEDGER_WHY; the ledger names what a run created on a live account and stays on this machine: add $LEDGER_REL to .gitignore (and git rm --cached it); nothing was sent"
  fi
  # One run at a time: a held lock is a refusal, never a wait.
  mkdir -p "$WORKSPACE/.factory"
  if ! mkdir "$WORKSPACE/$LEDGER_REL.lock" 2>/dev/null; then
    writes_refuse 1 write-ledger-locked "$LEDGER_REL.lock exists: another --writes or --cleanup run is under way (or one was killed; remove the directory once none is); nothing was sent"
  fi
  LOCK="$WORKSPACE/$LEDGER_REL.lock"
  # The documents, tests/live.yaml and the schema are copied once: the plan
  # is hashed from the copies, and the run sends the copies.
  "$RC" live-writes snapshot "$WORKSPACE" --out "$OUT/snap" \
    || writes_refuse 1 write-contract-invalid "tests/live.yaml, its documents or the schema could not be copied (above); nothing was sent"
  DOCS="$OUT/snap/live"
  PLAN="$OUT/plan.json"
  "$RC" live-writes plan "$WORKSPACE" --snapshot "$OUT/snap" > "$PLAN" \
    || writes_refuse 1 write-contract-invalid "the write plan could not be read (above); nothing was sent"
  ledger_list || writes_refuse 1 write-ledger-unreadable "$LEDGER_REL cannot be read (above); it is left as it is and nothing was sent"
fi
if [ "$WRITES" -eq 1 ]; then
  if [ "$(jq '.declared' "$PLAN")" != true ]; then
    writes_refuse 1 write-contract-invalid "tests/live.yaml declares no writes: block (target, identity, scope) and no lifecycles:, so no write may be sent; nothing was sent"
  fi
  if [ "$(jq '.violations | length' "$PLAN")" -gt 0 ]; then
    jq -r '.violations[] | "live: writes refused: write-contract-invalid: \(.rule): \(.message)"' "$PLAN"
    writes_refuse 1 write-contract-invalid "$(jq '.violations | length' "$PLAN") violation(s) above; nothing was sent"
  fi
  if [ "$DRY_RUN" -eq 1 ]; then
    tline="$(jq -r '.target_line' "$PLAN")"
    [ -z "$tline" ] || echo "${tline/live: writes: target/live: writes: plan for target}"
    jq -r '.lines[]' "$PLAN"
  fi
  case "$(jq -r '.target_problem.code // ""' "$PLAN")" in
    write-target-undeclared) writes_refuse 3 write-target-undeclared "$(jq -r '.target_problem.message' "$PLAN"), so the plan has no hash yet; nothing was sent (not_run)" ;;
    write-target-mismatch) writes_refuse 1 write-target-mismatch "$(jq -r '.target_problem.message' "$PLAN"); nothing was sent" ;;
  esac
  [ "$DRY_RUN" -eq 0 ] || exit 0
  if [ "$(jq '.approved' "$PLAN")" != true ]; then
    hash="$(jq -r '.hash' "$PLAN")"
    ignored="$(jq -r '.ignored | join("; ")' "$PLAN")"
    record="graphos-factory-core decisions add $WORKSPACE --title \"Approve the live write plan\" --write-plan $hash"
    resolve="graphos-factory-core decisions resolve $WORKSPACE --id <D-id> --chosen approve --by user"
    writes_refuse 3 "write-plan-unapproved $hash" "no decision the user resolved with approve approves this plan${ignored:+ ($ignored)}. Print it with live.sh --writes --dry-run, record it for the user ($record), and have the user resolve it ($resolve, or the panel); nothing was sent (not_run)"
  fi
  # A side effect is sent only under its own decision; one case without
  # one refuses the whole run, so nothing is half done.
  if [ "$SIDE_EFFECTS" -eq 1 ]; then
    unpermitted="$(jq '[.effects[] | select(.decision == null)] | length' "$PLAN")"
    if [ "$unpermitted" -gt 0 ]; then
      jq -r '.effects[] | select(.decision == null)
        | "live: writes refused: write-effect-unapproved: \(.case): \(.banner): \(.problem). Record it for the user: \(.record)"' "$PLAN"
      writes_refuse 3 write-effect-unapproved "$unpermitted case(s) above have a side effect no decision permits; have the user resolve each record (graphos-factory-core decisions resolve $WORKSPACE --id <D-id> --chosen approve --by user, or the panel), or run with the first switch alone; nothing was sent (not_run)"
    fi
  fi
  if [ -n "$LEDGER_LIST" ]; then
    writes_refuse 1 write-ledger-not-empty "$LEDGER_REL still names what an earlier run created and could not remove; run live.sh --cleanup first; nothing was sent"
  fi
fi
if [ "$CLEANUP" -eq 1 ]; then
  if [ -z "$LEDGER_LIST" ]; then
    echo "live: cleanup: the ledger is empty; nothing to remove"
    exit 0
  fi
  if [ "$(jq -r '.target_problem.code // ""' "$PLAN")" = write-target-undeclared ]; then
    writes_refuse 3 write-target-undeclared "$(jq -r '.target_problem.message' "$PLAN"); the ledger is kept and nothing was sent (not_run)"
  fi
fi

# --draft: prepare the run, the preflight, the draft, then the run below.
# The credential the preflight settled is the one the run uses
# (CRED_SETTLED): resolving it again would send a second token request, and
# reloading the credentials file could put back a value it set aside.
CRED_SETTLED=0
PREPARED=0
if [ "$DRAFT" -eq 1 ]; then
  PHASE=prepare
  if [ "$DRY_RUN" -eq 0 ]; then
    if ! elv2_accepted; then
      elv2_explain live " (not_run)"
      refuse_draft 3 "the run that follows a draft composes and runs the router, which needs the Elastic License v2 accepted (above), so nothing was drafted or sent (not_run)"
    fi
    need_router
    need_wiremock
    check_ports
    render_and_compose
    PREPARED=1
  fi
  rc=0
  PHASE=""
  live_check "$WORKSPACE" 0 "$AUTH_VAR" || rc=$?
  if [ "${LIVE_CHECK_OUTCOME:-}" != accepted ]; then
    [ "$rc" -ne 0 ] || rc=1
    refuse_draft "$rc" "the credential check ended ${LIVE_CHECK_OUTCOME:-without an outcome}, not accepted; a live case is drafted only when the credential has just worked, so nothing was written"
  fi
  if ! live_answer_is_json; then
    refuse_draft 1 "the check request answered $LIVE_HTTP_STATUS, but not with JSON (content type ${LIVE_HTTP_CTYPE:-none}): a sign-in page or a proxy answers like that, so it does not show that the API accepts the credential; nothing was written"
  fi
  CRED_SETTLED=1
  # What the workspace held before the drafter, so a run that stops before
  # its first case can put it back.
  mkdir -p "$OUT/draft"
  [ ! -f "$LIVE" ] || [ -L "$LIVE" ] || cat "$LIVE" > "$OUT/draft/live.yaml"
  [ ! -d "$WORKSPACE/tests/live" ] || : > "$OUT/draft/had-live-dir"
  [ ! -d "$WORKSPACE/tests" ] || : > "$OUT/draft/had-tests-dir"
  : > "$OUT/draft/docs"
  for f in "$WORKSPACE"/tests/live/*.graphql; do
    [ -e "$f" ] && printf '%s\n' "${f##*/}" >> "$OUT/draft/docs"
  done
  draft_args=(scaffold "$WORKSPACE" --live)
  [ "$DRY_RUN" -eq 0 ] || draft_args+=(--dry-run)
  rc=0
  draft_out="$(GRAPHOS_FACTORY_CORE_LIVE_DRAFT=accepted "$RC" "${draft_args[@]}")" || rc=$?
  [ -z "$draft_out" ] || printf '%s\n' "$draft_out"
  if [ "$rc" -ne 0 ]; then
    echo "live: draft: the drafter failed (exit $rc; its message above says whether it left anything on disk); nothing was run"
    exit 1
  fi
  [ "$DRY_RUN" -eq 0 ] || exit 0
  DRAFTED="$(printf '%s\n' "$draft_out" | sed -n 's/^live: draft: case \([A-Za-z0-9_-]*\) .*/\1/p' | tr '\n' ' ')"
  PHASE=drafted
fi

# --writes and --cleanup: prepare the run, make sure the workspace still
# holds what was planned, then the preflight, which must end `accepted` when
# the template names a credential; the credential it settled is the one the
# run uses.
if [ "$WRITES" -eq 1 ] || [ "$CLEANUP" -eq 1 ]; then
  elv2_require live
  need_router
  need_wiremock
  check_ports
  render_and_compose
  PREPARED=1
  "$RC" live-writes snapshot-check "$WORKSPACE" --snapshot "$OUT/snap" || exit 1
  if [ -z "$AUTH_VAR" ]; then
    echo "live: writes: the template's AUTH_EXPR names no credential, so there is nothing for the preflight to prove; it was skipped, and the target is bound by its host"
  else
    rc=0
    live_check "$WORKSPACE" 0 "$AUTH_VAR" || rc=$?
    if [ "${LIVE_CHECK_OUTCOME:-}" != accepted ]; then
      [ "$rc" -ne 0 ] || rc=1
      writes_refuse "$rc" write-credential-unchecked "the credential check ended ${LIVE_CHECK_OUTCOME:-without an outcome}, not accepted; a write is sent only with a credential that has just worked, so nothing was written"
    fi
  fi
  CRED_SETTLED=1
  # From here on, a terminal's INT reaches this script alone: the router and
  # WireMock run in their own process groups, so they are still there for
  # the cleanups the EXIT trap runs.
  trap 'exit 130' INT
  trap 'exit 143' TERM
  trap 'exit 129' HUP
fi

if [ ! -f "$LIVE" ]; then
  echo "live: no tests/live.yaml — nothing to run (not_run)"
  exit 3
fi
# Cases, as JSON so bash never parses YAML.
if [ -n "$PLAN" ]; then
  "$RC" yaml2json "$OUT/snap/live.yaml" | jq -c '.cases // []' > "$OUT/cases.json"
else
  "$RC" yaml2json "$LIVE" | jq -c '.cases // []' > "$OUT/cases.json"
fi
count="$(jq 'length' "$OUT/cases.json")"
if [ "$count" -eq 0 ]; then
  echo "live: no case in tests/live.yaml — nothing ran (not_run)"
  exit 3
fi
# Which cases are writes: the binary's class, computed from each document,
# the selection and the inventory; `safety:` decides nothing.
if [ -n "$PLAN" ]; then
  WRITE_CASES=" $(jq -r '[.classes[] | select(.class == "write") | .case] | join(" ")' "$PLAN") "
else
  classes="$("$RC" live-writes classify "$WORKSPACE")"     || { echo "live: the cases could not be classified as reads or writes (above), so none was sent"; exit 1; }
  WRITE_CASES=" $(printf '%s\n' "$classes" | awk -F '\t' '$2 == "write" { printf "%s ", $1 }')"
fi

if [ "$CRED_SETTLED" -eq 0 ] && [ "$ENV_LOADED" -eq 0 ]; then
  live_env_load "$WORKSPACE" || exit 1
  [ -z "$AUTH_VAR" ] || live_cred_hide "$AUTH_VAR"
fi

# The credential must hold a REAL value here. No provider for it means
# not_run, never a run with `test-token`.
PROVIDERS=""
if [ -n "$AUTH_VAR" ] && [ "$CRED_SETTLED" -eq 0 ]; then
  PROVIDERS="$(live_cred_providers "$AUTH_VAR")"
  if [ -z "$PROVIDERS" ]; then
    echo "live: credential-unset: $AUTH_VAR is not set, and no provider is configured for it (${AUTH_VAR}_CMD, ${AUTH_VAR}_OAUTH_TOKEN_URL) — skipping live smoke (not_run)"
    exit 3
  fi
fi

elv2_require live

# Only now, with the run sure to go ahead, does a provider run: a command or
# a token request. With a later provider to fall back on, an earlier value is
# tried with the --check request first, and a 401 moves on to the next.
if [ -n "$AUTH_VAR" ] && [ "$CRED_SETTLED" -eq 0 ]; then
  probe=0
  if [ "$(printf '%s\n' "$PROVIDERS" | wc -l | tr -d ' ')" -gt 1 ] \
    && cand="$("$RC" live-check candidate "$WORKSPACE" 2>/dev/null)"; then
    eval "$cand"
    if [ -n "$CHECK_OPERATION" ] && ! live_url_insecure "$CHECK_URL"; then
      case "$CHECK_CARRIER" in header|query) probe=1 ;; esac
    fi
  fi
  live_cred_resolve "$AUTH_VAR" "$probe"
  case "$LIVE_CRED_OUTCOME" in
    provider-failed)
      echo "live: credential-provider-failed: $AUTH_VAR from $LIVE_CRED_PROVIDER: $LIVE_CRED_DETAIL — skipping live smoke (not_run)"
      exit 3 ;;
    resolved)
      [ "$LIVE_CRED_PROVIDER" = environment ] || echo "live: credential $AUTH_VAR from $LIVE_CRED_PROVIDER (value not shown)" ;;
  esac
fi

if [ "$PREPARED" -eq 0 ]; then
  check_ports
  need_router
  need_wiremock
  render_and_compose
fi
start_wiremock

# No override_url: connectors hit the real upstream. Subgraph errors stay
# visible so a mapped error is asserted, not redacted.
cat > "$OUT/router.yaml" <<EOF
supergraph:
  listen: 127.0.0.1:${ROUTER_PORT}
  introspection: false
health_check:
  listen: 127.0.0.1:${ROUTER_HEALTH_PORT}
include_subgraph_errors:
  all: true
EOF
[ "$OWN_GROUP" -eq 0 ] || set -m
env -u OTEL_EXPORTER_OTLP_ENDPOINT "$ROUTER_BIN" --supergraph "$OUT/supergraph.graphql" --config "$OUT/router.yaml" > "$OUT/router.log" 2>&1 &
ROUTER_PID=$!
set +m
# The same wait as e2e.sh: E2E_ROUTER_START_SECONDS raises it for a large
# supergraph (Databricks: 152.6s to healthy), the default stays 30.
router_wait=${E2E_ROUTER_START_SECONDS:-30}
deadline=$(( $(date +%s) + router_wait ))
until curl -sf "http://localhost:${ROUTER_HEALTH_PORT}/health" >/dev/null 2>&1; do
  kill -0 "$ROUTER_PID" 2>/dev/null || { echo "live: router exited before it reported healthy"; tail -30 "$OUT/router.log" >&2; exit 1; }
  [ "$(date +%s)" -ge "$deadline" ] && { echo "live: router did not start within ${router_wait}s (set E2E_ROUTER_START_SECONDS to wait longer)"; tail -30 "$OUT/router.log" >&2; exit 1; }
  sleep 1
done

# From the first case on, a drafted case has run: it is kept, whatever the
# verdict.
PHASE=""
echo "live: Apollo Router $ROUTER_VERSION against the real API, $count case(s)"
[ "$RECORD" -eq 1 ] && echo "live: recording through WireMock $WIREMOCK_VERSION, a proxy to $REAL_BASE_URL"

# --record: the case's journal, straight from WireMock into the binary.
# A case counts as recorded only when it left a saved sample or a duplicate
# of one. CASE_KEPT is 0 when the last case's import ran and kept nothing,
# so a passing case is counted below as having recorded nothing; a refused
# or failed import is already counted as such.
RECORDED=0; RECORD_REFUSED=0; RECORD_FAILED=0; RECORD_NOTHING=0
SAVED=0; DUPLICATE=0; NOTHING_CASES=""; CASE_KEPT=0
record_case() {
  local rc=0 out summary n s d
  CASE_KEPT=0
  out="$(curl -sf "$ADMIN/requests" | "$RC" samples import "$WORKSPACE" --case "$1" --base "$REAL_BASE_URL")" || rc=$?
  [ -z "$out" ] || printf '%s\n' "$out"
  case "$rc" in
    0) ;;
    4) echo "RECORD REFUSED: $1 — a value still looked like a secret after scrubbing; nothing of this case was written"; RECORD_REFUSED=$((RECORD_REFUSED+1)); CASE_KEPT=1; return 0 ;;
    *) echo "RECORD FAILED: $1 — the journal could not be read or imported (exit $rc)"; RECORD_FAILED=$((RECORD_FAILED+1)); CASE_KEPT=1; return 0 ;;
  esac
  summary="$(printf '%s\n' "$out" | sed -n 's/^samples import: case .*: \([0-9][0-9]*\) exchange(s): \([0-9][0-9]*\) saved, \([0-9][0-9]*\) duplicate.*/\1 \2 \3/p' | tail -1)"
  read -r n s d <<<"${summary:-0 0 0}"
  SAVED=$((SAVED+s)); DUPLICATE=$((DUPLICATE+d))
  if [ $((s + d)) -gt 0 ]; then
    CASE_KEPT=1; RECORDED=$((RECORDED+1))
  elif [ "$n" -eq 0 ]; then
    echo "RECORD NOTHING: $1 — no exchange reached WireMock: the proxy was bypassed (a connector not built on BASE_URL?)"
  else
    echo "RECORD NOTHING: $1 — $n exchange(s), none saved (see the lines above)"
  fi
}

PASS=0; FAIL=0; FAILED_CASES=" "; BLOCKED_CASES=" "
NOTRUN=0; NOTRUN_CASES=" "; DONE_CASES=" "
# case_failed NAME — one more failed case, remembered by name for --draft.
case_failed() { FAIL=$((FAIL+1)); FAILED_CASES="$FAILED_CASES$1 "; }
# not_run NAME SAFETY WHY — a case that is not sent, and why.
not_run() {
  echo "NOT RUN: $1 ($2) — $3"
  NOTRUN=$((NOTRUN+1)); NOTRUN_CASES="$NOTRUN_CASES$1 "
}

# send_query FILE VARS — the router's answer to one document.
send_query() {
  jq -n --rawfile q "$1" --argjson v "$2" '{query: $q, variables: $v}' \
    | curl -sf -X POST -H 'content-type: application/json' -d @- "http://localhost:${ROUTER_PORT}/" \
    || echo '{"errors":[{"message":"curl error"}]}'
}

# judge NAME SAFETY REQUIRE RESPONSE — 0 when RESPONSE passes the baseline
# and REQUIRE; otherwise the FAIL line(s), and 1. JUDGE_WHY is the reason.
JUDGE_WHY=""
judge() {
  local name="$1" safety="$2" require="$3" response="$4" errors has_data nulled verdict
  JUDGE_WHY=""
  errors="$(echo "$response" | jq -r '.errors // empty | length' 2>/dev/null || echo parse)"
  has_data="$(echo "$response" | jq -r '(.data // empty) | if . == null or . == {} then "no" else "yes" end' 2>/dev/null || echo no)"
  if [ -n "$errors" ] && [ "$errors" != "0" ]; then
    echo "FAIL: $name ($safety) — $errors error(s):"; echo "$response" | jq -c '.errors' | head -3 | sed 's/^/      /'
    JUDGE_WHY="$errors error(s): $(echo "$response" | jq -r '[.errors[]?.message] | .[0:2] | join("; ")' 2>/dev/null | cut -c1-200)"
    return 1
  fi
  if [ "$has_data" != "yes" ]; then
    # The router may have nulled the result for a value the schema refuses
    # (a non-null field the API sent as null, an enum value the schema does
    # not list): it says so in extensions.valueCompletion, not in errors.
    nulled="$(echo "$response" | jq -r '[.extensions.valueCompletion[]? | "\(.message) at \((.path // []) | map(tostring) | join("."))"] | .[0:3] | join("; ")' 2>/dev/null || true)"
    echo "FAIL: $name ($safety) — empty data${nulled:+: the router nulled the result (extensions.valueCompletion): $nulled}"
    JUDGE_WHY="empty data"
    return 1
  fi
  if [ -n "$require" ] && [ "$require" != "null" ]; then
    # Type-strict: the expression must yield exactly one boolean true.
    verdict="$(echo "$response" | ujq -r "[ ( ${require}
) ] | if length == 1 and .[0] == true then \"true\" else \"false\" end" 2>/dev/null || echo jq-error)"
    if [ "$verdict" != "true" ]; then
      echo "FAIL: $name ($safety) — require did not evaluate to true ($verdict): $require"
      echo "$response" | jq -c '.data' | cut -c1-400 | sed 's/^/      /'
      JUDGE_WHY="require did not evaluate to true ($verdict)"
      return 1
    fi
  fi
  return 0
}

# ── writes: lifecycles, the ledger and teardown ────────────────────────────
RUN_ID=""
TEARDOWN=0          # 1 once a create may have reached the API
LEFT=0; REMOVED=0; RESIDUE_N=0; CREATED=0; POSSIBLY=0
TARGET_HOST=""
# The identity value lives in a file, never in an argument list.
IDENTITY_FILE="$OUT/identity"
: > "$IDENTITY_FILE"
PLAN_HASH=""
[ -z "$PLAN" ] || PLAN_HASH="$(jq -r '.hash // ""' "$PLAN")"
# lifecycle_of NAME — the lifecycle and role of a case, `name role`.
lifecycle_of() {
  jq -r --arg c "$1" '.lifecycles[] | select(.create == $c) | "\(.name) create"' "$PLAN"
  jq -r --arg c "$1" '.lifecycles[] | select(.cleanup == $c) | "\(.name) cleanup"' "$PLAN"
  jq -r --arg c "$1" '.lifecycles[] | select(.steps | index($c)) | "\(.name) step"' "$PLAN"
}

# Side effects: what the plan says of a case.
SE_SENT=0; SE_NOTRUN=0
# effect_banner NAME — `SIDE EFFECT — <effect>: <what>`, empty for none.
effect_banner() {
  [ -n "$PLAN" ] || return 0
  jq -r --arg c "$1" '.effects[] | select(.case == $c) | .banner' "$PLAN" | head -1
}
# gated_reason NAME — why NAME is not sent without --side-effects, or empty.
gated_reason() {
  [ -n "$PLAN" ] || return 0
  jq -r --arg c "$1" '.gated[] | select(.case == $c) | .reason' "$PLAN" | head -1
}
# effect_unpermitted NAME — the plan's reason NAME has no decision, or empty.
effect_unpermitted() {
  jq -r --arg c "$1" '.effects[] | select(.case == $c and .decision == null) | .problem' "$PLAN" | head -1
}

# ledger_record LIFECYCLE RESPONSE_FILE — right after a create was sent,
# whatever its verdict: the entry that lets the cleanup run however this
# run ends. 1 when none could be made (the line says what may be left).
ledger_record() {
  local lc="$1" resp="$2" idpath idjson idshow cleanup residue refused cvars v p val
  idpath="$(jq -r --arg l "$lc" '.lifecycles[] | select(.name == $l) | .id' "$PLAN")"
  idjson="$(ujq -c "$idpath" "$resp" 2>/dev/null || echo null)"
  idshow="$(ujq -r "$idpath" "$resp" 2>/dev/null || echo null)"
  if [ -z "$idjson" ] || [ "$idjson" = null ] || ! printable_id "$idshow" || holds_secret "$idshow"; then
    echo "POSSIBLY LEFT BEHIND: $lc — the create was sent and its answer gives no usable id at $idpath; check the target"
    POSSIBLY=$((POSSIBLY+1)); return 1
  fi
  cleanup="$(jq -r --arg l "$lc" '.lifecycles[] | select(.name == $l) | .cleanup // ""' "$PLAN")"
  residue="$(jq -r --arg l "$lc" '.lifecycles[] | select(.name == $l) | .residue // ""' "$PLAN")"
  refused="$(jq -r --arg l "$lc" '.lifecycles[] | select(.name == $l) | .refused // ""' "$PLAN")"
  cvars='{}'
  if [ -n "$cleanup" ]; then
    while IFS=$'\t' read -r v p; do
      [ -n "$v" ] || continue
      val="$(ujq -c "$p" "$resp" 2>/dev/null || echo null)"
      if [ -z "$val" ] || [ "$val" = null ] || holds_secret "$val"; then
        echo "LEFT BEHIND: $lc $idshow — the cleanup $cleanup's \$$v has no usable value in the create's answer ($p), so it cannot run"
        LEFT=$((LEFT+1)); return 1
      fi
      cvars="$(jq -c --arg k "$v" --argjson x "$val" '. + {($k): $x}' <<<"$cvars")"
    done < <(jq -r --arg l "$lc" '.lifecycles[] | select(.name == $l) | .cleanup_variables[] | @tsv' "$PLAN")
  fi
  if ! jq -n --arg run "$RUN_ID" --arg lc "$lc" --arg host "$TARGET_HOST" --rawfile identity "$IDENTITY_FILE" \
      --argjson id "$idjson" --arg created "$(date -u +%Y-%m-%dT%H:%M:%SZ)" --arg cleanup "$cleanup" \
      --arg residue "$residue" --arg refused "$refused" --argjson vars "$cvars" --arg hash "$PLAN_HASH" \
      '{run: $run, lifecycle: $lc, host: $host, identity: (if $identity == "" then null else $identity end),
        id: $id, created: $created, plan_hash: $hash,
        cleanup: (if $cleanup == "" then null else {case: $cleanup, variables: $vars} end),
        residue: (if $residue == "" then null else $residue end),
        refused: (if $refused == "" then null else true end)}' \
      | "$RC" live-writes ledger-append "$WORKSPACE"; then
    echo "LEFT BEHIND: $lc $idshow — the ledger could not be written (above), so the run stops here"
    LEFT=$((LEFT+1)); return 1
  fi
  CREATED=$((CREATED+1))
  echo "live: writes: created $lc $idshow (in $LEDGER_REL until its ${cleanup:+cleanup $cleanup passes}${residue:+residue is reported}${refused:+removal by hand: the lifecycle expected nothing to be created and has no cleanup})"
  return 0
}

# entry_refusal ENTRY — why ENTRY may not be replayed under the current
# plan, or nothing: the plan it was written under is this one, approved;
# its case is that lifecycle's planned cleanup; its variables are the ones
# that cleanup takes from the create; and the plan breaks no rule.
entry_refusal() {
  local e="$1" lc ccase planned extra
  lc="$(jq -r '.lifecycle' <<<"$e")"
  if [ "$(jq -r '.plan_hash // ""' <<<"$e")" != "$PLAN_HASH" ] || [ -z "$PLAN_HASH" ]; then
    echo "it was written under plan $(jq -r '.plan_hash // "(none)"' <<<"$e"), and the current plan is ${PLAN_HASH:-without a hash}; approve a plan that removes it, or remove it by hand"; return 0
  fi
  if [ "$(jq '.approved' "$PLAN")" != true ]; then
    echo "the current plan $PLAN_HASH is not approved by the user"; return 0
  fi
  if [ "$(jq '.violations | length' "$PLAN")" -gt 0 ]; then
    echo "the current plan breaks $(jq '.violations | length' "$PLAN") rule(s) (run live.sh --writes --dry-run)"; return 0
  fi
  ccase="$(jq -r '.cleanup.case // ""' <<<"$e")"
  planned="$(jq -r --arg l "$lc" '.lifecycles[] | select(.name == $l) | .cleanup // ""' "$PLAN")"
  if [ -z "$ccase" ] || [ "$ccase" != "$planned" ]; then
    echo "it names the cleanup ${ccase:-(none)}, and the plan's cleanup of $lc is ${planned:-(none)}"; return 0
  fi
  extra="$(jq -r --arg l "$lc" --slurpfile p "$PLAN" '
      ($p[0].lifecycles[] | select(.name == $l) | [.cleanup_variables[][0]]) as $ok
      | [(.cleanup.variables // {}) | keys[] | select(. as $k | $ok | index($k) | not)] | join(", ")' <<<"$e")"
  if [ -n "$extra" ]; then
    echo "it gives $ccase variable(s) the plan does not chain from the create: $extra"; return 0
  fi
  return 0
}

# replay ENTRY — one ledger entry's cleanup, or its residue, under the
# current plan, from the planned document. 0 when the entry may be dropped.
replay() {
  local e="$1" lc id ccase req vars resp why banner
  lc="$(jq -r '.lifecycle' <<<"$e")"
  id="$(jq -r '.id' <<<"$e")"
  if [ "$(jq -r '.residue // ""' <<<"$e")" != "" ]; then
    echo "RESIDUE: $lc $id — $(jq -r '.residue' <<<"$e")"
    RESIDUE_N=$((RESIDUE_N+1)); return 0
  fi
  if [ "$(jq -r '.refused // false' <<<"$e")" = true ]; then
    echo "LEFT BEHIND: $lc $id — its lifecycle expected the create to be refused and has no cleanup; remove it by hand, then drop its line from $LEDGER_REL"
    LEFT=$((LEFT+1)); return 1
  fi
  why="$(entry_refusal "$e")"
  if [ -n "$why" ]; then
    echo "LEFT BEHIND: $lc $id — kept: $why"
    LEFT=$((LEFT+1)); return 1
  fi
  ccase="$(jq -r '.cleanup.case' <<<"$e")"
  # A cleanup with a side effect: the second switch and its own decision.
  banner="$(effect_banner "$ccase")"
  if [ -n "$banner" ]; then
    if [ "$SIDE_EFFECTS" -eq 0 ]; then
      echo "LEFT BEHIND: $lc $id — kept: its cleanup $ccase has a side effect ($banner); run live.sh --cleanup --side-effects"
      LEFT=$((LEFT+1)); return 1
    fi
    why="$(effect_unpermitted "$ccase")"
    if [ -n "$why" ]; then
      echo "LEFT BEHIND: $lc $id — kept: its cleanup $ccase has a side effect ($banner), and $why"
      LEFT=$((LEFT+1)); return 1
    fi
  fi
  vars="$(jq -c '.cleanup.variables // {}' <<<"$e")"
  req="$(jq -r --arg c "$ccase" '.[] | select(.name == $c) | .require // ""' "$OUT/cases.json")"
  if [ "$RECORD" -eq 1 ] && ! curl -sf -X DELETE "$ADMIN/requests" >/dev/null; then
    echo "FAIL: $ccase (write) — could not reset WireMock's request journal"
    case_failed "$ccase"
    echo "LEFT BEHIND: $lc $id — its cleanup $ccase was not sent"
    LEFT=$((LEFT+1)); return 1
  fi
  if [ -n "$banner" ]; then echo "$banner"; SE_SENT=$((SE_SENT+1)); fi
  resp="$(send_query "$DOCS/$ccase.graphql" "$vars")"
  [ "$RECORD" -eq 1 ] && record_case "$ccase"
  if judge "$ccase" write "$req" "$resp"; then
    echo "PASS: $ccase (write) — cleanup of $lc $id"; PASS=$((PASS+1)); REMOVED=$((REMOVED+1))
    return 0
  fi
  case_failed "$ccase"
  echo "LEFT BEHIND: $lc $id — its cleanup $ccase failed: $JUDGE_WHY"
  LEFT=$((LEFT+1)); return 1
}

# writes_teardown — every entry this run made, newest first. A ledger that
# cannot be read is never nothing to do.
writes_teardown() {
  local e lc
  [ "$TEARDOWN" -eq 1 ] || return 0
  TEARDOWN=0
  if ! ledger_list --run "$RUN_ID"; then
    echo "LEFT BEHIND: (every resource this run created) — $LEDGER_REL cannot be read (above), so no cleanup could run; it is left as it is"
    LEFT=$((LEFT+CREATED)); [ "$LEFT" -gt 0 ] || LEFT=1
    return 0
  fi
  while IFS= read -r e; do
    [ -n "$e" ] || continue
    lc="$(jq -r '.lifecycle' <<<"$e")"
    if replay "$e"; then
      "$RC" live-writes ledger-remove "$WORKSPACE" --run "$RUN_ID" --lifecycle "$lc" \
        || echo "live: writes: the ledger entry for $lc could not be removed (above); run live.sh --cleanup"
    fi
  done < <(printf '%s\n' "$LEDGER_LIST" | jq -cs 'map(select(. != null)) | reverse[]')
}

# The EXIT trap tears down first, while the router still runs.
cleanup_and_teardown() {
  local code="$1"
  set +e
  trap '' INT TERM HUP
  if [ "$TEARDOWN" -eq 1 ]; then
    if [ "$CREATED" -gt 0 ]; then
      echo "live: writes: the run stopped (exit $code); removing what it created"
    fi
    writes_teardown
    [ $((LEFT + POSSIBLY)) -eq 0 ] || [ "$code" -ne 0 ] || code=1
  fi
  cleanup "$code"
  exit "$code"
}
trap 'cleanup_and_teardown $?' EXIT

# run_case I — case I of cases.json: its chains, the request, the verdict.
run_case() {
  local i="$1" name safety require query_file vars chain_error vname vfrom vpath src value response lc="" role="" refused idpath idjson gated banner
  name="$(jq -r ".[$i].name" "$OUT/cases.json")"
  safety="$(jq -r ".[$i].safety // \"read\"" "$OUT/cases.json")"
  require="$(jq -r ".[$i].require // \"\"" "$OUT/cases.json")"
  query_file="$DOCS/$name.graphql"
  DONE_CASES="$DONE_CASES$name "
  if [ ! -f "$query_file" ]; then echo "FAIL: $name — missing $WORKSPACE/tests/live/$name.graphql"; case_failed "$name"; return 0; fi
  case "$WRITE_CASES" in
    *" $name "*)
      if [ "$WRITES" -eq 0 ]; then
        not_run "$name" write "writes are not enabled for this run"; return 0
      fi
      if [ "$SIDE_EFFECTS" -eq 0 ]; then
        gated="$(gated_reason "$name")"
        if [ -n "$gated" ]; then
          not_run "$name" write "$gated"; SE_NOTRUN=$((SE_NOTRUN+1)); return 0
        fi
      fi ;;
  esac

  # Chained variables: each value comes from an earlier case's saved response.
  vars='{}'; chain_error=""
  while IFS=$'\t' read -r vname vfrom vpath; do
    [ -n "$vname" ] || continue
    src="$OUT/responses/$vfrom.json"
    if [ ! -f "$src" ]; then
      case "$NOTRUN_CASES" in
        *" $vfrom "*) chain_error="notrun:$vfrom"; break ;;
      esac
      chain_error="variable \$$vname needs case '$vfrom', which has not passed before this one"
      BLOCKED_CASES="$BLOCKED_CASES$name<$vfrom "
      break
    fi
    if ! value="$(ujq -c "$vpath" "$src" 2>/dev/null)"; then chain_error="variable \$$vname: jq path '$vpath' is invalid"; break; fi
    if [ -z "$value" ] || [ "$value" = "null" ]; then chain_error="variable \$$vname resolved to null from $vfrom ($vpath)"; break; fi
    vars="$(jq -c --arg k "$vname" --argjson v "$value" '. + {($k): $v}' <<<"$vars")"
  done < <(jq -r ".[$i].variables // {} | to_entries[] | [.key, .value.from, .value.path] | @tsv" "$OUT/cases.json")
  case "$chain_error" in
    notrun:*) not_run "$name" "$safety" "it chains from ${chain_error#notrun:}, which was not run"; return 0 ;;
    ?*) echo "FAIL: $name ($safety) — $chain_error"; case_failed "$name"; return 0 ;;
  esac

  if [ "$RECORD" -eq 1 ] && ! curl -sf -X DELETE "$ADMIN/requests" >/dev/null; then
    echo "FAIL: $name ($safety) — could not reset WireMock's request journal"; case_failed "$name"; return 0
  fi
  if [ "$WRITES" -eq 1 ]; then
    read -r lc role <<<"$(lifecycle_of "$name" | head -1)" || true
    # A create may reach the API: from here on, every exit path tears down.
    TEARDOWN=1
    # Named on the line above the case, before it is sent.
    banner="$(effect_banner "$name")"
    if [ -n "$banner" ]; then echo "$banner"; SE_SENT=$((SE_SENT+1)); fi
  fi
  response="$(send_query "$query_file" "$vars")"
  # Recorded whatever the verdict: a failing case's exchanges are still
  # what the API answered.
  [ "$RECORD" -eq 1 ] && record_case "$name"
  mkdir -p "$OUT/responses"
  if ! judge "$name" "$safety" "$require" "$response"; then
    case_failed "$name"
    # A create that was sent may have created something, whatever the
    # verdict: an id in its answer goes to the ledger and is torn down.
    if [ "$role" = create ]; then
      printf '%s' "$response" > "$OUT/sent-$name.json"
      ledger_record "$lc" "$OUT/sent-$name.json" || true
    fi
    return 0
  fi
  # A create the lifecycle expects to be refused: nothing at the id path,
  # or it created something after all.
  if [ "$role" = create ]; then
    refused="$(jq -r --arg l "$lc" '.lifecycles[] | select(.name == $l) | .refused // ""' "$PLAN")"
    if [ -n "$refused" ]; then
      printf '%s' "$response" > "$OUT/sent-$name.json"
      idpath="$(jq -r --arg l "$lc" '.lifecycles[] | select(.name == $l) | .id' "$PLAN")"
      idjson="$(ujq -c "$idpath" "$OUT/sent-$name.json" 2>/dev/null || echo error)"
      if [ "$idjson" = null ]; then
        printf '%s' "$response" > "$OUT/responses/$name.json"
        echo "PASS: $name ($safety)"; PASS=$((PASS+1))
        echo "REFUSED: $lc — $refused"
        if [ "$RECORD" -eq 1 ] && [ "$CASE_KEPT" -eq 0 ]; then
          RECORD_NOTHING=$((RECORD_NOTHING+1)); NOTHING_CASES="$NOTHING_CASES $name"
        fi
        return 0
      fi
      echo "FAIL: $name ($safety) — lifecycle $lc expects the create to be refused, but its answer has a value at $idpath"
      case_failed "$name"
      ledger_record "$lc" "$OUT/sent-$name.json" || true
      return 0
    fi
  fi
  printf '%s' "$response" > "$OUT/responses/$name.json"
  echo "PASS: $name ($safety)"; PASS=$((PASS+1))
  if [ "$RECORD" -eq 1 ] && [ "$CASE_KEPT" -eq 0 ]; then
    RECORD_NOTHING=$((RECORD_NOTHING+1)); NOTHING_CASES="$NOTHING_CASES $name"
  fi
  if [ "$role" = create ] && ! ledger_record "$lc" "$OUT/responses/$name.json"; then
    return 1
  fi
  return 0
}

# index_of NAME — the case's index in cases.json, empty when none.
index_of() { jq -r --arg n "$1" 'to_entries[] | select(.value.name == $n) | .key' "$OUT/cases.json" | head -1; }

# The target, before the first write: the identity case (a read) runs, and
# the real host and the identity it read must be the target decision's.
if [ "$WRITES" -eq 1 ] || [ "$CLEANUP" -eq 1 ]; then
  ident_case="$(jq -r '.identity.case // ""' "$PLAN")"
  target_args=(live-writes target "$WORKSPACE")
  if [ -n "$ident_case" ]; then
    ident_at="$(index_of "$ident_case")"
    ident_value=""
    if [ -n "$ident_at" ]; then
      run_case "$ident_at"
      [ ! -f "$OUT/responses/$ident_case.json" ] \
        || ident_value="$(ujq -r "$(jq -r '.identity.path' "$PLAN")" "$OUT/responses/$ident_case.json" 2>/dev/null || true)"
    fi
    if [ -z "$ident_value" ] || [ "$ident_value" = null ] || ! printable_id "$ident_value"; then
      writes_refuse 1 write-target-mismatch "the identity case $ident_case read no usable value at $(jq -r '.identity.path' "$PLAN"), so the account the credential reaches is unknown; nothing was written"
    fi
    if holds_secret "$ident_value"; then
      writes_refuse 1 write-target-mismatch "the identity case $ident_case read a value that carries the credential, so it is not shown or compared; nothing was written"
    fi
    printf '%s' "$ident_value" > "$IDENTITY_FILE"
    target_args+=(--identity-stdin)
  fi
  rc=0
  "$RC" "${target_args[@]}" < "$IDENTITY_FILE" || rc=$?
  [ "$rc" -eq 0 ] || exit "$rc"
  TARGET_HOST="$(jq -r '.target.host' "$PLAN")"
  RUN_ID="$(date -u +%Y%m%dT%H%M%SZ)-$$"
fi

# --cleanup: the ledger, newest first, for this target and plan only.
if [ "$CLEANUP" -eq 1 ]; then
  KEPT=0
  TARGET_IDENTITY="$(cat "$IDENTITY_FILE")"
  while IFS= read -r e; do
    [ -n "$e" ] || continue
    lc="$(jq -r '.lifecycle' <<<"$e")"; run="$(jq -r '.run' <<<"$e")"
    host="$(jq -r '.host' <<<"$e")"; ident="$(jq -r '.identity // ""' <<<"$e")"
    if [ "$host" != "$TARGET_HOST" ] || [ "$ident" != "$TARGET_IDENTITY" ]; then
      echo "LEFT BEHIND: $lc $(jq -r '.id' <<<"$e") — kept: it was created on $host${ident:+ as $ident}, not on this target"
      KEPT=$((KEPT+1)); continue
    fi
    if replay "$e"; then
      "$RC" live-writes ledger-remove "$WORKSPACE" --run "$run" --lifecycle "$lc" \
        || { echo "live: cleanup: the entry for $lc could not be removed (above)"; KEPT=$((KEPT+1)); }
    else
      KEPT=$((KEPT+1))
    fi
  done < <(printf '%s\n' "$LEDGER_LIST" | jq -cs 'map(select(. != null)) | reverse[]')
  echo "live: cleanup: $REMOVED removed, $RESIDUE_N residue reported, $KEPT left in the ledger"
  [ "$SE_SENT" -eq 0 ] || echo "live: side effects: $SE_SENT sent"
  [ "$KEPT" -eq 0 ]
  exit $?
fi

for ((i = 0; i < count; i++)); do
  name="$(jq -r ".[$i].name" "$OUT/cases.json")"
  case "$DONE_CASES" in *" $name "*) continue ;; esac
  # A cleanup runs at teardown, never in the main loop.
  if [ "$WRITES" -eq 1 ] && [ "$(lifecycle_of "$name" | head -1 | cut -d' ' -f2)" = cleanup ]; then
    continue
  fi
  run_case "$i" || break
done
if [ "$WRITES" -eq 1 ]; then
  writes_teardown
  echo "live: writes: $CREATED created, $REMOVED removed, $RESIDUE_N residue, $LEFT left behind, $POSSIBLY possibly left behind"
  if [ "$(jq '.effects | length' "$PLAN")" -gt 0 ]; then
    echo "live: side effects: $SE_SENT sent, $SE_NOTRUN not run"
  fi
fi
# Exclusions: named, reasoned, reported.
"$RC" yaml2json "$LIVE" | jq -c '.exclusions // []' > "$OUT/exclusions.json"
excluded="$(jq 'length' "$OUT/exclusions.json")"
EXCL=0
for ((i = 0; i < excluded; i++)); do
  op="$(jq -r ".[$i].operation // \"\"" "$OUT/exclusions.json")"
  field="$(jq -r ".[$i].field // \"\"" "$OUT/exclusions.json")"
  reason="$(jq -r ".[$i].reason // \"\"" "$OUT/exclusions.json")"
  if [ -z "$op" ] && [ -z "$field" ]; then echo "FAIL: exclusion $i names no operation or field"; FAIL=$((FAIL+1)); continue; fi
  if [ -n "$op" ] && [ -n "$field" ]; then echo "FAIL: exclusion $i names both an operation ($op) and a field ($field); give each its own entry"; FAIL=$((FAIL+1)); continue; fi
  if [ -z "$reason" ]; then echo "FAIL: exclusion for ${op:-$field} gives no reason"; FAIL=$((FAIL+1)); continue; fi
  # A field's line has its own prefix, so evidence cannot read it as an
  # operation row (a relationship field has none).
  if [ -n "$field" ]; then echo "EXCLUDED FIELD: $field — $reason"; else echo "EXCLUDED: $op — $reason"; fi
  EXCL=$((EXCL+1))
done
if [ "$NOTRUN" -gt 0 ]; then
  echo "live: $PASS passed, $FAIL failed, $EXCL excluded, $NOTRUN not run"
else
  echo "live: $PASS passed, $FAIL failed, $EXCL excluded"
fi
if [ -n "$DRAFTED" ]; then
  drafted_failed=""; drafted_blocked=""; drafted_n=0
  for c in $DRAFTED; do
    drafted_n=$((drafted_n+1))
    case "$BLOCKED_CASES" in
      *" $c<"*)
        from="${BLOCKED_CASES#*" $c<"}"; from="${from%% *}"
        drafted_blocked="$drafted_blocked $c (from $from)"; continue ;;
    esac
    case "$FAILED_CASES" in *" $c "*) drafted_failed="$drafted_failed $c" ;; esac
  done
  if [ -n "$drafted_failed" ]; then
    echo "live: drafted case(s) that failed on their first run, kept for a person (seed the data a chain reads, fix the case, or replace it with an exclusion):$drafted_failed"
  fi
  if [ -n "$drafted_blocked" ]; then
    echo "live: drafted case(s) not run because the case they chain from failed, kept; fix that case first:$drafted_blocked"
  fi
  if [ -z "$drafted_failed$drafted_blocked" ]; then
    echo "live: all $drafted_n drafted case(s) passed on their first run"
  fi
fi
# Nothing sent at all: every case was a write, or chained from one.
if [ "$PASS" -eq 0 ] && [ "$FAIL" -eq 0 ] && [ "$NOTRUN" -gt 0 ]; then
  echo "live: no case ran: $NOTRUN case(s) are writes, or chain from one, and writes are not enabled for this run (not_run)"
  exit 3
fi
if [ "$RECORD" -eq 1 ]; then
  echo "live: recorded $RECORDED case(s) ($SAVED sample(s) saved, $DUPLICATE duplicate), $RECORD_REFUSED refused, $RECORD_FAILED failed, $RECORD_NOTHING passing case(s) with nothing recorded${NOTHING_CASES:+:$NOTHING_CASES}"
  "$RC" samples status "$WORKSPACE" || true
  [ "$FAIL" -eq 0 ] && [ $((LEFT + POSSIBLY)) -eq 0 ] || exit 1
  [ $((RECORD_REFUSED + RECORD_FAILED + RECORD_NOTHING)) -eq 0 ] || exit 4
  exit 0
fi
[ "$FAIL" -eq 0 ] && [ $((LEFT + POSSIBLY)) -eq 0 ]
