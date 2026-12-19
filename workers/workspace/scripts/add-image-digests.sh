#!/usr/bin/env bash
# Adds registered workspace image versions to the Workspace Worker's image map before a deploy:
#
#   scripts/add-image-digests.sh <preview|production> sha256:<64 hex>...
#
# Each digest becomes the named image `v-<hex>` = registry.cloudflare.com/<account>/sm-workspace@<digest>
# (the repository .github/workflows/workspace-image.yml pushes to) in that environment's
# `containers[0].images` in wrangler.jsonc (or $CONFIG). The container runtime only starts
# registry images that wrangler prepared for the Worker's container application at deploy, so a
# version registered in the hub (M4-001) starts only once it is deployed this way; the Worker then
# maps the digest the hub sends to it (src/sandbox.ts `resolveImage`). Needs CLOUDFLARE_ACCOUNT_ID
# (a secret: the account id is never written to the repository). No digests: nothing to do.
set -euo pipefail

env_name="${1:-}"
shift || true
[[ "$env_name" == preview || "$env_name" == production ]] || { echo "usage: $0 <preview|production> sha256:<hex>..." >&2; exit 1; }
: "${CLOUDFLARE_ACCOUNT_ID:?CLOUDFLARE_ACCOUNT_ID is required}"
config="${CONFIG:-wrangler.jsonc}"

entries=""
seen=" "
n=0
for digest in "$@"; do
  [[ "$digest" =~ ^sha256:([0-9a-f]{64})$ ]] || { echo "not a digest: $digest" >&2; exit 1; }
  [[ "$seen" == *" $digest "* ]] && continue
  seen+="$digest "
  n=$((n + 1))
  entries+="            \"v-${BASH_REMATCH[1]}\": { \"image\": \"registry.cloudflare.com/$CLOUDFLARE_ACCOUNT_ID/sm-workspace@$digest\" },\n"
done
[ "$n" -gt 0 ] || { echo "no image digests to add"; exit 0; }
# Wrangler allows 100 named images; the env already has one or two.
[ "$n" -le 90 ] || { echo "too many image digests ($n, at most 90)" >&2; exit 1; }

tmp="$(mktemp)"
awk -v env="\"$env_name\": {" -v add="$entries" '
  index($0, env) { inenv = 1 }
  { print }
  inenv && !done && index($0, "\"images\": {") { printf "%s", add; done = 1 }
  END { if (!done) exit 1 }
' "$config" > "$tmp" || { rm -f "$tmp"; echo "no images map in env.$env_name of $config" >&2; exit 1; }
mv "$tmp" "$config"
echo "added $n image version(s) to env.$env_name"
