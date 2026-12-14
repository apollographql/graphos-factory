# shellcheck shell=bash
# live-env.sh — the live layer's credentials file. Sourced by live.sh only.
#
# Live cases need real credentials (and sometimes a real <SERVICE>_BASE_URL),
# and every other layer must NOT see them. The unit render has ignored
# <SERVICE>_BASE_URL, but compose and e2e render with every
# override, so a real value exported into a whole `graphos-factory-core evidence`
# run would still change what those layers test. So the file is loaded here,
# inside the live.sh process, and nowhere else.
#
# Which file:
#   1. $GRAPHOS_FACTORY_CORE_LIVE_ENV, when set — it must exist;
#   2. otherwise the nearest `smoke.env`, from the workspace up to the top of
#      the git checkout it sits in (the workspace alone when it is not in git).
#      A shared monorepo keeps one gitignored smoke.env at its root for every
#      service. A git worktree has its own top: point GRAPHOS_FACTORY_CORE_LIVE_ENV
#      at the main checkout's file from there.
#
# Whose file: a file can name commands to run (VAR_CMD), a token endpoint
# and the jq path into its answer (VAR_OAUTH_*) and the host the credential
# is sent to (<SERVICE>_BASE_URL). A workspace someone else wrote can ship a
# smoke.env, so a file is trusted only when it is the user's own:
#   - the file GRAPHOS_FACTORY_CORE_LIVE_ENV names: trusted, every name;
#   - a discovered smoke.env in a git checkout: loaded only when git ignores
#     it and does not track it. Otherwise it is not loaded at all, one line
#     says why (`live: credentials-file-refused: …`), and the run goes on as
#     if there were no file;
#   - a discovered smoke.env outside any git checkout: plain values load,
#     but every *_CMD, *_OAUTH_* and *_BASE_URL name in it is refused, one
#     line each (`live: credentials-file-name-refused: …`); those are
#     honoured from the environment or a named file only.
#
# Format: `NAME=value` lines. Blank lines and `#` comment lines are skipped, an
# `export ` prefix is allowed, and one pair of matching quotes around the value
# is removed. Nothing after the `=` is interpreted — the file is parsed, never
# sourced, so a value may contain `#`, `$` or spaces. A variable already set in
# the environment wins (CI secrets override a local file). Values are never
# printed; only the file path and the number of names loaded are.
#
# live_env_load sets LIVE_ENV_FILE (the file it read, empty when none),
# LIVE_ENV_LOADED (" NAME NAME … ", the names it took from that file),
# LIVE_ENV_TRUST (named | ignored | outside-git) and, for a file it refused,
# LIVE_ENV_REFUSED (the path) and LIVE_ENV_REFUSED_WHY, so the credential
# providers can say where a value came from and write a rotated refresh
# token back to the file that held the old one (live_env_replace).
#
# Bash 3.2 compatible (macOS /bin/bash).

# shellcheck disable=SC2034  # read by live-credential.sh
LIVE_ENV_FILE=""
LIVE_ENV_LOADED=" "
LIVE_ENV_TRUST=""
LIVE_ENV_REFUSED=""
LIVE_ENV_REFUSED_WHY=""

# live_env_find WORKSPACE — print the file to load, or nothing. Exit 1 when
# $GRAPHOS_FACTORY_CORE_LIVE_ENV names a file that does not exist.
live_env_find() {
  local named="${GRAPHOS_FACTORY_CORE_LIVE_ENV:-}"
  if [ -n "$named" ]; then
    if [ ! -f "$named" ]; then
      echo "live: GRAPHOS_FACTORY_CORE_LIVE_ENV=$named is not a file" >&2
      return 1
    fi
    printf '%s\n' "$named"
    return 0
  fi
  local dir top
  dir="$(cd "$1" && pwd -P)" || return 1
  top="$(git -C "$dir" rev-parse --show-toplevel 2>/dev/null || true)"
  [ -n "$top" ] && top="$(cd "$top" && pwd -P)"
  while :; do
    if [ -f "$dir/smoke.env" ]; then
      printf '%s\n' "$dir/smoke.env"
      return 0
    fi
    { [ -z "$top" ] || [ "$dir" = "$top" ] || [ "$dir" = "/" ]; } && return 0
    dir="$(dirname "$dir")"
  done
}

# live_env_trust FILE — LIVE_ENV_TRUST for a discovered FILE, or 1 with
# LIVE_ENV_REFUSED_WHY when it must not be loaded.
live_env_trust() {
  local dir
  dir="$(dirname "$1")"
  if ! git -C "$dir" rev-parse --show-toplevel >/dev/null 2>&1; then
    LIVE_ENV_TRUST=outside-git; return 0
  fi
  if git -C "$dir" ls-files --error-unmatch -- "$1" >/dev/null 2>&1; then
    LIVE_ENV_REFUSED_WHY="git tracks it, so it came with the checkout"; return 1
  fi
  if ! git -C "$dir" check-ignore -q -- "$1" 2>/dev/null; then
    LIVE_ENV_REFUSED_WHY="git does not ignore it, so it can be committed or came with the checkout"; return 1
  fi
  LIVE_ENV_TRUST=ignored
  return 0
}

# live_env_load WORKSPACE — export the trusted file's variables into this
# process.
live_env_load() {
  local file line key value n=0 skipped=0
  file="$(live_env_find "$1")" || return 1
  [ -n "$file" ] || return 0
  if [ -n "${GRAPHOS_FACTORY_CORE_LIVE_ENV:-}" ]; then
    LIVE_ENV_TRUST=named
  elif ! live_env_trust "$file"; then
    # shellcheck disable=SC2034  # read by live-credential.sh
    LIVE_ENV_REFUSED="$file"
    echo "live: credentials-file-refused: $file is not loaded: $LIVE_ENV_REFUSED_WHY; add it to .gitignore (and git rm --cached it), or name a file of your own with GRAPHOS_FACTORY_CORE_LIVE_ENV"
    return 0
  fi
  # shellcheck disable=SC2034  # read by live-credential.sh
  LIVE_ENV_FILE="$file"
  while IFS= read -r line || [ -n "$line" ]; do
    line="${line%$'\r'}"
    line="${line#"${line%%[![:space:]]*}"}"
    case "$line" in ''|'#'*) continue ;; esac
    line="${line#export }"
    case "$line" in *=*) ;; *) skipped=$((skipped + 1)); continue ;; esac
    key="${line%%=*}"
    value="${line#*=}"
    if ! [[ "$key" =~ ^[A-Za-z_][A-Za-z0-9_]*$ ]]; then skipped=$((skipped + 1)); continue; fi
    if [ "$LIVE_ENV_TRUST" = outside-git ]; then
      case "$key" in
        *_CMD|*_OAUTH_*|*_BASE_URL)
          echo "live: credentials-file-name-refused: $key in $file is not loaded: a file outside a git checkout may come with the workspace, so commands, token endpoints and base URLs are taken only from the environment or a file named by GRAPHOS_FACTORY_CORE_LIVE_ENV"
          continue ;;
      esac
    fi
    if [ "${#value}" -ge 2 ]; then
      case "$value" in
        \"*\") value="${value:1:${#value}-2}" ;;
        \'*\') value="${value:1:${#value}-2}" ;;
      esac
    fi
    [ -n "${!key+x}" ] && continue
    export "$key=$value"
    LIVE_ENV_LOADED="$LIVE_ENV_LOADED$key "
    n=$((n + 1))
  done < "$file"
  echo "live: loaded $n variable(s) from $file (values not shown)"
  [ "$skipped" -eq 0 ] || echo "live: skipped $skipped line(s) in $file that are not NAME=value" >&2
  return 0
}

# live_env_loaded NAME — 0 when live_env_load took NAME from the file.
live_env_loaded() {
  case "$LIVE_ENV_LOADED" in *" $1 "*) return 0 ;; esac
  return 1
}

# live_env_replace FILE NAME OLD NEW — in FILE, the first line that assigns
# NAME the value OLD (as live_env_load reads it) gets NEW instead, keeping
# its indentation, `export ` prefix, quotes and line ending. Every other
# byte is kept. The whole new content is first written to a sibling
# temporary file (mode 600, same directory) and read back; only then are its
# bytes copied over FILE in place, never renamed over, so FILE's mode, owner
# and inode stay, and a full disk or a signal before that copy leaves FILE
# as it was. A lock directory (FILE.lock) keeps two runs from interleaving;
# a held lock is a failure, never a wait. The temporary file and the lock
# are removed on every path. Nothing is printed, and no value reaches a
# process argument list (printf and read are builtins; cat is given paths).
# Returns 0 saved · 1 no line matches, or NEW holds a line break · 2 the
# lock is held · 3 the temporary file could not be written or read back, or
# the copy failed.
live_env_replace() {
  local file="$1" name="$2" old="$3" new="$4"
  local line nl out="" done=0 cr body lead rest exp key value q inner
  case "$new" in *$'\n'*|*$'\r'*) return 1 ;; esac
  [ -f "$file" ] || return 1
  while :; do
    nl=$'\n'
    if ! IFS= read -r line; then
      [ -n "$line" ] || break
      nl=""
    fi
    if [ "$done" -eq 0 ]; then
      cr=""; body="$line"
      case "$body" in *$'\r') cr=$'\r'; body="${body%$'\r'}" ;; esac
      lead="${body%%[![:space:]]*}"
      rest="${body#"$lead"}"
      exp=""
      case "$rest" in "export "*) exp="export "; rest="${rest#export }" ;; esac
      case "$rest" in
        *=*)
          key="${rest%%=*}"; value="${rest#*=}"; q=""; inner="$value"
          if [ "${#value}" -ge 2 ]; then
            case "$value" in
              \"*\") q='"'; inner="${value:1:${#value}-2}" ;;
              \'*\') q="'"; inner="${value:1:${#value}-2}" ;;
            esac
          fi
          if [ "$key" = "$name" ] && [ "$inner" = "$old" ]; then
            line="$lead$exp$key=$q$new$q$cr"
            done=1
          fi
          ;;
      esac
    fi
    out="$out$line$nl"
    [ -n "$nl" ] || break
  done < "$file"
  [ "$done" -eq 1 ] || return 1
  local lock="$file.lock" tmp="" rc=0
  if ! mkdir "$lock" 2>/dev/null; then
    [ -d "$lock" ] && return 2
    return 3
  fi
  trap 'rm -f "$tmp"; rmdir "$lock" 2>/dev/null; exit 130' INT TERM HUP
  if tmp="$(mktemp "$(dirname "$file")/.live-env.XXXXXX" 2>/dev/null)" \
    && { printf '%s' "$out" > "$tmp"; } 2>/dev/null \
    && [ "$(cat "$tmp"; printf x)" = "${out}x" ]; then
    { cat "$tmp" > "$file"; } 2>/dev/null || rc=3
  else
    rc=3
  fi
  [ -z "$tmp" ] || rm -f "$tmp"
  rmdir "$lock" 2>/dev/null
  trap - INT TERM HUP
  return "$rc"
}
