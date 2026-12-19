#!/usr/bin/env bash
# The image-reference probe (sandbox-spike.yml, spike `image-probe`): checks on the deployed
# preview Worker which images a start accepts (src/sandbox.ts `resolveImage`) and that a container
# that fails to start fails the start. Short idle (`sleep infinity`) starts on INSTANCE:
#
# - a hub tag (`2026.12.18-probe`)                 -> 400 invalid_argument, nothing started;
# - `DIGEST`, as the hub sends a registered version (the workflow deployed it with
#   scripts/add-image-digests.sh)                  -> 200, exec answers, stop;
# - the same as a full registry reference          -> 200, exec answers, stop;
# - a digest not deployed with the Worker          -> 400 invalid_argument;
# - a full reference to an image not in the registry -> an error from the container runtime
#   (it used to answer 200), and the workspace is stopped after;
# - `workspace` (wrangler's image map)             -> 200, exec answers, stop.
#
# Prints one JSON object. Needs SM_SPIKE_URL, SM_SPIKE_TOKEN, DIGEST (sha256:<64 hex>) and
# CLOUDFLARE_ACCOUNT_ID; INSTANCE defaults to standard-2 (the image needs a 4 GB disk).
set -euo pipefail

[[ "${DIGEST:-}" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo "DIGEST must be sha256:<64 hex>" >&2; exit 1; }
: "${SM_SPIKE_URL:?}" "${SM_SPIKE_TOKEN:?}" "${CLOUDFLARE_ACCOUNT_ID:?}"
INSTANCE="${INSTANCE:-standard-2}"

ws="sm-probe-$(openssl rand -hex 4)"
body=$(mktemp)
trap 'rm -f "$body"' EXIT

# rpc <method> <json> -> prints "<status> <seconds>", the body in $body. The token goes on stdin.
rpc() {
  printf 'header = "authorization: Bearer %s"\n' "$SM_SPIKE_TOKEN" |
    curl -sS -K - -o "$body" -w '%{http_code} %{time_total}' -X POST \
      -H 'content-type: application/json' --data "$2" "$SM_SPIKE_URL/w/$ws/rpc/$1"
}

start() {
  rpc start "{\"image\":\"$1\",\"instance\":\"$INSTANCE\",\"mode\":\"idle\"}"
}

results=()
fail=0
record() { # name status-line expected-status ("any", "!200" or a status)
  local code=${2% *} secs=${2#* }
  local err
  err=$(jq -c '.error // null' "$body" 2>/dev/null || echo null)
  results+=("{\"case\":\"$1\",\"status\":$code,\"seconds\":$secs,\"error\":$err}")
  case "$3" in
    any) ;;
    '!200') [[ "$code" != 200 ]] || fail=1 ;;
    *) [[ "$code" == "$3" ]] || fail=1 ;;
  esac
  [[ "$code" == 200 ]]
}

# start <name> <image> <expected>: start, and when it answered 200, exec and stop.
probe() {
  if record "$1" "$(start "$2")" "$3"; then
    record "$1_exec" "$(rpc exec '{"cmd":["uname","-a"]}')" 200 || true
  fi
  record "$1_stop" "$(rpc stop '{}')" 200 || true
}

# Right after `wrangler secret put` some requests still reach the version without HTTP_TOKEN
# (404): wait for five 200s in a row first.
ok=0
for _ in $(seq 1 60); do
  if [[ "$(rpc status '{}')" == 200\ * ]]; then ok=$((ok + 1)); else ok=0; fi
  [[ $ok -ge 5 ]] && break
  sleep 1
done

zero="sha256:$(printf '0%.0s' {1..64})"
record tag "$(start 2026.12.18-probe)" 400 || true
probe digest "$DIGEST" 200
probe full_ref "registry.cloudflare.com/$CLOUDFLARE_ACCOUNT_ID/sm-workspace@$DIGEST" 200
record undeployed_digest "$(start "$zero")" 400 || true
record missing_image "$(start "registry.cloudflare.com/$CLOUDFLARE_ACCOUNT_ID/sm-workspace@$zero")" '!200' || true
record missing_status "$(rpc status '{}')" 200 || true
[[ "$(jq -r '.value.state // empty' "$body")" == stopped ]] || fail=1
rpc stop '{}' >/dev/null
probe name workspace 200

printf '{"spike":"image-probe","instance":"%s","ok":%s,"cases":[%s]}\n' "$INSTANCE" \
  "$([[ $fail == 0 ]] && echo true || echo false)" "$(IFS=,; echo "${results[*]}")"
exit "$fail"
