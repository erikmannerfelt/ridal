//! Outlines to interpolate within, as project resources.
//!
//! ```text
//! GET    /api/v1/outlines            every outline, without its polygons
//! GET    /api/v1/outlines/{outline}  one, with them
//! PUT    /api/v1/outlines/{outline}  add one, or replace it, from a file
//! DELETE /api/v1/outlines/{outline}  delete one
//! ```
//!
//! Unlike a DEM, the file itself is not kept: [`crate::project::outlines`]
//! turns it into polygons in WGS84 on the way in, whatever it was.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};

use super::app::{AppState, MergeScope};
use super::auth::Caller;
use super::interp_routes::{expectation_from, readable_project};
use super::needs::{Needs, Who};
use super::raw_routes::{project_for, store_error};
use super::routes::{ApiError, ErrorBody, OrInternal};
use crate::identity::OutlineId;
use crate::project::outlines::{self, LonLat, Outline};
use crate::project::roles::Role;

/// The largest file to read an outline from.
const MOST_BYTES: usize = 256 * 1024 * 1024;

/// How far from the radargrams a polygon is still kept, in metres.
const NEAR: f64 = 5_000.0;

pub(super) fn parse_outline(raw: &str) -> Result<OutlineId, ApiError> {
    OutlineId::new(raw).map_err(|e| ApiError::bad_request("invalid_outline_id", e))
}

pub(super) fn no_such_outline(id: &OutlineId) -> ApiError {
    ApiError::not_found(
        "no_such_outline",
        format!("This project has no outline '{id}'."),
    )
}

pub(super) fn read_error(e: String) -> ApiError {
    ApiError::internal("outline_read_failed", e)
}

/// An uploaded outline, without its polygons.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct OutlineView {
    pub id: OutlineId,
    pub name: String,
    /// What the uploaded file was called.
    pub file: String,
    pub by: String,
    pub at: String,
    /// How many polygons it has, a multipart one counted once.
    pub polygons: usize,
    /// How many the file had. The others were far from every radargram.
    pub in_file: usize,
}

impl From<&Outline> for OutlineView {
    fn from(outline: &Outline) -> Self {
        Self {
            id: outline.id.clone(),
            name: outline.name.clone(),
            file: outline.file.clone(),
            by: outline.by.clone(),
            at: outline.at.clone(),
            polygons: outline.features.len(),
            in_file: outline.in_file,
        }
    }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct OutlineList {
    pub outlines: Vec<OutlineView>,
}

/// Every outline, without its polygons.
#[utoipa::path(
    get,
    path = "/api/v1/outlines",
    tag = "Interpolation",
    responses(
        (status = 200, description = "The outlines.", body = OutlineList),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
pub async fn list_outlines(
    State(state): State<Arc<AppState>>,
    caller: Caller,
) -> Result<Json<OutlineList>, ApiError> {
    caller.require(Role::Viewer, "see the project's outlines")?;
    let project = readable_project(&state)?;
    let outlines = outlines::list(project.documents()).map_err(read_error)?;
    Ok(Json(OutlineList {
        outlines: outlines.iter().map(OutlineView::from).collect(),
    }))
}

/// One outline as GeoJSON in WGS84, with an `ETag`. Each feature's `id` is its
/// number, which an interpolation chooses it by, and `ridal_layer` is the layer
/// of the file it was in.
#[utoipa::path(
    get,
    path = "/api/v1/outlines/{outline}",
    tag = "Interpolation",
    responses(
        (status = 200, description = "A GeoJSON FeatureCollection.", content_type = "application/geo+json"),
        (status = 404, description = "No such outline.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
pub async fn get_outline(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path(outline): Path<String>,
) -> Result<Response, ApiError> {
    caller.require(Role::Viewer, "see an outline")?;
    let project = readable_project(&state)?;
    let id = parse_outline(&outline)?;
    let (outline, version) = outlines::read(project.documents(), &id)
        .map_err(read_error)?
        .ok_or_else(|| no_such_outline(&id))?;
    let features: Vec<serde_json::Value> = outline
        .features
        .into_iter()
        .enumerate()
        .map(|(i, feature)| {
            let mut properties = feature.properties;
            properties.insert("ridal_layer".into(), feature.layer.into());
            serde_json::json!({
                "type": "Feature",
                "id": i,
                "properties": properties,
                "geometry": {"type": "MultiPolygon", "coordinates": feature.parts},
            })
        })
        .collect();
    Ok((
        [
            (header::ETAG, version.to_string()),
            (header::CONTENT_TYPE, "application/geo+json".to_string()),
        ],
        serde_json::json!({"type": "FeatureCollection", "features": features}).to_string(),
    )
        .into_response())
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct OutlineQuery {
    /// What to call the outline.
    pub name: String,
    /// What the file is called.
    pub filename: String,
}

/// Add an outline, or replace one, from the file in the body: a GeoPackage, a
/// GeoJSON file, or a Shapefile in a zip. Every polygon within 5 km of a
/// radargram is kept, from every layer. Takes `If-Match`, and `If-None-Match: *`
/// to only create.
#[utoipa::path(
    put,
    path = "/api/v1/outlines/{outline}",
    tag = "Interpolation",
    params(OutlineQuery),
    request_body(content_type = "application/octet-stream"),
    responses(
        (status = 200, description = "Added or replaced.", body = OutlineView),
        (status = 400, description = "`outline_unreadable` or `name_required`.", body = ErrorBody),
        (status = 412, description = "`version_conflict`: the `If-Match` is not the current version.", body = ErrorBody),
        (status = 413, description = "`outline_too_large`.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Operator))))),
)]
pub async fn put_outline(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path(outline): Path<String>,
    Query(query): Query<OutlineQuery>,
    headers: HeaderMap,
    body: axum::body::Body,
) -> Result<Response, ApiError> {
    // Before the body is read, which may be large.
    project_for(&state, &caller, "change the project's outlines")?;
    let id = parse_outline(&outline)?;
    let name = query.name.trim().to_string();
    if name.is_empty() {
        return Err(ApiError::bad_request(
            "name_required",
            "An outline needs a name.",
        ));
    }
    let bytes = axum::body::to_bytes(body, MOST_BYTES).await.map_err(|_| {
        ApiError::payload_too_large(
            "outline_too_large",
            format!(
                "The file could not be read whole. {} MB is the most.",
                MOST_BYTES / (1024 * 1024)
            ),
        )
    })?;
    // Reads tracks, and may run GDAL.
    tokio::task::spawn_blocking(move || {
        let project = project_for(&state, &caller, "change the project's outlines")?;
        let imported = outlines::import(&bytes, &query.filename, near(&state))
            .map_err(|e| ApiError::bad_request("outline_unreadable", e))?;
        let outline = Outline {
            id,
            name,
            file: query.filename,
            by: caller.audit_name(),
            at: crate::datetime::now_rfc3339(),
            in_file: imported.in_file,
            features: imported.features,
        };
        let version = outlines::write(project.documents(), &outline, &expectation_from(&headers))
            .map_err(|e| store_error(&e))?;
        Ok((
            [(header::ETAG, version.to_string())],
            Json(OutlineView::from(&outline)),
        )
            .into_response())
    })
    .await
    .or_internal("outline_task_failed")?
}

/// The box around every radargram and [`NEAR`] beyond, in degrees. `None`
/// when there are none, and so nothing to be far from.
fn near(state: &AppState) -> Option<[LonLat; 2]> {
    let catalog = state.catalog();
    let (entries, _) = MergeScope::Catalog.listed_entries(&catalog);
    let mut low = [f64::INFINITY; 2];
    let mut high = [f64::NEG_INFINITY; 2];
    for entry in entries {
        let Some(track) = state
            .absolute_path(entry)
            .ok()
            .and_then(|path| state.tracks.get(&path).ok())
        else {
            continue;
        };
        for vertex in track.segments.iter().flat_map(|s| &s.vertices) {
            for (axis, value) in [vertex.lon, vertex.lat].into_iter().enumerate() {
                low[axis] = low[axis].min(value);
                high[axis] = high[axis].max(value);
            }
        }
    }
    if !low[0].is_finite() {
        return None;
    }
    let north = NEAR / 111_000.0;
    let furthest = low[1].abs().max(high[1].abs()).min(89.0);
    let east = north / furthest.to_radians().cos();
    Some([
        [low[0] - east, low[1] - north],
        [high[0] + east, high[1] + north],
    ])
}

/// Delete an outline. Takes `If-Match`.
#[utoipa::path(
    delete,
    path = "/api/v1/outlines/{outline}",
    tag = "Interpolation",
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "No such outline.", body = ErrorBody),
        (status = 412, description = "`version_conflict`: the `If-Match` is not the current version.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Operator))))),
)]
pub async fn delete_outline(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path(outline): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let project = project_for(&state, &caller, "delete an outline")?;
    let id = parse_outline(&outline)?;
    let removed = outlines::remove(project.documents(), &id, &expectation_from(&headers))
        .map_err(|e| store_error(&e))?;
    if removed {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(no_such_outline(&id))
    }
}
