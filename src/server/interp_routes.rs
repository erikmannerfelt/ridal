//! Write routes for interpretations and layer definitions.
//!
//! Kept separate from [`super::routes`] because everything here shares one
//! set of concerns the read-only routes do not have: a project must exist,
//! writes must be enabled, and every mutation is conditional on a version so
//! two clients cannot silently overwrite each other.
//!
//! # Conditional writes
//!
//! Reads return an `ETag`. A `PUT` is expected to send it back as
//! `If-Match`, and is refused with `412 Precondition Failed` if the document
//! has moved on. `If-Match: *` requires the document to already exist, and
//! `If-None-Match: *` requires that it does not -- both standard, and both
//! more useful here than a bare overwrite.
//!
//! A `PUT` with no condition at all is accepted and overwrites, because the
//! alternative is making the simplest possible client impossible to write.
//! The browser GUI always sends one.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::Json;

use super::app::{AppState, MergeScope};
use super::auth::Caller;
use super::needs::{Needs, Who};
use super::routes::{entry_path, lookup_dataset, ApiError, ErrorBody, OrInternal};
use crate::identity::{RadargramId, UserId};
use crate::interp::checks;
use crate::project::roles::{DownloadScope, Role};
use crate::project::store::{Expectation, StoreError, Version};
use crate::project::{audit, interpretations, layers, GroupMaps, Project};

/// The project, if this server has one and `caller` may do `action` in it.
///
/// One function for both questions because they fail together in practice
/// and the caller's effective role already encodes the second: a catalog
/// with no project caps every role at `viewer`, so `require` answers "there
/// is nowhere to write" without this having to ask separately.
fn project_for<'a>(
    state: &'a AppState,
    caller: &Caller,
    needed: Role,
    action: &str,
) -> Result<&'a Project, ApiError> {
    caller.require(needed, action)?;
    state.project.as_ref().ok_or_else(|| {
        ApiError::conflict(
            "not_a_project",
            "This catalog is not a Ridal project, so there is nowhere to save \
             anything. Run `ridal project init` in the directory you are \
             serving, then restart.",
        )
    })
}

/// The project for reading. Reads do not require writes to be enabled.
pub(crate) fn readable_project(state: &AppState) -> Result<&Project, ApiError> {
    state.project.as_ref().ok_or_else(|| {
        ApiError::not_found(
            "not_a_project",
            "This catalog is not a Ridal project, so it holds no interpretations.",
        )
    })
}

/// Turn the request's conditional headers into a store [`Expectation`].
///
/// `If-Match` wins over `If-None-Match` when both are present; sending both
/// is contradictory, and honouring the stricter one is the safer reading.
pub(crate) fn expectation_from(headers: &HeaderMap) -> Expectation {
    if let Some(value) = headers.get(header::IF_MATCH).and_then(|v| v.to_str().ok()) {
        let value = value.trim();
        if value == "*" {
            // "must already exist, at any version" -- which is not the same
            // as `Any`, since `Any` is also satisfied by an absent document
            // and would turn "replace what is there" into a create.
            return Expectation::Present;
        }
        return Expectation::Version(Version::from_header(value));
    }
    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim() == "*")
        .unwrap_or(false)
    {
        return Expectation::Absent;
    }
    Expectation::Any
}

pub(crate) fn parse_radargram(raw: &str) -> Result<RadargramId, ApiError> {
    RadargramId::new(raw).map_err(|e| ApiError::bad_request("invalid_radargram_id", e))
}

pub(crate) fn parse_user(raw: &str) -> Result<UserId, ApiError> {
    UserId::new(raw).map_err(|e| ApiError::bad_request("invalid_user", e))
}

/// The user a write is allowed to target, given the one named in the path.
///
/// Interpretations are per-user by design: one person cannot modify
/// another's picks, and that is a property of the data rather than a
/// permission an administrator could grant -- **not even an admin may edit
/// someone else's picks**, which is why this check consults the caller's
/// identity and never their role. Without it the path parameter *is* the
/// authorisation: `PUT .../interpretations/alice` would write Alice's
/// document for anyone who asked.
///
/// The path keeps naming the user rather than being dropped from write
/// URLs, so reads and writes share one URL shape and authentication landing
/// changed no route at all.
fn writing_as(caller: &Caller, path_user: &str) -> Result<UserId, ApiError> {
    let requested = parse_user(path_user)?;
    let current = caller.user.clone().ok_or_else(|| {
        ApiError::unauthorized(
            "authentication_required",
            "Sign in to save an interpretation.",
        )
    })?;
    if requested != current {
        return Err(ApiError::forbidden(
            "not_your_interpretation",
            format!(
                "Interpretations belong to the user who drew them; \
                 you are '{}' and cannot write '{}'.",
                current.as_str(),
                requested.as_str()
            ),
        ));
    }
    Ok(current)
}

/// May `caller` read the interpretation belonging to `user` (#212)?
///
/// Own picks are always readable: they are the caller's own data, and a
/// picker whose download scope sits below `Picks` still has to open their
/// own document to work at all. Reading *someone else's* picks is what the
/// `Picks` download scope gates, exactly as it does on
/// `/interpretations/{user}/raw`. Without this, the plain route returned the
/// same document as `/raw` to anyone who could reach the server, defeating
/// both the download-scope ladder and the visibility the derived-layer
/// evaluator is careful to respect.
fn may_read_interpretation(caller: &Caller, user: &UserId) -> Result<(), ApiError> {
    if caller.user.as_ref() == Some(user) {
        return Ok(());
    }
    caller.require_download(DownloadScope::Picks, "another contributor's picks")
}

/// Map a store conflict to `412`, everything else to `500`.
fn store_error(error: &StoreError) -> ApiError {
    match error {
        StoreError::Conflict { .. } => {
            ApiError::precondition_failed("version_conflict", error.to_string())
        }
        _ => ApiError::internal("store_failed", error.to_string()),
    }
}

/// `user`'s interpretation of `radargram`, or a 404 when there is none.
fn stored_interpretation(
    project: &Project,
    radargram: &RadargramId,
    user: &UserId,
) -> Result<interpretations::StoredInterpretation, ApiError> {
    interpretations::read(project.documents(), radargram, user)
        .map_err(interpretation_error)?
        .ok_or_else(|| no_interpretation(radargram, user))
}

fn no_interpretation(radargram: &RadargramId, user: &UserId) -> ApiError {
    ApiError::not_found(
        "interpretation_not_found",
        format!(
            "'{}' has no interpretation of '{}'",
            user.as_str(),
            radargram.as_str()
        ),
    )
}

fn interpretation_error(error: interpretations::InterpretationError) -> ApiError {
    match &error {
        interpretations::InterpretationError::Store(e) => store_error(e),
        interpretations::InterpretationError::KeyMismatch { .. } => {
            ApiError::bad_request("key_mismatch", error.to_string())
        }
        interpretations::InterpretationError::Malformed { .. } => {
            ApiError::internal("malformed_interpretation", error.to_string())
        }
    }
}

pub(crate) fn layer_error(error: layers::LayerError) -> ApiError {
    match &error {
        layers::LayerError::Store(e) => store_error(e),
        layers::LayerError::Malformed { .. } => {
            ApiError::internal("malformed_layers", error.to_string())
        }
        layers::LayerError::DuplicateId(_)
        | layers::LayerError::InvalidId { .. }
        | layers::LayerError::InvalidColor { .. }
        | layers::LayerError::IdNotExpressionSafe { .. }
        | layers::LayerError::IdChanged { .. } => {
            ApiError::bad_request("invalid_layers", error.to_string())
        }
    }
}

/// Who has interpreted this radargram.
#[utoipa::path(
    get,
    path = "/api/v1/datasets/{radargram_id}/interpretations",
    tag = "Interpretations",
    responses(
        (status = 200, description = "Who.", body = InterpretationList),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
pub async fn list_interpretations(
    State(state): State<Arc<AppState>>,
    Path(radargram_id): Path<String>,
    caller: Caller,
) -> Result<impl IntoResponse, ApiError> {
    let project = readable_project(&state)?;
    let radargram = parse_radargram(&radargram_id)?;
    let users = interpretations::list_users(project.documents(), &radargram)
        .map_err(interpretation_error)?;
    Ok(Json(InterpretationList {
        radargram_id: radargram.as_str().to_string(),
        users,
        writable: caller.may(Role::Picker),
    }))
}

/// `GET /api/v1/datasets/{radargram_id}/interpretations`.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct InterpretationList {
    radargram_id: String,
    /// Everyone with a stored interpretation of this radargram, by account
    /// name. Listing them needs no download scope; reading one may.
    users: Vec<String>,
    /// Whether the caller may save picks here, which takes the `picker` role.
    writable: bool,
}

/// One person's interpretation, with an `ETag`.
#[utoipa::path(
    get,
    path = "/api/v1/datasets/{radargram_id}/interpretations/{user}",
    tag = "Interpretations",
    responses(
        (status = 200, description = "The interpretation.", body = gprinterp::Document),
        (status = 404, description = "`interpretation_not_found`.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::own_or_download(DownloadScope::Picks)))),
)]
pub async fn get_interpretation(
    State(state): State<Arc<AppState>>,
    Path((radargram_id, user)): Path<(String, String)>,
    caller: Caller,
) -> Result<impl IntoResponse, ApiError> {
    let project = readable_project(&state)?;
    let radargram = parse_radargram(&radargram_id)?;
    let user = parse_user(&user)?;
    may_read_interpretation(&caller, &user)?;

    let stored = stored_interpretation(project, &radargram, &user)?;

    let body = serde_json::to_value(&stored.document).or_internal("serialize_failed")?;
    Ok((
        [(header::ETAG, format!("\"{}\"", stored.version))],
        Json(body),
    ))
}

/// The interpretation as drawn on the radargram's current revision, when it was
/// picked on an earlier one, with a report of what carrying it over changed.
#[utoipa::path(
    get,
    path = "/api/v1/datasets/{radargram_id}/interpretations/{user}/carried",
    tag = "Interpretations",
    responses(
        (status = 200, description = "As carried.", body = CarriedView),
        (status = 404, description = "`interpretation_not_found`.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::own_or_download(DownloadScope::Picks)))),
)]
// The stored interpretation as it should be *drawn* on the revision this
// catalog is serving, with a report of what carrying it cost (#148).
//
// A separate route rather than a flag on the read above, so the authored
// document is never quietly swapped for a derived one. Whoever asks for
// the interpretation gets the interpretation; whoever asks for the view
// gets the view and is told which it is.
pub async fn get_interpretation_carried(
    State(state): State<Arc<AppState>>,
    Path((radargram_id, user)): Path<(String, String)>,
    caller: Caller,
) -> Result<impl IntoResponse, ApiError> {
    let project = readable_project(&state)?;
    let radargram = parse_radargram(&radargram_id)?;
    let user = parse_user(&user)?;
    may_read_interpretation(&caller, &user)?;

    let catalog = state.catalog();
    let entry = lookup_dataset(&catalog, radargram.as_str())?;
    let revision = entry.revision_id.clone();
    let path = entry_path(&state, entry)?;
    let axes = current_axes(project, &path, entry);
    drop(catalog);

    let stored = stored_interpretation(project, &radargram, &user)?;

    let source = crate::interp::carry::with_kept_axes(project, &radargram, &stored.document);
    let mut carried = crate::interp::carry::carry(&source, &axes, revision.as_str());
    add_processing_warnings(
        &mut carried,
        project,
        &radargram,
        &stored.document,
        crate::interp::source::read_axis_declarations(&path)
            .ok()
            .as_ref(),
    );

    Ok((
        [(header::ETAG, format!("\"{}\"", stored.version))],
        Json(CarriedView {
            report: carried.report,
            document: carried.document,
        }),
    ))
}

/// The anchor axes of the revision `entry` serves, from its file at `path`:
/// what picks drawn on an earlier revision are carried onto.
///
/// Checked against the checksum the ledger recorded for this revision,
/// which is the only thing that can see a file edited in place and given
/// back its old processing date.
pub(super) fn current_axes(
    project: &Project,
    path: &std::path::Path,
    entry: &super::catalog::CatalogEntry,
) -> crate::interp::anchors::Axes {
    let baseline = crate::project::revisions::ledger::read(project.documents())
        .ok()
        .and_then(|(l, _)| {
            l.current(entry.radargram_id.as_str())
                .and_then(|r| r.axis_checksum.clone())
        });
    crate::interp::anchors::axes_for_revision_checked(
        path,
        &entry.radargram_id,
        &entry.revision_id,
        baseline.as_deref(),
    )
}

/// `GET …/interpretations/{user}/carried`: the picks as they would be drawn
/// on the current revision, and what carrying them there did.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct CarriedView {
    report: crate::interp::carry::CarryReport,
    /// The gprinterp document as it should be drawn, or `null` when it
    /// cannot be carried (`report.severity` is `refused`).
    #[schema(required = true)]
    document: Option<gprinterp::Document>,
}

#[derive(Debug, serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PromoteQuery {
    /// The revision the caller believes is current, and is adopting onto.
    /// Required.
    #[serde(default)]
    #[param(required = true)]
    onto: Option<String>,
}

/// Adopt the carried-over interpretation, sent as the body as the caller looked
/// at it, as the interpretation on the current revision.
#[utoipa::path(
    post,
    path = "/api/v1/datasets/{radargram_id}/interpretations/{user}/promote",
    tag = "Interpretations",
    params(PromoteQuery),
    request_body = gprinterp::Document,
    responses(
        (status = 200, description = "Adopted.", body = Promoted),
        (status = 400, description = "`onto_required`.", body = ErrorBody),
        (status = 404, description = "`interpretation_not_found`.", body = ErrorBody),
        (status = 409, description = "`stale_revision`: `onto` is not current; `already_current`; or `cannot_be_carried`.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Picker)).own()))),
)]
// Adopt the carried view as the interpretation: "I have looked at these
// on the current revision, they are in the right place, and they are now
// my picks on it."
//
// # Why this is a route and not just a save
//
// #148 argues at length against *migrating* interpretations, and every
// word of it holds: re-anchoring is approximate, writing it back would
// launder an approximation into ground truth, it compounds across
// successive replaces, and it cannot be undone. That argument is about
// something happening **automatically**, to everybody's picks, as a side
// effect of a replace.
//
// This is the opposite: one person, one document, having looked at it.
// The three objections are answered rather than ignored —
//
// - *approximate*: the document records that it was carried, in
//   `meta.ridal_carried_from`, so the artefact itself says its
//   coordinates were derived rather than drawn;
// - *compounds*: it records what it was carried **from**, so a chain is
//   visible rather than invisible;
// - *irreversible*: the version as drawn is archived first.
//
// # What gets stored is what was on screen
//
// Including any edit made on top of the carried view. An earlier version
// of this recomputed the carry here and ignored the request body, on the
// grounds that a derived view arriving back as an authored document
// should not be trusted — which threw away exactly the edits somebody had
// just made. The reasoning was wrong: an edit made over a carried view is
// made by dragging a vertex across *this* revision, so it is already in
// this revision's index space and there is nothing to carry about it. The
// browser is the authority on coordinates for every ordinary save, and
// this is no different.
//
// What the body cannot be trusted about is *which revision* it was
// looking at, so it says: `?onto=` must name the revision this catalog is
// currently serving. A tab left open across a replace then fails loudly
// rather than writing coordinates validated against a file that is gone.
//
// The server still recomputes the carry, but only to compare — so the
// provenance can record whether what arrived is the carry as derived or
// the carry as adjusted.
pub async fn promote_interpretation(
    State(state): State<Arc<AppState>>,
    Path((radargram_id, user)): Path<(String, String)>,
    Query(query): Query<PromoteQuery>,
    caller: Caller,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<impl IntoResponse, ApiError> {
    let project = project_for(&state, &caller, Role::Picker, "adopt carried picks")?;
    let radargram = parse_radargram(&radargram_id)?;
    // Same rule as writing: interpretations belong to whoever drew them,
    // and not even an admin may adopt on someone else's behalf.
    let user = writing_as(&caller, &user)?;

    let _lifecycle = state.lifecycle_lock().await;

    let catalog = state.catalog();
    let entry = lookup_dataset(&catalog, radargram.as_str())?;
    let revision = entry.revision_id.clone();
    let path = entry_path(&state, entry)?;
    drop(catalog);

    let stored = stored_interpretation(project, &radargram, &user)?;

    // The page has to say which revision it was looking at. Without this a
    // tab left open across a replace would adopt coordinates validated
    // against a file that is no longer there, and the provenance would
    // record it as deliberate.
    match query.onto.as_deref() {
        Some(onto) if onto == revision.as_str() => {}
        Some(_) => {
            return Err(ApiError::conflict(
                "stale_revision",
                "This radargram was replaced while the page was open, so what you are \
                 looking at is not the current version. Reload, check the picks again, \
                 and adopt them then.",
            ))
        }
        None => {
            return Err(ApiError::bad_request(
                "onto_required",
                "Adopting has to say which revision it is adopting onto.",
            ))
        }
    }

    let from_revision = stored
        .document
        .source
        .as_ref()
        .and_then(|s| s.revision_id.clone());
    if from_revision.as_deref() == Some(revision.as_str()) {
        return Err(ApiError::conflict(
            "already_current",
            "These picks were drawn on the revision you are looking at, so there is \
             nothing to adopt.",
        ));
    }

    let axes = crate::interp::anchors::axes_for_revision(&path, &radargram, &revision);
    // What the page showed, so adopting cannot refuse picks it displayed.
    let source = crate::interp::carry::with_kept_axes(project, &radargram, &stored.document);
    let mut carried = crate::interp::carry::carry(&source, &axes, revision.as_str());
    add_processing_warnings(
        &mut carried,
        project,
        &radargram,
        &stored.document,
        crate::interp::source::read_axis_declarations(&path)
            .ok()
            .as_ref(),
    );
    let Some(derived) = carried.document else {
        return Err(ApiError::conflict(
            "cannot_be_carried",
            format!(
                "These picks cannot be placed on this revision, so there is nothing to \
                 adopt: {}",
                carried
                    .report
                    .refusal
                    .unwrap_or_else(|| "no shared anchor axis".to_string())
            ),
        ));
    };

    // The document the page is showing, which is the carry plus whatever
    // was adjusted on top of it. Validated exactly as a save is: reaching
    // this route is not a way around the rules that govern writing picks.
    let mut document: gprinterp::Document = serde_json::from_value(body)
        .map_err(|e| ApiError::bad_request("invalid_interpretation", e.to_string()))?;
    let report = gprinterp::validate(&document);
    if !report.errors.is_empty() {
        let joined: Vec<String> = report.errors.iter().map(|e| e.to_string()).collect();
        return Err(ApiError::bad_request(
            "invalid_interpretation",
            joined.join("; "),
        ));
    }
    let (layer_set, _) = layers::read(project.documents()).map_err(layer_error)?;
    let violations = checks::check(
        &document,
        &|label| layer_set.allows_overhangs(label),
        &|label| layer_set.warns_on_duplicates(label),
        &|a, b| layer_set.conflicts(a, b),
    );
    if !violations.is_empty() {
        let joined: Vec<String> = violations.iter().map(|v| v.to_string()).collect();
        return Err(ApiError::bad_request("violation", joined.join("; ")));
    }

    // Whether what arrived is the carry as derived, or the carry as
    // adjusted by hand. Both are legitimate and they are different things,
    // and the provenance should not claim the first when it was the
    // second.
    let edited = document.features != derived.features;

    // Checked before the archive, not only at the write. The store makes
    // the write itself atomic, but by then a copy has already been filed
    // away -- so a conflict would leave a stray archived version of a
    // document that was never replaced.
    let expectation = expectation_from(&headers);
    if let Expectation::Version(expected) = &expectation {
        if expected != &stored.version {
            return Err(ApiError::precondition_failed(
                "version_conflict",
                "These picks were changed somewhere else while this page was open.",
            ));
        }
    }

    let at = crate::datetime::now_rfc3339();

    // Before anything is overwritten. This is what makes adopting
    // reversible, which is what makes it defensible at all.
    let archived = interpretations::archive_one(project.documents(), &radargram, &user, &at)
        .map_err(interpretation_error)?;

    // The document now belongs to this revision, and says how it got here.
    document
        .source
        .get_or_insert_with(Default::default)
        .revision_id = Some(revision.to_string());
    document
        .coordinates
        .get_or_insert_with(Default::default)
        .axes = serde_json::to_value(&axes)
        .ok()
        .and_then(|v| serde_json::from_value(v).ok());
    document.date_modified = Some(at.clone());
    let provenance = serde_json::json!({
        "from_revision": from_revision,
        "to_revision": revision.to_string(),
        "at": at,
        "by": user.as_str(),
        "x_anchor": carried.report.x_anchor,
        "y_anchor": carried.report.y_anchor,
        "severity": carried.report.severity,
        "dropped": carried.report.dropped.len(),
        "clipped": carried.report.clipped.len(),
        "edited_after_carry": edited,
        "note": "Coordinates were carried from an earlier revision and adopted here, \
                 not drawn on this one. gprinterp SPEC 8.3: a carried travel time is \
                 never exact.",
    });
    document
        .meta
        .get_or_insert_with(Default::default)
        .insert("ridal_carried_from".to_string(), provenance);

    // The same precondition a save carries. `Any` meant adopting from a
    // page that loaded before another tab saved overwrote the newer
    // document -- archived, but replaced without anybody being told, where
    // an ordinary save in the same position is refused with 412.
    let version = interpretations::write(
        project.documents(),
        &radargram,
        &user,
        &document,
        &expectation,
    )
    .map_err(interpretation_error)?;

    audit::record(
        project.documents(),
        audit::Entry {
            to_radargram_id: None,
            at,
            user: caller.audit_name(),
            action: audit::Action::Adopted,
            radargram_id: radargram.to_string(),
            revision_id: Some(revision.to_string()),
            note: Some(format!(
                "{} adopted picks carried from {}{}",
                user.as_str(),
                from_revision.as_deref().unwrap_or("an unnamed revision"),
                match carried.report.dropped.len() {
                    0 => String::new(),
                    n => format!(", leaving out {n} that did not fit"),
                }
            )),
        },
    );

    Ok((
        [(header::ETAG, format!("\"{version}\""))],
        Json(Promoted {
            radargram_id: radargram.as_str().to_string(),
            user: user.as_str().to_string(),
            from_revision,
            to_revision: revision.to_string(),
            dropped: carried.report.dropped,
            archived: archived.map(|p| p.display().to_string()),
        }),
    ))
}

/// `POST …/interpretations/{user}/promote`: the carried view is now the
/// interpretation.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct Promoted {
    radargram_id: String,
    user: String,
    /// The revision the picks were drawn on, where the document said.
    #[schema(required = true)]
    from_revision: Option<String>,
    /// The revision they are now drawn on.
    to_revision: String,
    /// Features that did not fit on the new revision and were left out.
    dropped: Vec<crate::interp::carry::Dropped>,
    /// Where the interpretation as it was drawn was kept, or `null` when
    /// nothing needed keeping.
    #[schema(required = true)]
    archived: Option<String>,
}

/// Save the caller's interpretation. Refused if a line breaks its layer's
/// rules, such as an overhang on a layer that does not allow them. Takes `If-
/// Match`.
#[utoipa::path(
    put,
    path = "/api/v1/datasets/{radargram_id}/interpretations/{user}",
    tag = "Interpretations",
    request_body = gprinterp::Document,
    responses(
        (status = 200, description = "Saved over the one there was.", body = Saved),
        (status = 201, description = "Saved, the first.", body = Saved),
        (status = 400, description = "`invalid_interpretation` or `violation`: a line breaks its layer's rules.", body = ErrorBody),
        (status = 404, description = "`dataset_not_found`, or `dataset_moved`: its picks were transferred to another radargram, which the message names.", body = ErrorBody),
        (status = 412, description = "`version_conflict`: the `If-Match` is not the current version.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Picker)).own()))),
)]
pub async fn put_interpretation(
    State(state): State<Arc<AppState>>,
    Path((radargram_id, user)): Path<(String, String)>,
    caller: Caller,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<impl IntoResponse, ApiError> {
    let project = project_for(&state, &caller, Role::Picker, "save an interpretation")?;
    let radargram = parse_radargram(&radargram_id)?;
    let user = writing_as(&caller, &user)?;

    // Held from the catalog check to the write, because the two are one
    // decision. A removal archives this radargram's interpretations and then
    // deletes its file; a save landing between those two steps passes the
    // check against a catalog that still lists it and recreates the document
    // the archive just emptied -- picks left behind for a radargram that is
    // gone, outside the archive, waiting to reattach to whatever takes the
    // id next. Saves are manual and removals are rare, so the contention
    // this adds is not measurable.
    // Held from the catalog check to the write, because the two are one
    // decision. A removal archives this radargram's interpretations and then
    // deletes its file; a save landing between those two steps passes the
    // check against a catalog that still lists it and recreates the document
    // the archive just emptied -- picks left behind for a radargram that is
    // gone, outside the archive, waiting to reattach to whatever takes the
    // id next. Saves are manual and removals are rare, so the contention
    // this adds is not measurable.
    let _lifecycle = state.lifecycle_lock().await;

    // The dataset must be in this catalog. Otherwise a typo in the URL
    // silently creates an interpretation directory for a radargram that does
    // not exist, which nothing would ever read.
    if state.catalog().find_entry(radargram.as_str()).is_none() {
        // A picker left open on a radargram whose id was changed under it
        // (#500): its work is only in the browser now, and the one useful
        // thing to say is where the saved picks went.
        if let Some(to) = audit::moved_to(project.documents(), radargram.as_str()) {
            return Err(ApiError::not_found(
                "dataset_moved",
                format!(
                    "'{}' is no longer in the catalog: its saved picks were moved to \
                     '{to}'. The changes on this page were not saved; open '{to}' to \
                     continue there.",
                    radargram.as_str()
                ),
            ));
        }
        return Err(ApiError::not_found(
            "dataset_not_found",
            format!("No dataset with id '{}'", radargram.as_str()),
        ));
    }

    let document: gprinterp::Document = serde_json::from_value(body)
        .map_err(|e| ApiError::bad_request("invalid_interpretation", e.to_string()))?;

    let report = gprinterp::validate(&document);
    if !report.errors.is_empty() {
        let joined: Vec<String> = report.errors.iter().map(|e| e.to_string()).collect();
        return Err(ApiError::bad_request(
            "invalid_interpretation",
            joined.join("; "),
        ));
    }

    // The overhang guardrail, enforced here because this is the boundary
    // where picks enter the store. The browser checks while drawing too, but
    // that is a convenience: anything reaching this route -- a second client,
    // a script, a replayed request -- has to pass the same rule.
    let (layer_set, _) = layers::read(project.documents()).map_err(layer_error)?;
    let violations = checks::check(
        &document,
        &|label| layer_set.allows_overhangs(label),
        &|label| layer_set.warns_on_duplicates(label),
        &|a, b| layer_set.conflicts(a, b),
    );
    if !violations.is_empty() {
        let joined: Vec<String> = violations.iter().map(|v| v.to_string()).collect();
        return Err(ApiError::bad_request("violation", joined.join("; ")));
    }

    let existed = interpretations::read(project.documents(), &radargram, &user)
        .map_err(interpretation_error)?
        .is_some();

    let version = interpretations::write(
        project.documents(),
        &radargram,
        &user,
        &document,
        &expectation_from(&headers),
    )
    .map_err(interpretation_error)?;

    let status = if existed {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((
        status,
        [(header::ETAG, format!("\"{version}\""))],
        Json(Saved {
            radargram_id: radargram.as_str().to_string(),
            user: user.as_str().to_string(),
            version: version.as_str().to_string(),
            // Warnings are reported, not enforced: the format is permissive
            // by design and a document missing a stable feature id still
            // saves correctly.
            warnings: report.warnings.iter().map(|w| w.to_string()).collect(),
        }),
    ))
}

/// `PUT …/interpretations/{user}`: the interpretation is saved.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct Saved {
    radargram_id: String,
    user: String,
    /// The new version, also sent as the `ETag`. Send it as `If-Match` with
    /// the next save.
    version: String,
    /// What the gprinterp validator noticed but did not refuse, such as a
    /// feature without a stable id.
    warnings: Vec<String>,
}

/// Delete the caller's interpretation. Takes `If-Match`.
#[utoipa::path(
    delete,
    path = "/api/v1/datasets/{radargram_id}/interpretations/{user}",
    tag = "Interpretations",
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "`interpretation_not_found`.", body = ErrorBody),
        (status = 412, description = "`version_conflict`: the `If-Match` is not the current version.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Picker)).own()))),
)]
pub async fn delete_interpretation(
    State(state): State<Arc<AppState>>,
    Path((radargram_id, user)): Path<(String, String)>,
    caller: Caller,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let project = project_for(&state, &caller, Role::Picker, "delete an interpretation")?;
    let radargram = parse_radargram(&radargram_id)?;
    let user = writing_as(&caller, &user)?;

    // Conditional like the write, so a client holding a stale version
    // cannot delete picks drawn after it last read. Deleting is the one
    // operation with nothing left to reconstruct from.
    let expected = expectation_from(&headers);
    let existed = interpretations::remove(project.documents(), &radargram, &user, &expected)
        .map_err(interpretation_error)?;
    if !existed {
        return Err(no_interpretation(&radargram, &user));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// The project's layers, their rules and exclusivity groups, with an `ETag`.
#[utoipa::path(
    get,
    path = "/api/v1/layers",
    tag = "Layers",
    responses(
        (status = 200, description = "The layers.", body = LayersView),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
// A catalog with no project returns an empty vocabulary rather than a 404:
// the viewer asks for this on every page load, and a read-only catalog
// having no layers is a normal answer, not a failure.
pub async fn get_layers(
    State(state): State<Arc<AppState>>,
    caller: Caller,
) -> Result<impl IntoResponse, ApiError> {
    let Some(project) = state.project.as_ref() else {
        return Ok((
            [(header::ETAG, String::new())],
            Json(LayersView {
                layers: Vec::new(),
                groups: Vec::new(),
                writable: false,
            }),
        ));
    };

    let (set, version) = layers::read(project.documents()).map_err(layer_error)?;
    let etag = version
        .map(|v| format!("\"{v}\""))
        .unwrap_or_else(String::new);
    Ok((
        [(header::ETAG, etag)],
        Json(LayersView {
            layers: set.layers,
            // Mutually exclusive layer groups (#208). Read here so the
            // management page can show and edit them; the derive step already
            // consumes them from the same document.
            groups: set.groups,
            // Readable by a viewer, changeable by an operator: a picker
            // *uses* layers but does not get to invent them, or a project
            // accumulates `bed`, `Bed` and `bedrock` within a week.
            writable: caller.may(Role::Operator),
        }),
    ))
}

/// `GET /api/v1/layers`: the project's layer vocabulary.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct LayersView {
    layers: Vec<layers::Layer>,
    /// Mutually exclusive groups of layers.
    groups: Vec<layers::ExclusivityGroup>,
    /// Whether the caller may change them (`operator`).
    writable: bool,
}

/// `PUT /api/v1/layers`: the vocabulary as saved.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct SavedLayers {
    layers: Vec<layers::Layer>,
    groups: Vec<layers::ExclusivityGroup>,
    /// The new version, as the `ETag` gives it.
    version: String,
}

/// `GET /api/v1/layers/usage`: how many picked features use each layer.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct LayerUsage {
    /// Features per defined layer, by id, zero included.
    counts: std::collections::BTreeMap<String, usize>,
    /// Features per label in use that no layer defines.
    undefined: std::collections::BTreeMap<String, usize>,
}

/// The stored interpretation file, byte for byte. Needs the download scope even
/// for one's own.
#[utoipa::path(
    get,
    path = "/api/v1/datasets/{radargram_id}/interpretations/{user}/raw",
    tag = "Interpretations",
    responses(
        (status = 200, description = "The file, as an attachment.", content_type = "application/json"),
        (status = 404, description = "`interpretation_not_found`.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::download(DownloadScope::Picks)))),
)]
// The stored gprinterp document, byte for byte, as a download. Distinct
// from the plain `GET` above, which the viewer uses and which is not a
// file: this one is what leaves Ridal for another tool, so it keeps
// whatever the file actually contains -- including fields this version
// does not model -- rather than a re-serialisation of what was parsed.
pub async fn get_interpretation_raw(
    State(state): State<Arc<AppState>>,
    Path((radargram_id, user)): Path<(String, String)>,
    caller: Caller,
) -> Result<impl IntoResponse, ApiError> {
    caller.require_download(DownloadScope::Picks, "raw picks")?;
    let project = readable_project(&state)?;
    let radargram = parse_radargram(&radargram_id)?;
    let user = parse_user(&user)?;

    let relative = std::path::Path::new(crate::project::INTERPRETATIONS_DIR)
        .join(radargram.as_str())
        .join(format!("{}{}", user.as_str(), interpretations::SUFFIX));
    let stored = project
        .documents()
        .read(&relative)
        .map_err(|e| store_error(&e))?
        .ok_or_else(|| {
            ApiError::not_found(
                "interpretation_not_found",
                format!(
                    "'{}' has no saved interpretation of '{}'.",
                    user.as_str(),
                    radargram.as_str()
                ),
            )
        })?;

    let filename = format!(
        "{}-{}{}",
        radargram.as_str(),
        user.as_str(),
        interpretations::SUFFIX
    );
    Ok((
        [
            (header::CONTENT_TYPE, "application/json".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filename}\""),
            ),
            (header::ETAG, format!("\"{}\"", stored.version)),
        ],
        stored.text,
    ))
}

/// `GET /api/v1/datasets/{id}/interpretations/{user}/level2` -- the derived
/// point product, as a download.
///
/// Derived from the *stored* interpretation rather than from anything the
/// browser holds, so what is downloaded is exactly what was saved. The
/// picker hides the link while there are unsaved picks for the same reason.
#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct Level2Query {
    /// "auto", "per-trace", "vertices", or a distance in metres.
    #[serde(default)]
    spacing: Option<String>,
    /// "geojson" (default) or "csv".
    #[serde(default)]
    format: Option<String>,
    /// Coordinates for the GeoJSON geometry: absent for WGS84, "native" for
    /// the radargram's own projected CRS, or any CRS string PROJ accepts.
    /// Ignored for CSV, which carries both regardless.
    #[serde(default)]
    crs: Option<String>,
    /// Whose picks a merged download covers; the caller's own when left
    /// out. Ignored by the single-user route, which names its user in the
    /// path.
    // The caller's own is what "download my level 2 points for this group"
    // means and what the button in the UI sends. An anonymous reader has no
    // "own", so they have to name someone.
    #[serde(default)]
    user: Option<String>,
    /// `admin` only: one file with every contributor's points, each row
    /// still tagged with its user.
    #[serde(default)]
    every_user: bool,
    /// Export the computed derived layers instead of the picked points.
    /// Only the merged (group/catalog) route reads this; the single-radargram
    /// derived export has its own route.
    #[serde(default)]
    derived: bool,
    /// When `derived`, include derived layers marked "not listed".
    #[serde(default)]
    include_unlisted: bool,
}

/// One person's picked layers as points, from what is saved. `every_user`
/// (`admin` only) exports every contributor instead.
#[utoipa::path(
    get,
    path = "/api/v1/datasets/{radargram_id}/interpretations/{user}/level2",
    tag = "Level 2 points",
    params(Level2Query),
    responses(
        (status = 200, description = "The points, as an attachment.", content(("application/geo+json"), ("text/csv"))),
        (status = 404, description = "`interpretation_not_found`.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::download(DownloadScope::Derived)))),
)]
pub async fn interpretation_level2(
    State(state): State<Arc<AppState>>,
    Path((radargram_id, user)): Path<(String, String)>,
    caller: Caller,
    axum::extract::Query(query): axum::extract::Query<Level2Query>,
) -> Result<impl IntoResponse, ApiError> {
    // Off the async workers, as the merged export is: reading the
    // radargram and sampling every pick blocks for as long as it takes
    // (#510).
    tokio::task::spawn_blocking(move || {
        interpretation_level2_blocking(&state, &caller, &radargram_id, &user, query)
    })
    .await
    .map_err(|e| {
        ApiError::internal(
            "level2_task_failed",
            format!("Level 2 export task failed: {e}"),
        )
    })?
}

fn interpretation_level2_blocking(
    state: &AppState,
    caller: &Caller,
    radargram_id: &str,
    user: &str,
    query: Level2Query,
) -> Result<(HeaderMap, String), ApiError> {
    caller.require_download(DownloadScope::Derived, "level 2 points")?;
    let project = readable_project(state)?;
    let radargram = parse_radargram(radargram_id)?;
    let requested = parse_user(user)?;

    let catalog = state.catalog();
    let entry = lookup_dataset(&catalog, radargram.as_str())?;
    let path = entry_path(state, entry)?;
    let spacing = crate::cli::parse_spacing(query.spacing.as_deref().unwrap_or("auto"))
        .map_err(|e| ApiError::bad_request("invalid_spacing", e))?;
    let geometry =
        crate::interp::source::read_geometry(&path).or_internal("radargram_read_failed")?;
    let (layer_set, _) = layers::read(project.documents()).map_err(layer_error)?;
    let allows = |label: Option<&str>| layer_set.allows_overhangs(label);

    // One named user, or every contributor for an admin. The role check is
    // the gate; `every_user` only asks for it.
    let users: Vec<UserId> = if query.every_user {
        caller.require(Role::Admin, "download every user's picks")?;
        interpretations::list_users(project.documents(), &radargram)
            .map_err(interpretation_error)?
            .into_iter()
            .map(|name| parse_user(&name))
            .collect::<Result<Vec<_>, _>>()?
    } else {
        vec![requested.clone()]
    };

    let mut exports = Vec::new();
    let mut warnings = Vec::new();
    // Every user's points share one total: `every_user` multiplies the same
    // radargram's grid by the number of contributors (#135).
    let mut exported_points = 0usize;
    for user in &users {
        let Some(stored) = interpretations::read(project.documents(), &radargram, user)
            .map_err(interpretation_error)?
        else {
            continue;
        };
        // The same refusal the CLI makes. Without it a misplaced or
        // hand-edited document exports against the wrong radargram and
        // produces depths that are plausible and wrong.
        let identity = checks::check_identity(&stored.document, &geometry)
            .map_err(|e| ApiError::bad_request("radargram_mismatch", e))?;
        if let Some(warning) = identity.warning {
            warnings.push(warning);
        }
        let export = crate::interp::level2::export_with_budget(
            &stored.document,
            &geometry,
            spacing,
            user.as_str(),
            &allows,
            exported_points,
        )
        .map_err(|e| ApiError::bad_request("level2_failed", e.to_string()))?;
        exported_points += export.points.len();
        exports.push(export);
    }
    if exports.is_empty() {
        return Err(ApiError::not_found(
            "interpretation_not_found",
            format!(
                "'{}' has no saved interpretation of '{}'. Save some picks first.",
                requested.as_str(),
                radargram.as_str()
            ),
        ));
    }

    let csv = matches!(query.format.as_deref(), Some("csv"));
    let (body, content_type, extension) = if csv {
        (
            crate::interp::writer::to_csv(&exports),
            "text/csv; charset=utf-8",
            "csv",
        )
    } else {
        let output_crs = match query.crs.as_deref() {
            None | Some("") => crate::interp::writer::OutputCrs::Wgs84,
            Some(name) => crate::interp::writer::OutputCrs::Named(name.to_string()),
        };
        (
            crate::interp::writer::to_geojson(&exports, &output_crs)
                // A CRS the projection tools cannot resolve is the caller's
                // mistake, not a server fault.
                .map_err(|e| ApiError::bad_request("invalid_crs", e))?,
            "application/geo+json",
            "geojson",
        )
    };

    // A distinct, descriptive name: the picked and derived downloads used to
    // share one, so a browser saved the second under the first's name and it
    // was impossible to tell which file was which.
    let who = if query.every_user {
        format!("{}-every-user", requested.as_str())
    } else {
        requested.as_str().to_string()
    };
    let filename = format!(
        "{}-{}-picked-layer-points.{extension}",
        radargram.as_str(),
        who
    );
    let mut headers = HeaderMap::new();
    let set = |headers: &mut HeaderMap, name: header::HeaderName, value: String| {
        if let Ok(value) = value.parse() {
            headers.insert(name, value);
        }
    };
    set(&mut headers, header::CONTENT_TYPE, content_type.to_string());
    // A download must not be served from a stale cache: the whole point is
    // that it reflects the saved state at the moment it is asked for.
    set(&mut headers, header::CACHE_CONTROL, "no-store".to_string());
    set(
        &mut headers,
        header::CONTENT_DISPOSITION,
        format!("attachment; filename=\"{filename}\""),
    );
    // A revision mismatch is not fatal -- the indices may still line up --
    // but a download that quietly used stale picks should say so. The CLI
    // prints this to stderr; over HTTP the header is the only place it can
    // go without corrupting the file.
    if !warnings.is_empty() {
        set(
            &mut headers,
            header::WARNING,
            format!("199 ridal \"{}\"", warnings.join("; ")),
        );
    }
    Ok((headers, body))
}

/// `GET /api/v1/settings`: the project's defaults, what the caller may change,
/// and the caller's own preferences, for the settings page.
///
/// On a server without a project, `project` is `false` and the
/// project's values are `null`.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct ProjectSettings {
    /// Whether the server is serving a project at all.
    project: bool,
    /// Whether the caller may change the project's defaults (`operator`).
    can_edit_project: bool,
    /// Whether the caller may change members and the access policy: an
    /// `admin`, in a project served by a site.
    can_edit_access: bool,
    /// Whether the caller may change what only an `admin` may: the size
    /// limit and the descriptions.
    can_administer: bool,
    /// The project's size on disk, in bytes. `null` below `operator`.
    #[schema(required = true)]
    size_bytes: Option<u64>,
    /// The project's upload size limit, in bytes. `null` below `operator`.
    #[schema(required = true)]
    max_bytes: Option<u64>,
    /// The limit a project has when it sets none, in bytes.
    default_max_bytes: u64,
    /// The caller's account, or `null` for an anonymous reader.
    #[schema(required = true)]
    user: Option<String>,
    /// The caller's effective role.
    role: Role,
    /// The caller's effective download scope.
    download: DownloadScope,
    /// Whether the site has accounts to sign in to.
    authentication_configured: bool,
    /// The project's display name.
    #[schema(required = true)]
    name: Option<String>,
    /// The short description, plain text.
    #[schema(required = true)]
    description: Option<String>,
    /// The long description, Markdown source.
    #[schema(required = true)]
    description_long: Option<String>,
    /// The project directory on the server.
    #[schema(required = true)]
    root: Option<String>,
    /// The render profile a request that names none gets.
    #[schema(required = true)]
    default_profile: Option<String>,
    /// The render profile of the catalog's overviews, or `auto`; `null` is
    /// `auto`.
    #[schema(required = true)]
    default_overview_profile: Option<String>,
    /// The render profiles overviews can be drawn with, by name: the
    /// built-ins that are not hidden, then the project's own.
    overview_profiles: Vec<String>,
    /// The CRS a radargram whose raw data names none is processed in;
    /// `null` for the UTM zone that suits each track.
    #[schema(required = true)]
    processing_crs: Option<String>,
    /// The render profiles to choose from, by name: the built-ins that are
    /// not hidden, then the project's own (#183).
    profiles: Vec<String>,
    /// The built-in render profiles this project does not offer.
    hidden_profiles: Vec<String>,
    /// Whether people may keep render profiles of their own.
    personal_profiles: bool,
    /// The horizontal stretch radargrams open at.
    #[schema(required = true)]
    default_xscale: Option<f64>,
    /// The stretch factors the viewer offers.
    xscales: Vec<super::routes::ScaleOption>,
    /// The caller's own render profile.
    #[schema(required = true)]
    my_profile: Option<String>,
    /// The caller's own overview profile, or `auto`.
    #[schema(required = true)]
    my_overview_profile: Option<String>,
    /// The caller's own stretch.
    #[schema(required = true)]
    my_xscale: Option<f64>,
    /// The caller's own choice of opening the viewer with picks shown.
    #[schema(required = true)]
    my_show_picks: Option<bool>,
    /// The caller's own point spacing for downloads.
    #[schema(required = true)]
    my_spacing: Option<String>,
    /// The caller's own download format.
    #[schema(required = true)]
    my_format: Option<String>,
    /// The point spacings the download dialogs offer.
    spacings: Vec<super::routes::Choice>,
    /// The formats the download dialogs offer.
    formats: Vec<super::routes::Choice>,
    /// The project's point spacing for downloads.
    #[schema(required = true)]
    default_spacing: Option<String>,
    /// The project's download format.
    #[schema(required = true)]
    default_format: Option<String>,
    /// Whether the catalog opens with each group's radargrams listed.
    #[schema(required = true)]
    default_show_group_radargrams: Option<bool>,
    /// The caller's own choice of the same.
    #[schema(required = true)]
    my_show_group_radargrams: Option<bool>,
    /// The caller's own choice of opening the viewer zoomed out.
    #[schema(required = true)]
    my_open_zoomed_out: Option<bool>,
    /// The caller's own choice of tooltips on the handles of a line.
    #[schema(required = true)]
    my_show_vertex_tooltips: Option<bool>,
    /// The basemaps that may be chosen: the project's own and the built-in
    /// one, without those that cannot be drawn.
    #[schema(value_type = Vec<Object>)]
    basemaps: Vec<serde_json::Value>,
    /// The project's own basemaps, as `ridal.toml` holds them.
    #[schema(value_type = Vec<Object>)]
    project_basemaps: Vec<crate::project::basemaps::Basemap>,
    /// The basemap someone who has not chosen sees; `null` for the first.
    #[schema(required = true)]
    default_basemap: Option<String>,
    /// Whether Ridal's built-in basemap is offered.
    built_in_basemap: bool,
    /// What is wrong with the project's basemaps that cannot be drawn.
    basemap_problems: Vec<String>,
    /// The project's vector overlays, as `ridal.toml` holds them.
    #[schema(value_type = Vec<Object>)]
    overlays: Vec<crate::project::overlays::Overlay>,
    /// What is wrong with the overlays that cannot be drawn.
    overlay_problems: Vec<String>,
    /// The caller's own basemap.
    #[schema(required = true)]
    my_basemap: Option<String>,
    /// Which groups' maps the catalog opens with shown.
    #[schema(required = true)]
    default_show_group_maps: Option<GroupMaps>,
    /// The caller's own choice of the same.
    #[schema(required = true)]
    my_show_group_maps: Option<GroupMaps>,
}

/// The project's defaults. On a server without a project, answers
/// `project: false`.
#[utoipa::path(
    get,
    path = "/api/v1/settings",
    tag = "Preferences and project settings",
    responses((status = 200, description = "The settings.", body = ProjectSettings)),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
// Answers for a non-project catalog too, so the page can explain itself
// rather than 404.
pub async fn get_settings(
    State(state): State<Arc<AppState>>,
    caller: Caller,
) -> Result<impl IntoResponse, ApiError> {
    let project = state.project.as_ref();

    // The caller's own preferences, which are what the "My settings"
    // section edits. An anonymous reader has nowhere to keep any, so they
    // get the empty set and the section is not offered.
    let mine = match (project, caller.user.as_ref()) {
        (Some(project), Some(user)) => crate::project::preferences::read(project.documents(), user)
            .or_internal("preferences_read_failed")?,
        _ => crate::project::preferences::Preferences::default(),
    };

    // Project size is shown to operator and above, not every reader: it is
    // operational information, and walking the tree on each settings load is
    // work worth not doing for a viewer who cannot change anything (#173).
    let can_edit_project = caller.may(Role::Operator);
    let size_bytes = if can_edit_project {
        project.map(|p| p.size_bytes())
    } else {
        None
    };
    let max_bytes = if can_edit_project {
        project.map(|p| p.max_bytes())
    } else {
        None
    };

    Ok(Json(ProjectSettings {
        project: project.is_some(),
        // What each section may do, answered once here rather than inferred
        // in JavaScript from a role string it would have to rank itself.
        can_edit_project,
        // Members and the access policy exist only in a site: a project on
        // its own has no accounts for them to be about.
        can_edit_access: state.site.is_some() && caller.may(Role::Admin),
        // Whether the caller may change what only an administrator may: the
        // size cap and the descriptions (#173, #285). Distinct from
        // `can_edit_access`, which also asks whether there is a site to
        // administer; this is the narrower question the server's own
        // `require(Role::Admin, ...)` gates answer.
        can_administer: caller.may(Role::Admin),
        // Current usage and the effective cap, in bytes (#173). An admin may
        // change the cap; everyone at operator or above may see it.
        size_bytes,
        max_bytes,
        default_max_bytes: crate::project::DEFAULT_MAX_PROJECT_BYTES,
        user: caller.user.as_ref().map(|u| u.as_str().to_string()),
        role: caller.role,
        download: caller.download,
        authentication_configured: caller.authentication_configured,
        name: project.and_then(|p| p.config().project.name.clone()),
        // The descriptions are the project's own (#285). Returned as stored:
        // the short one is plain text, the long one is Markdown source, and
        // rendering it happens where it is shown rather than here.
        description: project.and_then(|p| p.description()),
        description_long: project.and_then(|p| p.description_long()),
        root: project.map(|p| p.root().display().to_string()),
        default_profile: project.and_then(|p| p.default_profile()),
        default_overview_profile: project.and_then(|p| p.default_overview_profile()),
        overview_profiles: state
            .render_profiles()
            .offered_names(mine.overview_profile.as_deref().unwrap_or_default()),
        // What a radargram whose raw data names no CRS is processed in
        // (#382); `null` for the UTM zone that suits each track.
        processing_crs: project.and_then(|p| p.processing_crs().ok().flatten()),
        // The caller's own choice is listed even when it is hidden, so the
        // dropdown shows what they have rather than nothing.
        profiles: state
            .render_profiles_for(&caller)
            .offered_names(mine.render_profile.as_deref().unwrap_or_default()),
        hidden_profiles: project.map(|p| p.hidden_profiles()).unwrap_or_default(),
        personal_profiles: project.is_some_and(|p| p.personal_profiles()),
        default_xscale: project.and_then(|p| p.default_xscale()),
        xscales: crate::server::routes::x_scale_options(),
        my_profile: mine.render_profile,
        my_overview_profile: mine.overview_profile,
        my_xscale: mine.x_scale,
        my_show_picks: mine.show_picks,
        my_spacing: mine.level2_spacing,
        my_format: mine.level2_format,
        spacings: crate::server::routes::spacing_options(),
        formats: crate::server::routes::format_options(),
        default_spacing: project.and_then(|p| p.default_spacing()),
        default_format: project.and_then(|p| p.default_format()),
        default_show_group_radargrams: project.and_then(|p| p.default_show_group_radargrams()),
        my_show_group_radargrams: mine.show_group_radargrams,
        my_open_zoomed_out: mine.open_zoomed_out,
        my_show_vertex_tooltips: mine.show_vertex_tooltips,
        // Two lists, deliberately. `basemaps` is what may be *chosen* --
        // the project's entries plus the built-in, with unusable ones
        // dropped -- and fills the two dropdowns. `project_basemaps` is
        // what may be *edited*: the file's own entries, unresolved, so the
        // table saves back what it was given rather than the built-in's
        // defaults written out as though someone had chosen them.
        basemaps: crate::server::routes::basemap_options(&state)
            .iter()
            .map(|map| map.to_browser_json())
            .collect(),
        project_basemaps: project.map(|p| p.basemaps()).unwrap_or_default(),
        default_basemap: project.and_then(|p| p.map_section().default_basemap),
        built_in_basemap: project
            .map(|p| p.map_section().offers_built_in())
            .unwrap_or(true),
        // What the file defines but cannot be drawn. Reported rather than
        // left as an absence: a hand-edited typo otherwise shows up only as
        // a basemap missing from a menu.
        basemap_problems: project
            .map(|p| crate::project::basemaps::problems(&p.basemaps()))
            .unwrap_or_default(),
        // The overlays are a plain list rather than two (#177): there is no
        // built-in to add, so what may be edited and what may be drawn are
        // the same records -- minus the ones that cannot be used.
        overlays: project.map(|p| p.overlays()).unwrap_or_default(),
        overlay_problems: project
            .map(|p| crate::project::overlays::problems(&p.overlays()))
            .unwrap_or_default(),
        my_basemap: mine.basemap,
        default_show_group_maps: project.and_then(|p| p.default_show_group_maps()),
        my_show_group_maps: mine.show_group_maps,
    }))
}

/// The body of `PUT /api/v1/settings`. Every field is optional: absent
/// leaves the setting alone, and `null` clears it, restoring the built-in
/// default.
#[derive(serde::Deserialize, utoipa::ToSchema)]
pub struct SettingsUpdate {
    /// The profile to use when a request names none.
    #[serde(default, deserialize_with = "present")]
    default_profile: Option<Option<String>>,
    /// The render profile of the catalog's overviews when a person has not
    /// chosen one: a built-in's or the project's name, or `auto`.
    #[serde(default, deserialize_with = "present")]
    default_overview_profile: Option<Option<String>>,
    /// Horizontal stretch to open radargrams at. Clearing it restores 1x.
    #[serde(default, deserialize_with = "present")]
    default_xscale: Option<Option<f64>>,
    /// Built-in render profiles to leave out of the lists people choose
    /// from (#183). An empty array hides none. The project's default cannot
    /// be hidden.
    #[serde(default)]
    hidden_profiles: Option<Vec<String>>,
    /// Whether people may keep render profiles of their own (#183).
    /// Turning it off keeps the ones they have, unused, until it is turned
    /// on again.
    #[serde(default)]
    personal_profiles: Option<bool>,
    /// The project's own basemaps, in the order the layer control should
    /// list them (#177). An empty array removes them all.
    #[serde(default)]
    #[schema(value_type = Option<Vec<Object>>)]
    basemaps: Option<Vec<crate::project::basemaps::Basemap>>,
    /// Which basemap someone who has not chosen sees. Clearing it means the
    /// first offered.
    #[serde(default, deserialize_with = "present")]
    default_basemap: Option<Option<String>>,
    /// Whether Ridal's built-in basemap is offered.
    #[serde(default)]
    built_in_basemap: Option<bool>,
    /// The point spacing the layer-point download dialogs open on (#166).
    /// Clearing it restores automatic spacing.
    #[serde(default, deserialize_with = "present")]
    default_spacing: Option<Option<String>>,
    /// The format they open on. Clearing it restores WGS84 GeoJSON.
    #[serde(default, deserialize_with = "present")]
    default_format: Option<Option<String>>,
    /// Whether the catalog opens with each group's radargrams listed
    /// (#314). Clearing it restores shown.
    #[serde(default, deserialize_with = "present")]
    default_show_group_radargrams: Option<Option<bool>>,
    /// Which groups' maps the catalog opens with shown (#447). Clearing it
    /// restores every group's.
    #[serde(default, deserialize_with = "present")]
    default_show_group_maps: Option<Option<GroupMaps>>,
    /// The project's vector overlays (#177). An empty array removes them
    /// all.
    #[serde(default)]
    #[schema(value_type = Option<Vec<Object>>)]
    overlays: Option<Vec<crate::project::overlays::Overlay>>,
    /// The project's upload size limit in bytes (#173). Changing it needs
    /// `admin`.
    // Visible to an operator, who may read the cap but not lower or raise
    // it; the `Role::Admin` check is in `put_settings`.
    #[serde(default, deserialize_with = "present")]
    max_bytes: Option<Option<u64>>,
    /// The project's short description (#285); an empty string clears it
    /// too. Changing it needs `admin`: it is read by every member and is the
    /// project's public face.
    #[serde(default, deserialize_with = "present")]
    description: Option<Option<String>>,
    /// The long description, Markdown. As `description`.
    #[serde(default, deserialize_with = "present")]
    description_long: Option<Option<String>>,
}

/// `PUT /api/v1/settings`: the project's defaults as saved.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct SavedSettings {
    #[schema(required = true)]
    default_profile: Option<String>,
    #[schema(required = true)]
    default_overview_profile: Option<String>,
    #[schema(required = true)]
    default_xscale: Option<f64>,
    hidden_profiles: Vec<String>,
    personal_profiles: bool,
    #[schema(required = true)]
    default_spacing: Option<String>,
    #[schema(required = true)]
    default_format: Option<String>,
    #[schema(required = true)]
    default_show_group_radargrams: Option<bool>,
    #[schema(required = true)]
    default_show_group_maps: Option<GroupMaps>,
    /// The project's own basemaps, as `ridal.toml` holds them.
    #[schema(value_type = Vec<Object>)]
    project_basemaps: Vec<crate::project::basemaps::Basemap>,
    #[schema(required = true)]
    default_basemap: Option<String>,
    built_in_basemap: bool,
    /// The project's vector overlays, as `ridal.toml` holds them.
    #[schema(value_type = Vec<Object>)]
    overlays: Vec<crate::project::overlays::Overlay>,
    /// The project's size on disk, in bytes.
    size_bytes: u64,
    /// The upload size limit, in bytes.
    max_bytes: u64,
    #[schema(required = true)]
    description: Option<String>,
    #[schema(required = true)]
    description_long: Option<String>,
}

/// The most a description may be, in bytes.
///
/// Generous for prose, small enough that the hand-edited `ridal.toml` stays a
/// configuration file rather than a document store. Checked where a value
/// arrives over HTTP; a hand-edited file is its author's business.
const MAX_DESCRIPTION_BYTES: usize = 64 * 1024;

/// Tell an absent key from one sent as `null`.
///
/// The settings page has grown three forms, and each saves a different part
/// of this document: the project form sends no basemap keys, the basemap
/// form sends no render keys, the overlay form sends neither. Without this
/// distinction a plain `Option` reads absent as "clear it", so saving a
/// basemap would silently drop the project's default profile.
///
/// The same distinction the preferences endpoint makes, for the same
/// reason: "the page always sends everything" is a property of one caller
/// rather than of an API.
fn present<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: serde::Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// Change the project's defaults. Changing the upload size limit or the
/// project description needs `admin`.
#[utoipa::path(
    put,
    path = "/api/v1/settings",
    tag = "Preferences and project settings",
    request_body = SettingsUpdate,
    responses(
        (status = 200, description = "The defaults as saved.", body = SavedSettings),
        (status = 400, description = "A value the server does not offer.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Operator))))),
)]
pub async fn put_settings(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Json(update): Json<SettingsUpdate>,
) -> Result<impl IntoResponse, ApiError> {
    let project = project_for(
        &state,
        &caller,
        Role::Operator,
        "change the project's settings",
    )?;

    // Each half is written only if the request said something about it, so
    // the two forms on the settings page cannot undo each other -- and a
    // save that touches neither does not rewrite the file at all.
    if update.default_profile.is_some()
        || update.default_overview_profile.is_some()
        || update.default_xscale.is_some()
        || update.hidden_profiles.is_some()
        || update.personal_profiles.is_some()
        || update.default_spacing.is_some()
        || update.default_format.is_some()
        || update.default_show_group_radargrams.is_some()
        || update.default_show_group_maps.is_some()
    {
        let profiles = state.render_profiles();
        // Validated here rather than in `Project`: which profiles exist is a
        // server concept, and a CLI-only build has no way to check it. Storing
        // a name nothing renders would leave every page 400ing with no obvious
        // cause.
        // Not sent keeps what is stored; `null` clears it. Reading the
        // current value is what lets one form save its own keys without the
        // others going with them.
        let profile = match update.default_profile.clone() {
            None => project.default_profile(),
            Some(None) => None,
            Some(Some(name)) if name.is_empty() => None,
            Some(Some(name)) => {
                if profiles.lookup(&name).is_none() {
                    return Err(ApiError::bad_request(
                        "unknown_profile",
                        format!("There is no render profile called '{name}'."),
                    ));
                }
                Some(name)
            }
        };
        // `auto` is the neutral answer, so it stores nothing.
        let overview_profile = match update.default_overview_profile.clone() {
            None => project.default_overview_profile(),
            Some(sent) => crate::server::routes::check_overview_profile(&state, sent)?
                .filter(|name| name != super::render_profile_routes::AUTO_OVERVIEW),
        };

        // Only a built-in can be hidden: a project profile nobody should
        // choose can be deleted. Checked against the default as it will be
        // once this save lands, since the two can change together.
        let hidden_profiles = match update.hidden_profiles.clone() {
            None => project.hidden_profiles(),
            Some(names) => {
                let mut hidden: Vec<String> = Vec::new();
                for name in names {
                    if !profiles.is_built_in(&name) {
                        return Err(ApiError::bad_request(
                            "unknown_profile",
                            format!("There is no built-in render profile called '{name}' to hide."),
                        ));
                    }
                    if !hidden.contains(&name) {
                        hidden.push(name);
                    }
                }
                hidden
            }
        };
        let effective_default = profile
            .clone()
            .unwrap_or_else(|| super::render_profile_routes::FALLBACK_PROFILE.to_string());
        if hidden_profiles.contains(&effective_default) {
            return Err(ApiError::bad_request(
                "hidden_default_profile",
                format!(
                    "'{effective_default}' is the project's default render profile, so it \
                     cannot be hidden. Choose another default first."
                ),
            ));
        }

        // Same reasoning as the profile above: which factors the viewer offers
        // is a server concept. Storing one it does not offer would open every
        // radargram at a stretch with no dropdown entry to change it back.
        let xscale = match update.default_xscale {
            None => project.default_xscale(),
            Some(None) => None,
            Some(Some(scale)) => {
                if !crate::server::routes::is_offered_x_scale(scale) {
                    return Err(ApiError::bad_request(
                        "unknown_xscale",
                        format!("The viewer does not offer a horizontal scale of {scale}."),
                    ));
                }
                // 1x is the neutral value, so choosing it means "no preference"
                // and leaves the key out of the file entirely.
                if (scale - crate::server::routes::DEFAULT_X_SCALE).abs() < 1e-9 {
                    None
                } else {
                    Some(scale)
                }
            }
        };

        // Same reasoning again for the two download defaults (#166): which
        // spacings and formats the dialogs offer is a server concept, and a
        // stored value they do not offer would open every download on a
        // choice with no entry to change it back.
        let spacing = match update.default_spacing.clone() {
            None => project.default_spacing(),
            Some(None) => None,
            Some(Some(value)) if value.is_empty() => None,
            Some(Some(value)) => {
                if !crate::server::routes::is_offered_spacing(&value) {
                    return Err(ApiError::bad_request(
                        "unknown_spacing",
                        format!("The download dialogs do not offer a spacing of '{value}'."),
                    ));
                }
                // Automatic is the neutral answer at *this* layer -- under
                // it is Ridal's own -- so choosing it stores nothing, the
                // rule 1x already follows above.
                (value != crate::server::routes::DEFAULT_LEVEL2_SPACING).then_some(value)
            }
        };
        let format = match update.default_format.clone() {
            None => project.default_format(),
            Some(None) => None,
            Some(Some(value)) if value.is_empty() => None,
            Some(Some(value)) => {
                if !crate::server::routes::is_offered_format(&value) {
                    return Err(ApiError::bad_request(
                        "unknown_format",
                        format!("The download dialogs do not offer a format of '{value}'."),
                    ));
                }
                (value != crate::server::routes::DEFAULT_LEVEL2_FORMAT).then_some(value)
            }
        };

        // Shown is the neutral answer, so choosing it stores nothing -- the
        // rule 1x and automatic spacing follow above.
        let show_group_radargrams = match update.default_show_group_radargrams {
            None => project.default_show_group_radargrams(),
            Some(sent) => sent.filter(|shown| !*shown),
        };
        let show_group_maps = match update.default_show_group_maps {
            None => project.default_show_group_maps(),
            Some(sent) => sent.filter(|maps| *maps != GroupMaps::Shown),
        };

        // One write, not two. Everything this half submits lands together
        // or not at all: two conditional writes could leave the file
        // holding a save that then failed, and two arriving at once could
        // interleave their halves.
        project
            .set_defaults(
                &crate::project::RenderDefaults {
                    profile,
                    overview_profile,
                    xscale,
                    hidden_profiles,
                    // Allowed is the neutral answer, so it stores nothing.
                    personal_profiles: match update.personal_profiles {
                        Some(allowed) => (!allowed).then_some(false),
                        None => (!project.personal_profiles()).then_some(false),
                    },
                },
                &crate::project::ExportDefaults { spacing, format },
                &crate::project::CatalogDefaults {
                    show_group_radargrams,
                    show_group_maps,
                },
            )
            .or_internal("settings_write_failed")?;
    }

    if update.basemaps.is_some()
        || update.default_basemap.is_some()
        || update.built_in_basemap.is_some()
    {
        let current = project.map_section();
        let entries = match &update.basemaps {
            Some(sent) => sent.clone(),
            None => project.basemaps(),
        };
        crate::project::basemaps::validate_set(&entries)
            .map_err(|e| ApiError::bad_request("invalid_basemap", e.to_string()))?;

        let built_in = update
            .built_in_basemap
            .unwrap_or_else(|| current.offers_built_in());
        // Checked against what the project *will* offer once this save lands,
        // not against what it offers now: naming a basemap being added in the
        // same request is the ordinary case, and refusing it would make the
        // page save twice to do one thing.
        let offered = crate::project::basemaps::offered(&entries, built_in);
        let default_basemap = match update.default_basemap.clone() {
            // Sent: a name nothing offers is a mistake worth refusing, since
            // the person naming it is looking at the list.
            Some(Some(id)) if !id.is_empty() => {
                if !offered.iter().any(|map| map.id == id) {
                    return Err(ApiError::bad_request(
                        "unknown_basemap",
                        format!(
                            "There is no basemap called '{id}' to make the default. \
                             Add it first, or pick one that is offered."
                        ),
                    ));
                }
                Some(id)
            }
            Some(_) => None,
            // Not sent: kept, unless this very save removed the basemap it
            // named. Dropping it then is not a refusal to remove a basemap
            // -- an unset default means the first offered, which is where a
            // dangling one would land anyway.
            None => current
                .default_basemap
                .filter(|id| offered.iter().any(|map| &map.id == id)),
        };

        project
            .set_basemaps(
                &entries,
                &crate::project::basemaps::MapSection {
                    default_basemap,
                    built_in_basemap: Some(built_in),
                },
            )
            .or_internal("settings_write_failed")?;
    }

    if let Some(entries) = &update.overlays {
        crate::project::overlays::validate_set(entries)
            .map_err(|e| ApiError::bad_request("invalid_overlay", e.to_string()))?;
        project
            .set_overlays(entries)
            .or_internal("settings_write_failed")?;
    }

    // The cap is an administrator's decision even though the section it
    // lives in is operator-visible (#173); `project_for` above already
    // established operator, so this is the narrower, second gate.
    if let Some(max_bytes) = update.max_bytes {
        caller.require(Role::Admin, "change the project size limit")?;
        project
            .set_max_bytes(max_bytes)
            .or_internal("settings_write_failed")?;
    }

    // The descriptions are also an administrator's decision (#285), for the
    // same reason as the cap: they are shown to every member, and the long
    // one is rendered into each member's page.
    if update.description.is_some() || update.description_long.is_some() {
        caller.require(Role::Admin, "change the project description")?;
        // Absent keeps the stored value; sent replaces it, an empty string
        // clearing it. Each side is resolved on its own, so a save touching
        // only the short one does not wipe the long one.
        let short = match update.description {
            None => project.description(),
            Some(value) => value.filter(|text| !text.is_empty()),
        };
        let long = match update.description_long {
            None => project.description_long(),
            Some(value) => value.filter(|text| !text.is_empty()),
        };
        for (field, text) in [("description", &short), ("description_long", &long)] {
            if text
                .as_ref()
                .is_some_and(|text| text.len() > MAX_DESCRIPTION_BYTES)
            {
                return Err(ApiError::bad_request(
                    "description_too_long",
                    format!(
                        "The {field} is longer than {MAX_DESCRIPTION_BYTES} bytes. Keep \
                         it to a summary and link to the rest."
                    ),
                ));
            }
        }
        project
            .set_description(short.as_deref(), long.as_deref())
            .or_internal("settings_write_failed")?;
    }

    let map = project.map_section();
    Ok(Json(SavedSettings {
        default_profile: project.default_profile(),
        default_overview_profile: project.default_overview_profile(),
        default_xscale: project.default_xscale(),
        hidden_profiles: project.hidden_profiles(),
        personal_profiles: project.personal_profiles(),
        default_spacing: project.default_spacing(),
        default_format: project.default_format(),
        default_show_group_radargrams: project.default_show_group_radargrams(),
        default_show_group_maps: project.default_show_group_maps(),
        project_basemaps: project.basemaps(),
        default_basemap: map.default_basemap.clone(),
        built_in_basemap: map.offers_built_in(),
        overlays: project.overlays(),
        size_bytes: project.size_bytes(),
        max_bytes: project.max_bytes(),
        description: project.description(),
        description_long: project.description_long(),
    }))
}
/// Every interpreted radargram in a group, merged: one person's picks (`user`,
/// by default the caller), every contributor's (`every_user`, `admin` only), or
/// the derived layers (`derived`).
#[utoipa::path(
    get,
    path = "/api/v1/groups/{group}/level2",
    tag = "Level 2 points",
    params(Level2Query),
    responses(
        (status = 200, description = "The points, as an attachment.", content(("application/geo+json"), ("text/csv"))),
        (status = 404, description = "Nobody has interpreted any of them.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::download(DownloadScope::Derived)))),
)]
// group, merged into one file.
//
// Concatenation, not reconciliation: each point already names its own
// radargram and revision, so the merge adds nothing and loses nothing.
//
// Radargrams nobody has interpreted are skipped rather than erroring --
// a group is a survey, and part of one being unpicked is its normal
// state. If *none* are, that is worth saying rather than handing back an
// empty file.
pub async fn group_level2(
    State(state): State<Arc<AppState>>,
    Path(group): Path<String>,
    caller: Caller,
    axum::extract::Query(query): axum::extract::Query<Level2Query>,
) -> Result<impl IntoResponse, ApiError> {
    merged_level2_offloaded(state, caller, MergeScope::Group(group), query).await
}

/// Every interpreted radargram being served, merged, as the group export does.
#[utoipa::path(
    get,
    path = "/api/v1/catalog/level2",
    tag = "Level 2 points",
    params(Level2Query),
    responses(
        (status = 200, description = "The points, as an attachment.", content(("application/geo+json"), ("text/csv"))),
        (status = 404, description = "Nobody has interpreted any of them.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::download(DownloadScope::Derived)))),
)]
// knows about, merged. The catalog-wide half of [`merged_level2`].
pub async fn catalog_level2(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    axum::extract::Query(query): axum::extract::Query<Level2Query>,
) -> Result<impl IntoResponse, ApiError> {
    merged_level2_offloaded(state, caller, MergeScope::Catalog, query).await
}

/// Run [`merged_level2`] off the async executor, under a render permit.
///
/// The merge opens a NetCDF per member and resamples every layer: synchronous,
/// CPU-bound work that, run directly on a Tokio worker, stalls unrelated
/// requests for its whole duration -- a catalog-wide export can freeze the
/// viewer somebody else is panning (#136). It follows the render path rather
/// than inventing a second mechanism: one `--n-workers` permit, acquired in
/// async context so a queued request that is dropped never starts, then the
/// work on a blocking thread.
async fn merged_level2_offloaded(
    state: Arc<AppState>,
    caller: Caller,
    scope: MergeScope,
    query: Level2Query,
) -> Result<(HeaderMap, String), ApiError> {
    let permit = super::routes::acquire_render_permit(&state).await?;
    let target = match &scope {
        MergeScope::Catalog => "catalog".to_string(),
        MergeScope::Group(group) => format!("group {group}"),
    };
    let activity = state.render_config().activity.start(
        super::activity::RenderKind::Level2,
        &state.key,
        target,
    );
    // It locks no radargram's render service, so it renders from the start.
    activity.rendering();
    tokio::task::spawn_blocking(move || {
        // Held until the whole export finishes, then released for the next
        // waiter.
        let _permit = permit;
        let _activity = activity;
        merged_level2(&state, &caller, &scope, query)
    })
    .await
    .map_err(|e| {
        ApiError::internal(
            "level2_task_failed",
            format!("Level 2 export task failed: {e}"),
        )
    })?
}

fn merged_level2(
    state: &AppState,
    caller: &Caller,
    scope: &MergeScope,
    query: Level2Query,
) -> Result<(HeaderMap, String), ApiError> {
    caller.require_download(DownloadScope::Derived, "level 2 points")?;
    let project = readable_project(state)?;
    let catalog = state.catalog();
    let (entries, unlisted) = scope.listed_entries(&catalog);
    if entries.is_empty() {
        return Err(ApiError::not_found(
            scope.empty_code(),
            format!("Nothing to download in {}.", scope.describe()),
        ));
    }

    // Admin only: every contributor's picks in one file. Checked here rather
    // than trusted from the checkbox.
    if query.every_user {
        caller.require(Role::Admin, "download every user's picks")?;
    }
    let spacing = crate::cli::parse_spacing(query.spacing.as_deref().unwrap_or("auto"))
        .map_err(|e| ApiError::bad_request("invalid_spacing", e))?;
    let (layer_set, _) = layers::read(project.documents()).map_err(layer_error)?;
    let allows = |label: Option<&str>| layer_set.allows_overhangs(label);

    // Whose picks a merged download contains: the caller's own unless the
    // request names someone. An anonymous reader has no "own", so rather
    // than guessing -- and silently producing an empty download -- they are
    // asked to say. Resolved up front, before any radargram is opened, and
    // only on the picked path: a derived download names no user, so it must
    // not demand one.
    let named_user: Option<UserId> = if query.derived || query.every_user {
        None
    } else {
        Some(match query.user.as_deref() {
            Some(name) => parse_user(name)?,
            None => caller.user.clone().ok_or_else(|| {
                ApiError::bad_request(
                    "user_required",
                    "A merged download covers one person's picks. Add ?user=<name> \
                     to say whose, or sign in to download your own.",
                )
            })?,
        })
    };

    // The two products have different shapes -- picked points are long, one
    // per layer per position; derived points are wide, one per position with
    // every item a property -- so they accumulate separately and are only
    // serialized once the whole scope has been assembled.
    let mut picked: Vec<crate::interp::level2::Level2Export> = Vec::new();
    let mut derived: Vec<crate::interp::derived_points::DerivedPointsExport> = Vec::new();
    let mut skipped = Vec::new();
    let mut stale = Vec::new();
    // One budget for the whole download: the per-radargram grid cap does not
    // stop a hundred-line document, or a catalog-wide merge, multiplying it
    // (#135). Each side is counted as members accumulate.
    let mut picked_points = 0usize;
    let mut derived_points = 0usize;
    for entry in &entries {
        let radargram = &entry.radargram_id;
        let path = entry_path(state, entry)?;
        let geometry =
            crate::interp::source::read_geometry(&path).or_internal("radargram_read_failed")?;

        if query.derived {
            let export = super::derived_routes::export_derived_points(
                state,
                caller,
                radargram,
                &geometry,
                spacing,
                query.include_unlisted,
            )?;
            derived_points += export.points.len();
            crate::interp::level2::check_export_size(derived_points, spacing, export.spacing_m)
                .map_err(|e| ApiError::bad_request("level2_failed", e.to_string()))?;
            derived.push(export);
            continue;
        }

        // One named user, or everyone for an admin. The user list differs
        // per radargram, so it is resolved inside the loop for `every_user`.
        let entry_users: Vec<UserId> = if query.every_user {
            interpretations::list_users(project.documents(), radargram)
                .map_err(interpretation_error)?
                .into_iter()
                .map(|name| parse_user(&name))
                .collect::<Result<Vec<_>, _>>()?
        } else {
            vec![named_user
                .clone()
                .expect("the picked path resolves a user up front")]
        };
        for user in &entry_users {
            let Some(stored) = interpretations::read(project.documents(), radargram, user)
                .map_err(interpretation_error)?
            else {
                skipped.push(radargram.to_string());
                continue;
            };

            // Per member, and named, because a merge is where this goes
            // unnoticed: one stale document among twenty produces a file that
            // looks complete. A mismatched radargram still fails the whole
            // download -- it means the project is inconsistent, not that one
            // member is behind.
            let identity = checks::check_identity(&stored.document, &geometry).map_err(|e| {
                ApiError::bad_request("radargram_mismatch", format!("{}: {e}", radargram.as_str()))
            })?;
            if identity.warning.is_some() && !stale.contains(&radargram.to_string()) {
                stale.push(radargram.to_string());
            }
            let export = crate::interp::level2::export_with_budget(
                &stored.document,
                &geometry,
                spacing,
                user.as_str(),
                &allows,
                picked_points,
            )
            // Named, because in a group export "which one failed?" is the
            // first thing anyone would ask.
            .map_err(|e| {
                ApiError::bad_request("level2_failed", format!("{}: {e}", radargram.as_str()))
            })?;
            picked_points += export.points.len();
            picked.push(export);
        }
    }

    let empty = if query.derived {
        derived.is_empty()
    } else {
        picked.is_empty()
    };
    if empty {
        return Err(ApiError::not_found(
            "interpretation_not_found",
            format!(
                "Nothing in {} has been interpreted yet ({} radargram(s) checked).",
                scope.describe(),
                entries.len()
            ),
        ));
    }

    let csv = matches!(query.format.as_deref(), Some("csv"));
    let output_crs = match query.crs.as_deref() {
        None | Some("") => crate::interp::writer::OutputCrs::Wgs84,
        Some(name) => crate::interp::writer::OutputCrs::Named(name.to_string()),
    };
    let (body, content_type, extension) = if query.derived {
        if csv {
            (
                crate::interp::writer::to_csv_derived(&derived),
                "text/csv; charset=utf-8",
                "csv",
            )
        } else {
            (
                crate::interp::writer::to_geojson_derived(&derived, &output_crs)
                    .map_err(|e| ApiError::bad_request("invalid_crs", e))?,
                "application/geo+json",
                "geojson",
            )
        }
    } else if csv {
        (
            crate::interp::writer::to_csv(&picked),
            "text/csv; charset=utf-8",
            "csv",
        )
    } else {
        (
            crate::interp::writer::to_geojson(&picked, &output_crs)
                .map_err(|e| ApiError::bad_request("invalid_crs", e))?,
            "application/geo+json",
            "geojson",
        )
    };

    let kind = if query.derived {
        "derived-layer-points"
    } else {
        "picked-layer-points"
    };
    let filename = format!("{}-{}.{extension}", scope.slug(), kind);
    let mut headers = HeaderMap::new();
    let set = |headers: &mut HeaderMap, name: header::HeaderName, value: String| {
        // A header value that will not parse is dropped rather than turned
        // into a failed download; every value here is built from validated
        // slugs, so this is belt and braces.
        if let Ok(value) = value.parse() {
            headers.insert(name, value);
        }
    };
    set(&mut headers, header::CONTENT_TYPE, content_type.to_string());
    // A download must not be served from a stale cache: the whole point is
    // that it reflects the saved state at the moment it is asked for.
    set(&mut headers, header::CACHE_CONTROL, "no-store".to_string());
    set(
        &mut headers,
        header::CONTENT_DISPOSITION,
        format!("attachment; filename=\"{filename}\""),
    );
    // One header carrying both kinds of caveat: omitted members and stale
    // ones. Separate `Warning` headers would be legal but only the first
    // tends to survive a round trip through a browser download.
    // Whole sentences rather than the terse fragments these were, now that
    // the browser shows them to a person: they used to travel only in a
    // header nobody read, so "not yet interpreted, omitted: x" was a note
    // to a developer rather than something anyone had to understand.
    let mut notes = Vec::new();
    if !skipped.is_empty() {
        // A merged file that quietly omits half a survey looks complete.
        notes.push(format!(
            "{} of the {} radargrams here are not in this file, because nobody \
             has interpreted them yet: {}",
            skipped.len(),
            entries.len(),
            skipped.join(", ")
        ));
    }
    if let Some(note) = super::routes::unlisted_note(unlisted) {
        notes.push(note);
    }
    if !stale.is_empty() {
        notes.push(format!(
            "Some of these picks were drawn on an earlier version of their \
             radargram, so they may not line up with it any more: {}",
            stale.join(", ")
        ));
    }
    if !notes.is_empty() {
        set(
            &mut headers,
            header::WARNING,
            format!("199 ridal \"{}\"", notes.join("; ")),
        );
    }
    Ok((headers, body))
}

/// How many picked features use each layer, and labels in use that no layer
/// defines.
#[utoipa::path(
    get,
    path = "/api/v1/layers/usage",
    tag = "Layers",
    responses(
        (status = 200, description = "The counts.", body = LayerUsage),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
// Exists so the management page can say what deleting a layer would
// orphan, before it is deleted rather than after. Also reports labels in
// use that the vocabulary does not define, which is the same information
// `ridal project info` prints.
//
// Scans every stored interpretation. That is a directory walk plus a JSON
// parse per document, which is fine at the scale this serves (a project has
// tens to low hundreds of radargrams, and each document is small) and is
// only requested when someone opens the layers page.
pub async fn layer_usage(
    State(state): State<Arc<AppState>>,
) -> Result<impl IntoResponse, ApiError> {
    let project = readable_project(&state)?;
    let (set, _) = layers::read(project.documents()).map_err(layer_error)?;

    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    let mut undefined: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();

    // Every entry, unlisted ones included. These counts exist to answer
    // "what would deleting this layer orphan", and an unlisted radargram's
    // picks are still picks -- an undercount here would let someone delete
    // a layer believing nothing used it. The same scan as the pick manager
    // (#178), so a file it cannot read is skipped and logged rather than
    // failing the page (#213).
    let scan = super::pick_routes::scan_live(&state, project)?;
    for row in scan.rows.iter().filter(|row| row.is_on_catalog()) {
        for (label, features) in row.layer_counts() {
            let Some(label) = label else {
                continue;
            };
            let target = if set.get(label).is_some() {
                &mut counts
            } else {
                &mut undefined
            };
            *target.entry(label.to_string()).or_insert(0) += features;
        }
    }

    // Defined layers appear with a zero count rather than being omitted, so
    // the page can say "used by 0 features" instead of showing nothing.
    for layer in &set.layers {
        counts.entry(layer.id.clone()).or_insert(0);
    }

    Ok(Json(LayerUsage { counts, undefined }))
}

/// Replace the layer definitions: the whole document, a bare array of layers,
/// or `{layers, groups}`, keeping what is left out. Takes `If-Match`.
#[utoipa::path(
    put,
    path = "/api/v1/layers",
    tag = "Layers",
    request_body = layers::LayerSet,
    responses(
        (status = 200, description = "Saved.", body = SavedLayers),
        (status = 400, description = "`invalid_layers`.", body = ErrorBody),
        (status = 412, description = "`version_conflict`: the `If-Match` is not the current version.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Operator))))),
)]
pub async fn put_layers(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Result<impl IntoResponse, ApiError> {
    let project = project_for(
        &state,
        &caller,
        Role::Operator,
        "change the layer vocabulary",
    )?;

    // Accept either a bare array of layers, the full document, or the GUI's
    // partial overlay of the two editable collections. The GUI only ever has
    // those two, and requiring it to reconstruct the envelope would be
    // ceremony with no benefit -- and a way to drop `default_reducer` or a
    // field a future version adds.
    let set: layers::LayerSet = if body.is_array() {
        let (existing, _) = layers::read(project.documents()).map_err(layer_error)?;
        let parsed: Vec<layers::Layer> = serde_json::from_value(body)
            .map_err(|e| ApiError::bad_request("invalid_layers", e.to_string()))?;
        layers::LayerSet {
            layers: parsed,
            ..existing
        }
    } else if body.get("schema").is_none() {
        // No `schema` means this is the partial overlay, not a full document
        // (`LayerSet` always serializes `schema`). Whatever it omits is kept
        // from the stored document, for the same reason the bare-array path
        // merges.
        let (existing, _) = layers::read(project.documents()).map_err(layer_error)?;
        let partial: layers::PartialLayerSet = serde_json::from_value(body)
            .map_err(|e| ApiError::bad_request("invalid_layers", e.to_string()))?;
        layers::LayerSet {
            layers: partial.layers.unwrap_or(existing.layers),
            groups: partial.groups.unwrap_or(existing.groups),
            ..existing
        }
    } else {
        serde_json::from_value(body)
            .map_err(|e| ApiError::bad_request("invalid_layers", e.to_string()))?
    };

    let version = layers::write(project.documents(), &set, &expectation_from(&headers))
        .map_err(layer_error)?;

    Ok((
        StatusCode::OK,
        [(header::ETAG, format!("\"{version}\""))],
        Json(SavedLayers {
            layers: set.layers,
            groups: set.groups,
            version: version.as_str().to_string(),
        }),
    ))
}

/// Warn about what the axes cannot account for, from the ledger's record of
/// the revision the picks were drawn on and the target's own declarations.
pub(crate) fn add_processing_warnings(
    carried: &mut crate::interp::carry::Carried,
    project: &crate::project::Project,
    radargram: &crate::identity::RadargramId,
    document: &gprinterp::Document,
    target: Option<&crate::interp::source::AxisDeclarations>,
) {
    let Some(from) = document
        .source
        .as_ref()
        .and_then(|s| s.revision_id.as_deref())
    else {
        return;
    };
    crate::interp::carry::add_processing_warnings(
        carried,
        crate::interp::carry::drawn_on_facts(project, radargram, from),
        target
            .map(crate::project::revisions::ledger::RevisionFacts::of)
            .unwrap_or_default(),
    );
}
