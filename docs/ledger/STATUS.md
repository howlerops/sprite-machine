# Ledger status

_Rewritten by `scripts/ledger-status.py` on every ledger commit._

done 295/354 (60 dropped) · in-flight M2-003g, UX-001, UX-002, UX-003, UX-005, M7-016, UX-004 · blocked 8 (human: M0-014, M0-020, M1A-016b, M2B-020, M6-002, M2-003h, M7-005a) · attempts 179/400

## Per phase

| Phase | Items | Done | In flight |
| ----- | ----- | ---- | --------- |
| P0 | 12 | 12 | 0 |
| P1 | 37 | 37 | 0 |
| P2 | 81 | 78 | 0 |
| P3 | 69 | 68 | 1 |
| P4 | 86 | 57 | 6 |
| P5 | 36 | 28 | 0 |
| P6 | 28 | 14 | 0 |
| P7 | 5 | 1 | 0 |

## P2 open items

| Item | Owner | Lane | Status | Title |
| ---- | ----- | ---- | ------ | ----- |
| M2B-006b | worker | rust | blocked | Confirm goose ACP invocation (goose acp) against a real goose binary; a real session/new per harness with logins |
| M2B-020 | human | rust | blocked | Real-device check: Herdr phone app on your laptop omp session, plus a push approval from the hub |
| M7-005a | human | rust | blocked | Run sm under a real Herdr (hc) on your Mac or Linux box: the sm template opens a pane, its status dot follows the agent |

## P3 open items

| Item | Owner | Lane | Status | Title |
| ---- | ----- | ---- | ------ | ----- |
| M2-003g | leader | rust | review | Email magic-link sign-in for one allowed address (SIGNIN_EMAIL) replaces GitHub sign-in, the browser device code and the sm rc sign-in links |

## P4 open items

| Item | Owner | Lane | Status | Title |
| ---- | ----- | ---- | ------ | ----- |
| M0-013 | leader | rust | todo | Sandbox spike: outbound-handler credential injection (api.anthropic.com, api.github.com), enableInternet false allowlist, denied-host log |
| M0-020 | human | rust | blocked | Add a model API key to Cloudflare Secrets Store |
| M1A-010 | worker | rust | todo | Workspace DO lifecycle: keep running during turns and pending approvals, idle → backup → stop, wake → restore → runner reattach |
| M1A-011 | worker | rust | todo | Previews on our hostnames via the Workspace DO + hub-signed URLs |
| M1A-012 | worker | rust | todo | Sandbox checkpoints: DirectoryBackup per turn + shadow-git commit; keep last K = 20; restore into the running sandbox |
| M1A-016b | human | rust | blocked | Live check: the hub starts a sandbox runner from the workspace image and its machine goes online |
| M1A-017 | leader | rust | todo | E2E on the deployed preview env: claude-agent-acp in a sandbox with outbound-handler key injection, driven through the hub |
| M2-review | leader | rust | todo | M2 exit review |
| M4-002 | worker | rust | todo | hub: workspace create = Workspace DO start + egress allowlist + instance size + admission against account limits |
| M4-003 | worker | rust | todo | hub: workspace from GitHub repo/branch/issue |
| M4-004 | worker | rust | todo | Credential injection: per-workspace hostname + path scoped keys from Secrets Store via the outbound handler |
| M4-005 | worker | rust | todo | Checkpoint timeline: list backups, restore, fork into a new sandbox, compare |
| M4-006 | worker | rust | todo | hub: exec/fs/terminal through the runner + Workspace DO terminals; previews |
| M4-007 | worker | rust | todo | Managed agent launch API |
| M4-008 | worker | rust | todo | Auto-allow presets evaluated in the sidecar |
| M4-009 | worker | rust | todo | Reaper: retention, TTL archive (latest backup kept in R2, sandbox deleted), restore, budgets |
| M4-010 | leader | rust | todo | Exfiltration E2E against the outbound handler + threat model doc |
| M2B-016 | worker | rust | todo | Handoff: Continue in cloud (local → sandbox workspace) |
| M2B-017 | worker | rust | todo | Handoff: Pull to my computer (cloud → local) |
| M4-review | leader | rust | todo | M4 exit review |
| M2-003h | human | rust | blocked | Set the hub's SIGNIN_EMAIL secret and bring up hub.howlerops.com (email sign-in, M2-003g) |
| UX-001 | worker | client | review | UI rebuild phase 1: the standard's tokens, fonts and components, the two-pane shell and phone home, sign-in |
| UX-002 | worker | client | review | UI rebuild phase 2: session, approvals, machines, approve a computer, members, settings, keyboard |
| UX-003 | worker | client | review | UI rebuild phase 3: load and apply the UI profile (hub, cache, local folder), safe mode, reset |
| UX-005 | worker | client | review | UI mods on the local hosts: mods/<slot>/<name>.js in a QuickJS sandbox of their own (an nshm in ui/ext), five slots, local only |
| M7-011 | worker | rust | todo | Workspace image ships omp (Bun) and hc; a sandbox shows up as a Herdr machine via sm connect |
| M7-012 | worker | client | todo | nsh app: sandbox screens (checkpoint timeline, terminal, files, preview and lifecycle, credentials and egress allowlist); was M4-011a-e |
| M7-016 | worker | rust | review | hub: the UI profile ("make it yours", ux/standard.md §11): ui/schema JSON Schemas and defaults, the hub check (schemas, contrast floor, Needs you, secrets, 256 KB) and /v1/ui/profile routes |
| UX-004 | worker | rust | review | `sm ui init|check|push|pull|reset|path|login|logout`: the UI as plain files in ~/.config/sprite-machine/ui with an AGENTS.md (ux/standard.md §11, the CLI side of M7-016) |

## P5 open items

| Item | Owner | Lane | Status | Title |
| ---- | ----- | ---- | ------ | ----- |
| M1A-015 | worker | rust | todo | A2A TCK against the hub A2A edge under wrangler dev (pinned commit) |
| M1A-review | leader | rust | todo | M1a exit review |
| M5-007 | worker | rust | todo | MCP injection via session/new + outbound-handler auth + native fallback |
| M5-008a | worker | rust | todo | Conformance runner framework + claude |
| M5-008b | worker | rust | todo | Conformance: codex, opencode, pi, gemini, goose |
| M5-015 | worker | client | todo | Usage/cost dashboard (Cloudflare container usage + model spend) |
| M5-017 | worker | rust | todo | ACP v2 (draft) adapter behind feature flag |
| M7-013 | worker | client | todo | nsh app: Loadout picker/editor, saved prompts, harness matrix, onboarding (model key, BYO A2A), agents list; was M5-016, M3-003b, M3-012b |

## P6 open items

| Item | Owner | Lane | Status | Title |
| ---- | ----- | ---- | ------ | ----- |
| M0-014 | human | rust | blocked | Provide VPN test credentials |
| M0-015 | leader | rust | todo | Sandbox spike: Tailscale over DERP through the outbound handler; WireGuard via boringtun |
| M0-review | leader | rust | todo | M0 exit review |
| M5-010 | worker | rust | todo | netprofile: wireguard (boringtun) + SOCKS |
| M5-011 | worker | rust | todo | netprofile: tailnet + gateway profiles (per spike outcome) |
| M5-012 | worker | rust | todo | Cloudflare Tunnel + Access path (+ non-HTTP fallback gateway image) |
| M5-review | leader | rust | todo | M5 exit review |
| M5C-006b | worker | rust | todo | Flow DO runs run steps through the runner exec over the tunnel |
| M5C-008 | worker | rust | todo | Workspace strategies: shared, worktree-per-branch, sandbox-per-branch + merge step |
| M5C-009c | worker | rust | todo | Workspace container time of a flow run counts toward budget.usd |
| M5C-014 | worker | rust | todo | Built-in templates incl. ledger (leader/worker/review) |
| M5C-017 | worker | rust | todo | E2E: ledger template completes a toy goal with fixture agents |
| M5C-review | leader | rust | todo | M5c exit review |
| M7-014 | worker | client | todo | nsh app: flow run graph view, ledger board, flow editor and template gallery; was M5C-015/016 |

## P7 open items

| Item | Owner | Lane | Status | Title |
| ---- | ----- | ---- | ------ | ----- |
| M6-001 | worker | rust | todo | GitHub PR flow via the outbound-handler GitHub credential |
| M6-002 | human | rust | blocked | Provide a Cloudflare account-scoped deploy token for promotion |
| M6-003 | worker | rust | todo | Promote a workspace service to Cloudflare Workers/Containers via wrangler |
| M6-review | leader | rust | todo | M6 exit review |

## Waiting on the human

| Item | Phase | Needed |
| ---- | ----- | ------ |
| M0-014 | P6 | Add TS_AUTHKEY (ephemeral, pre-authorized Tailscale key) and WG_TEST_PEER (a WireGuard peer config with a public hostname endpoint) as environment secrets; restart the session. |
| M0-020 | P4 | Cloudflare dashboard → Secrets Store (account level) → create a store if there is none → Create secret: a name such as ANTHROPIC_API_KEY, the value = your model API key (e.g. Anthropic), scope Workers. Tell the leader only the secret name and the store id. Never paste the key into chat. The Workspace DO outbound handler injects it for api.anthropic.com (plan §4.3); it never enters a sandbox. |
| M1A-016b | P4 | From your Mac, signed in with `sm ui login` as an org owner or admin (or with SM_SESSION_TOKEN set, on any OS): `HUB=<hub URL> scripts/live-hub-check.sh` with IMAGE unset (the org's default version) or set to a registered tag. PASS means the start answered 200 and the machine came online with kind sandbox; the script then also checks sleep, wake and stop. docs/spikes/sandbox-lifecycle.md (Live hub check). |
| M2B-006b | P2 | On a machine with goose installed (github.com/block/goose releases), run `goose --version` and start `goose acp`, send one ACP initialize line ({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{}}}) and paste the first reply line. The leader could not run a downloaded goose binary here (permission check). The other five harnesses answered initialize in M2B-006a; session/new with a real login is covered by the real-device check M2B-020. |
| M2B-020 | P2 | After the hub is deployed (M2-015d): install sm and omp on your laptop (`sm setup`), run `sm login` and approve it on your phone, run `sm rc` in a real repo and start omp in a Herdr pane. On your phone, open the session in the Herdr app and in the hub page, answer one approval from the push notification, close the laptop lid and reopen. Note any gaps. |
| M6-002 | P7 | Create a Cloudflare API token scoped to the promotion target account (it may be a different account from the hub's): Account → Workers Scripts Edit, Containers Edit (or "Cloudchamber"), Workers R2 Storage Edit and D1 Edit if the promoted service uses them; Zone → Workers Routes Edit only for a custom domain. Enter it in the app's org settings (stored encrypted, M2-002). Record its scopes (no secret) in docs/ops/deploy-tokens.md. Never paste it into chat. |
| M2-003h | P4 | After M2-003g is merged and deployed: from crates/hub run `wrangler secret put SIGNIN_EMAIL --env production` and type the address (never commit it). The deploy creates the Custom Domain hub.howlerops.com (howlerops.com must be a zone on the same Cloudflare account). Optionally set the repo variable HUB_URL to https://hub.howlerops.com. Open https://hub.howlerops.com, enter the address, follow the mailed link. The A2A Worker's old GitHub secrets/vars (GITHUB_CLIENT_SECRET, GITHUB_CLIENT_ID, BOOTSTRAP_OWNER_GITHUB_LOGIN) can be deleted. |
| M7-005a | P2 | Install Herdr (hc) on your Mac or Linux box, then follow spikes/herdr/README.md: add the sm template, open a pane, run a prompt and an approval in it, and watch the status dot. Note anything that looks wrong. |
