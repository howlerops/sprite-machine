//! Workspace image versions (M4-001, plan §4.3 "Image").
//!
//! CI builds the workspace image (`images/workspace`, M0-008c), pushes it to the Cloudflare
//! registry and uploads its SPDX SBOM to R2; `cli image release` then registers the version
//! here. A version is `{tag, digest, sbom_r2_key, created_at, is_default}` in `image_versions`,
//! one set per org. A tag never changes once registered: the same tag with the same digest again
//! is `200`, with another digest `409`.
//!
//! - `GET /v1/images` (viewer): `{versions: [...], default: tag | null}`, newest first.
//! - `POST /v1/images {tag, digest, sbom_r2_key}` (admin): `201 {version}`, or `200` when the
//!   same version is registered already. The org's first version becomes its default.
//! - `POST /v1/images/{tag}/default` (admin): makes `tag` the default, `200 {version}`; an
//!   unknown tag is `404`.
//! - `GET /v1/workspaces/{id}/image` (viewer): the version a workspace runs, `{workspace_id,
//!   version}` (`version` is `null` when none is recorded); another org's workspace is `404`.
//!
//! New workspaces get the default ([`assign_default`]); existing ones keep theirs until
//! upgraded ([`set_workspace_image`]), which M4-005 does as a fork into a new sandbox on that
//! image: this module only records which version each workspace runs. Mutations are audited
//! (`image.register`, `image.default`). `routes` (wasm32 only) is the axum glue.

use serde_json::{Value, json};

use crate::audit::{self, Event};
use crate::auth::policy::{OrgPolicy, image_policy};
use crate::auth::{Principal, authenticate};
use crate::db::{Db, DbError, Param, Row, int, text};
use crate::threads::ApiError;

#[cfg(target_arch = "wasm32")]
pub mod routes;

#[cfg(test)]
mod tests;

const MAX_TAG: usize = 128;
const MAX_SBOM_KEY: usize = 512;
/// The most versions an org keeps; one more is `409`.
pub const MAX_VERSIONS_PER_ORG: i64 = 1000;

fn db_failure(error: DbError) -> ApiError {
    ApiError::internal(format!("images: {error}"))
}

/// Authenticates and applies the route's role gate (an unknown route is `404`).
pub async fn gate(
    db: &impl Db,
    authorization: Option<&str>,
    dev_fixtures: bool,
    method: &str,
    path: &str,
) -> Result<(Principal, OrgPolicy), ApiError> {
    let principal = authenticate(db, authorization, dev_fixtures).await?;
    let policy = image_policy(method, path)
        .ok_or_else(|| ApiError::not_found(format!("no route for {method} {path}")))?;
    principal.require(policy.role)?;
    Ok((principal, policy))
}

/// Runs one gated image route. Returns status and body.
pub async fn handle(
    db: &impl Db,
    caller: &Principal,
    policy: &OrgPolicy,
    method: &str,
    path: &str,
    body: &Value,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    let target = policy.target.as_deref().unwrap_or_default();
    match (method, policy.action, path.contains("/workspaces/")) {
        ("GET", None, false) => Ok((200, list(db, &caller.org_id).await?)),
        ("GET", None, true) => Ok((200, workspace_image(db, &caller.org_id, target).await?)),
        ("POST", Some("image.register"), _) => register(db, caller, body, request_id).await,
        ("POST", Some("image.default"), _) => {
            Ok((200, set_default(db, caller, target, request_id).await?))
        }
        _ => Err(ApiError::not_found(format!("no route for {method} {path}"))),
    }
}

/// A tag: 1 to 128 characters of `[A-Za-z0-9._-]`, not starting with `.` or `-`.
pub fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= MAX_TAG
        && !tag.starts_with(['.', '-'])
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// A registry digest: `sha256:` and 64 lowercase hex digits.
pub fn valid_digest(digest: &str) -> bool {
    digest.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// An R2 key for the SBOM: a relative path of `[A-Za-z0-9._/-]` with no empty, `.` or `..`
/// segment, ending in `.json`.
pub fn valid_sbom_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_SBOM_KEY
        && key.ends_with(".json")
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
        && key
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

/// The validated body of `POST /v1/images`.
#[derive(Debug, PartialEq, Eq)]
pub struct NewVersion {
    pub tag: String,
    pub digest: String,
    pub sbom_r2_key: String,
}

impl NewVersion {
    pub fn parse(body: &Value) -> Result<Self, ApiError> {
        let Some(object) = body.as_object() else {
            return Err(ApiError::invalid_request("the body must be a JSON object"));
        };
        for key in object.keys() {
            if !["tag", "digest", "sbom_r2_key"].contains(&key.as_str()) {
                return Err(ApiError::invalid_request(format!("unknown field {key:?}")));
            }
        }
        let field = |name: &str| -> Result<String, ApiError> {
            match object.get(name) {
                Some(Value::String(value)) => Ok(value.clone()),
                None | Some(Value::Null) => {
                    Err(ApiError::invalid_request(format!("{name} is required")))
                }
                Some(_) => Err(ApiError::invalid_request(format!(
                    "{name} must be a string"
                ))),
            }
        };
        let tag = field("tag")?;
        if !valid_tag(&tag) {
            return Err(ApiError::invalid_request(
                "tag must be 1 to 128 characters of A-Z a-z 0-9 . _ - (not starting with . or -)",
            ));
        }
        let digest = field("digest")?;
        if !valid_digest(&digest) {
            return Err(ApiError::invalid_request(
                "digest must be sha256: and 64 lowercase hex digits",
            ));
        }
        let sbom_r2_key = field("sbom_r2_key")?;
        if !valid_sbom_key(&sbom_r2_key) {
            return Err(ApiError::invalid_request(
                "sbom_r2_key must be a relative R2 key ending in .json",
            ));
        }
        Ok(Self {
            tag,
            digest,
            sbom_r2_key,
        })
    }
}

const COLUMNS: &str = "tag, digest, sbom_r2_key, created_at, is_default";

fn version_json(row: &Row) -> Result<Value, DbError> {
    Ok(json!({
        "tag": text(row, "tag")?,
        "digest": text(row, "digest")?,
        "sbom_r2_key": text(row, "sbom_r2_key")?,
        "created_at": text(row, "created_at")?,
        "is_default": int(row, "is_default")? == 1,
    }))
}

/// The org's version `tag`, if it has one.
pub async fn find(db: &impl Db, org_id: &str, tag: &str) -> Result<Option<Value>, ApiError> {
    let rows = db
        .query(
            &format!("SELECT {COLUMNS} FROM image_versions WHERE org_id = ? AND tag = ?"),
            &[org_id.into(), tag.into()],
        )
        .await
        .map_err(db_failure)?;
    rows.first()
        .map(version_json)
        .transpose()
        .map_err(db_failure)
}

/// The org's default version, if it has one.
pub async fn default_version(db: &impl Db, org_id: &str) -> Result<Option<Value>, ApiError> {
    let rows = db
        .query(
            &format!(
                "SELECT {COLUMNS} FROM image_versions WHERE org_id = ? AND is_default = 1 \
                 ORDER BY created_at DESC, tag LIMIT 1"
            ),
            &[org_id.into()],
        )
        .await
        .map_err(db_failure)?;
    rows.first()
        .map(version_json)
        .transpose()
        .map_err(db_failure)
}

/// `GET /v1/images`.
pub async fn list(db: &impl Db, org_id: &str) -> Result<Value, ApiError> {
    let rows = db
        .query(
            &format!(
                "SELECT {COLUMNS} FROM image_versions WHERE org_id = ? \
                 ORDER BY created_at DESC, tag DESC"
            ),
            &[org_id.into()],
        )
        .await
        .map_err(db_failure)?;
    let versions = rows
        .iter()
        .map(version_json)
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_failure)?;
    let default = versions
        .iter()
        .find(|version| version["is_default"] == true)
        .map(|version| version["tag"].clone())
        .unwrap_or(Value::Null);
    Ok(json!({ "versions": versions, "default": default }))
}

/// `POST /v1/images`: `201` new, `200` when the same version exists, `409` for a tag that is
/// registered with another digest or SBOM.
pub async fn register(
    db: &impl Db,
    caller: &Principal,
    body: &Value,
    request_id: &str,
) -> Result<(u16, Value), ApiError> {
    let new = NewVersion::parse(body)?;
    let same = |version: &Value| {
        version["digest"] == new.digest.as_str()
            && version["sbom_r2_key"] == new.sbom_r2_key.as_str()
    };
    if let Some(existing) = find(db, &caller.org_id, &new.tag).await? {
        return if same(&existing) {
            Ok((200, json!({ "version": existing })))
        } else {
            Err(conflict(&new.tag))
        };
    }
    let count = db
        .query(
            "SELECT COUNT(*) AS n FROM image_versions WHERE org_id = ?",
            &[caller.org_id.as_str().into()],
        )
        .await
        .map_err(db_failure)?;
    let count = count
        .first()
        .and_then(|row| int(row, "n").ok())
        .unwrap_or(0);
    if count >= MAX_VERSIONS_PER_ORG {
        return Err(ApiError::new(
            409,
            "conflict",
            format!("the org has {MAX_VERSIONS_PER_ORG} image versions, the most it keeps"),
        ));
    }
    audit::record(
        db,
        &Event::by(
            caller,
            "image.register",
            "image",
            &new.tag,
            request_id,
            json!({ "digest": new.digest, "sbom_r2_key": new.sbom_r2_key }),
        ),
    )
    .await?;
    // The org's first version is its default (only when it has none: a concurrent first
    // registration cannot make two).
    let inserted = db
        .execute(
            "INSERT INTO image_versions (org_id, tag, digest, sbom_r2_key, is_default) \
             SELECT ?, ?, ?, ?, CASE WHEN EXISTS (SELECT 1 FROM image_versions \
             WHERE org_id = ? AND is_default = 1) THEN 0 ELSE 1 END \
             WHERE true ON CONFLICT (org_id, tag) DO NOTHING",
            &[
                caller.org_id.as_str().into(),
                new.tag.as_str().into(),
                new.digest.as_str().into(),
                new.sbom_r2_key.as_str().into(),
                caller.org_id.as_str().into(),
            ],
        )
        .await
        .map_err(db_failure)?;
    let version = find(db, &caller.org_id, &new.tag)
        .await?
        .ok_or_else(|| ApiError::internal("images: the new version is not there"))?;
    match (inserted, same(&version)) {
        (1, _) => Ok((201, json!({ "version": version }))),
        // A concurrent registration of the tag won.
        (_, true) => Ok((200, json!({ "version": version }))),
        (_, false) => Err(conflict(&new.tag)),
    }
}

fn conflict(tag: &str) -> ApiError {
    ApiError::new(
        409,
        "conflict",
        format!("image tag {tag:?} is registered with another digest or SBOM; tags never change"),
    )
}

/// `POST /v1/images/{tag}/default`.
pub async fn set_default(
    db: &impl Db,
    caller: &Principal,
    tag: &str,
    request_id: &str,
) -> Result<Value, ApiError> {
    if find(db, &caller.org_id, tag).await?.is_none() {
        return Err(ApiError::not_found(format!("no image version {tag}")));
    }
    audit::record(
        db,
        &Event::by(caller, "image.default", "image", tag, request_id, json!({})),
    )
    .await?;
    // One statement, so the org never has two defaults or none in between.
    db.execute(
        "UPDATE image_versions SET is_default = CASE WHEN tag = ? THEN 1 ELSE 0 END \
         WHERE org_id = ?",
        &[tag.into(), caller.org_id.as_str().into()],
    )
    .await
    .map_err(db_failure)?;
    let version = find(db, &caller.org_id, tag)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("no image version {tag}")))?;
    Ok(json!({ "version": version }))
}

/// The `image_tag` of a workspace of `org_id`; `Err(404)` when there is no such workspace.
async fn workspace_tag(
    db: &impl Db,
    org_id: &str,
    workspace_id: &str,
) -> Result<Option<String>, ApiError> {
    let rows = db
        .query(
            "SELECT image_tag FROM workspaces WHERE id = ? AND org_id = ?",
            &[workspace_id.into(), org_id.into()],
        )
        .await
        .map_err(db_failure)?;
    let Some(row) = rows.first() else {
        return Err(ApiError::not_found(format!("no workspace {workspace_id}")));
    };
    crate::db::opt_text(row, "image_tag").map_err(db_failure)
}

/// `GET /v1/workspaces/{id}/image`.
pub async fn workspace_image(
    db: &impl Db,
    org_id: &str,
    workspace_id: &str,
) -> Result<Value, ApiError> {
    let version = match workspace_tag(db, org_id, workspace_id).await? {
        Some(tag) => find(db, org_id, &tag).await?,
        None => None,
    };
    Ok(json!({ "workspace_id": workspace_id, "version": version }))
}

/// Gives a new workspace the org's default version and returns it. A workspace that already
/// has one keeps it (the call is idempotent); with no default the workspace stays unrecorded
/// and the result is `None`.
pub async fn assign_default(
    db: &impl Db,
    org_id: &str,
    workspace_id: &str,
) -> Result<Option<Value>, ApiError> {
    if let Some(tag) = workspace_tag(db, org_id, workspace_id).await? {
        return find(db, org_id, &tag).await;
    }
    let Some(default) = default_version(db, org_id).await? else {
        return Ok(None);
    };
    let tag = default["tag"].as_str().unwrap_or_default().to_owned();
    db.execute(
        "UPDATE workspaces SET image_tag = ? WHERE id = ? AND org_id = ? AND image_tag IS NULL",
        &[tag.as_str().into(), workspace_id.into(), org_id.into()],
    )
    .await
    .map_err(db_failure)?;
    // A concurrent assignment may have won; report what the row holds.
    let recorded = workspace_tag(db, org_id, workspace_id)
        .await?
        .unwrap_or(tag);
    find(db, org_id, &recorded).await
}

/// Records that a workspace now runs `tag` (after M4-005 forked it onto that image).
pub async fn set_workspace_image(
    db: &impl Db,
    org_id: &str,
    workspace_id: &str,
    tag: &str,
) -> Result<Value, ApiError> {
    let Some(version) = find(db, org_id, tag).await? else {
        return Err(ApiError::not_found(format!("no image version {tag}")));
    };
    workspace_tag(db, org_id, workspace_id).await?;
    db.execute(
        "UPDATE workspaces SET image_tag = ?, \
         updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ? AND org_id = ?",
        &[Param::from(tag), workspace_id.into(), org_id.into()],
    )
    .await
    .map_err(db_failure)?;
    Ok(version)
}
