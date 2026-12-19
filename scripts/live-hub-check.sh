#!/usr/bin/env bash
# Live hub check (M1A-016b, M0-011b; docs/spikes/sandbox-lifecycle.md "Live hub check"): starts a
# sandbox runner through a deployed hub, waits for its machine to come online, lets it sleep when
# idle, wakes it, waits for it to come online again, and stops it. About 2 minutes of container
# time on the hub's default instance.
#
#   HUB=https://<your hub> scripts/live-hub-check.sh
#
# Settings (environment):
#   HUB             the hub's URL; default: the hub of the macOS Keychain session (below)
#   IMAGE           what to start: a registered tag (GET /v1/images), `workspace` (the Workspace
#                   Worker's own image) or empty for the org's default version (the default)
#   SLEEP_AFTER_MS  idle time before the workspace sleeps (default 30000)
#   SM_SESSION_TOKEN  an owner/admin session token (`smt_...`). Without it: the session that
#                   `sm ui login` keeps in the macOS Keychain (service `sm`, account
#                   `user-session`), else the macOS clipboard (cleared after reading).
#
# The token stays in this process's memory and goes to curl only on stdin, as a header: it is
# never printed, logged or written to disk. Needs curl, jq and python3. Exit 0 on PASS.
set -euo pipefail

SLEEP_AFTER_MS="${SLEEP_AFTER_MS:-30000}"
WS="ws_livecheck_$(date +%s)"
POLL=2

T="${SM_SESSION_TOKEN:-}"
unset SM_SESSION_TOKEN
KC_HUB=""
if [ -z "$T" ] && command -v security >/dev/null 2>&1; then
  if KC="$(security find-generic-password -s sm -a user-session -w 2>/dev/null)"; then
    T="$(printf '%s' "$KC" | jq -r '.token // empty' 2>/dev/null || true)"
    KC_HUB="$(printf '%s' "$KC" | jq -r '.hub // empty' 2>/dev/null || true)"
    unset KC
  fi
fi
if [ -z "$T" ] && command -v pbpaste >/dev/null 2>&1; then
  T="$(pbpaste | tr -d '[:space:]')"
  printf '' | pbcopy
fi
case "$T" in
  smt_*) ;;
  *)
    echo "FAIL: no hub session found (set SM_SESSION_TOKEN, run sm ui login, or copy a smt_ session token). Nothing was called."
    exit 2
    ;;
esac
HUB="${HUB:-$KC_HUB}"
HUB="${HUB%/}"
[ -n "$HUB" ] || { echo "FAIL: set HUB to the hub's URL. Nothing was called."; exit 2; }
if [ -n "$KC_HUB" ] && [ "${KC_HUB%/}" != "$HUB" ]; then
  echo "NOTE: the Keychain session is for $KC_HUB"
fi

now_ms() { python3 -c 'import time;print(int(time.time()*1000))'; }
api() { # method path [json-body]
  local m="$1" p="$2" b="${3:-}"
  if [ -n "$b" ]; then
    printf 'Authorization: Bearer %s\n' "$T" | curl -sS -X "$m" -H @- -H 'content-type: application/json' --data "$b" -w '\n%{http_code}' "$HUB$p"
  else
    printf 'Authorization: Bearer %s\n' "$T" | curl -sS -X "$m" -H @- -w '\n%{http_code}' "$HUB$p"
  fi
}
body() { sed '$d'; }
code() { tail -n1; }

presence() { # machine_id -> presence
  api GET /v1/machines | body | jq -r --arg id "$1" '(.machines // .)[]? | select(.machine_id==$id or .id==$id) | (.presence | if type=="object" then .state else . end) // "unknown"' | head -n1
}
wait_presence() { # machine_id want timeout_s -> prints ms waited
  local id="$1" want="$2" limit="$3" t0 p
  t0=$(now_ms)
  while :; do
    p="$(presence "$id")"
    if [[ " $want " == *" $p "* ]]; then echo $(( $(now_ms) - t0 )); return 0; fi
    if (( ($(now_ms) - t0) / 1000 > limit )); then echo "timeout(last=$p)"; return 1; fi
    sleep "$POLL"
  done
}

MID=""
cleanup() {
  if [ -n "$MID" ] && [ -n "${T:-}" ]; then
    api DELETE "/v1/workspaces/$WS/runner" >/dev/null 2>&1 || true
  fi
  unset T
}
trap cleanup EXIT

echo "hub: $HUB"
echo "workspace: $WS  sleep_after_ms: $SLEEP_AFTER_MS"

IMG_JSON="$(api GET /v1/images)"
[ "$(echo "$IMG_JSON" | code)" = 200 ] || { echo "FAIL: GET /v1/images -> $(echo "$IMG_JSON" | code): $(echo "$IMG_JSON" | body | head -c 300)"; exit 1; }
IMAGE="${IMAGE:-}"
echo "image: ${IMAGE:-(the default, $(echo "$IMG_JSON" | body | jq -r '.default // "none"'))}"
if [ -n "$IMAGE" ]; then
  START_BODY="$(jq -cn --arg image "$IMAGE" --argjson after "$SLEEP_AFTER_MS" '{image: $image, sleep_after_ms: $after}')"
else
  START_BODY="$(jq -cn --argjson after "$SLEEP_AFTER_MS" '{sleep_after_ms: $after}')"
fi

# 1. start
t0=$(now_ms)
S="$(api POST "/v1/workspaces/$WS/runner" "$START_BODY")"
start_call=$(( $(now_ms) - t0 ))
[ "$(echo "$S" | code)" = 200 ] || { echo "FAIL: start -> $(echo "$S" | code): $(echo "$S" | body | head -c 400)"; exit 1; }
MID="$(echo "$S" | body | jq -r .machine_id)"
echo "start: 200 in ${start_call} ms, machine $MID, state $(echo "$S" | body | jq -r .state), image $(echo "$S" | body | jq -r .image)"
online1=$(wait_presence "$MID" "online" 240) || { echo "FAIL: not online after start ($online1)"; exit 1; }
echo "online after start: $(( start_call + online1 )) ms from the start call"
KIND="$(api GET /v1/machines | body | jq -r --arg id "$MID" '(.machines // .)[]? | select(.machine_id==$id or .id==$id) | .kind // "?"' | head -n1)"
echo "machine kind: $KIND"

# 2. idle -> asleep
asleep=$(wait_presence "$MID" "asleep offline" 300) || { echo "FAIL: did not go to sleep ($asleep)"; exit 1; }
echo "asleep: ${asleep} ms after it came online (sleep_after_ms $SLEEP_AFTER_MS)"

# 3. wake
t2=$(now_ms)
W="$(api POST "/v1/workspaces/$WS/runner/wake")"
wake_call=$(( $(now_ms) - t2 ))
[ "$(echo "$W" | code)" = 200 ] || { echo "FAIL: wake -> $(echo "$W" | code): $(echo "$W" | body | head -c 400)"; exit 1; }
WMID="$(echo "$W" | body | jq -r .machine_id)"
echo "wake: 200 in ${wake_call} ms, machine $WMID, restored $(echo "$W" | body | jq -c .restored), DO wake_ms $(echo "$W" | body | jq -r .wake_ms)"
[ "$WMID" = "$MID" ] || echo "NOTE: wake answered a different machine id"
online2=$(wait_presence "$MID" "online" 240) || { echo "FAIL: runner did not reconnect after wake ($online2)"; exit 1; }
echo "online again after wake: $(( wake_call + online2 )) ms from the wake call"

# 4. stop
t3=$(now_ms)
D="$(api DELETE "/v1/workspaces/$WS/runner")"
echo "stop: $(echo "$D" | code) in $(( $(now_ms) - t3 )) ms, $(echo "$D" | body | jq -c '{state, was_running}')"
MID_DONE="$MID"; MID=""
gone=$(wait_presence "$MID_DONE" "offline asleep unknown" 60) && echo "after stop: presence $(presence "$MID_DONE") (${gone} ms)"
echo "PASS"
