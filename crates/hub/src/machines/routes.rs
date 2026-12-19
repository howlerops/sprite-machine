//! The Worker routes for machines (wasm32 only, M2B-002):
//!
//! | Route                                            | Auth                                         |
//! | ------------------------------------------------ | -------------------------------------------- |
//! | `POST /v1/machines`                              | session token, admin; audited                |
//! | `GET /v1/machines`                               | session token, viewer                        |
//! | `PATCH /v1/machines/{id}` `{name}`               | session token, admin; audited (M2B-013 rename) |
//! | `DELETE /v1/machines/{id}`                       | session token, admin; audited                |
//! | `GET /v1/machines/{id}/tunnel` (WebSocket)       | `Bearer <machine credential>`, checked by the Machine DO |
//! | `POST /v1/workspaces/{id}/runner` `{image?, instance?, sleep_after_ms?}` | session token, admin; audited: starts the sandbox runner with a new short-lived credential (M1A-016) |
//! | `DELETE /v1/workspaces/{id}/runner`              | session token, admin; audited: stops it and revokes its credential |
//! | `POST /v1/workspaces/{id}/runner/wake`           | session token, admin; audited: wakes a sleeping workspace with a new credential, keeping the runner's resume token (M0-011) |
//! | `GET /v1/connect/{target}` (WebSocket)           | `Bearer <caller machine credential>`, same person's machines; audited (connect.md) |
//! | `GET /v1/dev/connect/{target}?from={id}`         | `Bearer dev` + `DEV_FIXTURES=1`: the same pipe without D1 |
//! | `POST /v1/dev/machines/{id}/credential`          | `Bearer dev` + `DEV_FIXTURES=1`, no D1       |
//! | `POST /v1/dev/machines/{id}/commands`            | same: push commands as a Thread DO would     |
//! | `GET /v1/dev/machines/{id}/state`                | same: the Machine DO's state                 |
//! | `POST /v1/dev/threads/{id}/init`                 | same: the Thread DO init hook; also maps the thread to the dev org (D1 `thread_hosts`) |
//! | `POST /v1/dev/threads/{id}/host`                 | same: only the `thread_hosts` mapping (fixtures that write events without an init) |
//!
//! The tunnel route forwards the upgrade to the Machine DO named by the machine id, and the DO
//! authenticates the credential itself (tunnel.md §2). Session-token routes use the auth of
//! M2-003a (`authenticate`, `Principal::require`, `audit::record` inside `admin`). The dev
//! routes touch D1 only for the thread-host mapping (M2-008e).

use std::collections::HashMap;

use axum::{
    Json, Router,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use protocol::turn_event::is_valid_id;
use serde_json::{Value, json};
use worker::{Env, Method};

use super::admin;
use super::credential::{hash, new_credential};
use super::internal::{DoControl, MACHINE_BINDING, THREAD_BINDING, call};
use crate::auth::routes::error_response;
use crate::auth::service::parse_body;
use crate::auth::{authenticate, bearer_token, dev_fixtures_enabled};
use crate::db::d1::D1;
use crate::db::queries;
use crate::devices::trust::{self, Verdict};
use crate::router::{REQUEST_ID_HEADER, request_id};
use crate::threads::ApiError;
use crate::worker::AppState;

const MAX_BODY_BYTES: usize = 64 * 1024;

/// The org of machines issued by the dev credential route.
const DEV_ORG_ID: &str = crate::auth::DEV_ORG_ID;

/// The machine routes; merged into the Worker router by `worker.rs`.
pub fn machine_routes() -> Router<AppState> {
    Router::new()
        .route("/v1/machines", post(create).get(list))
        .route("/v1/machines/{machine_id}", delete(revoke).patch(rename))
        .route("/v1/machines/{machine_id}/tunnel", get(tunnel))
        .route("/v1/connect/{target}", get(connect))
        .route(
            "/v1/workspaces/{workspace_id}/runner",
            post(runner).delete(runner),
        )
        .route("/v1/workspaces/{workspace_id}/runner/wake", post(runner))
        .route("/v1/dev/connect/{target}", get(dev_connect))
        .route(
            "/v1/dev/machines/{machine_id}/credential",
            post(dev_credential),
        )
        .route("/v1/dev/machines/{machine_id}/commands", post(dev_commands))
        .route("/v1/dev/machines/{machine_id}/state", get(dev_state))
        .route("/v1/dev/threads/{thread_id}/init", post(dev_thread_init))
        .route("/v1/dev/threads/{thread_id}/host", post(dev_thread_host))
}

fn dev_fixtures(env: &Env) -> bool {
    dev_fixtures_enabled(
        env.var("DEV_FIXTURES")
            .ok()
            .map(|v| v.to_string())
            .as_deref(),
    )
}

fn authorization(headers: &HeaderMap) -> Option<String> {
    headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

fn request_id_of(headers: &HeaderMap) -> String {
    let incoming = headers
        .get(REQUEST_ID_HEADER)
        .and_then(|value| value.to_str().ok());
    request_id(incoming, worker::Date::now().as_millis())
}

fn database(env: &Env) -> Result<worker::D1Database, ApiError> {
    env.d1("DB")
        .map_err(|error| ApiError::internal(format!("D1 binding DB: {error}")))
}

pub(crate) async fn read_body(req: Request) -> Result<(HeaderMap, Value), ApiError> {
    let (parts, body) = req.into_parts();
    let bytes = axum::body::to_bytes(body, MAX_BODY_BYTES)
        .await
        .map_err(|_| ApiError::invalid_request("request body is too large or unreadable"))?;
    Ok((parts.headers, parse_body(&bytes)?))
}

fn respond(result: Result<Value, ApiError>, ok: StatusCode) -> Response {
    match result {
        Ok(body) => (ok, Json(body)).into_response(),
        Err(error) => error_response(&error),
    }
}

fn valid_machine_id(id: &str) -> Result<&str, ApiError> {
    if is_valid_id(id) {
        Ok(id)
    } else {
        Err(ApiError::invalid_request(
            "machine_id must be 1-128 characters of [A-Za-z0-9_:.-]",
        ))
    }
}

/// The dev routes need `DEV_FIXTURES=1` (else they do not exist) and the literal `Bearer dev`.
pub(crate) fn require_dev(env: &Env, headers: &HeaderMap) -> Result<(), ApiError> {
    if !dev_fixtures(env) {
        return Err(ApiError::not_found("no such route"));
    }
    match bearer_token(authorization(headers).as_deref()) {
        Some("dev") => Ok(()),
        _ => Err(ApiError::unauthorized("missing or invalid access token")),
    }
}

#[worker::send]
async fn create(State(env): State<AppState>, req: Request) -> Response {
    let result = async {
        let (headers, body) = read_body(req).await?;
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller =
            authenticate(&db, authorization(&headers).as_deref(), dev_fixtures(&env)).await?;
        admin::create_machine(
            &db,
            &DoControl { env: &env },
            &caller,
            &body,
            &request_id_of(&headers),
        )
        .await
    }
    .await;
    respond(result, StatusCode::CREATED)
}

#[worker::send]
async fn list(State(env): State<AppState>, req: Request) -> Response {
    let result = async {
        let headers = req.headers().clone();
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller =
            authenticate(&db, authorization(&headers).as_deref(), dev_fixtures(&env)).await?;
        admin::list_machines(&db, &caller).await
    }
    .await;
    respond(result, StatusCode::OK)
}

#[worker::send]
async fn rename(
    State(env): State<AppState>,
    Path(machine_id): Path<String>,
    req: Request,
) -> Response {
    let result = async {
        let machine_id = valid_machine_id(&machine_id)?.to_owned();
        let (headers, body) = read_body(req).await?;
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller =
            authenticate(&db, authorization(&headers).as_deref(), dev_fixtures(&env)).await?;
        admin::rename_machine(&db, &caller, &machine_id, &body, &request_id_of(&headers)).await
    }
    .await;
    respond(result, StatusCode::OK)
}

#[worker::send]
async fn revoke(
    State(env): State<AppState>,
    Path(machine_id): Path<String>,
    req: Request,
) -> Response {
    let result = async {
        let machine_id = valid_machine_id(&machine_id)?;
        let headers = req.headers().clone();
        let database = database(&env)?;
        let db = D1::new(&database);
        let caller =
            authenticate(&db, authorization(&headers).as_deref(), dev_fixtures(&env)).await?;
        admin::revoke_machine(
            &db,
            &DoControl { env: &env },
            &caller,
            machine_id,
            &request_id_of(&headers),
        )
        .await
    }
    .await;
    respond(result, StatusCode::OK)
}

#[derive(Clone, Copy)]
enum RunnerAction {
    Start,
    Wake,
    Stop,
}

/// The three runner routes share one body, so the Worker carries their code once.
async fn runner_action(
    env: &AppState,
    workspace_id: &str,
    req: Request,
    action: RunnerAction,
) -> Result<Value, ApiError> {
    let (headers, body) = match action {
        RunnerAction::Start => read_body(req).await?,
        RunnerAction::Wake | RunnerAction::Stop => (req.headers().clone(), Value::Null),
    };
    let database = database(env)?;
    let db = D1::new(&database);
    let caller = authenticate(&db, authorization(&headers).as_deref(), dev_fixtures(env)).await?;
    // Each org has its own Workspace DOs: two orgs' `ws_1` are two workspaces.
    let object = crate::workspace_do::credential::workspace_object(&caller.org_id, workspace_id);
    let workspace = crate::workspace_do::binding::WorkspaceDoBinding::new(env, &object);
    let machines = DoControl { env };
    let request_id = request_id_of(&headers);
    let now_ms = worker::Date::now().as_millis();
    match action {
        RunnerAction::Start => {
            // No image: the org's default version.
            let image = body
                .get("image")
                .and_then(Value::as_str)
                .filter(|image| !image.is_empty());
            let instance = match body.get("instance") {
                None | Some(Value::Null) => None,
                Some(value) => Some(
                    serde_json::from_value(value.clone())
                        .map_err(|_| ApiError::invalid_request("instance is not a sandbox size"))?,
                ),
            };
            let sleep_after_ms = match body.get("sleep_after_ms") {
                None | Some(Value::Null) => None,
                Some(value) => Some(value.as_u64().ok_or_else(|| {
                    ApiError::invalid_request(
                        "sleep_after_ms must be a whole number of milliseconds",
                    )
                })?),
            };
            crate::workspace_do::credential::start_runner(
                &db,
                &machines,
                &workspace,
                &caller,
                workspace_id,
                image,
                instance,
                sleep_after_ms,
                now_ms,
                &request_id,
            )
            .await
            .map(|started| started.to_json())
        }
        RunnerAction::Wake => crate::workspace_do::credential::wake_runner(
            &db,
            &machines,
            &workspace,
            &caller,
            workspace_id,
            now_ms,
            &request_id,
        )
        .await
        .map(|woken| woken.to_json()),
        RunnerAction::Stop => {
            crate::workspace_do::credential::stop_runner(
                &db,
                &machines,
                &workspace,
                &caller,
                workspace_id,
                &request_id,
            )
            .await
        }
    }
}

/// The runner routes (M1A-016, M0-011), one handler for all three so the Worker carries one:
///
/// - `POST /v1/workspaces/{id}/runner` `{image?, instance?, sleep_after_ms?}` starts the
///   workspace with `sm --host sandbox` as its main process and a new short-lived machine
///   credential;
/// - `POST /v1/workspaces/{id}/runner/wake` wakes a workspace that went to sleep when idle: its
///   state comes back from the sleep backup, and the runner signs in with a new credential but
///   keeps its resume token;
/// - `DELETE /v1/workspaces/{id}/runner` stops the workspace and revokes its credential.
///
/// A start or wake answers with the sandbox machine and when its credential expires; no answer
/// holds the credential.
#[worker::send]
async fn runner(
    State(env): State<AppState>,
    Path(workspace_id): Path<String>,
    req: Request,
) -> Response {
    let action = if req.method() == axum::http::Method::DELETE {
        RunnerAction::Stop
    } else if req.uri().path().ends_with("/wake") {
        RunnerAction::Wake
    } else {
        RunnerAction::Start
    };
    let result = runner_action(&env, &workspace_id, req, action).await;
    respond(result, StatusCode::OK)
}

/// `GET /v1/machines/{id}/tunnel`: the upgrade goes to the Machine DO unchanged; the DO checks
/// the subprotocol and the credential. Before that (M2B-005a) the org's `require_trusted_devices`
/// setting applies (`devices::trust`): a machine that is not vouched for is refused with `403
/// device_untrusted` (SPEC-007; not `401`, which means a missing or bad credential, and there is
/// no socket yet to close). A
/// revoked machine still reaches the DO, which closes it with `auth_revoked`.
#[worker::send]
async fn tunnel(
    State(env): State<AppState>,
    Path(machine_id): Path<String>,
    req: Request,
) -> Response {
    let result: Result<Response, ApiError> = async {
        let machine_id = valid_machine_id(&machine_id)?;
        let internal = |error: worker::Error| ApiError::internal(error.to_string());
        let database = database(&env)?;
        let verdict = trust::tunnel_verdict(&D1::new(&database), machine_id, dev_fixtures(&env))
            .await
            .map_err(|error| ApiError::internal(format!("machines: {error}")))?;
        if verdict == Verdict::Untrusted {
            return Err(ApiError::new(
                403,
                "device_untrusted",
                "this machine is not a trusted device of an org that requires trusted devices",
            ));
        }
        let namespace = env.durable_object(MACHINE_BINDING).map_err(internal)?;
        let stub = namespace
            .id_from_name(machine_id)
            .and_then(|id| id.get_stub())
            .map_err(internal)?;
        let req = worker::Request::try_from(req).map_err(internal)?;
        let response = stub.fetch_with_request(req).await.map_err(internal)?;
        Ok(response.into())
    }
    .await;
    result.unwrap_or_else(|error| error_response(&error))
}

/// `GET /v1/connect/{target}` (connect.md §2, §3): checks the caller and the target, writes the
/// audit row, then hands the upgrade to the target's Machine DO with the caller attached.
#[worker::send]
async fn connect(
    State(env): State<AppState>,
    Path(target): Path<String>,
    req: Request,
) -> Response {
    let result: Result<Response, ApiError> = async {
        check_connect_upgrade(req.headers())?;
        if target.is_empty() || target.len() > 128 {
            return Err(ApiError::invalid_request("target must be 1-128 characters"));
        }
        let database = database(&env)?;
        let db = D1::new(&database);
        let allowed = crate::machines::connect::authorize(
            &db,
            authorization(req.headers()).as_deref(),
            &target,
        )
        .await?;
        let verdict = trust::tunnel_verdict(&db, &allowed.from.machine_id, dev_fixtures(&env))
            .await
            .map_err(|error| ApiError::internal(format!("machines: {error}")))?;
        if verdict == Verdict::Untrusted {
            return Err(ApiError::new(
                403,
                "device_untrusted",
                "this machine is not a trusted device of an org that requires trusted devices",
            ));
        }
        crate::machines::connect::record(&db, &allowed, &request_id_of(req.headers())).await?;
        open_pipe(&env, &allowed.target_id, &allowed.from).await
    }
    .await;
    result.unwrap_or_else(|error| error_response(&error))
}

/// `GET /v1/dev/connect/{target}?from={machine_id}` (connect.md §6): the dev pipe, no D1.
#[worker::send]
async fn dev_connect(
    State(env): State<AppState>,
    Path(target): Path<String>,
    req: Request,
) -> Response {
    let result: Result<Response, ApiError> = async {
        require_dev(&env, req.headers())?;
        check_connect_upgrade(req.headers())?;
        let target = valid_machine_id(&target)?;
        let from = req
            .uri()
            .query()
            .and_then(|query| {
                query
                    .split('&')
                    .find_map(|pair| pair.strip_prefix("from="))
                    .map(str::to_owned)
            })
            .ok_or_else(|| ApiError::invalid_request("from= is required"))?;
        let from = valid_machine_id(&from)?;
        let caller = protocol::tunnel::ConnectFrom {
            machine_id: from.to_owned(),
            machine_name: from.to_owned(),
            user_id: crate::auth::DEV_USER_ID.to_owned(),
        };
        open_pipe(&env, target, &caller).await
    }
    .await;
    result.unwrap_or_else(|error| error_response(&error))
}

fn check_connect_upgrade(headers: &HeaderMap) -> Result<(), ApiError> {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned()
    };
    if !header("upgrade").eq_ignore_ascii_case("websocket") {
        return Err(ApiError::new(
            426,
            "upgrade_required",
            "expected Upgrade: websocket",
        ));
    }
    let wanted = protocol::connect::SUBPROTOCOL;
    if !header("sec-websocket-protocol")
        .split(',')
        .any(|p| p.trim() == wanted)
    {
        return Err(ApiError::new(
            426,
            "upgrade_required",
            format!("subprotocol {wanted} required"),
        ));
    }
    Ok(())
}

/// A fresh upgrade request to the target's Machine DO (nothing of the client's request but the
/// upgrade itself), with the caller the hub authenticated.
async fn open_pipe(
    env: &Env,
    target_id: &str,
    from: &protocol::tunnel::ConnectFrom,
) -> Result<Response, ApiError> {
    let internal = |error: worker::Error| ApiError::internal(error.to_string());
    let headers = worker::Headers::new();
    headers.set("Upgrade", "websocket").map_err(internal)?;
    headers
        .set("Sec-WebSocket-Protocol", protocol::connect::SUBPROTOCOL)
        .map_err(internal)?;
    let caller = serde_json::to_string(from).map_err(|e| ApiError::internal(e.to_string()))?;
    headers
        .set("X-Sm-Connect-From", &caller)
        .map_err(internal)?;
    let mut init = worker::RequestInit::new();
    init.with_method(Method::Get).with_headers(headers);
    let url = format!("https://machine/internal/machines/{target_id}/connect");
    let req = worker::Request::new_with_init(&url, &init).map_err(internal)?;
    let namespace = env.durable_object(MACHINE_BINDING).map_err(internal)?;
    let stub = namespace
        .id_from_name(target_id)
        .and_then(|id| id.get_stub())
        .map_err(internal)?;
    let response = stub.fetch_with_request(req).await.map_err(internal)?;
    Ok(response.into())
}

/// `POST /v1/dev/machines/{id}/credential`: mints a credential for `machine_id` and gives it to
/// the Machine DO, without D1. Replaces an earlier credential.
#[worker::send]
async fn dev_credential(
    State(env): State<AppState>,
    Path(machine_id): Path<String>,
    req: Request,
) -> Response {
    let result = async {
        require_dev(&env, req.headers())?;
        let machine_id = valid_machine_id(&machine_id)?;
        let credential = new_credential()?;
        DoControl { env: &env }
            .provision_replacing(
                machine_id,
                DEV_ORG_ID,
                &hash(&credential),
                crate::auth::DEV_USER_ID,
            )
            .await?;
        Ok(json!({ "machine_id": machine_id, "credential": credential }))
    }
    .await;
    respond(result, StatusCode::CREATED)
}

/// Forwards a JSON body or a GET to a DO route and returns its status and body.
pub(crate) async fn forward_json(
    env: &Env,
    binding: &str,
    name: &str,
    method: Method,
    path: &str,
    body: Option<&Value>,
) -> Response {
    match call(env, binding, name, method, path, body).await {
        Ok((status, text)) => {
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
            let body = serde_json::from_str::<Value>(&text).unwrap_or(Value::Null);
            (status, Json(body)).into_response()
        }
        Err(error) => error_response(&ApiError::internal(error.to_string())),
    }
}

/// `POST /v1/dev/machines/{id}/commands`: the push a Thread DO makes, for tests.
#[worker::send]
async fn dev_commands(
    State(env): State<AppState>,
    Path(machine_id): Path<String>,
    req: Request,
) -> Response {
    let checked = async {
        require_dev(&env, req.headers())?;
        valid_machine_id(&machine_id)?;
        read_body(req).await
    }
    .await;
    match checked {
        Err(error) => error_response(&error),
        Ok((_, body)) => {
            let path = format!("/internal/machines/{machine_id}/commands");
            forward_json(
                &env,
                MACHINE_BINDING,
                &machine_id,
                Method::Post,
                &path,
                Some(&body),
            )
            .await
        }
    }
}

/// `GET /v1/dev/machines/{id}/state`.
#[worker::send]
async fn dev_state(
    State(env): State<AppState>,
    Path(machine_id): Path<String>,
    req: Request,
) -> Response {
    let checked =
        require_dev(&env, req.headers()).and_then(|()| valid_machine_id(&machine_id).map(drop));
    match checked {
        Err(error) => error_response(&error),
        Ok(()) => {
            let path = format!("/internal/machines/{machine_id}/state");
            forward_json(&env, MACHINE_BINDING, &machine_id, Method::Get, &path, None).await
        }
    }
}

/// `POST /v1/dev/threads/{id}/init`: the Thread DO init hook (`machine_id`, `agent`,
/// `workspace`, `permission_mode`, `title`), until thread creation exists.
#[worker::send]
async fn dev_thread_init(
    State(env): State<AppState>,
    Path(params): Path<HashMap<String, String>>,
    req: Request,
) -> Response {
    let checked = async {
        require_dev(&env, req.headers())?;
        let thread_id = params
            .get("thread_id")
            .filter(|id| is_valid_id(id))
            .cloned()
            .ok_or_else(|| ApiError::invalid_request("thread_id must be 1-128 characters"))?;
        let (_, body) = read_body(req).await?;
        Ok::<_, ApiError>((thread_id, body))
    }
    .await;
    match checked {
        Err(error) => error_response(&error),
        Ok((thread_id, body)) => {
            if let Err(error) = claim_dev_thread(&env, &thread_id, &body).await {
                return error_response(&error);
            }
            let path = format!("/internal/threads/{thread_id}/init");
            forward_json(
                &env,
                THREAD_BINDING,
                &thread_id,
                Method::Post,
                &path,
                Some(&body),
            )
            .await
        }
    }
}

/// Maps the thread to the dev org (M2-008e) before the init reaches the Thread DO. A thread
/// already mapped to another org is `404`, as on the client routes.
async fn claim_dev_thread(env: &Env, thread_id: &str, body: &Value) -> Result<(), ApiError> {
    let machine_id = body
        .get("machine_id")
        .and_then(Value::as_str)
        .filter(|id| is_valid_id(id))
        .ok_or_else(|| ApiError::invalid_request("machine_id is required"))?;
    let database = database(env)?;
    let db = D1::new(&database);
    // Creates the dev org on first use; the claim then names it.
    let dev = authenticate(&db, Some("Bearer dev"), true).await?;
    let mapped = queries::claim_thread_host(&db, thread_id, &dev.org_id, machine_id)
        .await
        .map_err(|error| ApiError::internal(format!("machines: {error}")))?;
    if mapped {
        Ok(())
    } else {
        Err(ApiError::not_found(format!("no thread {thread_id}")))
    }
}

/// `POST /v1/dev/threads/{id}/host` `{machine_id}`: maps the thread to the dev org without
/// touching the Thread DO, for fixtures that append events directly (an init would add a
/// `thread` state snapshot to the log).
#[worker::send]
async fn dev_thread_host(
    State(env): State<AppState>,
    Path(params): Path<HashMap<String, String>>,
    req: Request,
) -> Response {
    let result = async {
        require_dev(&env, req.headers())?;
        let thread_id = params
            .get("thread_id")
            .filter(|id| is_valid_id(id))
            .cloned()
            .ok_or_else(|| ApiError::invalid_request("thread_id must be 1-128 characters"))?;
        let (_, body) = read_body(req).await?;
        claim_dev_thread(&env, &thread_id, &body).await?;
        Ok(json!({ "thread_id": thread_id, "org_id": DEV_ORG_ID }))
    }
    .await;
    respond(result, StatusCode::OK)
}
