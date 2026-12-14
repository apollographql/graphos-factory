# shellcheck shell=bash
# live-credential.sh — the live layer's one credential: where its value
# comes from, and the one request that shows whether the API accepts it.
# Sourced by live.sh only, after live-env.sh, resolve-bin.sh ($RC) and the
# credentials file are loaded, so everything here runs inside the live.sh
# process and nothing it obtains reaches another layer (see live-env.sh).
#
# The value is the one the schema's AUTH_EXPR reads: VAR below is the name
# `graphos-factory-core auth-env` prints. Providers, tried in this order:
#
#   1. the environment                VAR already set when live.sh started
#   2. the credentials file           VAR in smoke.env (live-env.sh)
#   3. a credential command           VAR_CMD: a command line, run with
#                                     `sh -c`, stdin from /dev/null; its
#                                     trimmed stdout (one line) is the value
#   4. a standard OAuth grant         VAR_OAUTH_TOKEN_URL enables it:
#        VAR_OAUTH_REFRESH_TOKEN      present: grant_type=refresh_token,
#                                     else grant_type=client_credentials
#        VAR_OAUTH_CLIENT_ID          client_credentials needs both;
#        VAR_OAUTH_CLIENT_SECRET      refresh_token sends whichever is set
#        VAR_OAUTH_SCOPE              optional, sent as `scope`
#        VAR_OAUTH_CLIENT_AUTH        body (default: in the form body) or
#                                     basic (HTTP Basic: id and secret each
#                                     form-encoded, then base64; needs both)
#        VAR_OAUTH_TOKEN_PATH         path to the token, default
#                                     .access_token: only .name, [N] and
#                                     ["name"] steps; jq runs it with an
#                                     emptied environment
#
# VAR_CMD and every VAR_OAUTH_* name are taken out of the exported
# environment as soon as VAR is known (they stay shell variables here), so
# no child — curl, the binary, rover, the router, WireMock's JVM, the
# command itself — inherits a client secret, a refresh token or a command
# line. Only VAR itself, and the base URL override, stay exported: the
# router reads VAR. The command runs without VAR in its environment, so a
# value an earlier provider supplied (and the API refused) does not reach it.
#
# A provider is configured when its variable is non-empty (1 and 2: VAR
# itself). The first configured one supplies the value. One that is
# configured and fails (the command exits non-zero or prints nothing, the
# grant is refused or its answer holds no token) is its own outcome,
# `provider-failed`, and the later ones are not tried: a broken command or
# an expired refresh token must be fixed, not hidden behind the next source.
# The one fallback: when a later provider is configured and the check
# request below can be sent, an earlier provider's value the API answers
# with HTTP 401 is set aside for the next one. So a pasted OAuth access
# token that has expired, with refresh variables beside it, still runs.
# 401 is the only status that moves on: vendors disagree on every other.
#
# The grant posts a form (application/x-www-form-urlencoded) through curl,
# and only over https unless the token endpoint is on this machine
# (localhost, 127.0.0.1, [::1]); the check request likewise never sends the
# credential over plain http to another host. Any 2xx token response
# carrying a refresh_token other than the one sent is a rotation, saved
# before the access token is looked for (a spent refresh token is not lost
# because the answer's shape surprised the token path): when VAR_OAUTH_REFRESH_TOKEN came from the credentials file the
# new one is written back to that line (live_env_replace: every other byte,
# the mode and the owner kept); when it came from the environment it cannot
# be saved, and a notice says so.
#
# No value ever reaches a process argument list or an output line: curl
# reads its URL, headers and form fields from a config on stdin (`curl -q -K
# -`: -q first, so a ~/.curlrc cannot turn on `trace` or `verbose`), written
# with the printf builtin; jq and base64 read values on stdin, never through
# --arg; response bodies stay in shell variables and are shown only through
# `live-check excerpt`, which scrubs them (the client secret and refresh
# tokens are redacted here first, every spelling, since the binary does not
# inherit them). curl's own stderr is
# discarded (an error can quote the URL, and a query-parameter credential
# travels in it); its exit status is reported instead. A command
# provider's stderr is discarded too, and its stdout is never shown.
#
# Bash 3.2 compatible (macOS /bin/bash).

# live_cfg_quote VALUE — VALUE as a double-quoted curl config string.
# Returns 1 for a value holding a line break, which no header can carry.
live_cfg_quote() {
  local v="$1"
  case "$v" in *$'\n'*|*$'\r'*) return 1 ;; esac
  v="${v//\\/\\\\}"
  v="${v//\"/\\\"}"
  printf '"%s"' "$v"
}

# live_cfg_line KEY VALUE — one `key = "value"` config line; exits the
# (sub)shell it runs in with 1 for a value holding a line break.
live_cfg_line() {
  local quoted
  quoted="$(live_cfg_quote "$2")" || exit 1
  printf '%s = %s\n' "$1" "$quoted"
}

# live_note LINE — a notice: on stdout, or stderr when --check --json keeps
# stdout for its one JSON object.
live_note() {
  if [ "${LIVE_JSON:-0}" -eq 1 ]; then printf '%s\n' "$*" >&2; else printf '%s\n' "$*"; fi
}

# live_cred_hide VAR — take VAR, VAR_CMD and every VAR_OAUTH_* name out of
# the exported environment; their values stay readable here. VAR is
# exported again once live_cred_resolve settles its value.
live_cred_hide() {
  local n
  for n in $(compgen -e); do
    case "$n" in "${1}"|"${1}_CMD"|"${1}_OAUTH_"*) export -n "${n?}" ;; esac
  done
  return 0
}

# live_url_origin URL — scheme://host[:port], userinfo dropped.
live_url_origin() {
  local u="$1" scheme rest
  case "$u" in *://*) scheme="${u%%://*}"; rest="${u#*://}" ;; *) printf '%s' "$u"; return 0 ;; esac
  rest="${rest%%[/?#]*}"
  rest="${rest##*@}"
  printf '%s://%s' "$scheme" "$rest"
}

# live_url_insecure URL — 0 when URL is plain http to a host other than
# localhost, 127.0.0.1 or [::1].
live_url_insecure() {
  local o host
  o="$(live_url_origin "$1")"
  case "$o" in [Hh][Tt][Tt][Pp]://*) ;; *) return 1 ;; esac
  host="${o#*://}"
  case "$host" in
    \[*\]*) host="${host%%]*}]" ;;
    *) host="${host%%:*}" ;;
  esac
  case "$host" in localhost|127.0.0.1|'[::1]') return 1 ;; esac
  return 0
}

# live_curl_failure EXIT — what a curl exit status means, in words.
live_curl_failure() {
  case "$1" in
    6) echo "curl exit 6: the host name did not resolve" ;;
    7) echo "curl exit 7: the connection was refused or failed" ;;
    28) echo "curl exit 28: timed out" ;;
    35) echo "curl exit 35: the TLS handshake failed" ;;
    51|60) echo "curl exit $1: the server's certificate was not trusted" ;;
    *) echo "curl exit $1" ;;
  esac
}

# live_curl_send — curl with the config on stdin; sets LIVE_HTTP_STATUS
# (000 when nothing answered), LIVE_HTTP_CTYPE (the content type, empty when
# none), LIVE_HTTP_BODY and LIVE_CURL_EXIT. Feed it
# with `< <(printf …)`, never a pipe (a piped function runs in a subshell
# and its variables are lost) or a here-string (bash 3.2 writes those to a
# temporary file).
live_curl_send() {
  local resp rc=0
  resp="$(curl -q -K - 2>/dev/null)" || rc=$?
  LIVE_CURL_EXIT=$rc
  # The write-out appends "\n<content type>\n<status>" to the body.
  # shellcheck disable=SC2034  # read by live.sh --draft
  LIVE_HTTP_CTYPE=""
  case "$resp" in
    *$'\n'*$'\n'*)
      LIVE_HTTP_STATUS="${resp##*$'\n'}"; resp="${resp%$'\n'*}"
      # shellcheck disable=SC2034  # read by live.sh --draft
      LIVE_HTTP_CTYPE="${resp##*$'\n'}"; LIVE_HTTP_BODY="${resp%$'\n'*}" ;;
    *$'\n'*) LIVE_HTTP_STATUS="${resp##*$'\n'}"; LIVE_HTTP_BODY="${resp%$'\n'*}" ;;
    *) LIVE_HTTP_STATUS="$resp"; LIVE_HTTP_BODY="" ;;
  esac
  case "$LIVE_HTTP_STATUS" in [0-9][0-9][0-9]) ;; *) LIVE_HTTP_STATUS=000 ;; esac
  [ "$rc" -eq 0 ] || LIVE_HTTP_STATUS=000
  return 0
}

# live_curl_common — the config lines every request shares.
live_curl_common() {
  printf 'silent\nmax-time = 30\nconnect-timeout = 10\n'
  printf 'write-out = "\\n%%{content_type}\\n%%{http_code}"\n'
}

# live_redact TEXT NAME... — TEXT with every spelling (raw, percent-encoded,
# form-encoded, JSON-escaped) of each named variable's value redacted.
live_redact() {
  local text="$1" n v f pct
  shift
  for n in "$@"; do
    v="${!n:-}"
    [ -n "$v" ] || continue
    pct="$(printf '%s' "$v" | jq -sRr @uri)"
    for f in "$v" "$pct" "${pct//%20/+}" "$(printf '%s' "$v" | jq -sR . | sed 's/^"//; s/"$//')"; do
      [ -n "$f" ] || continue
      text="${text//"$f"/<redacted>}"
    done
  done
  printf '%s' "$text"
}

# live_excerpt VAR — LIVE_HTTP_BODY as one scrubbed line: the grant's
# secrets redacted here, then `live-check excerpt`, which redacts VAR.
live_excerpt() {
  local v="$1" body="$LIVE_HTTP_BODY"
  if [ -n "$v" ]; then
    body="$(live_redact "$body" "${v}_OAUTH_CLIENT_SECRET" "${v}_OAUTH_REFRESH_TOKEN" LIVE_ROTATED_FROM)"
  fi
  printf '%s' "$body" | "$RC" live-check excerpt "$WORKSPACE" 2>/dev/null \
    || echo "(the body could not be scrubbed, so it is not shown)"
}

# live_cred_providers VAR — the configured providers, in order, one a line:
# environment, file, command, oauth.
live_cred_providers() {
  local v="$1" cmd_var="${1}_CMD" url_var="${1}_OAUTH_TOKEN_URL"
  if [ -n "${!v:-}" ]; then
    if live_env_loaded "$v"; then echo file; else echo environment; fi
  fi
  if [ -n "${!cmd_var:-}" ]; then echo command; fi
  if [ -n "${!url_var:-}" ]; then echo oauth; fi
  return 0
}

# live_cred_label VAR PROVIDER — how output lines name a provider.
live_cred_label() {
  local rt="${1}_OAUTH_REFRESH_TOKEN"
  case "$2" in
    environment) echo "environment" ;;
    file) echo "credentials file $LIVE_ENV_FILE" ;;
    command) echo "command ${1}_CMD" ;;
    oauth)
      if [ -n "${!rt:-}" ]; then echo "oauth refresh_token grant (${1}_OAUTH_TOKEN_URL)"
      else echo "oauth client_credentials grant (${1}_OAUTH_TOKEN_URL)"; fi ;;
  esac
}

# live_cred_command VAR — run VAR_CMD; LIVE_CRED_VALUE or LIVE_CRED_FAIL.
live_cred_command() {
  local cmd_var="${1}_CMD" out rc=0
  out="$(export -n "${1?}"; sh -c "${!cmd_var}" </dev/null 2>/dev/null)" || rc=$?
  if [ "$rc" -ne 0 ]; then
    LIVE_CRED_FAIL="${1}_CMD exited $rc (its output is not shown)"; return 1
  fi
  out="${out#"${out%%[![:space:]]*}"}"
  out="${out%"${out##*[![:space:]]}"}"
  if [ -z "$out" ]; then LIVE_CRED_FAIL="${1}_CMD exited 0 but printed nothing"; return 1; fi
  case "$out" in
    *$'\n'*|*$'\r'*) LIVE_CRED_FAIL="${1}_CMD printed more than one line (its output is not shown)"; return 1 ;;
  esac
  LIVE_CRED_VALUE="$out"
}

# live_cred_rotate VAR OLD NEW — a rotated refresh token: kept for this
# run, written back to the credentials file it came from, and reported.
live_cred_rotate() {
  local rt_var="${1}_OAUTH_REFRESH_TOKEN" rc=0
  # shellcheck disable=SC2034  # read by name in live_excerpt
  LIVE_ROTATED_FROM="$2"
  printf -v "$rt_var" '%s' "$3"
  if ! live_env_loaded "$rt_var"; then
    live_note "live: credential: the refresh token rotated, but ${rt_var} came from the environment, so the new one could not be saved; the old one may no longer work, so run the provider's consent again if the next refresh is refused"
    return 0
  fi
  live_env_replace "$LIVE_ENV_FILE" "$rt_var" "$2" "$3" 2>/dev/null || rc=$?
  case "$rc" in
    0) live_note "live: credential: the refresh token rotated; saved the new ${rt_var} to $LIVE_ENV_FILE (value not shown)" ;;
    2) live_note "live: credential: the refresh token rotated, but writing the new ${rt_var} to $LIVE_ENV_FILE failed: another run holds its lock ($LIVE_ENV_FILE.lock); the old one may no longer work, so run the provider's consent again if the next refresh is refused" ;;
    *) live_note "live: credential: the refresh token rotated, but writing the new ${rt_var} to $LIVE_ENV_FILE failed; the file is unchanged; the old one may no longer work, so run the provider's consent again if the next refresh is refused" ;;
  esac
  return 0
}

# live_cred_oauth VAR — the grant; LIVE_CRED_VALUE or LIVE_CRED_FAIL.
live_cred_oauth() {
  local v="$1"
  local url_var="${v}_OAUTH_TOKEN_URL" id_var="${v}_OAUTH_CLIENT_ID" secret_var="${v}_OAUTH_CLIENT_SECRET"
  local rt_var="${v}_OAUTH_REFRESH_TOKEN" scope_var="${v}_OAUTH_SCOPE" auth_var="${v}_OAUTH_CLIENT_AUTH"
  local path_var="${v}_OAUTH_TOKEN_PATH"
  local url="${!url_var}" id="${!id_var:-}" secret="${!secret_var:-}" rt="${!rt_var:-}"
  local scope="${!scope_var:-}" how="${!auth_var:-body}" path="${!path_var:-.access_token}"
  local grant token new_rt cfg basic="" path_re='^(\.[A-Za-z_][A-Za-z0-9_]*|\[[0-9]+\]|\["[^"\\]*"\])+$'
  if [ -n "$rt" ]; then grant=refresh_token; else grant=client_credentials; fi
  case "$how" in body|basic) ;; *) LIVE_CRED_FAIL="${v}_OAUTH_CLIENT_AUTH is '$how'; expected body or basic"; return 1 ;; esac
  if ! [[ "$path" =~ $path_re ]]; then
    LIVE_CRED_FAIL="${v}_OAUTH_TOKEN_PATH is not a plain path (only .name, [N] and [\"name\"] steps, from the top of the answer)"; return 1
  fi
  if live_url_insecure "$url"; then
    LIVE_CRED_FAIL="${v}_OAUTH_TOKEN_URL is plain http to $(live_url_origin "$url"); a grant goes over https unless the endpoint is localhost, 127.0.0.1 or [::1]"; return 1
  fi
  if [ "$grant" = client_credentials ] && { [ -z "$id" ] || [ -z "$secret" ]; }; then
    LIVE_CRED_FAIL="the client_credentials grant needs ${v}_OAUTH_CLIENT_ID and ${v}_OAUTH_CLIENT_SECRET"; return 1
  fi
  if [ "$how" = basic ]; then
    if [ -z "$id" ] || [ -z "$secret" ]; then
      LIVE_CRED_FAIL="${v}_OAUTH_CLIENT_AUTH=basic needs ${v}_OAUTH_CLIENT_ID and ${v}_OAUTH_CLIENT_SECRET"; return 1
    fi
    # RFC 6749 §2.3.1: each form-encoded, then id:secret in base64.
    basic="$( { printf '%s' "$id" | jq -sRj '@uri | gsub("%20"; "+")'; printf ':'; printf '%s' "$secret" | jq -sRj '@uri | gsub("%20"; "+")'; } | base64 | tr -d '\n')"
  fi
  if ! cfg="$(
    live_curl_common
    live_cfg_line url "$url"
    live_cfg_line header "Accept: application/json"
    live_cfg_line data-urlencode "grant_type=$grant"
    if [ "$grant" = refresh_token ]; then live_cfg_line data-urlencode "refresh_token=$rt"; fi
    if [ -n "$scope" ]; then live_cfg_line data-urlencode "scope=$scope"; fi
    if [ "$how" = basic ]; then
      live_cfg_line header "Authorization: Basic $basic"
    else
      if [ -n "$id" ]; then live_cfg_line data-urlencode "client_id=$id"; fi
      if [ -n "$secret" ]; then live_cfg_line data-urlencode "client_secret=$secret"; fi
    fi
  )"; then
    LIVE_CRED_FAIL="a ${v}_OAUTH_* value holds a line break"; return 1
  fi
  live_curl_send < <(printf '%s\n' "$cfg")
  if [ "$LIVE_HTTP_STATUS" = 000 ]; then
    LIVE_CRED_FAIL="the token endpoint did not answer ($(live_curl_failure "$LIVE_CURL_EXIT"))"; return 1
  fi
  case "$LIVE_HTTP_STATUS" in
    2??) ;;
    *) LIVE_CRED_FAIL="the token endpoint answered HTTP $LIVE_HTTP_STATUS: $(live_excerpt "$v")"; return 1 ;;
  esac
  # A rotation first: the old refresh token is spent whatever happens next.
  if [ "$grant" = refresh_token ]; then
    new_rt="$(printf '%s' "$LIVE_HTTP_BODY" | env -i PATH="$PATH" jq -r '.refresh_token // empty | strings' 2>/dev/null || true)"
    case "$new_rt" in *$'\n'*|*$'\r'*) new_rt="" ;; esac
    if [ -n "$new_rt" ] && [ "$new_rt" != "$rt" ]; then live_cred_rotate "$v" "$rt" "$new_rt"; fi
  fi
  if ! token="$(printf '%s' "$LIVE_HTTP_BODY" | env -i PATH="$PATH" jq -r "($path) // empty | strings" 2>/dev/null)"; then
    LIVE_CRED_FAIL="the token endpoint's answer is not JSON, or ${v}_OAUTH_TOKEN_PATH ($path) does not apply to it"; return 1
  fi
  case "$token" in
    '') LIVE_CRED_FAIL="the token endpoint answered HTTP $LIVE_HTTP_STATUS with no string at $path"; return 1 ;;
    *$'\n'*) LIVE_CRED_FAIL="$path holds more than one value in the token endpoint's answer"; return 1 ;;
  esac
  LIVE_CRED_VALUE="$token"
  return 0
}

# live_cred_obtain VAR PROVIDER — LIVE_CRED_VALUE, or LIVE_CRED_FAIL and 1.
live_cred_obtain() {
  LIVE_CRED_VALUE=""; LIVE_CRED_FAIL=""
  case "$2" in
    environment|file) LIVE_CRED_VALUE="${!1}" ;;
    command) live_cred_command "$1" || return 1 ;;
    oauth) live_cred_oauth "$1" || return 1 ;;
  esac
  case "$LIVE_CRED_VALUE" in
    *$'\n'*|*$'\r'*) LIVE_CRED_VALUE=""; LIVE_CRED_FAIL="the value holds a line break, which no header can carry"; return 1 ;;
  esac
  return 0
}

# live_check_send VAR — the check request (CHECK_* from `live-check
# candidate`, evaluated by the caller), with VAR's value where the schema
# puts it; VAR empty sends no credential. Sets LIVE_HTTP_STATUS/BODY.
# Returns 2, sending nothing, when a header or the URL holds a line break.
live_check_send() {
  local v="$1" value="" url="$CHECK_URL" enc sep cfg h
  if [ -n "$v" ]; then value="${!v}"; fi
  if [ -n "$v" ] && [ "$CHECK_CARRIER" = query ]; then
    enc="$(printf '%s' "$value" | jq -sRr @uri)"
    sep='?'; case "$url" in *\?*) sep='&' ;; esac
    url="$url$sep$CHECK_CARRIER_NAME=$enc"
  fi
  if ! cfg="$(
    live_curl_common
    live_cfg_line url "$url"
    for h in ${CHECK_HEADERS[@]+"${CHECK_HEADERS[@]}"}; do live_cfg_line header "$h"; done
    if [ -n "$v" ] && [ "$CHECK_CARRIER" = header ]; then
      live_cfg_line header "$CHECK_CARRIER_NAME: $CHECK_CARRIER_PREFIX$value$CHECK_CARRIER_SUFFIX"
    fi
  )"; then
    LIVE_HTTP_STATUS=000; LIVE_CURL_EXIT=""; LIVE_HTTP_BODY=""
    return 2
  fi
  live_curl_send < <(printf '%s\n' "$cfg")
}

# live_cred_resolve VAR PROBE — the provider chain. Sets LIVE_CRED_OUTCOME
# (unset | provider-failed | resolved), LIVE_CRED_PROVIDER (the label) and
# LIVE_CRED_DETAIL; exports VAR on `resolved`, and only then. PROBE 1: a value the check
# request is answered 401 with moves on to the next configured provider;
# then LIVE_CHECK_SENT is 1 and LIVE_HTTP_* hold the last answer. The
# caller passes PROBE 1 only for a request it may send (a candidate, a
# carrier it can render, not plain http to another host).
live_cred_resolve() {
  local v="$1" probe="$2" providers p i=0 n label
  LIVE_CRED_OUTCOME="unset"; LIVE_CRED_PROVIDER=""; LIVE_CRED_DETAIL=""; LIVE_CHECK_SENT=0
  live_cred_hide "$v"
  providers="$(live_cred_providers "$v")"
  [ -n "$providers" ] || return 0
  # VAR stays out of the exported environment until a value is settled, so
  # no child of the chain (curl, jq, the command) holds one the API refuses.
  export -n "${v?}"
  n="$(printf '%s\n' "$providers" | wc -l | tr -d ' ')"
  for p in $providers; do
    i=$((i + 1))
    label="$(live_cred_label "$v" "$p")"
    LIVE_CRED_PROVIDER="$label"
    if ! live_cred_obtain "$v" "$p"; then
      LIVE_CRED_OUTCOME="provider-failed"; LIVE_CRED_DETAIL="$LIVE_CRED_FAIL"
      return 0
    fi
    printf -v "$v" '%s' "$LIVE_CRED_VALUE"
    LIVE_CRED_VALUE=""
    LIVE_CRED_OUTCOME="resolved"
    if [ "$probe" -eq 1 ] && [ "$i" -lt "$n" ]; then
      LIVE_CHECK_SENT=1
      live_check_send "$v" || LIVE_CHECK_SENT=0
      if [ "$LIVE_HTTP_STATUS" = 401 ]; then
        live_note "live: credential: $v from $label was rejected (HTTP 401); trying $(live_cred_label "$v" "$(printf '%s\n' "$providers" | sed -n "$((i + 1))p")")"
        LIVE_CHECK_SENT=0
        continue
      fi
    fi
    export "${v?}"
    return 0
  done
  export "${v?}"
  return 0
}

# live_cred_hint STATUS — the classification, which is only a hint.
live_cred_hint() {
  case "$1" in
    000) echo "unreachable" ;;
    2??) echo "accepted" ;;
    401) echo "rejected" ;;
    403) echo "forbidden (likely scope)" ;;
    429) echo "rate-limited" ;;
    *) echo "unclassified" ;;
  esac
}

# live_check WORKSPACE JSON AUTH — the preflight (`live.sh --check`). AUTH is
# the variable `auth-env` printed (empty: none). Human lines go to stdout,
# or to stderr with JSON=1, when stdout carries one JSON object instead.
# Returns the exit code: 0 accepted · 1 provider-failed, non-2xx,
# unreachable, insecure-destination, config-error · 3 unset, unchecked.
live_check() {
  local ws="$1" json="$2" auth="$3" cand cand_ok=1 trust="" trust_json=null provider="" url_shown="" carrier_shown=""
  local excerpt="" hint="" status_json=null origin="" insecure=0 sendable=0 why_unchecked=""
  LIVE_JSON="$json"
  # shellcheck disable=SC2034  # read by live.sh --draft
  LIVE_CHECK_OUTCOME=""
  CHECK_URL=""; CHECK_OPERATION=""; CHECK_CARRIER=""; CHECK_CARRIER_NAME=""; CHECK_BASE_URL=""; CHECK_WHY_NONE=""; CHECK_SECURITY=""
  say() { if [ "$json" -eq 1 ]; then printf 'live: check: %s\n' "$*" >&2; else printf 'live: check: %s\n' "$*"; fi; }
  # finish OUTCOME CODE DETAIL; LIVE_CHECK_OUTCOME keeps OUTCOME for the
  # caller (`live.sh --draft` drafts only on `accepted`).
  finish() {
    # shellcheck disable=SC2034  # read by live.sh --draft
    LIVE_CHECK_OUTCOME="$1"
    say "$1: $3"
    if [ "$json" -eq 1 ]; then
      jq -n --arg outcome "$1" --argjson exit "$2" --arg detail "$3" --arg variable "$auth" \
        --arg provider "$provider" --arg file "${LIVE_ENV_FILE:-}" --arg trust "${LIVE_ENV_TRUST:-}" \
        --arg refused "${LIVE_ENV_REFUSED:-}" --argjson ignored "$trust_json" \
        --arg base "$CHECK_BASE_URL" --arg destination "$origin" --arg operation "$CHECK_OPERATION" --arg url "$url_shown" \
        --arg carrier "$CHECK_CARRIER" --arg carrier_name "$CHECK_CARRIER_NAME" \
        --argjson status "$status_json" --arg hint "$hint" --arg excerpt "$excerpt" \
        'def n: if . == "" then null else . end;
         {outcome: $outcome, exit: $exit, detail: $detail, variable: ($variable|n),
          provider: ($provider|n), credentials_file: ($file|n),
          credentials_file_trust: (if $file == "" then null else $trust end),
          credentials_file_refused: ($refused|n), git_ignored: $ignored,
          base_url: ($base|n), destination: ($destination|n), operation: ($operation|n), url: ($url|n),
          carrier: ($carrier|n), carrier_name: ($carrier_name|n),
          status: $status, hint: ($hint|n), excerpt: ($excerpt|n)}'
    fi
    return "$2"
  }
  if cand="$("$RC" live-check candidate "$ws")"; then
    eval "$cand"
  else
    cand_ok=0
  fi
  if [ -n "$auth" ]; then say "credential variable $auth"
  else say "credential variable none (the template's AUTH_EXPR names no variable)"; fi
  if [ -n "${LIVE_ENV_FILE:-}" ]; then
    case "${LIVE_ENV_TRUST:-}" in
      named) trust="named by GRAPHOS_FACTORY_CORE_LIVE_ENV" ;;
      ignored) trust="ignored by git and not tracked"; trust_json=true ;;
      *) trust="not in a git checkout: its *_CMD, *_OAUTH_* and *_BASE_URL names are not loaded" ;;
    esac
    say "credentials file $LIVE_ENV_FILE ($trust)"
  elif [ -n "${LIVE_ENV_REFUSED:-}" ]; then
    trust_json=false
    say "credentials file $LIVE_ENV_REFUSED NOT loaded: $LIVE_ENV_REFUSED_WHY"
  else
    say "credentials file none found"
  fi
  if [ "$cand_ok" -eq 1 ]; then
    say "base URL $CHECK_BASE_URL"
    if [ -n "$CHECK_OPERATION" ]; then
      origin="$(live_url_origin "$CHECK_URL")"
      say "destination $origin"
      if [ -n "$auth" ] && live_url_insecure "$CHECK_URL"; then insecure=1; fi
    fi
  fi
  # Whether the request can carry the credential at all; the provider is
  # resolved and reported either way.
  if [ "$cand_ok" -eq 0 ]; then
    why_unchecked="the workspace could not be read (above), so there is no request to send"
  elif [ -z "$CHECK_OPERATION" ]; then
    why_unchecked="$CHECK_WHY_NONE"
  elif [ -n "$auth" ]; then
    case "$CHECK_CARRIER" in
      header) carrier_shown="credential in header $CHECK_CARRIER_NAME"; sendable=1 ;;
      query) carrier_shown="credential in query parameter $CHECK_CARRIER_NAME"; sendable=1 ;;
      unrenderable) why_unchecked="the $CHECK_CARRIER_NAME header around {{AUTH_EXPR}} holds an expression this check cannot evaluate" ;;
      *) why_unchecked="the schema sends {{AUTH_EXPR}} neither in an @source header nor as a ?name= query parameter" ;;
    esac
  else
    carrier_shown="no credential"; sendable=1
  fi
  if [ -n "$auth" ]; then
    local probe=0
    if [ "$sendable" -eq 1 ] && [ "$insecure" -eq 0 ]; then probe=1; fi
    live_cred_resolve "$auth" "$probe"
    provider="$LIVE_CRED_PROVIDER"
    case "$LIVE_CRED_OUTCOME" in
      unset)
        finish unset 3 "$auth is not set and no provider is configured (${auth}_CMD, ${auth}_OAUTH_TOKEN_URL)"; return $? ;;
      provider-failed)
        say "provider $provider"
        finish provider-failed 1 "$provider: $LIVE_CRED_DETAIL"; return $? ;;
    esac
    say "provider $provider (value not shown)"
    if [ "$sendable" -eq 0 ]; then
      finish unchecked 3 "$auth is present (from $provider) but unchecked: $why_unchecked"; return $?
    fi
    if [ "$insecure" -eq 1 ]; then
      finish insecure-destination 1 "refusing to send $auth over plain http to $origin; without TLS only localhost, 127.0.0.1 and [::1] are sent a credential"; return $?
    fi
  elif [ "$sendable" -eq 0 ]; then
    finish unchecked 3 "no credential is needed, and there is no request to send: $why_unchecked"; return $?
  fi
  url_shown="$CHECK_URL"
  say "request GET $CHECK_URL ($CHECK_OPERATION; the source document says its security is $CHECK_SECURITY), $carrier_shown"
  if [ "${LIVE_CHECK_SENT:-0}" -ne 1 ]; then
    if ! live_check_send "$auth"; then
      finish config-error 1 "the request cannot be written: a header the schema declares, the URL or the credential holds a line break"; return $?
    fi
  fi
  hint="$(live_cred_hint "$LIVE_HTTP_STATUS")"
  if [ "$LIVE_HTTP_STATUS" = 000 ]; then
    say "status none ($(live_curl_failure "$LIVE_CURL_EXIT"))"
    say "HINT (a hint, not a verdict): unreachable"
    finish unreachable 1 "GET $CHECK_OPERATION got no answer ($(live_curl_failure "$LIVE_CURL_EXIT"))"; return $?
  fi
  status_json="$LIVE_HTTP_STATUS"
  excerpt="$(live_excerpt "$auth")"
  say "status $LIVE_HTTP_STATUS"
  say "body $excerpt"
  say "HINT (a hint, not a verdict; vendors use status codes differently, the status above is the fact): $hint"
  case "$LIVE_HTTP_STATUS" in
    2??)
      if [ -n "$auth" ]; then
        finish accepted 0 "GET $CHECK_OPERATION answered $LIVE_HTTP_STATUS with $auth from $provider"
      else
        finish accepted 0 "GET $CHECK_OPERATION answered $LIVE_HTTP_STATUS with no credential, which the template names none of"
      fi
      return $? ;;
  esac
  finish non-2xx 1 "GET $CHECK_OPERATION answered $LIVE_HTTP_STATUS (hint: $hint)"
}
