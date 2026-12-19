# Sandbox spike: idle sleep, keep-alive and wake (M0-011)

Run: sandbox-spike workflow run 50373754328 (2026-12-18, main 4ec5616, which holds PR 81),
`cli spike sandbox-lifecycle --env preview --sleep-after-s 30 --instance standard-2`, on the
preview Worker `sm-workspace-preview` (docs/ops/preview-env.md). Full JSON: the run's job
summary and its `sandbox-lifecycle` artifact.

| | |
|---|---|
| Instance | `standard-2` |
| Sleep time | `sleepAfterMs` 30 000 (the default is 10 minutes) |
| State | a small tree in /workspace/spike written as `harness`, and `/home/runner/.sm/spike-state` (where the runner keeps its resume token) |
| Mode | idle (`StartMode::Idle`): the container runs without `sm`, so no tunnel is involved |
| Result | passed: kept awake while touched, slept on its own, woke with the same content hash |

## Timings

| Step | ms |
|---|---|
| Cold start | 26 289 |
| Last touch to asleep (sleep time 30 000) | 31 664 |
| Sleep backup of /workspace | 877 |
| Sleep backup of /home/runner/.sm | 525 |
| Stop | 146 |
| Wake call, as the client sees it | 795 |
| Wake, as the DO measures it (start, restore 2 directories, ready) | 706 |
| Wake to ready, as the client sees it | 862 |

## How it works

- **Sleep.** The Workspace DO sets an alarm `sleepAfterMs` after the last activity it sees. When
  it fires it backs up `/workspace` and `/home/runner/.sm` (name `sleep`) and stops the
  container. A failed backup logs `sleep_failed` and tries again a minute later, so a workspace
  is never stopped without its backup.
- **Keep-alive during a turn.** The DO sees its own RPCs but not the runner's work, which goes
  over the tunnel to the Machine DO. So the Machine DO of a sandbox machine calls the Workspace
  DO's `touch` when work passes through: a command pushed down, or a runner frame that carries
  work (`event`, `command_result`, `exec_out`, `relay_*`...). Pings, acks and presence do not
  count. Touches are throttled to one per 30 s. In the spike, five touches over 45 s (1.5 times
  the sleep time) kept it running.
- **Wake.** `POST /v1/workspaces/{id}/runner/wake` (admin) checks the workspace is asleep, mints
  a new short-lived credential and has the Machine DO keep the runner's resume token, then
  calls the DO's `wake`: start, restore both backups, and in runner mode `touch
  /home/runner/.sm-woke` so `sm --host sandbox` waits for the restore before it reads its state.
  A failed wake revokes the new credential and the workspace stays asleep.
- **Stop.** A stop after a wake deletes the sleep backups; a stop while asleep keeps them.

## Live hub check (M0-011b, M1A-016b)

The spike above runs in idle mode against the preview Worker alone. The runner's side (start
from the hub, its machine online, sleep, wake with its resume token, online again) is checked
on a deployed hub with `scripts/live-hub-check.sh`, run by an org owner or admin:

```
HUB=https://<hub> scripts/live-hub-check.sh                 # the org's default image version
HUB=https://<hub> IMAGE=workspace scripts/live-hub-check.sh # the Workspace Worker's own image
```

The session token comes from `SM_SESSION_TOKEN` (any OS), else on macOS from the Keychain entry
`sm`/`user-session` that `sm ui login` writes (which also names the hub, so `HUB` may be left
out), else from the macOS clipboard (cleared after). It is sent to curl only on stdin and never
printed. `IMAGE` is a registered tag (`GET /v1/images`), `workspace`, or unset for the default;
`SLEEP_AFTER_MS` (default 30000) is the idle time. It prints each step's time and `PASS`, and
stops the workspace (revoking its credential) on the way out, also after a failure.

**Run 2026-12-19, production hub, from Jacob's Mac** (image `workspace` = main 2842901,
`sleep_after_ms` 30000): PASS.

| Step | Time |
| --- | ---: |
| `POST /v1/workspaces/{id}/runner` answers 200 | 1.07 s |
| Machine online (kind `sandbox`), from the start call | 23.2 s |
| Asleep, from the start call | ~30 s |
| `POST .../runner/wake` answers 200 (2 directories restored, DO wake 740 ms) | 1.52 s |
| Machine online again (same machine id), from the wake call | 1.87 s |
| `DELETE .../runner` answers 200, machine revoked | 1.11 s |

The same run with the registered tag (`IMAGE=2026.12.18-2842901c91ad`) answered 200 but the
machine never came online: the hub passed the tag through, the container runtime refused it
(`Image reference must be digest-pinned`) after `start()` had returned, and nothing waited for
that. Both are fixed (below); the start now answers the error and revokes the credential.

## Image references

What a runner start's `image` may be, and what the container is started from:

| The hub is asked for | The hub sends the Workspace DO | The Workspace Worker starts |
| --- | --- | --- |
| a tag registered in `GET /v1/images` (M4-001) | its digest, `sha256:<64 hex>` | the reference in `ctx.container.images` pinned at that digest; one not deployed with the Worker is `400 invalid_argument` |
| nothing (`image` left out) | the org's default version's digest | as above; no default is `400` |
| a name in wrangler's `images` map (`workspace`) | the name | `ctx.container.images[name]` (digest-pinned by wrangler at deploy) |
| a full `registry.cloudflare.com/…@sha256:…` | unchanged | unchanged |
| anything else | unchanged | refused before anything starts: `400 invalid_argument`, credential revoked |

**A registered version must be deployed with the Workspace Worker.** The container runtime
starts only registry images that wrangler prepared for the Worker's container application, which
it does at deploy for the images in its `images` map; the preview probe showed a reference to an
image pushed to `sm-workspace` but not in the map fails with `Image not found. Please, make sure
you have pushed the image, you have set a digest on it, and have created an application with
it`, and starts once it is in the map (`sandbox-spike` runs 50515386325 and 50516584584). So
`deploy-workspace.yml` runs `workers/workspace/scripts/add-image-digests.sh production
$WORKSPACE_IMAGE_DIGESTS` before `wrangler deploy`: each digest in the repo variable
`WORKSPACE_IMAGE_DIGESTS` (space-separated) becomes the named image `v-<hex>` =
`registry.cloudflare.com/<account>/sm-workspace@<digest>`, with the account id from the
`CLOUDFLARE_ACCOUNT_ID` secret (it is not in the repo). After `cli image release` registers a
version, add its digest to the variable and run `deploy-workspace`.

The DO persists what the hub sent (a digest or a name) and a wake starts it again, so a
workspace started from a registered version wakes on the same image (as long as that version
stays in the variable).

A start then waits for the container: `start()` returns once its options are checked, and a
container that fails afterwards shows only in `monitor()`. The Worker races `monitor()` against
an `exec` (which waits for startup), at most 60 s: a failure or exit fails the RPC
(`502 sandbox_error`) and the hub revokes the new credential; a start still going after 60 s
counts as started. `sandbox-spike.yml` spike `image-probe` (`workers/workspace/scripts/image-probe.sh`)
checks all of this on the preview Worker.

**Probe run 50518426013** (2026-12-19, this branch, `standard-1`, digest of the registered
`2026.12.18-2842901c91ad` deployed with `add-image-digests.sh preview`): PASS.

| Case | Answer | Time |
| --- | --- | ---: |
| hub tag `2026.12.18-probe` | 400 `invalid_argument` | 0.08 s |
| registered digest (as the hub sends it): start, exec, stop | 200, 200, 200 | 1.34 s start |
| the same as a full registry reference | 200, 200, 200 | 0.55 s start |
| a digest not deployed with the Worker | 400 `invalid_argument` | 0.08 s |
| a full reference to an image not in the registry | 502 `sandbox_error` (`Image not found…`), stopped after | 0.46 s |
| `workspace` (built by wrangler): start, exec, stop | 200, 200, 200 | 18.8 s start |

## Not covered here

- **Silent long tool calls.** A tool call that sends nothing for longer than the sleep time
  can still be put to sleep under it. The default sleep time is 10 minutes; a longer
  `sleep_after_ms` on start is the answer for such work.
