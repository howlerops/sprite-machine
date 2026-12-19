//! The sandbox runner's short-lived machine credential (M1A-016).
//!
//! Before each start of a workspace with the runner as its main process, the hub mints a new
//! machine credential for that workspace's sandbox machine, gives only its hash to D1 and the
//! Machine DO (with an expiry), and passes the credential itself to the Workspace DO as the
//! container's `env`. Nothing here stores the credential in clear or returns it; the Workspace
//! DO passes `env` to the container and never stores it either.
//!
//! - **Rotated per start**: every start mints a new credential; the old one stops matching.
//! - **Short-lived**: it expires [`CREDENTIAL_TTL_MS`] after the start (the Machine DO refuses
//!   it afterwards); the next start mints a new one.
//! - **Revocable**: [`stop_runner`] stops the container and revokes the credential, and an admin
//!   can revoke the sandbox machine like any other (`DELETE /v1/machines/{id}`).
//!
//! The sandbox reaches the hub at [`SANDBOX_HUB_URL`]: the Workspace Worker intercepts that
//! hostname and forwards it to the hub over its `HUB` service binding.

use std::collections::BTreeMap;
use std::future::Future;

use serde_json::{Value, json};

use super::{
    InstanceType, SecretEnv, StartMode, StartRequest, StartResponse, StopRequest, WakeRequest,
    WorkspaceControl, WorkspaceError, valid_workspace_id,
};
use crate::audit::{self, Event};
use crate::auth::Principal;
use crate::db::{Db, DbError, Role};
use crate::machines::credential::{hash, new_credential};
use crate::threads::ApiError;

/// How long a sandbox runner's credential works after its start: 12 hours.
pub const CREDENTIAL_TTL_MS: u64 = 12 * 60 * 60 * 1000;

/// The hub's URL as the sandbox sees it.
pub const SANDBOX_HUB_URL: &str = "http://hub.internal";

/// The `machines.kind` of a sandbox runner.
pub const SANDBOX_KIND: &str = "sandbox";

/// The environment variable names the runner reads (`crates/runner/src/host.rs`).
pub const HUB_URL_ENV: &str = "SM_HUB_URL";
pub const MACHINE_ID_ENV: &str = "SM_MACHINE_ID";
pub const MACHINE_CREDENTIAL_ENV: &str = "SM_MACHINE_CREDENTIAL";

const NOW: &str = "strftime('%Y-%m-%dT%H:%M:%fZ', 'now')";
const MAX_NAME_CHARS: usize = 128;

/// A sandbox machine's new credential, as the Machine DO is told it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rotation<'a> {
    pub machine_id: &'a str,
    pub org_id: &'a str,
    pub credential_hash: &'a str,
    pub paired_user_id: &'a str,
    /// When the credential stops working (ms since the epoch).
    pub expires_ms: u64,
    /// The workspace the machine runs in: the DO keeps it awake while the runner works.
    pub workspace_id: &'a str,
    /// Keep the runner's resume token (a wake from sleep) rather than clear it (a fresh start).
    pub keep_resume: bool,
}

/// What the sandbox flow needs from the Machine DO.
pub trait SandboxMachines {
    /// Gives the machine a new credential hash that stops working at `expires_ms`, replacing an
    /// earlier one (and lifting an earlier revoke). Creates the object's state on first use.
    fn rotate(&self, rotation: &Rotation<'_>) -> impl Future<Output = Result<(), ApiError>>;

    /// Revokes the machine: its credential stops working and a live tunnel closes.
    fn revoke(&self, machine_id: &str) -> impl Future<Output = Result<(), ApiError>>;
}

/// The sandbox machine of `workspace_id` in `org_id`: `mch_ws_` and 24 hex characters of the
/// SHA-256 of both, so the same workspace always gets the same machine and two orgs never share
/// one (Machine DOs are named by machine id across the whole hub).
pub fn sandbox_machine_id(org_id: &str, workspace_id: &str) -> String {
    let digest = hash(&format!("{org_id}\n{workspace_id}"));
    format!("mch_ws_{}", &digest[..24])
}

/// The name of `workspace_id`'s Workspace DO in `org_id`. The namespace is the whole hub's, so
/// the org is part of the name, as it is of the sandbox machine id.
pub fn workspace_object(org_id: &str, workspace_id: &str) -> String {
    format!("{org_id}:{workspace_id}")
}

/// The container env of a runner start. The credential appears here and nowhere else.
pub fn runner_env(machine_id: &str, credential: &str) -> SecretEnv {
    SecretEnv(BTreeMap::from([
        (HUB_URL_ENV.to_owned(), SANDBOX_HUB_URL.to_owned()),
        (MACHINE_ID_ENV.to_owned(), machine_id.to_owned()),
        (MACHINE_CREDENTIAL_ENV.to_owned(), credential.to_owned()),
    ]))
}

/// A started sandbox runner: its machine, when its credential expires and the DO's answer.
#[derive(Debug, Clone, PartialEq)]
pub struct RunnerStart {
    pub machine_id: String,
    pub expires_ms: u64,
    pub start: StartResponse,
}

impl RunnerStart {
    /// The API answer. It holds no credential.
    pub fn to_json(&self) -> Value {
        json!({
            "machine_id": self.machine_id,
            "credential_expires_ms": self.expires_ms,
            "state": self.start.state,
            "image": self.start.image,
            "instance": self.start.instance,
        })
    }
}

fn db_failure(error: DbError) -> ApiError {
    ApiError::internal(format!("sandbox machine: {error}"))
}

fn workspace_failure(error: WorkspaceError) -> ApiError {
    let status = error.code.http_status();
    ApiError::new(status, error.code.as_str(), error.message)
}

/// A new credential for `workspace_id`'s sandbox machine, already given to D1 and the Machine DO.
struct Issued {
    machine_id: String,
    credential: String,
    expires_ms: u64,
}

/// Mints a credential for the workspace's sandbox machine (creating its `machines` row, kind
/// `sandbox`, on first use) and gives the Machine DO its hash with an expiry. `keep_resume`
/// keeps the runner's resume token (a wake from sleep, M0-011).
async fn issue(
    db: &impl Db,
    machines: &impl SandboxMachines,
    caller: &Principal,
    workspace_id: &str,
    now_ms: u64,
    keep_resume: bool,
) -> Result<Issued, ApiError> {
    let machine_id = sandbox_machine_id(&caller.org_id, workspace_id);
    let credential = new_credential()?;
    let credential_hash = hash(&credential);
    let expires_ms = now_ms.saturating_add(CREDENTIAL_TTL_MS);
    let existing = crate::machines::admin::find(db, &caller.org_id, &machine_id).await?;
    match existing {
        Some(row) if row.kind != SANDBOX_KIND => {
            return Err(ApiError::new(
                409,
                "conflict",
                format!("machine {machine_id} is not a sandbox machine"),
            ));
        }
        Some(_) => {
            db.execute(
                "UPDATE machines SET credential_hash = ?, revoked_at = NULL WHERE id = ? AND org_id = ?",
                &[
                    credential_hash.as_str().into(),
                    machine_id.as_str().into(),
                    caller.org_id.as_str().into(),
                ],
            )
            .await
            .map_err(db_failure)?;
        }
        None => {
            let name: String = format!("sandbox {workspace_id}")
                .chars()
                .take(MAX_NAME_CHARS)
                .collect();
            db.execute(
                "INSERT INTO machines (id, org_id, name, kind, credential_hash) VALUES (?, ?, ?, ?, ?)",
                &[
                    machine_id.as_str().into(),
                    caller.org_id.as_str().into(),
                    name.as_str().into(),
                    SANDBOX_KIND.into(),
                    credential_hash.as_str().into(),
                ],
            )
            .await
            .map_err(db_failure)?;
        }
    }
    machines
        .rotate(&Rotation {
            machine_id: &machine_id,
            org_id: &caller.org_id,
            credential_hash: &credential_hash,
            paired_user_id: &caller.user_id,
            expires_ms,
            workspace_id,
            keep_resume,
        })
        .await?;
    Ok(Issued {
        machine_id,
        credential,
        expires_ms,
    })
}

/// After a failed start or wake the new credential went nowhere useful: make sure it never works.
async fn revoke_quietly(
    db: &impl Db,
    machines: &impl SandboxMachines,
    org_id: &str,
    machine_id: &str,
) {
    let _ = machines.revoke(machine_id).await;
    let _ = mark_revoked(db, org_id, machine_id).await;
}

fn check_admin(caller: &Principal, workspace_id: &str) -> Result<(), ApiError> {
    caller.require(Role::Admin)?;
    if !valid_workspace_id(workspace_id) {
        return Err(ApiError::invalid_request(
            "workspace id must be 1 to 128 of [A-Za-z0-9_.-]",
        ));
    }
    Ok(())
}

/// The image a runner start asks the Workspace DO for. A tag registered in the org's image
/// versions (M4-001) goes as its digest (`sha256:…`), which the Workspace Worker pins to the
/// image CI pushed (`workers/workspace/src/sandbox.ts`, `resolveImage`); no image is the org's
/// default version. Anything else (a name in the Worker's image map, such as `workspace`) goes
/// unchanged, and the Worker refuses what it cannot resolve (`400 invalid_argument`).
async fn runner_image(db: &impl Db, org_id: &str, image: Option<&str>) -> Result<String, ApiError> {
    let version = match image {
        Some(tag) => crate::images::find(db, org_id, tag).await?,
        None => Some(
            crate::images::default_version(db, org_id)
                .await?
                .ok_or_else(|| {
                    ApiError::invalid_request("image is required: the org has no default image")
                })?,
        ),
    };
    Ok(match version {
        Some(version) => version["digest"].as_str().unwrap_or_default().to_owned(),
        None => image.unwrap_or_default().to_owned(),
    })
}

/// Starts `workspace_id` with the runner as its main process: mints a new credential for the
/// workspace's sandbox machine (creating its `machines` row, kind `sandbox`, on first use),
/// gives the Machine DO its hash with an expiry, and starts the container with the credential
/// in `env`. `sleep_after_ms` is how long the workspace may sit idle before it sleeps (M0-011;
/// `None` is the DO's default, 0 never sleeps). `image` is a registered tag, a name in the
/// Workspace Worker's image map, or `None` for the org's default ([`runner_image`]). If the start
/// fails, the new credential is revoked at once. Admin only.
#[allow(clippy::too_many_arguments)]
pub async fn start_runner(
    db: &impl Db,
    machines: &impl SandboxMachines,
    workspace: &impl WorkspaceControl,
    caller: &Principal,
    workspace_id: &str,
    image: Option<&str>,
    instance: Option<InstanceType>,
    sleep_after_ms: Option<u64>,
    now_ms: u64,
    request_id: &str,
) -> Result<RunnerStart, ApiError> {
    check_admin(caller, workspace_id)?;
    let image = runner_image(db, &caller.org_id, image).await?;
    let machine_id = sandbox_machine_id(&caller.org_id, workspace_id);
    audit::record(
        db,
        &Event::by(
            caller,
            "workspace.runner_start",
            "machine",
            &machine_id,
            request_id,
            json!({ "workspace_id": workspace_id, "image": &image }),
        ),
    )
    .await?;
    let issued = issue(db, machines, caller, workspace_id, now_ms, false).await?;
    let request = StartRequest {
        image,
        instance,
        mode: Some(StartMode::Runner),
        env: Some(runner_env(&issued.machine_id, &issued.credential)),
        sleep_after_ms,
    };
    let Issued {
        machine_id,
        credential,
        expires_ms,
    } = issued;
    drop(credential);
    match workspace.start(request).await {
        Ok(start) => Ok(RunnerStart {
            machine_id,
            expires_ms,
            start,
        }),
        Err(error) => {
            revoke_quietly(db, machines, &caller.org_id, &machine_id).await;
            Err(workspace_failure(error))
        }
    }
}

/// A woken sandbox runner: its machine, when its new credential expires and the DO's answer.
#[derive(Debug, Clone, PartialEq)]
pub struct RunnerWake {
    pub machine_id: String,
    pub expires_ms: u64,
    /// The DO's `WakeResponse`, as JSON: `{state, restored, wakeMs}`.
    pub wake: Value,
}

impl RunnerWake {
    /// The API answer. It holds no credential.
    pub fn to_json(&self) -> Value {
        json!({
            "machine_id": self.machine_id,
            "credential_expires_ms": self.expires_ms,
            "state": self.wake.get("state"),
            "restored": self.wake.get("restored"),
            "wake_ms": self.wake.get("wakeMs"),
        })
    }
}

/// Wakes a sleeping `workspace_id` (M0-011): mints a new credential as a start does, but the
/// Machine DO keeps the runner's resume token, so the runner restored from the sleep backup
/// resumes its tunnel where it stopped. If the wake fails, the new credential is revoked and the
/// workspace stays asleep. Admin only.
pub async fn wake_runner(
    db: &impl Db,
    machines: &impl SandboxMachines,
    workspace: &impl WorkspaceControl,
    caller: &Principal,
    workspace_id: &str,
    now_ms: u64,
    request_id: &str,
) -> Result<RunnerWake, ApiError> {
    check_admin(caller, workspace_id)?;
    let machine_id = sandbox_machine_id(&caller.org_id, workspace_id);
    audit::record(
        db,
        &Event::by(
            caller,
            "workspace.runner_wake",
            "machine",
            &machine_id,
            request_id,
            json!({ "workspace_id": workspace_id }),
        ),
    )
    .await?;
    // Ask first: a wake of a running workspace would replace (and then revoke) the credential
    // its runner is using.
    if !workspace.asleep().await.map_err(workspace_failure)? {
        return Err(ApiError::new(
            409,
            "invalid_state",
            "workspace is not asleep; start it instead",
        ));
    }
    let issued = issue(db, machines, caller, workspace_id, now_ms, true).await?;
    let request = WakeRequest {
        mode: Some(StartMode::Runner),
        env: Some(runner_env(&issued.machine_id, &issued.credential)),
    };
    let Issued {
        machine_id,
        credential,
        expires_ms,
    } = issued;
    drop(credential);
    match workspace.wake_json(request).await {
        Ok(wake) => Ok(RunnerWake {
            machine_id,
            expires_ms,
            wake,
        }),
        Err(error) => {
            revoke_quietly(db, machines, &caller.org_id, &machine_id).await;
            Err(workspace_failure(error))
        }
    }
}

/// Stops `workspace_id` and revokes its sandbox machine's credential, so a copy of it is useless
/// even before it expires. Idempotent. Admin only.
pub async fn stop_runner(
    db: &impl Db,
    machines: &impl SandboxMachines,
    workspace: &impl WorkspaceControl,
    caller: &Principal,
    workspace_id: &str,
    request_id: &str,
) -> Result<Value, ApiError> {
    check_admin(caller, workspace_id)?;
    let machine_id = sandbox_machine_id(&caller.org_id, workspace_id);
    audit::record(
        db,
        &Event::by(
            caller,
            "workspace.runner_stop",
            "machine",
            &machine_id,
            request_id,
            json!({ "workspace_id": workspace_id }),
        ),
    )
    .await?;
    let stopped = workspace
        .stop(StopRequest {})
        .await
        .map_err(workspace_failure)?;
    if crate::machines::admin::find(db, &caller.org_id, &machine_id)
        .await?
        .is_some()
    {
        mark_revoked(db, &caller.org_id, &machine_id).await?;
        machines.revoke(&machine_id).await?;
    }
    Ok(json!({
        "machine_id": machine_id,
        "state": stopped.state,
        "was_running": stopped.was_running,
    }))
}

async fn mark_revoked(db: &impl Db, org_id: &str, machine_id: &str) -> Result<(), ApiError> {
    db.execute(
        &format!(
            "UPDATE machines SET revoked_at = {NOW}, presence = 'offline', presence_since = {NOW} \
             WHERE id = ? AND org_id = ? AND revoked_at IS NULL"
        ),
        &[machine_id.into(), org_id.into()],
    )
    .await
    .map_err(db_failure)?;
    Ok(())
}
