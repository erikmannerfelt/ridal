//! Interpolating a derived item between the radargrams (`/interpolation`).
//!
//! ```text
//! POST /api/v1/interpolation          the surface as the page draws it
//! POST /api/v1/interpolation/geotiff  the same surface as a file
//! ```
//!
//! Both take the same settings and work it out from the start. Keeping one is
//! [`super::map_routes`]. The maths is in [`crate::spatial`], which knows nothing of
//! radargrams, picks or people. This module gathers what goes in, under the
//! same rules for whose picks may be seen as every other derived result
//! ([`super::derived_routes`]), and says what came out.

use std::sync::Arc;

use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine as _;
use serde::{Deserialize, Serialize};

use super::app::{AppState, MergeScope};
use super::auth::Caller;
use super::derived_routes::{
    along_expression, along_item, may_see_cross_user, values_along, Along,
};
use super::interp_routes::readable_project;
use super::map_routes::Made;
use super::needs::Needs;
use super::outline_routes::{no_such_outline, read_error};
use super::routes::{entry_path, ApiError, ErrorBody, OrInternal};
use crate::coords::{from_wgs84, to_wgs84, Coord, Crs};
use crate::identity::{MapId, OutlineId, RadargramId};
use crate::interp::derive::Unit;
use crate::interp::{level2, source};
use crate::project::maps::{Files, SavedMap};
use crate::project::outlines::{self, Feature, LonLat};
use crate::project::roles::DownloadScope;
use crate::project::Project;
use crate::spatial::geotiff;
use crate::spatial::interpolate::{self, Edge, Method, Score, Settings, Surface, Within};
use crate::spatial::model::{Shape, VariogramBin};
use crate::spatial::observations::{self, Observation};
use crate::spatial::outline::Polygon;
use crate::spatial::Xy;

/// How far apart values are taken along each radargram at most, in metres.
const SPACING: f64 = 5.0;
/// The least, for a survey of a few hundred metres.
const LEAST_SPACING: f64 = 0.25;
/// About how many values are taken of a survey too short for [`SPACING`].
const WANTED_VALUES: f64 = 5000.0;
/// The most corners of a domain drawn on the map.
const MOST_CORNERS: usize = 1000;
/// The most values sent back to be drawn on the map.
const MOST_DRAWN: usize = 4000;
/// The longest side of the picture on the map, in pixels.
const MOST_PIXELS: usize = 1000;

/// The part of the outline to make a surface of.
///
/// It says where the surface is wanted and nothing about the values: those
/// outside it are used as well, and so is what is known at the outline's edge.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum InterpolationDomain {
    /// What is near a line.
    NearLines {
        /// How near, in metres. Default: the answer's `suggested_distance`.
        #[serde(default)]
        distance: Option<f64>,
    },
    /// A polygon drawn on the map.
    Drawn {
        /// Longitude and latitude of each corner.
        ring: Vec<[f64; 2]>,
    },
    /// The polygons of another outline of the project.
    Outline {
        outline: OutlineId,
        /// An expression over their attributes. Default: all of them.
        #[serde(default)]
        filter: Option<String>,
    },
}

/// What to interpolate, within what, and how. Only `outline` and one of `item`
/// and `expression` have to be there: everything else has a default that suits
/// the values.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct InterpolationBody {
    /// A derived item, by id.
    #[serde(default)]
    pub item: Option<String>,
    /// An expression in the language of derived items, in place of `item`.
    #[serde(default)]
    pub expression: Option<String>,
    /// The unit `expression` is written in. Default: metres.
    #[serde(default)]
    pub unit: Option<Unit>,
    /// The radargrams to use. Default: every listed one.
    #[serde(default)]
    pub radargrams: Option<Vec<RadargramId>>,
    /// The outline to interpolate within, by id.
    pub outline: OutlineId,
    /// Which of its polygons, by number. Default: those with values on them.
    #[serde(default)]
    pub polygons: Option<Vec<usize>>,
    /// An expression over the polygons' attributes, in place of `polygons`:
    /// `name == "Drønbreen"`, or `area_km2 > 5`.
    #[serde(default)]
    pub filter: Option<String>,
    /// Default: the one that best predicts lines it was not shown.
    #[serde(default)]
    pub method: Option<Method>,
    /// The shape of the variogram. Default: `matern`.
    #[serde(default)]
    pub shape: Shape,
    /// What is known at the edge of the outline. Default: that the value is 0,
    /// or nothing for a value without a unit.
    #[serde(default)]
    pub edge: Option<Edge>,
    /// Whether nothing is known where another polygon of the outline is on the
    /// other side of the edge, as at an ice divide. Default: true.
    #[serde(default)]
    pub open_divides: Option<bool>,
    /// Interpolate across holes rather than leaving them out.
    #[serde(default)]
    pub fill_holes: bool,
    /// The part of the outline to make a surface of. Default: all of it.
    #[serde(default)]
    pub domain: Option<InterpolationDomain>,
    /// The size of a cell in metres. Default: the answer's `resolution.cell`.
    #[serde(default)]
    pub cell: Option<f64>,
    /// How far off one line may be, in the unit of the values. Default:
    /// estimated from where lines meet. 0 goes through every value.
    #[serde(default)]
    pub error: Option<f64>,
    /// The distance in metres at which two places have nothing to do with
    /// each other. Default: fitted to the values.
    #[serde(default)]
    pub range: Option<f64>,
    /// The least value to give. Default: 0 when no value is below it.
    #[serde(default)]
    pub least: Option<f64>,
    /// The greatest. Default: 1 when the values have no unit and are all from
    /// 0 to 1.
    #[serde(default)]
    pub greatest: Option<f64>,
}

impl InterpolationBody {
    fn check(&self) -> Result<(), ApiError> {
        let near = match &self.domain {
            Some(InterpolationDomain::NearLines { distance }) => *distance,
            Some(InterpolationDomain::Drawn { ring }) => {
                if !(3..=MOST_CORNERS).contains(&ring.len()) {
                    return Err(ApiError::bad_request(
                        "invalid_domain",
                        format!("A drawn area has from 3 to {MOST_CORNERS} corners."),
                    ));
                }
                None
            }
            _ => None,
        };
        let positive = [
            ("cell", self.cell),
            ("range", self.range),
            ("distance", near),
        ];
        for (name, value) in positive {
            if value.is_some_and(|v| !(v.is_finite() && v > 0.0)) {
                return Err(ApiError::bad_request(
                    "invalid_setting",
                    format!("'{name}' has to be more than 0."),
                ));
            }
        }
        if self.error.is_some_and(|v| !(v.is_finite() && v >= 0.0)) {
            return Err(ApiError::bad_request(
                "invalid_setting",
                "'error' cannot be less than 0.",
            ));
        }
        if let (Some(least), Some(greatest)) = (self.least, self.greatest) {
            if least >= greatest {
                return Err(ApiError::bad_request(
                    "invalid_setting",
                    "'least' has to be less than 'greatest'.",
                ));
            }
        }
        Ok(())
    }
}

/// A surface, and everything that went into it.
struct Worked {
    along: Along,
    unit: Unit,
    crs: Crs,
    epsg: u16,
    /// The radargrams with values, in the order observations number them.
    lines: Vec<RadargramId>,
    observations: Vec<Observation>,
    /// About how far apart those are along a line.
    spacing: f64,
    outline: String,
    /// What part of it, in words.
    domain: Option<String>,
    /// The features of the outline that were chosen.
    chosen: Vec<usize>,
    /// Of every polygon given to the interpolation, the feature it is of.
    feature_of: Vec<usize>,
    /// The polygons of the chosen features, as the surface numbers them.
    parts: Vec<usize>,
    /// See [`fingerprint`].
    inputs: String,
    surface: Surface,
}

/// The values to interpolate, whichever way the body names them.
fn along(state: &AppState, caller: &Caller, body: &InterpolationBody) -> Result<Along, ApiError> {
    match (&body.item, &body.expression) {
        (Some(item), None) => along_item(state, caller, item),
        (None, Some(expression)) => {
            along_expression(state, expression, body.unit.unwrap_or(Unit::Meters))
        }
        _ => Err(ApiError::bad_request(
            "item_required",
            "Say what to interpolate: either 'item' or 'expression'.",
        )),
    }
}

/// A hash of the values and the outlines a surface is made from, to tell later
/// whether they are still the same. Of the values themselves and not of the
/// documents they are from, so that a pick elsewhere, or a layer's new colour,
/// does not count.
fn fingerprint(
    project: &Project,
    body: &InterpolationBody,
    gathered: &Gathered,
) -> Result<String, ApiError> {
    let mut hasher = blake3::Hasher::new();
    let other = match &body.domain {
        Some(InterpolationDomain::Outline { outline, .. }) => Some(outline),
        _ => None,
    };
    for id in [&body.outline].into_iter().chain(other) {
        let (_, version) = outlines::read(project.documents(), id)
            .map_err(read_error)?
            .ok_or_else(|| no_such_outline(id))?;
        hasher.update(version.as_str().as_bytes());
    }
    for id in &gathered.lines {
        hasher.update(id.as_str().as_bytes());
        hasher.update(b"\0");
    }
    for o in &gathered.observations {
        for number in [o.line as f64, o.at[0], o.at[1], o.value] {
            hasher.update(&number.to_le_bytes());
        }
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// Whether what a kept map was made from has changed. `None` when this caller
/// cannot tell, since they see other picks than the one who made it.
pub(super) fn has_changed(
    state: &AppState,
    caller: &Caller,
    map: &SavedMap,
    own: bool,
) -> Option<bool> {
    // Settings of another version of Ridal may no longer be understood.
    let body: InterpolationBody = serde_json::from_value(map.settings.clone()).ok()?;
    let now = || -> Result<Option<String>, ApiError> {
        let along = along(state, caller, &body)?;
        if !own && !(map.released && along.released()) {
            return Ok(None);
        }
        let gathered = gather(state, caller, &along, body.radargrams.as_deref())?;
        fingerprint(readable_project(state)?, &body, &gathered).map(Some)
    };
    match now() {
        Ok(inputs) => inputs.map(|inputs| inputs != map.inputs),
        // The item or the outline is gone.
        Err(_) => (own || map.released).then_some(true),
    }
}

fn work_out(
    state: &AppState,
    caller: &Caller,
    body: &InterpolationBody,
) -> Result<Worked, ApiError> {
    body.check()?;
    let along = along(state, caller, body)?;
    let project = readable_project(state)?;
    let (outline, _) = outlines::read(project.documents(), &body.outline)
        .map_err(read_error)?
        .ok_or_else(|| no_such_outline(&body.outline))?;

    let gathered = gather(state, caller, &along, body.radargrams.as_deref())?;
    let Some((unit, name)) = gathered.unit.zip(gathered.crs.clone()) else {
        return Err(ApiError::not_found(
            "nothing_to_interpolate",
            format!(
                "'{}' has no value on any of these radargrams. Pick the layers it is made of \
                 first.",
                along.name
            ),
        ));
    };
    let inputs = fingerprint(project, body, &gathered)?;
    let observations = gathered.observations;
    let spacing = gathered.spacing;
    let epsg = crate::project::raw::epsg_code(&name)
        .and_then(|code| code[5..].parse::<u16>().ok())
        .ok_or_else(|| {
            ApiError::bad_request(
                "no_epsg_code",
                format!(
                    "The radargrams are in '{name}', which has no EPSG code to write in a \
                     GeoTIFF. Process them with one, such as EPSG:32633."
                ),
            )
        })?;
    let crs = Crs::from_user_input(&name).map_err(|e| ApiError::internal("crs_failed", e))?;

    let (polygons, feature_of) = projected(&outline.features, &crs)?;
    let chosen = choose(
        body,
        &outline.features,
        &polygons,
        &feature_of,
        &observations,
    )?;
    let parts: Vec<usize> = (0..polygons.len())
        .filter(|&i| chosen.contains(&feature_of[i]))
        .collect();
    // Only one layer of the file is looked at for neighbours. Another is
    // most often the same glaciers in another year.
    let layer = |feature: usize| &outline.features[feature].layer;
    let layers: Vec<&String> = chosen.iter().map(|&f| layer(f)).collect();
    let kept: Vec<usize> = (0..polygons.len())
        .filter(|&i| layers.contains(&layer(feature_of[i])))
        .collect();
    let parts: Vec<usize> = parts
        .iter()
        .map(|p| kept.binary_search(p).expect("its layer is one of them"))
        .collect();
    let polygons: Vec<Polygon> = kept.iter().map(|&i| polygons[i].clone()).collect();
    let feature_of: Vec<usize> = kept.iter().map(|&i| feature_of[i]).collect();

    let (within, domain) = match &body.domain {
        None => (None, None),
        Some(domain) => {
            let (within, words) = within(project, domain, &crs)?;
            (Some(within), Some(words))
        }
    };
    let fraction =
        unit == Unit::Dimensionless && observations.iter().all(|o| (0.0..=1.0).contains(&o.value));
    let settings = Settings {
        method: body.method,
        shape: body.shape,
        edge: body.edge.unwrap_or(match unit {
            Unit::Dimensionless => Edge::Limit,
            _ => Edge::Value { value: 0.0 },
        }),
        open_divides: body.open_divides.unwrap_or(true),
        fill_holes: body.fill_holes,
        cell: body.cell,
        error: body.error,
        range: body.range,
        least: body.least,
        greatest: body.greatest.or(fraction.then_some(1.0)),
        within,
        ..Settings::default()
    };
    let surface = interpolate::interpolate(&observations, spacing, &polygons, &parts, &settings)
        .map_err(|e| ApiError::bad_request("interpolation_failed", e.to_string()))?;
    Ok(Worked {
        along,
        unit,
        crs,
        epsg,
        lines: gathered.lines,
        observations,
        spacing,
        outline: outline.name,
        domain,
        chosen,
        feature_of,
        parts,
        inputs,
        surface,
    })
}

/// The part of the outline that `domain` is, and what to call it.
fn within(
    project: &Project,
    domain: &InterpolationDomain,
    crs: &Crs,
) -> Result<(Within, String), ApiError> {
    let polygons = |features: &[Feature]| -> Result<Within, ApiError> {
        let (polygons, _) = projected(features, crs)?;
        if polygons.is_empty() {
            return Err(ApiError::bad_request(
                "invalid_domain",
                "The part to interpolate is not an area.",
            ));
        }
        Ok(Within::Polygons(polygons))
    };
    match domain {
        InterpolationDomain::NearLines { distance } => Ok((
            Within::Near(*distance),
            match distance {
                Some(distance) => format!("within {distance} m of a line"),
                None => "near the lines".to_string(),
            },
        )),
        InterpolationDomain::Drawn { ring } => {
            let drawn = Feature {
                layer: String::new(),
                properties: serde_json::Map::new(),
                parts: vec![vec![ring.clone()]],
            };
            Ok((polygons(&[drawn])?, "drawn by hand".to_string()))
        }
        InterpolationDomain::Outline {
            outline: id,
            filter,
        } => {
            let (outline, _) = outlines::read(project.documents(), id)
                .map_err(read_error)?
                .ok_or_else(|| no_such_outline(id))?;
            let mut features = outline.features;
            if let Some(filter) = filter.as_deref().filter(|f| !f.trim().is_empty()) {
                let (parts, of) = projected(&features, crs)?;
                let mut areas = vec![0.0; features.len()];
                for (part, feature) in parts.iter().zip(of) {
                    areas[feature] += part.area() / 1e6;
                }
                let found = outlines::matching(&features, &areas, filter)
                    .map_err(|e| ApiError::bad_request("invalid_filter", e))?;
                let mut i = 0;
                features.retain(|_| {
                    i += 1;
                    found.contains(&(i - 1))
                });
            }
            Ok((polygons(&features)?, format!("within {}", outline.name)))
        }
    }
}

#[derive(Default)]
struct Gathered {
    spacing: f64,
    lines: Vec<RadargramId>,
    observations: Vec<Observation>,
    unit: Option<Unit>,
    /// The first radargram's, which every position is in.
    crs: Option<String>,
}

/// The values of `along` on every radargram that has any.
fn gather(
    state: &AppState,
    caller: &Caller,
    along: &Along,
    wanted: Option<&[RadargramId]>,
) -> Result<Gathered, ApiError> {
    let catalog = state.catalog();
    let (entries, _) = MergeScope::Catalog.listed_entries(&catalog);
    let mut radargrams = Vec::new();
    for entry in entries {
        if wanted.is_some_and(|wanted| !wanted.contains(&entry.radargram_id)) {
            continue;
        }
        let path = entry_path(state, entry)?;
        let geometry = source::read_geometry(&path).or_internal("radargram_read_failed")?;
        radargrams.push((entry, geometry));
    }
    let length: f64 = radargrams
        .iter()
        .filter_map(|(_, g)| Some(g.distance.last()? - g.distance.first()?))
        .sum();
    let mut gathered = Gathered {
        spacing: (length / WANTED_VALUES).clamp(LEAST_SPACING, SPACING),
        ..Gathered::default()
    };
    for (entry, geometry) in radargrams {
        let grid = level2::grid(&geometry, level2::Spacing::ArcLength(gathered.spacing))
            .map_err(|e| ApiError::bad_request("level2_failed", e.to_string()))?
            .unwrap_or_default();
        let Some((unit, values)) =
            values_along(state, caller, along, &entry.radargram_id, &geometry, &grid)?
        else {
            continue;
        };
        let found: Vec<(f64, f64)> = grid
            .iter()
            .copied()
            .zip(values)
            .filter(|(_, value)| value.is_finite())
            .collect();
        if found.is_empty() {
            continue;
        }
        let crs = gathered.crs.get_or_insert_with(|| geometry.crs.clone());
        let same = *crs == geometry.crs;
        let (x, y) = if same {
            (&geometry.easting, &geometry.northing)
        } else {
            (&geometry.longitude, &geometry.latitude)
        };
        let mut places: Vec<Coord> = found
            .iter()
            .map(|(trace, _)| Coord {
                x: level2::interpolate_index(x, *trace),
                y: level2::interpolate_index(y, *trace),
            })
            .collect();
        if !same {
            let target =
                Crs::from_user_input(crs).map_err(|e| ApiError::internal("crs_failed", e))?;
            places =
                from_wgs84(&places, &target).map_err(|e| ApiError::internal("crs_failed", e))?;
        }
        let line = gathered.lines.len();
        gathered.lines.push(entry.radargram_id.clone());
        gathered.unit = Some(unit);
        gathered
            .observations
            .extend(
                found
                    .iter()
                    .zip(&places)
                    .map(|((trace, value), at)| Observation {
                        at: [at.x, at.y],
                        value: *value,
                        line,
                        along: level2::interpolate_index(&geometry.distance, *trace),
                    }),
            );
    }
    Ok(gathered)
}

/// Every part of every feature as a polygon in `crs`, and which feature each
/// is of. A part that is no area, as digitizing leaves some, is dropped.
fn projected(features: &[Feature], crs: &Crs) -> Result<(Vec<Polygon>, Vec<usize>), ApiError> {
    // In one go: a CRS that PROJ has to be asked about is asked once.
    let all: Vec<Coord> = features
        .iter()
        .flat_map(|f| f.parts.iter().flatten().flatten())
        .map(|c| Coord { x: c[0], y: c[1] })
        .collect();
    let all = from_wgs84(&all, crs).map_err(|e| ApiError::internal("crs_failed", e))?;
    let mut next = all.iter().map(|c| [c.x, c.y]);
    let (mut polygons, mut feature_of) = (Vec::new(), Vec::new());
    for (i, feature) in features.iter().enumerate() {
        for part in &feature.parts {
            let rings = part
                .iter()
                .map(|ring| next.by_ref().take(ring.len()).collect())
                .collect();
            if let Some(polygon) = Polygon::new(rings) {
                polygons.push(polygon);
                feature_of.push(i);
            }
        }
    }
    Ok((polygons, feature_of))
}

/// Which features to interpolate within.
fn choose(
    body: &InterpolationBody,
    features: &[Feature],
    polygons: &[Polygon],
    feature_of: &[usize],
    observations: &[Observation],
) -> Result<Vec<usize>, ApiError> {
    let none = |message: &str| Err(ApiError::bad_request("no_polygons", message));
    if let Some(wanted) = &body.polygons {
        let mut wanted = wanted.clone();
        wanted.sort_unstable();
        wanted.dedup();
        if wanted.iter().any(|i| *i >= features.len()) {
            return none("The outline has no such polygon. It may have been replaced.");
        }
        if wanted.is_empty() {
            return none("Choose at least one polygon of the outline.");
        }
        return Ok(wanted);
    }
    if let Some(filter) = body.filter.as_deref().filter(|f| !f.trim().is_empty()) {
        let mut areas = vec![0.0; features.len()];
        for (polygon, feature) in polygons.iter().zip(feature_of) {
            areas[*feature] += polygon.area() / 1e6;
        }
        let found = outlines::matching(features, &areas, filter)
            .map_err(|e| ApiError::bad_request("invalid_filter", e))?;
        if found.is_empty() {
            return none("The filter is true for none of the polygons.");
        }
        return Ok(found);
    }
    // Those with values on them, in the layer with the most.
    let mut hits = vec![0_usize; features.len()];
    for o in observations {
        for (polygon, feature) in polygons.iter().zip(feature_of) {
            hits[*feature] += usize::from(polygon.contains(o.at));
        }
    }
    let mut by_layer: Vec<(&String, usize)> = Vec::new();
    for (feature, n) in features.iter().zip(&hits) {
        match by_layer.iter_mut().find(|(l, _)| *l == &feature.layer) {
            Some((_, sum)) => *sum += n,
            None => by_layer.push((&feature.layer, *n)),
        }
    }
    // The first of those with as many.
    let most = by_layer.iter().map(|(_, n)| *n).max().unwrap_or(0);
    let layer = by_layer.iter().find(|(_, n)| *n == most).map(|(l, _)| *l);
    let found: Vec<usize> = (0..features.len())
        .filter(|&i| hits[i] > 0 && Some(&features[i].layer) == layer)
        .collect();
    if found.is_empty() {
        return none(
            "None of the values is on any polygon of the outline. Is it of the right place?",
        );
    }
    Ok(found)
}

/// A line of the edge on the map.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct EdgeLine {
    /// Whether the value is known there.
    known: bool,
    /// Latitude and longitude of each place along it.
    places: Vec<[f64; 2]>,
}

/// One radargram's values, thinned to be drawn.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct DrawnLine {
    radargram_id: RadargramId,
    /// Latitude, longitude and the value as measured.
    values: Vec<[f64; 3]>,
}

/// Where two passes met, and what each measured.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct Meeting {
    /// Latitude and longitude.
    place: [f64; 2],
    radargram_ids: [RadargramId; 2],
    values: [f64; 2],
}

/// The surface as a picture for a web map: each pixel's value rather than its
/// colour.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct Picture {
    /// The south-west and north-east corner, each latitude and longitude. The
    /// rows between are evenly spaced in Web Mercator.
    bounds: [[f64; 2]; 2],
    width: usize,
    height: usize,
    /// 32-bit little-endian floating point numbers by row from the north, in
    /// base64. NaN where there is no surface.
    values: String,
    /// The same of the uncertainty.
    uncertainty: String,
}

/// How values differ with distance, and the model of it.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct VariogramView {
    bins: Vec<VariogramBin>,
    sill: f64,
    /// In metres.
    range: f64,
    /// The model, as pairs of a distance and a semivariance.
    curve: Vec<[f64; 2]>,
}

/// `POST /api/v1/interpolation`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct Interpolated {
    /// What was interpolated.
    name: String,
    unit: Unit,
    /// The projected CRS of the grid.
    crs: String,
    grid: interpolate::Grid,
    /// The cells that suit the surface, whether they were used or not.
    resolution: interpolate::Resolution,
    /// How far from a line the lines still say much, in metres.
    suggested_distance: f64,
    /// How much of the surface is further than that from any line, 0 to 1.
    far: f64,
    picture: Picture,
    /// The method used, and how far off each was on lines it was not shown,
    /// best first. Empty when there is too little to leave any out.
    method: Method,
    scores: Vec<Score>,
    /// Whether `scores` left out whole radargrams, or parts of them for want of
    /// more than two.
    left_out_lines: bool,
    #[schema(required = true)]
    variogram: Option<VariogramView>,
    /// How far off one line may be, and the meetings that was estimated from.
    error: crate::spatial::model::MeasurementError,
    meetings: Vec<Meeting>,
    /// What the values were kept within.
    #[schema(required = true)]
    least: Option<f64>,
    #[schema(required = true)]
    greatest: Option<f64>,
    /// The smallest and largest value of the surface.
    lowest: f64,
    highest: f64,
    /// The mean of the surface.
    mean: f64,
    /// The area of the surface in square metres.
    area: f64,
    /// The numbers of the polygons that were used.
    polygons: Vec<usize>,
    /// Polygons, or parts of them, that nobody has a value on. They are left
    /// empty.
    empty_parts: usize,
    /// Values used, and those outside the polygons, which were not.
    used: usize,
    outside: usize,
    edges: Vec<EdgeLine>,
    lines: Vec<DrawnLine>,
}

/// Interpolate a derived item between the radargrams, within an outline. For
/// drawing on a map: the file is `POST /api/v1/interpolation/geotiff`.
#[utoipa::path(
    post,
    path = "/api/v1/interpolation",
    tag = "Interpolation",
    request_body = InterpolationBody,
    responses(
        (status = 200, description = "The surface.", body = Interpolated),
        (status = 400, description = "`invalid_expression`, `invalid_filter`, `invalid_setting`, `no_polygons` or `interpolation_failed`, with what to do about it.", body = ErrorBody),
        (status = 404, description = "`no_such_outline`, `no_such_item` or `nothing_to_interpolate`.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::download(DownloadScope::Results)))),
)]
pub async fn interpolate_item(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Json(body): Json<InterpolationBody>,
) -> Result<Json<Interpolated>, ApiError> {
    offloaded(state, caller, body, |worked, _| view(&worked).map(Json)).await
}

/// The body of `POST /api/v1/interpolation/geotiff`.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct GeotiffBody {
    /// As in `POST /api/v1/interpolation`.
    pub settings: InterpolationBody,
    /// Write the uncertainty of the values and not the values.
    #[serde(default)]
    pub uncertainty: bool,
}

/// The interpolated surface as a GeoTIFF: one band of 32-bit numbers in the
/// CRS of the radargrams, with what it was made from in its metadata.
#[utoipa::path(
    post,
    path = "/api/v1/interpolation/geotiff",
    tag = "Interpolation",
    request_body = GeotiffBody,
    responses(
        (status = 200, description = "The file, as an attachment.", content_type = "image/tiff"),
        (status = 400, description = "As for `POST /api/v1/interpolation`.", body = ErrorBody),
        (status = 404, description = "As for `POST /api/v1/interpolation`.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::download(DownloadScope::Results)))),
)]
pub async fn interpolate_geotiff(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Json(body): Json<GeotiffBody>,
) -> Result<Response, ApiError> {
    let GeotiffBody {
        settings,
        uncertainty,
    } = body;
    offloaded(state, caller, settings, move |worked, settings| {
        let bytes = tiff(&worked, uncertainty);
        let slug = |text: &str| {
            RadargramId::from_fallback(text)
                .map_or_else(|_| "surface".to_string(), |id| id.to_string())
        };
        let what = settings.item.as_deref().unwrap_or("expression");
        let filename = format!(
            "{}_{}{}.tif",
            slug(&worked.outline),
            slug(what),
            if uncertainty { "_uncertainty" } else { "" }
        );
        Ok(tiff_response(&filename, bytes))
    })
    .await
}

pub(super) fn tiff_response(filename: &str, bytes: Vec<u8>) -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/tiff".to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
            super::routes::attachment(filename),
        ],
        bytes,
    )
        .into_response()
}

/// The surface, or its uncertainty, as a file.
fn tiff(worked: &Worked, uncertainty: bool) -> Vec<u8> {
    let kind = if uncertainty { "uncertainty of " } else { "" };
    let unit = unit_name(worked.unit);
    let description = format!(
        "{kind}{}{}",
        worked.along.name,
        if unit.is_empty() {
            String::new()
        } else {
            format!(" ({unit})")
        }
    );
    let values = if uncertainty {
        &worked.surface.uncertainty
    } else {
        &worked.surface.values
    };
    geotiff::write(
        &worked.surface.grid,
        values,
        worked.epsg,
        &description,
        &metadata(worked),
    )
}

/// A surface, ready to be kept.
pub(super) async fn made(
    state: Arc<AppState>,
    caller: Caller,
    body: InterpolationBody,
) -> Result<Made, ApiError> {
    let cross_user = may_see_cross_user(&caller);
    offloaded(state, caller, body, move |worked, body| {
        let everyones = cross_user && !worked.along.released();
        let shown = view(&worked)?;
        let grid = &worked.surface.grid;
        let map = SavedMap {
            id: MapId::new("map").expect("a slug"),
            name: String::new(),
            by: String::new(),
            at: String::new(),
            shared: false,
            version: env!("CARGO_PKG_VERSION").to_string(),
            what: worked.along.name.clone(),
            released: worked.along.released(),
            everyones,
            unit: unit_name(worked.unit).to_string(),
            outline: worked.outline.clone(),
            crs: shown.crs.clone(),
            west: grid.west,
            north: grid.north,
            cell: grid.cell,
            columns: grid.columns,
            rows: grid.rows,
            mean: shown.mean,
            area: shown.area,
            inputs: worked.inputs.clone(),
            settings: serde_json::to_value(body).or_internal("map_write_failed")?,
        };
        // The picture is made again from the file.
        let mut surface = serde_json::to_value(shown).or_internal("map_write_failed")?;
        surface.as_object_mut().expect("a struct").remove("picture");
        Ok(Made {
            map,
            files: Files {
                surface: surface.to_string(),
                values: tiff(&worked, false),
                uncertainty: tiff(&worked, true),
            },
        })
    })
    .await
}

/// The picture of a map that was kept, from its files.
pub(super) fn picture_of(
    map: &SavedMap,
    values: &[u8],
    uncertainty: &[u8],
) -> Result<serde_json::Value, ApiError> {
    let read = |bytes: &[u8]| {
        geotiff::read(bytes)
            .filter(|(columns, rows, _)| (*columns, *rows) == (map.columns, map.rows))
            .map(|(.., values)| values)
            .ok_or_else(|| {
                ApiError::internal(
                    "map_read_failed",
                    format!("The files of '{}' are damaged.", map.id),
                )
            })
    };
    let grid = interpolate::Grid {
        west: map.west,
        north: map.north,
        cell: map.cell,
        columns: map.columns,
        rows: map.rows,
    };
    let crs = Crs::from_user_input(&map.crs).map_err(|e| ApiError::internal("crs_failed", e))?;
    let picture = picture(&grid, &read(values)?, &read(uncertainty)?, &crs)?;
    serde_json::to_value(picture).or_internal("map_read_failed")
}

/// Work a surface out off the async executor under a render permit, as the
/// merged level 2 download does (#136).
async fn offloaded<T: Send + 'static>(
    state: Arc<AppState>,
    caller: Caller,
    body: InterpolationBody,
    then: impl FnOnce(Worked, &InterpolationBody) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    caller.require_download(DownloadScope::Results, "an interpolated surface")?;
    let permit = super::routes::acquire_render_permit(&state).await?;
    let activity = state.render_config().activity.start(
        super::activity::RenderKind::Interpolation,
        &state.key,
        format!("outline {}", body.outline),
    );
    activity.rendering();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let _activity = activity;
        let worked = work_out(&state, &caller, &body)?;
        then(worked, &body)
    })
    .await
    .or_internal("interpolation_task_failed")?
}

fn unit_name(unit: Unit) -> &'static str {
    match unit {
        Unit::Meters => "m",
        Unit::Nanoseconds => "ns",
        Unit::Samples => "samples",
        Unit::Dimensionless => "",
    }
}

/// What goes with the file, so that it can be told later how it was made.
fn metadata(worked: &Worked) -> Vec<(&'static str, String)> {
    let surface = &worked.surface;
    let method = serde_json::to_value(surface.method).expect("a method is its name");
    let mut items = vec![
        ("RIDAL_VERSION", env!("CARGO_PKG_VERSION").to_string()),
        ("RIDAL_EXPRESSION", worked.along.expression.clone()),
        ("RIDAL_OUTLINE", worked.outline.clone()),
        (
            "RIDAL_RADARGRAMS",
            worked
                .lines
                .iter()
                .map(|id| id.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        ),
        (
            "RIDAL_METHOD",
            method.as_str().unwrap_or_default().to_string(),
        ),
        (
            "RIDAL_MEASUREMENT_ERROR",
            format!("{:.4}", surface.error.size),
        ),
        ("RIDAL_CREATED", crate::datetime::now_rfc3339()),
    ];
    if let Some(domain) = &worked.domain {
        items.push(("RIDAL_DOMAIN", domain.clone()));
    }
    if let Some(score) = surface.scores.iter().find(|s| s.method == surface.method) {
        items.push(("RIDAL_CROSS_VALIDATION_RMSE", format!("{:.4}", score.rmse)));
    }
    if let Some(variogram) = &surface.variogram {
        let shape = serde_json::to_value(surface.shape).expect("a shape is its name");
        items.push((
            "RIDAL_VARIOGRAM",
            format!(
                "{}, sill {:.4}, range {:.0} m",
                shape.as_str().unwrap_or_default(),
                variogram.sill,
                variogram.range
            ),
        ));
    }
    items
}

fn view(worked: &Worked) -> Result<Interpolated, ApiError> {
    let failed = |e| ApiError::internal("crs_failed", e);
    let surface = &worked.surface;
    // Everything to be drawn is turned into degrees in one go.
    let mut places: Vec<Xy> = Vec::new();
    let thinned = observations::thin_to(&worked.observations, worked.spacing, MOST_DRAWN);
    places.extend(thinned.iter().map(|o| o.at));
    places.extend(surface.crossovers.iter().map(|c| c.at));
    places.extend(surface.edges.iter().flatten().map(|p| p.at));
    let coords: Vec<Coord> = places.iter().map(|p| Coord { x: p[0], y: p[1] }).collect();
    let degrees = to_wgs84(&coords, &worked.crs).map_err(failed)?;
    let mut degrees = degrees.iter().map(|c| [c.y, c.x]);

    let mut lines: Vec<DrawnLine> = worked
        .lines
        .iter()
        .map(|id| DrawnLine {
            radargram_id: id.clone(),
            values: Vec::new(),
        })
        .collect();
    for o in &thinned {
        let [lat, lon] = degrees.next().expect("one for each");
        lines[o.line].values.push([lat, lon, o.value]);
    }
    let meetings = surface
        .crossovers
        .iter()
        .map(|c| Meeting {
            place: degrees.next().expect("one for each"),
            radargram_ids: c.lines.map(|line| worked.lines[line].clone()),
            values: c.values,
        })
        .collect();
    let known = |point: &crate::spatial::outline::EdgePoint| {
        surface.known_edge && !(surface.open_divides && point.neighbour.is_some())
    };
    let mut edges: Vec<EdgeLine> = Vec::new();
    for points in &surface.edges {
        let drawn: Vec<[f64; 2]> = degrees.by_ref().take(points.len()).collect();
        let mut from = 0;
        while from < points.len() {
            let ring = points[from].ring;
            let to = from + points[from..].iter().take_while(|p| p.ring == ring).count();
            // Round the ring and back to the start, a new line wherever what
            // is known changes.
            let mut current = EdgeLine {
                known: known(&points[from]),
                places: vec![drawn[from]],
            };
            for i in (from + 1..to).chain([from]) {
                current.places.push(drawn[i]);
                if known(&points[i]) != current.known {
                    let next = EdgeLine {
                        known: known(&points[i]),
                        places: vec![drawn[i]],
                    };
                    edges.push(std::mem::replace(&mut current, next));
                }
            }
            if current.places.len() > 1 {
                edges.push(current);
            }
            from = to;
        }
    }

    let (mut lowest, mut highest) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut sum, mut n) = (0.0, 0_usize);
    for value in surface.values.iter().filter(|v| !v.is_nan()) {
        let value = f64::from(*value);
        lowest = lowest.min(value);
        highest = highest.max(value);
        sum += value;
        n += 1;
    }
    if n == 0 {
        return Err(ApiError::bad_request(
            "interpolation_failed",
            "No cell of the grid is on the outline. Choose smaller cells.",
        ));
    }
    let empty: std::collections::BTreeSet<usize> = surface.empty.iter().copied().collect();
    debug_assert!(empty.iter().all(|p| worked.parts.contains(p)));
    let used: std::collections::BTreeSet<usize> = worked
        .parts
        .iter()
        .filter(|p| !empty.contains(p))
        .map(|&p| worked.feature_of[p])
        .collect();
    debug_assert!(used.iter().all(|f| worked.chosen.contains(f)));

    Ok(Interpolated {
        name: worked.along.name.clone(),
        unit: worked.unit,
        crs: format!("EPSG:{}", worked.epsg),
        grid: surface.grid,
        resolution: surface.resolution,
        suggested_distance: surface.suggested_distance,
        far: surface.far,
        picture: picture(
            &surface.grid,
            &surface.values,
            &surface.uncertainty,
            &worked.crs,
        )?,
        method: surface.method,
        scores: surface.scores.clone(),
        left_out_lines: surface.left_out_lines,
        variogram: surface.variogram.as_ref().map(|v| {
            let furthest = v.bins.last().map_or(v.range, |b| b.distance);
            VariogramView {
                bins: v.bins.clone(),
                sill: v.sill,
                range: v.range,
                curve: (0..=60)
                    .map(|i| f64::from(i) / 60.0 * furthest)
                    .map(|h| [h, v.sill * (1.0 - surface.shape.correlation(h, v.range))])
                    .collect(),
            }
        }),
        error: surface.error,
        meetings,
        least: surface.least,
        greatest: surface.greatest,
        lowest,
        highest,
        mean: sum / n as f64,
        area: n as f64 * surface.grid.cell.powi(2),
        polygons: worked.chosen.clone(),
        empty_parts: empty.len(),
        used: surface.used,
        outside: surface.outside,
        edges,
        lines,
    })
}

const EARTH: f64 = 6_378_137.0;

fn to_mercator([lon, lat]: LonLat) -> Xy {
    let y = (std::f64::consts::FRAC_PI_4 + lat.to_radians() / 2.0)
        .tan()
        .ln();
    [EARTH * lon.to_radians(), EARTH * y]
}

fn from_mercator([x, y]: Xy) -> LonLat {
    let lat = 2.0 * (y / EARTH).exp().atan() - std::f64::consts::FRAC_PI_2;
    [(x / EARTH).to_degrees(), lat.to_degrees()]
}

/// The surface resampled to Web Mercator, so that it lies where it is on a
/// web map. A grid in UTM stretched between its corners would not: north in
/// it is not north on the map.
fn picture(
    grid: &interpolate::Grid,
    surface: &[f32],
    unsure: &[f32],
    crs: &Crs,
) -> Result<Picture, ApiError> {
    let failed = |e| ApiError::internal("crs_failed", e);
    let (east, south) = (
        grid.west + grid.columns as f64 * grid.cell,
        grid.north - grid.rows as f64 * grid.cell,
    );
    // The sides are not straight on the map, so more than their corners.
    let mut rim = Vec::new();
    for i in 0..=20 {
        let part = f64::from(i) / 20.0;
        let (x, y) = (
            grid.west + (east - grid.west) * part,
            south + (grid.north - south) * part,
        );
        for (x, y) in [(x, south), (x, grid.north), (grid.west, y), (east, y)] {
            rim.push(Coord { x, y });
        }
    }
    let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for c in to_wgs84(&rim, crs).map_err(failed)? {
        let p = to_mercator([c.x, c.y]);
        for axis in 0..2 {
            low[axis] = low[axis].min(p[axis]);
            high[axis] = high[axis].max(p[axis]);
        }
    }
    let size = [high[0] - low[0], high[1] - low[1]];
    // Sharp enough to see the cells of a coarse grid as they are.
    let longest = (grid.columns.max(grid.rows) * 2).clamp(200, MOST_PIXELS) as f64;
    let pixel = size[0].max(size[1]) / longest;
    let width = (size[0] / pixel).ceil().max(1.0) as usize;
    let height = (size[1] / pixel).ceil().max(1.0) as usize;

    // Where every pixel is in the grid, from a coarse net of places: over a
    // few kilometres it is as good, and the CRS may have to be asked of PROJ.
    const NET: usize = 24;
    let mut net = Vec::with_capacity((NET + 1) * (NET + 1));
    for j in 0..=NET {
        for i in 0..=NET {
            let [lon, lat] = from_mercator([
                low[0] + size[0] * i as f64 / NET as f64,
                high[1] - size[1] * j as f64 / NET as f64,
            ]);
            net.push(Coord { x: lon, y: lat });
        }
    }
    let net = from_wgs84(&net, crs).map_err(failed)?;
    let mut values = Vec::with_capacity(width * height * 4);
    let mut uncertainty = Vec::with_capacity(width * height * 4);
    for row in 0..height {
        let y = (row as f64 + 0.5) / height as f64 * NET as f64;
        let j = (y as usize).min(NET - 1);
        for column in 0..width {
            let x = (column as f64 + 0.5) / width as f64 * NET as f64;
            let i = (x as usize).min(NET - 1);
            let (s, t) = (x - i as f64, y - j as f64);
            let at = |i: usize, j: usize| &net[j * (NET + 1) + i];
            let mix = |of: fn(&Coord) -> f64| {
                (of(at(i, j)) * (1.0 - s) + of(at(i + 1, j)) * s) * (1.0 - t)
                    + (of(at(i, j + 1)) * (1.0 - s) + of(at(i + 1, j + 1)) * s) * t
            };
            let place = [mix(|c| c.x), mix(|c| c.y)];
            values.extend(grid.sample(surface, place).to_le_bytes());
            uncertainty.extend(grid.sample(unsure, place).to_le_bytes());
        }
    }
    let base64 = base64::engine::general_purpose::STANDARD;
    let ([west, bottom], [right, top]) = (from_mercator(low), from_mercator(high));
    Ok(Picture {
        bounds: [[bottom, west], [top, right]],
        width,
        height,
        values: base64.encode(values),
        uncertainty: base64.encode(uncertainty),
    })
}
