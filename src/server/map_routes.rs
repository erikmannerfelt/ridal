//! Interpolated maps that somebody kept, with how much room they take.
//!
//! ```text
//! GET    /api/v1/interpolation/maps                those the caller may see
//! POST   /api/v1/interpolation/maps                interpolate, and keep it
//! GET    /api/v1/interpolation/maps/{map}          one, as the page draws it
//! PATCH  /api/v1/interpolation/maps/{map}          its name, and who sees it
//! DELETE /api/v1/interpolation/maps/{map}          delete one
//! GET    /api/v1/interpolation/maps/{map}/geotiff  one as a file
//! ```
//!
//! A map is of picks that may not be released, so it is its maker's until it
//! is shared, and who may do that follows the rules for derived results
//! ([`super::derived_routes`]): anyone for a map of their own picks or of a
//! released consensus, and only an administrator for one of everyone's picks
//! or of somebody else's. Otherwise saving a map would be a way around them.
//!
//! Operators list every map and can delete any: they are who has to keep the
//! project from filling up. To open one of a single person's picks they need
//! the download scope for picks, as anywhere else.
//!
//! Three things keep that from happening. A grid has a finest cell and a most
//! cells ([`crate::spatial::interpolate::Resolution`]), each person has
//! [`ALLOWANCE`], and the project's own `max_bytes` counts maps like
//! everything else.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};

use super::app::AppState;
use super::auth::Caller;
use super::derived_routes::may_see_others_picks;
use super::interp_routes::readable_project;
use super::interpolation_routes::{self as interpolation, Interpolated, InterpolationBody};
use super::lifecycle_routes::human;
use super::needs::{Needs, Who};
use super::raw_routes::store_error;
use super::routes::{ApiError, ErrorBody, OrInternal};
use crate::identity::MapId;
use crate::project::maps::{self, Band, Files, SavedMap};
use crate::project::roles::{DownloadScope, Role};
use crate::project::Project;

/// How much the maps of one person may take together, in bytes. That is
/// hundreds of maps of a glacier in cells of 10 m, or about 25 of the largest
/// there can be. Operators, who see what everything takes, have no limit but
/// the project's.
const ALLOWANCE: u64 = 250 * 1024 * 1024;
const MOST_NAME: usize = 200;

/// A saved map, without the map itself.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct MapView {
    pub id: MapId,
    pub name: String,
    /// The account that saved it.
    pub by: String,
    pub at: String,
    /// Whether everyone in the project sees it.
    pub shared: bool,
    /// Whether the caller may rename and delete it.
    pub may_change: bool,
    /// Whether the caller may share it.
    pub may_share: bool,
    /// Whether the caller may open and download it.
    pub may_open: bool,
    /// What was interpolated.
    pub what: String,
    /// The unit of the values, empty when they have none.
    pub unit: String,
    pub outline: String,
    /// The size of a cell in metres.
    pub cell: f64,
    pub columns: usize,
    pub rows: usize,
    /// The mean of the values.
    pub mean: f64,
    /// The area in square metres.
    pub area: f64,
    /// How much room it takes on the server.
    pub bytes: u64,
}

/// `GET /api/v1/interpolation/maps`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct MapList {
    /// The newest first.
    pub maps: Vec<MapView>,
    /// How much room these take together.
    pub bytes: u64,
    /// How much room the caller's own take.
    pub own_bytes: u64,
    /// The most the caller's own may take. `null` for an operator, who has
    /// only the project's limit.
    #[schema(required = true)]
    pub allowance: Option<u64>,
}

/// `GET /api/v1/interpolation/maps/{map}`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct MapDocument {
    pub map: MapView,
    /// The settings it was made with, as `POST /api/v1/interpolation` takes
    /// them.
    #[schema(value_type = Object)]
    pub settings: serde_json::Value,
    /// As `POST /api/v1/interpolation` answered then.
    #[schema(value_type = Interpolated)]
    pub surface: serde_json::Value,
    /// Whether the picks or the outline are no longer what it was made from.
    /// `null` when the caller sees other picks than its maker does, and so
    /// cannot tell.
    #[schema(required = true)]
    pub changed: Option<bool>,
}

fn owns(caller: &Caller, map: &SavedMap) -> bool {
    caller.is_authenticated() && caller.display_name() == map.by
}

fn may_change(caller: &Caller, map: &SavedMap) -> bool {
    caller.may(Role::Operator) || (caller.may(Role::Picker) && owns(caller, map))
}

fn may_share(caller: &Caller, map: &SavedMap) -> bool {
    if !may_change(caller, map) {
        return false;
    }
    let own_picks = !map.everyones && owns(caller, map);
    map.released
        || own_picks
        || caller.may(Role::Admin)
        // Nobody's picks are kept from anybody there.
        || !caller.authentication_configured
}

fn may_open(caller: &Caller, map: &SavedMap) -> bool {
    caller.may_download(DownloadScope::Results)
        && may_see(caller, map)
        && (map.shared
            || owns(caller, map)
            || map.released
            || map.everyones
            || may_see_others_picks(caller))
}

fn may_not_share(map: &SavedMap) -> ApiError {
    let of = if map.everyones {
        "everyone's picks, which have not been released".to_string()
    } else {
        format!("{}'s picks", map.by)
    };
    ApiError::forbidden(
        "sharing_needs_admin",
        format!("This map is of {of}. Only an administrator can share it with the project."),
    )
}

/// The map, if the caller may see what is on it.
fn openable(project: &Project, caller: &Caller, id: &str) -> Result<SavedMap, ApiError> {
    caller.require_download(DownloadScope::Results, "a saved map")?;
    let map = visible(project, caller, id)?;
    if !may_open(caller, &map) {
        caller.require_download(DownloadScope::Picks, "a map of someone else's picks")?;
        return Err(no_such_map(id));
    }
    Ok(map)
}

fn may_see(caller: &Caller, map: &SavedMap) -> bool {
    map.shared || caller.may(Role::Operator) || owns(caller, map)
}

fn describe(caller: &Caller, map: &SavedMap, bytes: u64) -> MapView {
    MapView {
        id: map.id.clone(),
        name: map.name.clone(),
        by: map.by.clone(),
        at: map.at.clone(),
        shared: map.shared,
        may_change: may_change(caller, map),
        may_share: may_share(caller, map),
        may_open: may_open(caller, map),
        what: map.what.clone(),
        unit: map.unit.clone(),
        outline: map.outline.clone(),
        cell: map.cell,
        columns: map.columns,
        rows: map.rows,
        mean: map.mean,
        area: map.area,
        bytes,
    }
}

fn read_error(e: String) -> ApiError {
    ApiError::internal("map_read_failed", e)
}

fn no_such_map(id: &str) -> ApiError {
    ApiError::not_found("no_such_map", format!("There is no saved map '{id}'."))
}

/// The map with this id, if the caller may see it. One they may not see does
/// not exist, so that its name says nothing either.
fn visible(project: &Project, caller: &Caller, id: &str) -> Result<SavedMap, ApiError> {
    let parsed = MapId::new(id).map_err(|_| no_such_map(id))?;
    maps::read(project.documents(), &parsed)
        .map_err(read_error)?
        .filter(|map| may_see(caller, map))
        .ok_or_else(|| no_such_map(id))
}

fn changeable(project: &Project, caller: &Caller, id: &str) -> Result<SavedMap, ApiError> {
    let map = visible(project, caller, id)?;
    if may_change(caller, &map) {
        return Ok(map);
    }
    Err(ApiError::forbidden(
        "not_your_map",
        format!(
            "'{}' is {}'s. Only they or an operator can change or delete it.",
            map.name, map.by
        ),
    ))
}

fn checked_name(name: &str) -> Result<String, ApiError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MOST_NAME {
        return Err(ApiError::bad_request(
            "name_required",
            format!("A map needs a name of at most {MOST_NAME} characters."),
        ));
    }
    Ok(name.to_string())
}

/// The saved maps there are for the caller: their own and those shared with the
/// project, or every one for an operator. Each with the room it takes.
#[utoipa::path(
    get,
    path = "/api/v1/interpolation/maps",
    tag = "Interpolation",
    responses((status = 200, description = "The maps.", body = MapList)),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
pub async fn list_maps(
    State(state): State<Arc<AppState>>,
    caller: Caller,
) -> Result<Json<MapList>, ApiError> {
    caller.require(Role::Viewer, "see the saved maps")?;
    let project = readable_project(&state)?;
    let mut all = maps::list(project.documents()).map_err(read_error)?;
    all.sort_by(|(a, _), (b, _)| b.at.cmp(&a.at).then_with(|| a.id.cmp(&b.id)));
    let own_bytes = taken(&caller, &all);
    let maps: Vec<MapView> = all
        .iter()
        .filter(|(map, _)| may_see(&caller, map))
        .map(|(map, bytes)| describe(&caller, map, *bytes))
        .collect();
    Ok(Json(MapList {
        bytes: maps.iter().map(|m| m.bytes).sum(),
        maps,
        own_bytes,
        allowance: allowance(&caller),
    }))
}

fn taken(caller: &Caller, all: &[(SavedMap, u64)]) -> u64 {
    all.iter()
        .filter(|(map, _)| owns(caller, map))
        .map(|(_, bytes)| bytes)
        .sum()
}

fn allowance(caller: &Caller) -> Option<u64> {
    (!caller.may(Role::Operator)).then_some(ALLOWANCE)
}

/// The body of `POST /api/v1/interpolation/maps`.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveMapBody {
    /// What to call it. Its id is made from this.
    pub name: String,
    /// As in `POST /api/v1/interpolation`.
    pub settings: InterpolationBody,
    /// Whether everyone in the project may see it. Default: only the caller
    /// and operators. Of everyone's picks before they are released, only an
    /// administrator can.
    #[serde(default)]
    pub shared: bool,
}

/// Interpolate as `POST /api/v1/interpolation` does, and keep the result. It
/// stays as it is when the picks change.
#[utoipa::path(
    post,
    path = "/api/v1/interpolation/maps",
    tag = "Interpolation",
    request_body = SaveMapBody,
    responses(
        (status = 201, description = "Saved.", body = MapView),
        (status = 400, description = "`name_required`, or as for `POST /api/v1/interpolation`.", body = ErrorBody),
        (status = 404, description = "As for `POST /api/v1/interpolation`.", body = ErrorBody),
        (status = 413, description = "`maps_full`: the caller's maps would take more than they may. `project_full`: the project would.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Picker)).and_download(DownloadScope::Results)))),
)]
pub async fn save_map(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Json(body): Json<SaveMapBody>,
) -> Result<Response, ApiError> {
    caller.require(Role::Picker, "save a map")?;
    let name = checked_name(&body.name)?;
    let made = interpolation::made(state.clone(), caller.clone(), body.settings).await?;

    // Measuring what there is and adding to it are one decision, as for an
    // upload. The interpolation is not a part of it.
    let _lifecycle = state.lifecycle_lock().await;
    let project = readable_project(&state)?;
    let store = project.documents();
    maps::clear_leftovers(store).map_err(|e| store_error(&e))?;
    let needed = made.files.bytes();
    if let Some(allowance) = allowance(&caller) {
        let taken = taken(&caller, &maps::list(store).map_err(read_error)?);
        if taken + needed > allowance {
            return Err(ApiError::payload_too_large(
                "maps_full",
                format!(
                    "This map would take {} and your saved maps take {} of the {} you have. \
                     Delete some you no longer need, or use larger cells.",
                    human(needed),
                    human(taken),
                    human(allowance)
                ),
            ));
        }
    }
    let cap = project.max_bytes();
    let room = cap.saturating_sub(project.size_bytes());
    if needed > room {
        return Err(ApiError::payload_too_large(
            "project_full",
            format!(
                "This map would take {} and the project has {} left of its {} limit. Delete \
                 saved maps that are no longer needed, or use larger cells.",
                human(needed),
                human(room),
                human(cap)
            ),
        ));
    }
    let map = SavedMap {
        id: maps::free_id(store, &name).map_err(|e| store_error(&e))?,
        name,
        by: caller.display_name().to_string(),
        at: crate::datetime::now_rfc3339(),
        shared: body.shared,
        ..made.map
    };
    if map.shared && !may_share(&caller, &map) {
        return Err(may_not_share(&map));
    }
    maps::create(store, &map, &made.files).map_err(|e| store_error(&e))?;
    let bytes = maps::bytes(store, &map.id);
    Ok((StatusCode::CREATED, Json(describe(&caller, &map, bytes))).into_response())
}

/// What [`interpolation::made`] gives to be kept. Who by, when and under what
/// name is not known there.
pub(super) struct Made {
    pub map: SavedMap,
    pub files: Files,
}

/// A saved map as it was when it was saved.
#[utoipa::path(
    get,
    path = "/api/v1/interpolation/maps/{map}",
    tag = "Interpolation",
    responses(
        (status = 200, description = "The map.", body = MapDocument),
        (status = 404, description = "`no_such_map`, or it is someone else's and not shared.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::download(DownloadScope::Results)))),
)]
pub async fn get_map(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Json<MapDocument>, ApiError> {
    openable(readable_project(&state)?, &caller, &id)?;
    let permit = super::routes::acquire_render_permit(&state).await?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let project = readable_project(&state)?;
        let store = project.documents();
        let map = openable(project, &caller, &id)?;
        let gone = || no_such_map(&id);
        let band = |band| -> Result<Vec<u8>, ApiError> {
            maps::file(store, &map.id, band)
                .map_err(|e| store_error(&e))?
                .ok_or_else(gone)
        };
        let text = maps::surface(store, &map.id)
            .map_err(|e| store_error(&e))?
            .ok_or_else(gone)?;
        let mut surface: serde_json::Value =
            serde_json::from_str(&text).or_internal("map_read_failed")?;
        surface["picture"] =
            interpolation::picture_of(&map, &band(Band::Values)?, &band(Band::Uncertainty)?)?;
        let changed = interpolation::has_changed(&state, &caller, &map, owns(&caller, &map));
        Ok(Json(MapDocument {
            changed,
            settings: map.settings.clone(),
            surface,
            map: describe(&caller, &map, maps::bytes(store, &map.id)),
        }))
    })
    .await
    .or_internal("map_task_failed")?
}

/// The body of `PATCH /api/v1/interpolation/maps/{map}`. What is left out stays.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ChangeMapBody {
    #[serde(default)]
    pub name: Option<String>,
    /// Whether everyone in the project may see it.
    #[serde(default)]
    pub shared: Option<bool>,
}

/// Rename a saved map, or change who sees it. Its id stays. An operator can
/// change anyone's, but only an administrator can share a map of everyone's
/// picks before they are released, or of someone else's.
#[utoipa::path(
    patch,
    path = "/api/v1/interpolation/maps/{map}",
    tag = "Interpolation",
    request_body = ChangeMapBody,
    responses(
        (status = 200, description = "Changed.", body = MapView),
        (status = 400, description = "`name_required`.", body = ErrorBody),
        (status = 403, description = "`sharing_needs_admin`, or `not_your_map`.", body = ErrorBody),
        (status = 404, description = "`no_such_map`.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Picker)).own()))),
)]
pub async fn change_map(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path(id): Path<String>,
    Json(body): Json<ChangeMapBody>,
) -> Result<Json<MapView>, ApiError> {
    caller.require(Role::Picker, "change a saved map")?;
    let _lifecycle = state.lifecycle_lock().await;
    let project = readable_project(&state)?;
    let mut map = changeable(project, &caller, &id)?;
    if let Some(name) = &body.name {
        map.name = checked_name(name)?;
    }
    if body.shared == Some(true) && !map.shared && !may_share(&caller, &map) {
        return Err(may_not_share(&map));
    }
    map.shared = body.shared.unwrap_or(map.shared);
    maps::update(project.documents(), &map).map_err(|e| store_error(&e))?;
    let bytes = maps::bytes(project.documents(), &map.id);
    Ok(Json(describe(&caller, &map, bytes)))
}

/// Delete a saved map and its files, for everyone. An operator can delete
/// anyone's.
#[utoipa::path(
    delete,
    path = "/api/v1/interpolation/maps/{map}",
    tag = "Interpolation",
    responses(
        (status = 204, description = "Deleted."),
        (status = 404, description = "`no_such_map`.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Picker)).own()))),
)]
pub async fn delete_map(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    caller.require(Role::Picker, "delete a saved map")?;
    let _lifecycle = state.lifecycle_lock().await;
    let project = readable_project(&state)?;
    let map = changeable(project, &caller, &id)?;
    maps::remove(project.documents(), &map.id).map_err(|e| store_error(&e))?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct MapFileQuery {
    /// The uncertainty of the values and not the values.
    #[serde(default)]
    pub uncertainty: bool,
}

/// A saved map as a GeoTIFF, as `POST /api/v1/interpolation/geotiff` answered
/// when it was saved.
#[utoipa::path(
    get,
    path = "/api/v1/interpolation/maps/{map}/geotiff",
    tag = "Interpolation",
    params(MapFileQuery),
    responses(
        (status = 200, description = "The file, as an attachment.", content_type = "image/tiff"),
        (status = 404, description = "`no_such_map`.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::download(DownloadScope::Results)))),
)]
pub async fn map_geotiff(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path(id): Path<String>,
    Query(query): Query<MapFileQuery>,
) -> Result<Response, ApiError> {
    let project = readable_project(&state)?;
    let map = openable(project, &caller, &id)?;
    let (band, end) = if query.uncertainty {
        (Band::Uncertainty, "_uncertainty")
    } else {
        (Band::Values, "")
    };
    let bytes = maps::file(project.documents(), &map.id, band)
        .map_err(|e| store_error(&e))?
        .ok_or_else(|| no_such_map(&id))?;
    Ok(interpolation::tiff_response(
        &format!("{}{end}.tif", map.id),
        bytes,
    ))
}
