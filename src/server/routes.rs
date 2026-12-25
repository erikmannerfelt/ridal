//! HTTP route handlers (#120). Composes catalog (M3) and render-service
//! (M4/M5) components; no NetCDF, catalog, or rendering logic here.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use super::app::{validate_radargram_id, AppState, MergeScope, NO_GROUP_ID};
use super::auth::Caller;
use super::needs::{Needs, Who};
use super::templates;
use crate::identity::RadargramId;
use crate::project::roles::DownloadScope;
use crate::project::GroupMaps;
use crate::render::grid::{ChunkGrid, OverviewSpec, ViewerRaster};
use crate::render::profile::{DatasetView, RenderProfile};

/// Stable JSON error envelope (#120): `{"error": {"code", "message"}}`.
pub struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
    /// Extra response headers. Empty for almost every error -- the
    /// envelope is meant to carry the detail -- but a few statuses are
    /// incomplete without one, `503` + `Retry-After` being the case that
    /// prompted this.
    headers: Vec<(header::HeaderName, String)>,
}

impl ApiError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            headers: Vec::new(),
        }
    }

    /// Attach a response header. Invalid header values are dropped rather
    /// than panicking: a malformed hint is not worth turning an error
    /// response into a different, more confusing error response.
    pub(super) fn with_header(
        mut self,
        name: header::HeaderName,
        value: impl Into<String>,
    ) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    /// The message meant for a person, without the status or code. For a
    /// caller that reports an error somewhere other than in a response,
    /// such as a batch item's outcome.
    pub(super) fn message(&self) -> &str {
        &self.message
    }

    pub(super) fn not_found(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, code, message)
    }

    pub(super) fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }

    pub(super) fn internal(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, code, message)
    }

    /// The request is well-formed but the server is not in a state that can
    /// serve it -- no project, or started read-only. Distinct from a 400:
    /// nothing about the request needs fixing.
    /// 413. For an upload that would take the project over its cap
    /// (#147): the request is well formed and the server is working, there
    /// is simply no room.
    pub(super) fn payload_too_large(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::PAYLOAD_TOO_LARGE, code, message)
    }

    pub(super) fn too_many_requests(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, code, message)
    }

    /// The request named a host this server does not answer for: `ridal
    /// gui` refusing anything but loopback names (#514).
    pub(super) fn misdirected_request(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::MISDIRECTED_REQUEST, code, message)
    }

    pub(super) fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }

    /// The caller is known but may not do this. Distinct from a 409: the
    /// server is in a fine state, and distinct from a 401, which would mean
    /// "authenticate and try again" -- this will not succeed on retry.
    pub(super) fn forbidden(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, code, message)
    }

    /// Nobody is signed in, and signing in would help. The one refusal that
    /// is worth retrying, which is what separates it from a 403.
    pub(super) fn unauthorized(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, code, message)
    }

    /// A conditional write whose condition no longer holds.
    pub(super) fn precondition_failed(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::PRECONDITION_FAILED, code, message)
    }

    /// Temporary overload rather than a fault: the request was valid and
    /// retrying it later may well succeed.
    pub(super) fn service_unavailable(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, code, message)
    }

    /// For the permission tests in [`super::auth`], which build errors and
    /// then assert on what they became. Not needed in the response path,
    /// where `IntoResponse` reads the fields directly.
    #[cfg(test)]
    pub(super) fn status_code(&self) -> StatusCode {
        self.status
    }
}

/// The body of every API error: `{"error": {"code", "message"}}`.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct ErrorBody {
    error: ErrorDetail,
}

/// What went wrong, in `ErrorBody`.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct ErrorDetail {
    /// Stable and machine-readable, such as `dataset_not_found`. A client
    /// branches on this rather than on `message`.
    code: &'static str,
    /// For a person to read. The wording may change between releases.
    message: String,
}

/// A failure the caller can do nothing about, as a 500 with `code` and the
/// error's own message: `ApiError::internal(code, error.to_string())`.
pub(super) trait OrInternal<T> {
    fn or_internal(self, code: &'static str) -> Result<T, ApiError>;
}

impl<T, E: std::fmt::Display> OrInternal<T> for Result<T, E> {
    fn or_internal(self, code: &'static str) -> Result<T, ApiError> {
        self.map_err(|e| ApiError::internal(code, e.to_string()))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ErrorBody {
            error: ErrorDetail {
                code: self.code,
                message: self.message,
            },
        };
        let mut response = (self.status, Json(body)).into_response();
        for (name, value) in self.headers {
            if let Ok(value) = header::HeaderValue::from_str(&value) {
                response.headers_mut().insert(name, value);
            }
        }
        response
    }
}

/// Same error information, rendered as an HTML page for page routes
/// rather than JSON for API routes.
pub struct PageError(pub(super) ApiError);

impl IntoResponse for PageError {
    fn into_response(self) -> Response {
        let env = templates::environment();
        let tmpl = env
            .get_template("error.html.jinja")
            .expect("error template is always registered");
        let html = tmpl
            .render(minijinja::context! {
                status => self.0.status.as_u16(),
                code => self.0.code,
                message => self.0.message,
            })
            .unwrap_or_else(|e| format!("<h1>Error</h1><p>{e}</p>"));
        (self.0.status, Html(html)).into_response()
    }
}

/// `GET /api/v1/health`.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct Health {
    /// Always `"ok"`: a server that can answer is up.
    status: &'static str,
    /// The Ridal version the server runs, such as `0.7.1`. Health needs no
    /// login, so a client can check what it is talking to before signing in.
    version: &'static str,
    /// The full hash of the commit the server was built from, with `-dirty`
    /// appended if the tree had uncommitted changes, or `null` when the build
    /// did not record it (`RIDAL_GIT_COMMIT`). Between releases `version`
    /// names the last release, so this is what says exactly which code runs.
    #[schema(required = true)]
    commit: Option<&'static str>,
}

/// The server is up, the Ridal version it runs and, when the build recorded
/// it, the commit it was built from. Never requires a login, so a client can
/// check what it is talking to before signing in.
#[utoipa::path(
    get,
    path = "/api/v1/health",
    tag = "Server",
    responses((status = 200, description = "The server is up.", body = Health)),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Nobody)))),
)]
pub async fn health() -> impl IntoResponse {
    Json(Health {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
        // Set by the Nix flake from the commit it builds; a plain `cargo
        // build` sets nothing, so it is `null` there rather than a guess.
        commit: option_env!("RIDAL_GIT_COMMIT"),
    })
}

/// The names of the render profiles to choose from: the built-ins the
/// project does not hide, then its own, then the caller's personal ones.
/// `GET /api/v1/render-profiles` has them in full.
#[utoipa::path(
    get,
    path = "/api/v1/profiles",
    tag = "Server",
    responses((status = 200, description = "Profile names.", body = Vec<String>)),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
pub async fn list_profiles(
    State(state): State<Arc<AppState>>,
    caller: Caller,
) -> impl IntoResponse {
    Json(state.render_profiles_for(&caller).offered_names(""))
}

/// One radargram as the catalog lists it: an entry of `GET /api/v1/datasets`,
/// and the whole of `GET /api/v1/datasets/{radargram_id}`.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct DatasetSummary {
    radargram_id: String,
    /// `display_name` if there is one, otherwise `radargram_id`.
    effective_label: String,
    #[schema(required = true)]
    display_name: Option<String>,
    #[schema(required = true)]
    group_name: Option<String>,
    #[schema(required = true)]
    group_id: Option<String>,
    /// The file's path, relative to the directory it was found under.
    relative_path: String,
    // Kept verbatim because the revision fingerprint (#117) hashes it --
    // reformatting here would silently change identity.
    /// The processing datetime exactly as the file stores it (RFC 3339).
    /// The revision id is derived from it together with the radargram id.
    processing_datetime: String,
    // The raw value carries nanosecond precision and a numeric offset,
    // which is noise in a catalog listing and wraps badly in a narrow card.
    /// The same instant as `YYYY-MM-DD HH:MM`, for display only.
    processing_datetime_display: String,
    /// Identifies this processing of the radargram (#117). A local file
    /// with the same radargram id and revision id is the same revision.
    revision_id: String,
    /// `[samples, traces]`: the rows and columns of the file's `data`.
    shape: (usize, usize),
    // `null` rather than 0 because a radargram whose coordinates are
    // missing cannot say how far it went, and the card leaves the row out
    // rather than showing a misleading `0 m`.
    /// The track's total length in metres (#319), summed over its segments.
    /// `null` when the file has no readable track.
    #[schema(required = true)]
    track_length_m: Option<f64>,
    /// When the recording started, as the file stores it (RFC 3339). `null`
    /// when the file does not say.
    #[schema(required = true)]
    start_datetime: Option<String>,
    /// The antenna's centre frequency in MHz. `null` when the file does not
    /// say.
    #[schema(required = true)]
    antenna_mhz: Option<f64>,
    // What the difference means to a user: a radargram in the project can
    // be removed, and one in an archive can only be ignored, because Ridal
    // never writes outside the project. The UI needs to offer different
    // words for those two, and this is what it asks.
    /// Whether this radargram sits in the project rather than in an external
    /// root (#147). Only one in the project can be removed.
    in_project: bool,
    // Only ever true for a caller who can change it, since listings for
    // everyone else drop the entry entirely -- so the flag is what the
    // catalog page collapses behind a disclosure rather than something a
    // `picker` could read off the API.
    /// Left out of listings by a project override (#145). Unlisted entries
    /// are listed only for `operator` and above.
    unlisted: bool,
    // `null` is different from 0: "nowhere to save picks" and "nobody has
    // picked this yet" should not look the same on a card.
    /// Picked lines stored for this radargram, across every user. `null`
    /// when the server is not serving a project, and in
    /// `GET /api/v1/datasets/{radargram_id}`, which does not count them.
    #[schema(required = true)]
    line_count: Option<usize>,
    /// How many users have at least one picked line here (#272). `null`
    /// exactly when `line_count` is.
    #[schema(required = true)]
    contributor_count: Option<usize>,
}

/// What has been picked on one radargram, across every user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PickCounts {
    lines: usize,
    /// Users with at least one line. A document emptied by deleting its
    /// last line is not a contribution.
    contributors: usize,
}

/// Format an RFC3339 processing datetime for display as `YYYY-MM-DD HH:MM`.
///
/// Falls back to the input unchanged if it does not parse: a file written
/// by a future or third-party tool should still show *something* rather
/// than an empty cell or an error.
fn format_datetime_for_display(raw: &str) -> String {
    crate::datetime::wall_minute(raw).unwrap_or_else(|| raw.to_string())
}

/// Horizontal stretch factors the viewer offers.
///
/// One list, used to build the viewer's dropdown, to build the settings
/// page's, and to validate a stored default -- three places that would
/// otherwise drift, leaving a saved value with no option to select it.
pub const X_SCALES: [f64; 6] = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0];

/// Unstretched. Not a preference, so a project that has not chosen one
/// stores nothing rather than storing this.
pub const DEFAULT_X_SCALE: f64 = 1.0;

/// `1`, `0.25`, `2` -- no trailing `.0`, since these are shown as `2x`.
fn format_x_scale(scale: f64) -> String {
    if scale.fract() == 0.0 {
        format!("{}", scale as i64)
    } else {
        format!("{scale}")
    }
}

/// The offered scales for a template or script to render as `<option>`s.
///
/// `value` is the number to send back, `text` the canonical string form of
/// it, and `label` what the user reads. `text` exists because the two pages
/// build their options differently -- minijinja renders the f64 as `2.0`
/// while JavaScript's `String(2.0)` gives `2` -- and two pages disagreeing
/// on an option's value is the kind of difference that only shows up when
/// something tries to match one against the other.
pub fn x_scale_options() -> Vec<ScaleOption> {
    X_SCALES
        .iter()
        .map(|scale| {
            let text = format_x_scale(*scale);
            ScaleOption {
                value: *scale,
                label: format!("{text}\u{00d7}"),
                text,
            }
        })
        .collect()
}

/// One horizontal stretch factor the viewer offers.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct ScaleOption {
    /// The factor, to send back.
    value: f64,
    /// The factor as text, without a trailing `.0`: `2`, `0.25`.
    text: String,
    /// What a person reads: `2×`.
    label: String,
}

/// One entry a select offers: the value to send back, and what a person
/// reads.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct Choice {
    value: &'static str,
    label: &'static str,
}

/// Whether `scale` is one the viewer can actually select.
///
/// Compared with a tolerance rather than by equality: the value arrives as
/// JSON or TOML and round-trips through f64, and refusing a stored `0.25`
/// because it came back a bit off would be a baffling failure.
pub fn is_offered_x_scale(scale: f64) -> bool {
    X_SCALES.iter().any(|s| (s - scale).abs() < 1e-9)
}

/// Point spacings the layer-point download dialogs offer (#166).
///
/// One list, used to build both dialogs, to build the settings page's two
/// selects, and to validate a stored default -- four places that would
/// otherwise drift, leaving a saved value with no option to select it. The
/// label is what a person reads; the value is what `?spacing=` takes.
pub const LEVEL2_SPACINGS: [(&str, &str); 7] = [
    ("auto", "Auto (from trace spacing)"),
    ("1", "1 m"),
    ("5", "5 m"),
    ("10", "10 m"),
    ("25", "25 m"),
    ("per-trace", "Every trace"),
    ("vertices", "Picked vertices only"),
];

/// What a download opens on when nobody has chosen: automatic spacing, the
/// neutral answer rather than a preference.
pub const DEFAULT_LEVEL2_SPACING: &str = "auto";

/// File formats the download dialogs offer, which is also where the choice
/// of coordinates lives (#166): GeoJSON is written in WGS84 unless the
/// native variant is asked for, and CSV carries both.
pub const LEVEL2_FORMATS: [(&str, &str); 3] = [
    ("geojson", "GeoJSON (WGS84)"),
    ("geojson-native", "GeoJSON (native CRS)"),
    ("csv", "CSV"),
];

/// WGS84 GeoJSON: the portable choice, and what RFC 7946 requires.
pub const DEFAULT_LEVEL2_FORMAT: &str = "geojson";

/// The offered spacings for a template to render as `<option>`s.
pub fn spacing_options() -> Vec<Choice> {
    LEVEL2_SPACINGS
        .iter()
        .map(|&(value, label)| Choice { value, label })
        .collect()
}

/// The offered formats for a template to render as `<option>`s.
pub fn format_options() -> Vec<Choice> {
    LEVEL2_FORMATS
        .iter()
        .map(|&(value, label)| Choice { value, label })
        .collect()
}

pub fn is_offered_spacing(value: &str) -> bool {
    LEVEL2_SPACINGS.iter().any(|(offered, _)| *offered == value)
}

pub fn is_offered_format(value: &str) -> bool {
    LEVEL2_FORMATS.iter().any(|(offered, _)| *offered == value)
}

/// Themes a person can pick (#141).
///
/// Only the two overrides: "follow the system" is the absence of a choice,
/// not a third value, which is what lets a page follow a device that
/// switches at dusk.
pub const THEMES: [&str; 2] = ["light", "dark"];

pub fn is_offered_theme(value: &str) -> bool {
    THEMES.contains(&value)
}

/// How every preference resolves:
///
/// ```text
/// request parameter  ->  the user's own  ->  the project default  ->  built-in
///    ?profile=abslog      preferences/         ridal.toml             "default"
///    (this page only)     erik.json            [render]
/// ```
///
/// The horizontal scale has one more layer, between the request and the
/// user: the radargram's own (#411), a project override that says how that
/// line reads best. It is folded into the user layer by
/// [`resolve_x_scale`] rather than given a parameter here, since no other
/// preference has it.
///
/// A one-liner, and named anyway: writing the rule down once is what keeps
/// every setting resolving the same way, and it makes adding the next
/// preference a call rather than a fourth chance to get the order wrong.
///
/// Deliberately *not* a settings registry with per-key metadata. With two
/// preferences that would be more machinery than subject. Revisit when the
/// per-setting code actually repeats.
fn cascade<T>(requested: Option<T>, user: Option<T>, project: Option<T>, built_in: T) -> T {
    requested.or(user).or(project).unwrap_or(built_in)
}

/// The caller's own preferences, or the empty set.
///
/// Anonymous readers have no user layer, since there is nowhere to keep one:
/// they fall through to the project default and can still override per page
/// with `?profile=`. Preferences are one more thing signing in gets you,
/// rather than a reason to require it.
///
/// A malformed preferences document costs that person their choice rather
/// than every page they open -- the settings page reads it strictly, so the
/// fault is visible where it can be fixed.
fn my_preferences(state: &AppState, caller: &Caller) -> crate::project::preferences::Preferences {
    match (state.project.as_ref(), caller.user.as_ref()) {
        (Some(project), Some(user)) => {
            crate::project::preferences::read_lenient(project.documents(), user)
        }
        _ => crate::project::preferences::Preferences::default(),
    }
}

/// The horizontal stretch a radargram should open at.
///
/// A stored value that is no longer offered is skipped rather than failing:
/// the viewer would otherwise open with a dropdown showing nothing selected
/// and a stretch nobody could undo. Applied at every layer, so one stale
/// value does not shadow a good one below it.
///
/// `radargram` is the scale a project override sets for the radargram
/// being opened (#411), which outranks the user's default: it is a fact
/// about how that line reads, where the user's is a general taste.
fn resolve_x_scale(
    state: &AppState,
    caller: &Caller,
    requested: Option<f64>,
    radargram: Option<f64>,
) -> f64 {
    let offered = |scale: Option<f64>| scale.filter(|s| is_offered_x_scale(*s));
    cascade(
        offered(requested),
        offered(radargram).or_else(|| offered(my_preferences(state, caller).x_scale)),
        offered(state.project.as_ref().and_then(|p| p.default_xscale())),
        DEFAULT_X_SCALE,
    )
}

/// The profile a page should render with.
///
/// A name that no longer resolves -- a project profile since deleted (#183),
/// in a link or someone's stored preference -- is skipped at every layer, as
/// [`resolve_x_scale`] skips a retired scale: otherwise the page and every
/// tile on it would be refused, with nothing on it to choose another. A
/// hidden built-in still resolves; hiding only takes it out of the lists.
fn resolve_profile(state: &AppState, caller: &Caller, requested: Option<String>) -> String {
    let known = |name: Option<String>| name.filter(|n| lookup_profile(state, caller, n).is_ok());
    cascade(
        known(requested),
        known(my_preferences(state, caller).render_profile),
        known(state.project.as_ref().and_then(|p| p.default_profile())),
        super::render_profile_routes::FALLBACK_PROFILE.to_string(),
    )
}

/// What the catalog's overviews are drawn with.
pub(super) struct OverviewChoice {
    /// The setting in force: a shared profile's name, or
    /// [`super::render_profile_routes::AUTO_OVERVIEW`].
    pub setting: String,
    /// The profile that comes to, which is what a thumbnail asks for.
    pub drawn: String,
    /// The profile `auto` would come to here.
    pub auto: String,
}

/// The overview profile for a page whose viewer profile is `active_profile`.
///
/// A name that is not a shared profile's any more is skipped at every layer,
/// as in [`resolve_profile`].
fn resolve_overview_profile(
    state: &AppState,
    caller: &Caller,
    requested: Option<String>,
    active_profile: &str,
) -> OverviewChoice {
    use super::render_profile_routes::{project_default, AUTO_OVERVIEW};
    let profiles = state.render_profiles_for(caller);
    let known = |name: Option<String>| name.filter(|n| n == AUTO_OVERVIEW || profiles.is_shared(n));
    let setting = cascade(
        known(requested),
        known(my_preferences(state, caller).overview_profile),
        known(
            state
                .project
                .as_ref()
                .and_then(|p| p.default_overview_profile()),
        ),
        AUTO_OVERVIEW.to_string(),
    );
    let auto = profiles.overview_of(active_profile, &project_default(state));
    OverviewChoice {
        drawn: if setting == AUTO_OVERVIEW {
            auto.clone()
        } else {
            setting.clone()
        },
        setting,
        auto,
    }
}

/// `sent` as an overview profile to store: `None` when it clears the
/// setting, and an error when no shared profile has that name.
pub(super) fn check_overview_profile(
    state: &AppState,
    sent: Option<String>,
) -> Result<Option<String>, ApiError> {
    use super::render_profile_routes::AUTO_OVERVIEW;
    match sent {
        None => Ok(None),
        Some(name) if name.is_empty() => Ok(None),
        Some(name) if name == AUTO_OVERVIEW || state.render_profiles().is_shared(&name) => {
            Ok(Some(name))
        }
        Some(name) => Err(ApiError::bad_request(
            "unknown_profile",
            format!(
                "There is no built-in or project render profile called '{name}' to draw \
                 overviews with."
            ),
        )),
    }
}

/// The spacing and format the download dialogs should open on (#166).
///
/// Answered together because the two dialogs render them together, and
/// because resolving them separately would read the preferences document
/// twice per page.
///
/// A stored value that is no longer offered is skipped at every layer, the
/// same way [`resolve_x_scale`] treats a retired scale: a dialog whose
/// select matches nothing would silently download at a spacing the person
/// never picked.
fn resolve_export_defaults(state: &AppState, caller: &Caller) -> (String, String) {
    let mine = my_preferences(state, caller);
    let project = state.project.as_ref();
    let spacing = |value: Option<String>| value.filter(|v| is_offered_spacing(v));
    let format = |value: Option<String>| value.filter(|v| is_offered_format(v));
    (
        cascade(
            None,
            spacing(mine.level2_spacing),
            spacing(project.and_then(|p| p.default_spacing())),
            DEFAULT_LEVEL2_SPACING.to_string(),
        ),
        cascade(
            None,
            format(mine.level2_format),
            format(project.and_then(|p| p.default_format())),
            DEFAULT_LEVEL2_FORMAT.to_string(),
        ),
    )
}

/// The theme a page should be rendered in, or `""` to follow the device
/// (#141).
///
/// No project layer: a project cannot reasonably have an opinion about
/// whether *you* want a dark screen, and the built-in answer is not a
/// colour but "ask the browser", which `prefers-color-scheme` already
/// does.
///
/// A site has its own per-account settings (#214), and its theme is
/// genuinely site-wide: it is read here rather than from the project, so
/// the same choice follows the person into every project. `ridal gui` has
/// no site, so its site settings are kept in the project's own preferences,
/// which is where this reads them.
pub fn resolve_theme(state: &AppState, caller: &Caller) -> String {
    if let Some(site) = state.site.as_ref() {
        return match caller.user.as_ref() {
            Some(user) => crate::project::preferences::read_lenient(&site.store, user)
                .theme
                .filter(|theme| is_offered_theme(theme))
                .unwrap_or_default(),
            None => String::new(),
        };
    }
    my_preferences(state, caller)
        .theme
        .filter(|theme| is_offered_theme(theme))
        .unwrap_or_default()
}

/// Whether the viewer should open with the interpretations drawn (#143).
fn resolve_show_picks(state: &AppState, caller: &Caller) -> bool {
    my_preferences(state, caller).show_picks.unwrap_or(true)
}

/// Whether the catalog should open with each group's radargrams listed
/// (#314), rather than folded away.
fn resolve_show_group_radargrams(state: &AppState, caller: &Caller) -> bool {
    cascade(
        None,
        my_preferences(state, caller).show_group_radargrams,
        state
            .project
            .as_ref()
            .and_then(|p| p.default_show_group_radargrams()),
        true,
    )
}

/// Which groups' tracks the catalog should open with on its map.
fn resolve_show_group_maps(state: &AppState, caller: &Caller) -> GroupMaps {
    cascade(
        None,
        my_preferences(state, caller).show_group_maps,
        state
            .project
            .as_ref()
            .and_then(|p| p.default_show_group_maps()),
        GroupMaps::Shown,
    )
}

/// Whether the handles of a line being edited carry their tooltips
/// (#363). No project layer, like `show_picks`.
fn resolve_show_vertex_tooltips(state: &AppState, caller: &Caller) -> bool {
    my_preferences(state, caller)
        .show_vertex_tooltips
        .unwrap_or(true)
}

/// Whether the viewer should open on the whole radargram (#315).
///
/// No project layer: opening zoomed in is what bounds the render load when
/// many people open radargrams at once, so zooming out is left to each
/// person who knows what it costs.
fn resolve_open_zoomed_out(state: &AppState, caller: &Caller) -> bool {
    my_preferences(state, caller)
        .open_zoomed_out
        .unwrap_or(false)
}

/// The basemaps this catalog offers, in the order the layer control lists
/// them (#177).
///
/// A catalog that is not a project offers the built-in alone: there is no
/// file to define others in, and a map with no tiles would be a poor way to
/// learn that.
pub fn basemap_options(state: &AppState) -> Vec<crate::project::basemaps::Basemap> {
    match state.project.as_ref() {
        Some(project) => {
            let map = project.map_section();
            crate::project::basemaps::offered(&project.basemaps(), map.offers_built_in())
        }
        None => vec![crate::project::basemaps::built_in()],
    }
}

/// The vector overlays this catalog offers, in the order the layer control
/// lists them (#177).
///
/// Empty for a catalog that is not a project: overlays are defined in
/// `ridal.toml`, and there is nowhere else to put them.
pub fn overlay_options(state: &AppState) -> Vec<crate::project::overlays::Overlay> {
    match state.project.as_ref() {
        Some(project) => crate::project::overlays::usable(&project.overlays()),
        None => Vec::new(),
    }
}

/// Whether `id` names a basemap this catalog actually offers.
pub fn offers_basemap(state: &AppState, id: &str) -> bool {
    basemap_options(state).iter().any(|map| map.id == id)
}

/// The basemap a page should open on.
///
/// An id that is no longer offered -- a basemap removed after someone chose
/// it -- is skipped rather than honoured, at every layer, so one stale value
/// cannot shadow a good one below it or leave a map drawing nothing. The
/// same rule [`resolve_x_scale`] follows, and for the same reason.
///
/// There is deliberately no `?basemap=` request layer yet: unlike the
/// profile, it would have to ride through every link the menu writes to mean
/// anything, which is a change of its own.
fn resolve_basemap(state: &AppState, caller: &Caller) -> String {
    let offered = basemap_options(state);
    let known = |id: Option<String>| id.filter(|id| offered.iter().any(|map| &map.id == id));
    cascade(
        None,
        known(my_preferences(state, caller).basemap),
        known(
            state
                .project
                .as_ref()
                .and_then(|p| p.map_section().default_basemap),
        ),
        // `basemap_options` never answers empty, so this is a fallback the
        // type system wants rather than a state that happens.
        offered
            .first()
            .map(|map| map.id.clone())
            .unwrap_or_else(|| crate::project::basemaps::BUILT_IN_ID.to_string()),
    )
}

/// What every page with a map needs, as template variables.
///
/// Delivered as `data-` attributes on the body rather than as an inline
/// script (see `base.html.jinja`): minijinja escapes an attribute value, so
/// a basemap named `</script>` is inert there and would not be inside a
/// script block.
/// [`caller_context`] and [`map_context`] as one value.
///
/// `minijinja::context!` accepts keys plus a *single* trailing merge, so a
/// page that wants both needs them merged before it can spread them.
fn map_page_context(state: &AppState, caller: &Caller) -> minijinja::Value {
    minijinja::context! {
        ..caller_context(state, caller),
        ..map_context(state, caller),
    }
}

fn map_context(state: &AppState, caller: &Caller) -> minijinja::Value {
    let options: Vec<serde_json::Value> = basemap_options(state)
        .iter()
        .map(|map| map.to_browser_json())
        .collect();
    let overlays: Vec<serde_json::Value> = overlay_options(state)
        .iter()
        .map(|overlay| overlay.to_browser_json())
        .collect();
    minijinja::context! {
        basemaps_json => serde_json::Value::Array(options).to_string(),
        active_basemap => resolve_basemap(state, caller),
        // Always present, even when empty: `app.js` reads one attribute
        // rather than branching on whether the page carries overlays.
        overlays_json => serde_json::Value::Array(overlays).to_string(),
    }
}

fn to_summary(state: &AppState, entry: &super::catalog::CatalogEntry) -> DatasetSummary {
    summarize(state, entry, None)
}

/// Count the picked lines stored for `radargram`, and who picked them.
///
/// Returns `None` if the count cannot be established, so a card falls back
/// to saying nothing rather than claiming zero. A malformed document on
/// disk is a reason not to answer, not a reason to report "no picks".
fn count_picks(project: &crate::project::Project, radargram: &RadargramId) -> Option<PickCounts> {
    let store = project.documents();
    let users = crate::project::interpretations::list_users(store, radargram).ok()?;
    let mut counts = PickCounts {
        lines: 0,
        contributors: 0,
    };
    for user in users {
        let user_id = crate::identity::UserId::new(user).ok()?;
        let stored = crate::project::interpretations::read(store, radargram, &user_id).ok()?;
        if let Some(stored) = stored {
            let lines = stored
                .document
                .features
                .iter()
                .filter(|f| matches!(f.geometry, gprinterp::Geometry::LineString(_)))
                .count();
            counts.lines += lines;
            if lines > 0 {
                counts.contributors += 1;
            }
        }
    }
    Some(counts)
}

fn summarize(
    state: &AppState,
    entry: &super::catalog::CatalogEntry,
    picks: Option<PickCounts>,
) -> DatasetSummary {
    DatasetSummary {
        line_count: picks.map(|p| p.lines),
        contributor_count: picks.map(|p| p.contributors),
        in_project: state.is_writable(entry),
        radargram_id: entry.radargram_id.to_string(),
        effective_label: entry.effective_label(),
        display_name: entry.display_name.as_ref().map(|d| d.to_string()),
        group_name: entry.group_name.as_ref().map(|g| g.to_string()),
        group_id: entry.group_id.as_ref().map(|g| g.to_string()),
        relative_path: entry.relative_path.clone(),
        processing_datetime: entry.processing_datetime.clone(),
        processing_datetime_display: format_datetime_for_display(&entry.processing_datetime),
        revision_id: entry.revision_id.to_string(),
        shape: entry.shape,
        track_length_m: entry.track_length_m,
        start_datetime: entry.start_datetime.clone(),
        antenna_mhz: entry.antenna_mhz,
        unlisted: entry.unlisted,
    }
}

/// Which catalog entries a caller sees in a listing.
///
/// Unlisted is **curation, not access control**. It removes a radargram
/// from listings for `picker` and below; `operator` and above still see it,
/// collapsed, because they are the people who can change it. Nothing stops
/// anyone who knows the id from opening `/view/<id>` or the API, and that
/// is deliberate: making it enforced would be per-radargram permissions,
/// which #131 put out of scope, and a half-enforced version would promise
/// a boundary it does not keep.
fn listable<'a>(
    entries: impl Iterator<Item = &'a super::catalog::CatalogEntry>,
    caller: &Caller,
) -> Vec<&'a super::catalog::CatalogEntry> {
    let curates = caller.may(crate::project::roles::Role::Operator);
    entries.filter(|e| curates || !e.unlisted).collect()
}

/// The warnings this caller may read, given what they may see.
///
/// A warning quotes ids and paths -- "duplicate radargram ID 'x': here and
/// here" -- so showing one about a radargram the listing just dropped would
/// put it straight back. Same leak as drawing its track on the group map,
/// one paragraph further down the page.
///
/// Dropped rather than redacted: a warning with a hole in it tells an
/// operator nothing they can act on and tells a picker that something is
/// being kept from them, which is worse than silence for a message they
/// could not have acted on anyway.
fn readable_warnings(
    catalog: &super::catalog::Catalog,
    visible: &[&super::catalog::CatalogEntry],
    caller: &Caller,
) -> Vec<String> {
    let curates = caller.may(crate::project::roles::Role::Operator);
    catalog
        .warnings
        .iter()
        .filter(|warning| curates || !warning.operator_only)
        .filter(|warning| warning.is_visible_to(visible.iter().map(|e| &e.radargram_id)))
        .map(|warning| warning.message.clone())
        .collect()
}

/// Every radargram being served, with its group and summary metadata.
#[utoipa::path(
    get,
    path = "/api/v1/datasets",
    tag = "Radargrams",
    responses(
        (status = 200, description = "The radargrams.", body = DatasetList),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
pub async fn list_datasets(
    State(state): State<Arc<AppState>>,
    caller: Caller,
) -> impl IntoResponse {
    // Counted here too, so `line_count` means the same thing in the API as
    // it does on a card rather than being null for a project.
    let catalog = state.catalog();
    let visible = listable(catalog.entries.iter(), &caller);
    let entries: Vec<DatasetSummary> = visible
        .iter()
        .copied()
        .map(|entry| {
            summarize(
                &state,
                entry,
                state
                    .project
                    .as_ref()
                    .and_then(|project| count_picks(project, &entry.radargram_id)),
            )
        })
        .collect();
    let warnings = readable_warnings(&catalog, &visible, &caller);
    Json(DatasetList { entries, warnings })
}

/// `GET /api/v1/datasets`.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct DatasetList {
    /// The radargrams the caller may see, in catalog order.
    entries: Vec<DatasetSummary>,
    /// Problems found while cataloguing, such as a file that could not be
    /// read, limited to those about radargrams the caller may see.
    warnings: Vec<String>,
}

/// The entry for `radargram_id` in a catalog snapshot the caller is holding.
///
/// Takes the snapshot rather than the state so the borrow is tied to it:
/// the returned reference stays valid for as long as the caller keeps the
/// snapshot, and a catalog swap landing meanwhile cannot pull it away
/// mid-request.
pub(super) fn lookup_dataset<'a>(
    catalog: &'a super::catalog::Catalog,
    radargram_id: &str,
) -> Result<&'a super::catalog::CatalogEntry, ApiError> {
    validate_radargram_id(radargram_id)
        .map_err(|e| ApiError::bad_request("invalid_radargram_id", e))?;
    catalog.find_entry(radargram_id).ok_or_else(|| {
        ApiError::not_found(
            "dataset_not_found",
            format!("No dataset with id '{radargram_id}'"),
        )
    })
}

/// The open render service for `radargram_id`, from the snapshot its
/// catalog entry came from, so the two describe one generation of the
/// catalog.
fn open_radargram(
    catalog: &super::app::CatalogSnapshot,
    radargram_id: &str,
) -> Result<Arc<super::app::OpenRadargram>, ApiError> {
    catalog.radargram(radargram_id).ok_or_else(|| {
        ApiError::internal(
            "dataset_unavailable",
            "Dataset is cataloged but its render service failed to initialize.",
        )
    })
}

/// Where `entry`'s file is on disk.
pub(super) fn entry_path(
    state: &AppState,
    entry: &super::catalog::CatalogEntry,
) -> Result<std::path::PathBuf, ApiError> {
    state
        .absolute_path(entry)
        .or_internal("path_resolve_failed")
}

/// One radargram's summary metadata.
#[utoipa::path(
    get,
    path = "/api/v1/datasets/{radargram_id}",
    tag = "Radargrams",
    responses(
        (status = 200, description = "The radargram.", body = DatasetSummary),
        (status = 404, description = "No such radargram.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
pub async fn dataset_detail(
    State(state): State<Arc<AppState>>,
    Path(radargram_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let catalog = state.catalog();
    let entry = lookup_dataset(&catalog, &radargram_id)?;
    Ok(Json(to_summary(&state, entry)))
}

pub(super) fn lookup_view(view: &str) -> Result<DatasetView, ApiError> {
    match view {
        "standard" => Ok(DatasetView::Standard),
        "topo" => Ok(DatasetView::Topographic),
        _ => Err(ApiError::bad_request(
            "unknown_dataset_view",
            format!("Unknown dataset view '{view}'. Supported: standard, topo."),
        )),
    }
}

/// The render profile called `name`: a built-in, one of the project's own,
/// or one of `caller`'s personal profiles (#183). A hidden built-in is found
/// too, since hiding only takes it out of the lists.
pub(super) fn lookup_profile(
    state: &AppState,
    caller: &Caller,
    name: &str,
) -> Result<RenderProfile, ApiError> {
    let found = if name.starts_with(crate::render::profile::PERSONAL_PROFILE_PREFIX) {
        super::render_profile_routes::lookup_personal(state, caller, name).map(|p| p.profile)
    } else {
        state.render_profiles().lookup(name).cloned()
    };
    found.ok_or_else(|| {
        ApiError::bad_request(
            "unknown_render_profile",
            format!("Unknown render profile '{name}'."),
        )
    })
}

/// The per-page overrides of the two viewing preferences.
///
/// Both are "this page only": they never touch what is stored, which is
/// what makes a link with a profile in it shareable without changing
/// anything for the person who opens it.
#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ProfileQuery {
    /// A render profile, by name. Defaults to the caller's, then the
    /// project's.
    pub(super) profile: Option<String>,
    /// Horizontal stretch for this page. Fell out of naming the cascade:
    /// with the chain in one function, the parameter the profile already
    /// had was one line rather than a fourth place to get the order wrong.
    #[serde(default)]
    xscale: Option<f64>,
}

/// What the catalog page may be asked for.
#[derive(Deserialize)]
pub struct IndexQuery {
    profile: Option<String>,
    /// The overview profile for this page: a shared profile's name, or
    /// `auto`.
    overview: Option<String>,
}

pub(super) fn image_response(bytes: Vec<u8>, profile: &RenderProfile) -> Response {
    (
        [(header::CONTENT_TYPE, profile.format.content_type())],
        bytes,
    )
        .into_response()
}

/// How long a request waits for a render permit before giving up with a
/// 503. Waiting is the right default -- a burst of index thumbnails is
/// normal traffic, not an overload -- but waiting *forever* just moves an
/// unbounded queue from the thread pool into the connection table.
const RENDER_PERMIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// `Retry-After` value on the `render_busy` 503, in seconds.
const RENDER_BUSY_RETRY_AFTER_SECS: u64 = 5;

/// How long an overview waits for a build permit (#301) before a 503.
///
/// Longer than [`RENDER_PERMIT_TIMEOUT`] on purpose. Builds are few at a
/// time by design, so a cold catalog queues: dozens of thumbnails at a
/// quarter of `--n-workers`, each a full read of a radargram. Index
/// thumbnails are plain `<img>` elements that do not retry, so a 503 is a
/// broken picture, and waiting is what the queue is for.
const OVERVIEW_BUILD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// How long an overview build or a figure export may run once it has its
/// radargram (#473), before it stops and answers `render_timed_out`.
///
/// Since #472 the slowest full-width topographic figure measured takes
/// about 10 s, so this leaves a wide margin for a busy or slower server,
/// while bounding what one render can hold: a permit and its radargram's
/// lock, which every chunk of that radargram waits for.
pub(super) const BANDED_RENDER_DEADLINE: std::time::Duration = std::time::Duration::from_secs(120);

/// The error for a render `interrupt` stopped, or `None` when it has not
/// fired and the render failed for some other reason.
pub(super) fn interrupted_error(
    interrupt: &crate::render::interrupt::Interrupt,
) -> Option<ApiError> {
    use crate::render::interrupt::Interruption;
    Some(match interrupt.interruption()? {
        Interruption::TimedOut => ApiError::service_unavailable(
            "render_timed_out",
            format!(
                "The image took longer than the {} s a render is allowed. A narrower \
                 extent or a smaller size renders faster.",
                interrupt.limit().map_or(0, |limit| limit.as_secs())
            ),
        ),
        // Nobody is waiting for this answer: the request has gone.
        Interruption::Cancelled => {
            ApiError::service_unavailable("render_cancelled", "The render was cancelled.")
        }
    })
}

/// An overview for `spec`: from cache if it is there, otherwise built under
/// an overview build permit as well as a render permit.
///
/// The cache is asked first, on its own, so that the common case -- an
/// overview already in memory or on disk -- waits behind neither permit;
/// a build permit is only taken for a real build (#301). The service
/// re-checks the cache once the permits are held, so concurrent requests
/// for one overview still build it once.
pub(super) async fn get_or_build_overview(
    state: Arc<AppState>,
    radargram: Arc<super::app::OpenRadargram>,
    label: String,
    spec: OverviewSpec,
    view: DatasetView,
    profile: crate::render::profile::RenderProfile,
    range: crate::render::topo::ElevationRange,
) -> Result<Vec<u8>, ApiError> {
    let readers = state.render_config().open_readers;
    let lookup = Arc::clone(&radargram);
    let lookup_profile = profile.clone();
    let cached = tokio::task::spawn_blocking(move || {
        with_locked_service(&readers, &lookup, |service| {
            Ok(service.cached_overview(&spec, view, &lookup_profile, range))
        })
    })
    .await
    .map_err(|e| ApiError::internal("render_task_failed", format!("Render task failed: {e}")))??;
    if let Some(bytes) = cached {
        return Ok(bytes);
    }

    let build = tokio::time::timeout(
        OVERVIEW_BUILD_TIMEOUT,
        state.render_config().overview_builds.acquire_owned(),
    )
    .await
    .map_err(|_| {
        ApiError::service_unavailable(
            "render_busy",
            "The server is building as many overviews as it allows at once. \
             Retry shortly, or start it with a higher --n-workers.",
        )
        .with_header(
            header::RETRY_AFTER,
            RENDER_BUSY_RETRY_AFTER_SECS.to_string(),
        )
    })?
    .map_err(|_| ApiError::internal("render_permits_closed", "Render permits were closed"))?;

    with_render_service(
        state,
        radargram,
        super::activity::RenderKind::Overview,
        label,
        move |service| {
            // Moved in so it is held for the build itself: a client that
            // disconnects mid-build drops the request, not the blocking task,
            // and the permit must outlive the request to keep counting it.
            let _build = build;
            // A deadline but no cancel on disconnect: an overview finished
            // after its request has gone still goes into the cache for the
            // next one, and a card grid's thumbnails are abandoned often.
            let interrupt =
                crate::render::interrupt::Interrupt::never().with_deadline(BANDED_RENDER_DEADLINE);
            service
                .get_or_render_overview(&spec, view, &profile, range, &interrupt)
                .map_err(|e| {
                    interrupted_error(&interrupt)
                        .unwrap_or_else(|| ApiError::internal("render_failed", e))
                })
        },
    )
    .await
}

/// Take one of `AppState::render_permits` for CPU-heavy work, in async
/// context before anything is spawned.
///
/// Shared by rendering and by merged level 2 exports (#136): both are
/// CPU-bound work that must leave the async executor, and both are bounded by
/// `--n-workers` so a burst cannot start hundreds of them. Acquiring here
/// rather than inside the blocking task is what makes a client disconnect
/// matter -- a request that goes away while queued drops this future and never
/// starts the work.
pub(crate) async fn acquire_render_permit(
    state: &AppState,
) -> Result<tokio::sync::OwnedSemaphorePermit, ApiError> {
    // Counted for the heartbeat (#282) by a guard, so a request that times
    // out or goes away while waiting stops counting either way.
    let _waiting = super::telemetry::Waiting::on(state.render_permit_waiters());
    tokio::time::timeout(
        RENDER_PERMIT_TIMEOUT,
        state.render_permits.clone().acquire_owned(),
    )
    .await
    .map_err(|_| {
        // A 503 without Retry-After leaves a client guessing. The hint is
        // deliberately short relative to the timeout that produced it: by
        // the time this fires, a permit is likely to free up sooner than
        // the full wait the caller just endured.
        ApiError::service_unavailable(
            "render_busy",
            "The server is at its concurrency limit for CPU-heavy work. Retry \
             shortly, or start it with a higher --n-workers.",
        )
        .with_header(
            header::RETRY_AFTER,
            RENDER_BUSY_RETRY_AFTER_SECS.to_string(),
        )
    })?
    .map_err(|_| ApiError::internal("render_permits_closed", "Render permits were closed"))
}

/// Run one piece of work against a radargram's [`RenderService`] on a
/// blocking thread, under a permit from `AppState::render_permits`.
///
/// Named for the renders that make up almost all of its use, but not every
/// caller draws a picture: `dataset_trace` reads one amplitude column
/// through the same service (#181). The reason it belongs here is the
/// service's single `SourceReader`, and `netcdf-c` is not thread-safe --
/// going around the permit and the `Mutex` to open a second handle would
/// reintroduce exactly the contention the read side is serialized to
/// avoid.
///
/// Two things the permit buys, in order of importance:
///
/// 1. **Rendering leaves the async executor.** It is CPU-bound work that
///    previously ran directly on a tokio worker while holding the
///    radargram's `Mutex`, so enough concurrent image requests could
///    starve every other route -- including the HTML pages.
/// 2. **Concurrency is bounded** by `--n-workers` rather than by tokio's
///    512-thread blocking pool default.
///
/// The permit is acquired *here*, in async context, before anything is
/// spawned. That is what makes client disconnects matter: a client that
/// goes away while queued drops this future and never starts a render.
/// A render already in flight cannot be cancelled -- `spawn_blocking`
/// tasks are not cancellable -- but it finishes into the cache, so the
/// work is not thrown away.
/// `radargram` is the [`OpenRadargram`] the handler already took from its
/// own catalog snapshot, not one looked up again here: a rediscovery
/// landing mid-request must not let a render run against a different
/// generation's service than the one whose shape built its grid. See
/// [`resolve_view_height`].
///
/// `kind` and `label` (the radargram's id) list it among the server's
/// running renders while it holds its permit (#473).
async fn with_render_service<R, F>(
    state: Arc<AppState>,
    radargram: Arc<super::app::OpenRadargram>,
    kind: super::activity::RenderKind,
    label: String,
    render: F,
) -> Result<R, ApiError>
where
    F: FnOnce(&mut crate::server::render_service::RenderService) -> Result<R, ApiError>
        + Send
        + 'static,
    R: Send + 'static,
{
    let permit = acquire_render_permit(&state).await?;
    let activity = state
        .render_config()
        .activity
        .start(kind, &state.key, label);

    tokio::task::spawn_blocking(move || {
        // Held until the render finishes, then released for the next
        // waiter.
        let _permit = permit;
        let render = move |service: &mut crate::server::render_service::RenderService| {
            activity.rendering();
            render(service)
        };
        // `render` builds its own `ApiError` (a 404 for a well-formed but
        // out-of-grid chunk, a 400 naming why the corrected view is
        // unavailable, a 500 for anything else) rather than this function
        // collapsing every failure to one status -- resolving the
        // corrected view's raster height happens inside this closure too,
        // under the same lock, since it needs the render service's
        // memoized geometry.
        with_locked_service(&state.render_config().open_readers, &radargram, render)
    })
    .await
    .map_err(|e| ApiError::internal("render_task_failed", format!("Render task failed: {e}")))?
}

/// Run `f` on `radargram`'s render service under its lock, then tell the
/// server's reader pool it was used (#306) -- after the lock is released,
/// since the pool may close other services' readers and must never hold
/// one lock while waiting on another.
///
/// Every route that locks a service goes through here, so any of them that
/// opens the file is counted against the cap and none leaves a handle open
/// that the pool does not know about.
pub(super) fn with_locked_service<R>(
    readers: &crate::server::render_service::ReaderPool,
    radargram: &super::app::OpenRadargram,
    f: impl FnOnce(&mut crate::server::render_service::RenderService) -> Result<R, ApiError>,
) -> Result<R, ApiError> {
    let result = {
        let mut service = radargram.service.lock().map_err(|_| {
            ApiError::internal(
                "render_service_poisoned",
                "Render service lock was poisoned",
            )
        })?;
        f(&mut service)
    };
    readers.touch(&radargram.service);
    result
}

/// Turn a topographic-view refusal into an API error, keeping the two
/// causes apart in the `code` (#168).
///
/// The frontend treats them very differently: a file that never carried
/// the axes is a permanent limitation of that radargram and is reported
/// quietly (a disabled checkbox explaining itself on hover), while a
/// configured elevation window that excludes its own data is somebody's
/// edit, is fixable, and gets a visible warning naming the reason. One
/// shared code for both is what made a bad window look like an
/// unsupported file.
fn topo_unavailable_error(e: crate::render::topo::TopoUnavailable) -> ApiError {
    use crate::render::topo::TopoUnavailableCause;
    let code = match e.cause {
        TopoUnavailableCause::File => "topo_unavailable",
        TopoUnavailableCause::Window => "topo_window_invalid",
    };
    ApiError::bad_request(code, e.message)
}

/// The raster height `dataset_view` covers for this radargram: the source
/// shape for [`DatasetView::Standard`], or the topographically corrected
/// raster's (taller, sheared) sample count for
/// [`DatasetView::Topographic`] (#168), which routing has to know *before*
/// building a [`ViewerRaster`]/[`ChunkGrid`]/[`OverviewSpec`] -- a
/// corrected-view chunk below `source_height / CHUNK_SIZE` rows is
/// perfectly valid in the taller raster, and would 404 forever if this
/// were built from the source shape the way every route did before this
/// view existed.
///
/// Takes the [`OpenRadargram`] its caller already holds rather than
/// looking one up again. The handler resolved `entry`, `shape` and the
/// elevation range from one catalog snapshot, and a rediscovery landing
/// between that and this would answer with a *different* generation's
/// height -- a grid built from one file's shape and another's shear. This
/// is the rule `AppState::catalog`'s own documentation states ("asking
/// twice in one handler is how two halves of a page come to disagree"),
/// and resolving the height was a second ask.
///
/// Deliberately not gated by `state.render_permits`: resolving the
/// geometry is bounded, cheap, and memoized after the first call per
/// elevation range -- it renders nothing -- so gating it behind the same
/// semaphore a render acquires would make a burst of chunk requests for an
/// already-resolved corrected view compete for render slots over work
/// that produces no image. `Standard` needs no lock at all.
pub(super) async fn resolve_view_height(
    readers: crate::server::render_service::ReaderPool,
    radargram: Arc<super::app::OpenRadargram>,
    dataset_view: DatasetView,
    source_height: usize,
    elevation_range: crate::render::topo::ElevationRange,
) -> Result<usize, ApiError> {
    if dataset_view == DatasetView::Standard {
        return Ok(source_height);
    }
    tokio::task::spawn_blocking(move || {
        // Named as unavailability, not a server fault: an absent or
        // malformed axis is an ordinary, expected outcome for a file that
        // predates the `elevation`/`depth` axes this view needs, and the
        // frontend surfaces the reason directly (the checkbox's disabled
        // `title`, or this route's own error envelope for `ridal render
        // --topo`'s HTTP-facing sibling).
        with_locked_service(&readers, &radargram, |service| {
            service
                .topo_raster_height(elevation_range)
                .map_err(topo_unavailable_error)
        })
    })
    .await
    .map_err(|e| ApiError::internal("render_task_failed", format!("Render task failed: {e}")))?
}

/// A low-resolution image of the whole radargram.
#[utoipa::path(
    get,
    path = "/api/v1/datasets/{radargram_id}/views/{view}/overview",
    tag = "Images",
    params(ProfileQuery),
    responses(
        (status = 200, description = "The image, in the profile's format.", content(("image/png"), ("image/jpeg"))),
        (status = 404, description = "No such radargram.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
pub async fn overview_image(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path((radargram_id, view)): Path<(String, String)>,
    Query(query): Query<ProfileQuery>,
) -> Result<Response, ApiError> {
    let catalog = state.catalog();
    let entry = lookup_dataset(&catalog, &radargram_id)?;
    let dataset_view = lookup_view(&view)?;
    let profile = overview_profile(
        &state,
        &caller,
        query
            .profile
            .as_deref()
            .unwrap_or(super::render_profile_routes::FALLBACK_PROFILE),
    )?;

    // From the same snapshot the entry came out of, so the service and the
    // entry describe one generation of the catalog.
    let radargram = open_radargram(&catalog, entry.radargram_id.as_str())?;

    let (source_height, width) = radargram.shape;
    let elevation_range = entry.elevation_range();
    let height = resolve_view_height(
        state.render_config().open_readers,
        Arc::clone(&radargram),
        dataset_view,
        source_height,
        elevation_range,
    )
    .await?;
    let spec = OverviewSpec::new(width, height, 512);

    let bytes = get_or_build_overview(
        state.clone(),
        radargram,
        entry.radargram_id.to_string(),
        spec,
        dataset_view,
        profile.clone(),
        elevation_range,
    )
    .await?;
    Ok(image_response(bytes, &profile))
}

/// The profile an overview asked for as `name` is drawn with.
///
/// A personal profile draws none of its own (#183), and stands for the
/// shared one that goes with it ([`ProfileSet::overview_of`]). Any other
/// name is drawn as asked: that the catalog shows `light` for `default` is
/// the page's choice, made in [`resolve_overview_profile`].
///
/// [`ProfileSet::overview_of`]: super::render_profile_routes::ProfileSet::overview_of
fn overview_profile(
    state: &AppState,
    caller: &Caller,
    name: &str,
) -> Result<RenderProfile, ApiError> {
    if !name.starts_with(crate::render::profile::PERSONAL_PROFILE_PREFIX) {
        return lookup_profile(state, caller, name);
    }
    let personal =
        super::render_profile_routes::lookup_personal(state, caller, name).ok_or_else(|| {
            ApiError::bad_request(
                "unknown_render_profile",
                format!("Unknown render profile '{name}'."),
            )
        })?;
    let shared = state.render_profiles().with_personal(vec![personal]);
    let drawn = shared.overview_of(name, &super::render_profile_routes::project_default(state));
    shared
        .lookup(&drawn)
        .cloned()
        .ok_or_else(|| ApiError::internal("no_render_profile", "The built-in profiles are gone."))
}

/// One tile of the radargram at full resolution, as the viewer requests them.
#[utoipa::path(
    get,
    path = "/api/v1/datasets/{radargram_id}/views/{view}/chunks/{profile}/{x}/{y}",
    tag = "Images",
    params(("profile" = String, Path, description = "A render profile, by name.")),
    responses(
        (status = 200, description = "The tile, in the profile's format.", content(("image/png"), ("image/jpeg"))),
        (status = 400, description = "A coordinate that is not a number.", body = ErrorBody),
        (status = 404, description = "No such radargram, or a tile outside it.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
pub async fn chunk_image(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path((radargram_id, view, profile_name, x_raw, y_raw)): Path<(
        String,
        String,
        String,
        String,
        String,
    )>,
) -> Result<Response, ApiError> {
    let catalog = state.catalog();
    let entry = lookup_dataset(&catalog, &radargram_id)?;
    let dataset_view = lookup_view(&view)?;
    let profile = lookup_profile(&state, &caller, &profile_name)?;

    // Structurally invalid coordinates (not a non-negative integer) are a
    // 400, distinct from a well-formed but out-of-grid request (404) --
    // #118's explicit distinction.
    let x: usize = x_raw.parse().map_err(|_| {
        ApiError::bad_request("invalid_chunk_coordinate", format!("Invalid x: '{x_raw}'"))
    })?;
    let y: usize = y_raw.parse().map_err(|_| {
        ApiError::bad_request("invalid_chunk_coordinate", format!("Invalid y: '{y_raw}'"))
    })?;

    // From the same snapshot the entry came out of, so the service and the
    // entry describe one generation of the catalog.
    let radargram = open_radargram(&catalog, entry.radargram_id.as_str())?;

    let (source_height, width) = radargram.shape;
    let elevation_range = entry.elevation_range();
    let height = resolve_view_height(
        state.render_config().open_readers,
        Arc::clone(&radargram),
        dataset_view,
        source_height,
        elevation_range,
    )
    .await?;
    let raster = ViewerRaster::new(width, height);
    let grid = ChunkGrid::new(raster);
    let chunk = grid.chunk(x, y).ok_or_else(|| {
        ApiError::not_found(
            "image_chunk_not_found",
            "The requested image chunk is outside the radargram bounds.",
        )
    })?;
    let render_profile = profile.clone();

    let bytes = with_render_service(
        state.clone(),
        radargram,
        super::activity::RenderKind::Chunk,
        entry.radargram_id.to_string(),
        move |service| {
            service
                .get_or_render_chunk(&chunk, dataset_view, &render_profile, elevation_range)
                .or_internal("render_failed")
        },
    )
    .await?;
    Ok(image_response(bytes, &profile))
}

/// An overview profile the catalog offers.
#[derive(serde::Serialize)]
struct OverviewProfileOption {
    name: String,
    /// Made for the viewer and too faint to read as an overview, so another
    /// is drawn for it unless it is chosen here.
    faint: bool,
}

/// One group's heading and members for the index page. `id` is also the
/// `data-group` value the group map's JS fetches
/// `/api/v1/groups/{id}/tracks` with, so it must stay the stable
/// [`crate::identity::GroupId`] -- never the free-form, possibly-changing
/// display name, which is `label` instead (#121 planning round: mirror the
/// radargram id/display-name split one level up).
#[derive(serde::Serialize)]
struct GroupSummary {
    id: String,
    label: String,
    entries: Vec<DatasetSummary>,
    /// Members this caller can see but that are unlisted, partitioned here
    /// rather than in the template so the grid and the disclosure cannot
    /// disagree about which is which. Always empty below `operator`, since
    /// the filter has already dropped them.
    unlisted_entries: Vec<DatasetSummary>,
    /// Whether the group's map is shown when the page opens. Per group
    /// because [`GroupMaps::Listed`] answers differently for a group whose
    /// radargrams are all unlisted (#447).
    show_map: bool,
    /// The listed members' tracks together, in metres. `None` when none of
    /// them has a track.
    length_m: Option<f64>,
}

/// The listed members' track lengths, summed.
fn listed_length(members: &[&super::catalog::CatalogEntry]) -> Option<f64> {
    members
        .iter()
        .filter(|e| !e.unlisted)
        .filter_map(|e| e.track_length_m)
        .reduce(|a, b| a + b)
}

/// The settings page.
///
/// Three sections, each gated on a different thing: everyone's own
/// preferences, the project defaults an operator sets, and the access
/// controls only an admin sees. Renders for a non-project catalog too,
/// explaining why there is nothing to configure.
pub async fn settings_page(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Query(query): Query<ProfileQuery>,
) -> Result<impl IntoResponse, PageError> {
    let active_profile = resolve_profile(&state, &caller, query.profile);
    lookup_profile(&state, &caller, &active_profile).map_err(PageError)?;

    let env = templates::environment();
    let tmpl = env
        .get_template("settings.html.jinja")
        .expect("settings template is always registered");
    let html = tmpl
        .render(minijinja::context! {
            project => state.project.is_some(),
            can_edit_project => caller.may(crate::project::roles::Role::Operator),
            can_edit_access => caller.may(crate::project::roles::Role::Admin),
            signed_in => caller.is_authenticated(),
            active_profile => active_profile,
            project_root => state
                .project
                .as_ref()
                .map(|p| p.root().display().to_string()),
            ..caller_context(&state, &caller),
        })
        .map_err(|e| PageError(ApiError::internal("template_error", e.to_string())))?;
    Ok(Html(html))
}

/// The identity every page's header shows, as template variables.
///
/// One function so the sign-in control in `base.html.jinja` reads the same
/// values everywhere rather than each page assembling its own near-miss.
///
/// Takes the state as well as the caller because the theme lives here too
/// (#141): it belongs to the shared layout rather than to any one page, and
/// reading it needs the preferences document.
fn caller_context(state: &AppState, caller: &Caller) -> minijinja::Value {
    // Where this page's project-scoped URLs live (#214): `/p/{key}` for its
    // pages and `/api/v1/projects/{key}` for its API, `default` under
    // `ridal gui`. Delivered through the render context rather than the
    // globals because it varies per project, and `base.html.jinja` reads one
    // set of values either way.
    let api_base = format!("/api/v1/projects/{}", state.key);
    let page_base = format!("/p/{}", state.key);
    minijinja::context! {
        api_base => api_base,
        site_api_base => "/api/v1",
        page_base => page_base,
        // Whether this project is hosted by a site rather than by `ridal
        // gui` (#214). Only a site has accounts, so only a site's project
        // has members, an access policy and a site to go back to.
        site_managed => state.site.is_some(),
        // Every page this renders is a project's, which is what the menu
        // branches on; the site's own pages leave it unset.
        in_project => true,
        // What the menu bar calls the project: its name, or its key on a
        // site. A lone unnamed project has neither worth showing.
        project_title => state
            .project
            .as_ref()
            .and_then(|p| p.config().project.name.clone())
            .or_else(|| state.site.is_some().then(|| state.key.to_string())),
        // The site's own settings page, which sits at the root rather than
        // under a project key. A template cannot build it from `page_base`
        // without hard-coding `/settings`, which the anti-hardcoding test
        // (rightly) forbids on project pages.
        site_settings_href => "/settings",
        server_admin => caller.server_admin,
        // Empty means "follow the device", which is the absence of an
        // override rather than a third theme -- see `resolve_theme`.
        active_theme => resolve_theme(state, caller),
        current_user => caller.user.as_ref().map(|u| u.as_str()),
        current_role => caller.role.as_str(),
        // Who starts batches, and so who is told when one has finished.
        may_process => caller.may(crate::project::roles::Role::Operator),
        // Whether to offer a sign-in link at all. A project with no
        // accounts has nothing to sign in to, and a link to a login page
        // that cannot succeed is worse than no link.
        authentication_configured => caller.authentication_configured,
        // Why a control is inert, when the reason is the server rather than
        // the person. "This server is read-only" and "you are a viewer" are
        // both true under `--read-only`, but only the first tells someone
        // what to do about it.
        read_only_server => matches!(caller.cap, Some(super::auth::RoleCap::ReadOnlyServer)),
        // What this caller may take away, as the three questions the
        // download menus actually ask. A control the caller cannot use is
        // removed rather than left to fail on click: a menu entry is a
        // promise, and one that answers with an error dialog is a worse
        // way to learn about a permission than never having been offered
        // it. This is the opposite of the rule the picking toolbar
        // follows, and deliberately so -- picking is the point of the
        // page, so its absence needs explaining, while a download someone
        // was never granted is not a feature they are missing.
        can_download_picks => caller.may_download(crate::project::roles::DownloadScope::Picks),
        can_download_derived =>
            caller.may_download(crate::project::roles::DownloadScope::Derived),
        can_download_all => caller.may_download(crate::project::roles::DownloadScope::All),
        // Admins may release a cross-user result and may download every
        // contributor's picks in one file; both are the same authority.
        can_administer => caller.may(crate::project::roles::Role::Admin),
        // Processing on the server (#382) is an operator's.
        can_operate => caller.may(crate::project::roles::Role::Operator),
    }
}

/// The layer management page.
///
/// A page of its own rather than a panel in the viewer: the vocabulary is
/// project-scoped, editing it is a deliberate act rather than something done
/// mid-pick, and a delete needs room to say what it would affect.
///
/// Renders for a non-project catalog too, explaining why there is nothing to
/// edit -- a 404 here would be an odd answer to "show me the layers".
pub async fn layers_page(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Query(query): Query<ProfileQuery>,
) -> Result<impl IntoResponse, PageError> {
    // This page has nothing to render, but it carries the profile so the
    // menu's links out of it keep the viewing preference the user arrived
    // with. An unknown profile is rejected rather than passed on, so a bad
    // value cannot propagate silently through the menu.
    let active_profile = resolve_profile(&state, &caller, query.profile);
    lookup_profile(&state, &caller, &active_profile).map_err(PageError)?;

    // The page is built for exactly this: it renders the vocabulary and
    // explains why it cannot be changed, rather than hiding the controls,
    // following the same rule as the picking toolbar -- a missing control
    // reads as a missing feature.
    let writable = caller.may(crate::project::roles::Role::Operator);
    // What layers.js reads as `window.RIDAL_LAYERS`, in an attribute rather
    // than an inline script, as the viewer's config is (#517).
    let layers_config = serde_json::json!({
        "writable": writable,
        "currentUser": caller.user.as_ref().map(|u| u.as_str()),
    })
    .to_string();
    let env = templates::environment();
    let tmpl = env
        .get_template("layers.html.jinja")
        .expect("layers template is always registered");
    let html = tmpl
        .render(minijinja::context! {
            project => state.project.is_some(),
            writable => writable,
            layers_config => layers_config,
            can_pick => caller.may(crate::project::roles::Role::Picker),
            active_profile => active_profile,
            ..caller_context(&state, &caller),
        })
        .map_err(|e| PageError(ApiError::internal("template_error", e.to_string())))?;
    Ok(Html(html))
}

/// The processing page (#382): processing profiles, their radargrams and
/// whether each is up to date. Everything on it comes from the API, so the
/// page itself carries only who may change things.
pub async fn processing_page(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Query(query): Query<ProfileQuery>,
) -> Result<impl IntoResponse, PageError> {
    let active_profile = resolve_profile(&state, &caller, query.profile);
    lookup_profile(&state, &caller, &active_profile).map_err(PageError)?;
    let env = templates::environment();
    let tmpl = env
        .get_template("processing.html.jinja")
        .expect("processing template is always registered");
    // For the process dialog's images, as on the catalog and the viewer.
    let profiles = state
        .render_profiles_for(&caller)
        .offered_names(&active_profile);
    let html = tmpl
        .render(minijinja::context! {
            project => state.project.is_some(),
            writable => caller.may(crate::project::roles::Role::Operator),
            profiles => profiles,
            active_profile => active_profile,
            ..caller_context(&state, &caller),
        })
        .map_err(|e| PageError(ApiError::internal("template_error", e.to_string())))?;
    Ok(Html(html))
}

/// Interpolating a derived item between the radargrams, within an outline.
/// What there is to choose from comes from the API, as on the processing
/// page.
pub async fn interpolation_page(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Query(query): Query<ProfileQuery>,
) -> Result<impl IntoResponse, PageError> {
    let active_profile = resolve_profile(&state, &caller, query.profile);
    lookup_profile(&state, &caller, &active_profile).map_err(PageError)?;
    let env = templates::environment();
    let tmpl = env
        .get_template("interpolation.html.jinja")
        .expect("interpolation template is always registered");
    let html = tmpl
        .render(minijinja::context! {
            project => state.project.is_some(),
            // Adding and deleting outlines.
            writable => caller.may(crate::project::roles::Role::Operator),
            // Keeping maps, and changing those of one's own.
            can_save => caller.may(crate::project::roles::Role::Picker),
            // Whether every map they make is theirs to share, and not only
            // those of a released consensus.
            can_share_all => caller.may(crate::project::roles::Role::Admin)
                || !caller.authentication_configured
                || !super::derived_routes::may_see_cross_user(&caller),
            can_interpolate =>
                caller.may_download(crate::project::roles::DownloadScope::Results),
            active_profile => active_profile,
            ..map_page_context(&state, &caller),
        })
        .map_err(|e| PageError(ApiError::internal("template_error", e.to_string())))?;
    Ok(Html(html))
}

/// Adding raw data in bulk (#382 phase 7): many recordings planned into
/// radargrams, named, and created. Everything on it comes from the API, as
/// on the processing page.
pub async fn ingest_page(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Query(query): Query<ProfileQuery>,
) -> Result<impl IntoResponse, PageError> {
    let active_profile = resolve_profile(&state, &caller, query.profile);
    lookup_profile(&state, &caller, &active_profile).map_err(PageError)?;
    let env = templates::environment();
    let tmpl = env
        .get_template("ingest.html.jinja")
        .expect("ingest template is always registered");
    let html = tmpl
        .render(minijinja::context! {
            project => state.project.is_some(),
            writable => caller.may(crate::project::roles::Role::Operator),
            active_profile => active_profile,
            // The plan's map offers what every other map does (#177).
            ..map_page_context(&state, &caller),
        })
        .map_err(|e| PageError(ApiError::internal("template_error", e.to_string())))?;
    Ok(Html(html))
}

pub async fn index_page(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Query(query): Query<IndexQuery>,
) -> Result<impl IntoResponse, PageError> {
    let active_profile = resolve_profile(&state, &caller, query.profile);
    lookup_profile(&state, &caller, &active_profile).map_err(PageError)?;
    // Every viewer profile, personal ones too: it is what a radargram opens
    // with. Each with the overview it brings, which the page needs to follow
    // a change of it without asking the server.
    let profile_set = state.render_profiles_for(&caller);
    let project_default = super::render_profile_routes::project_default(&state);
    let profiles = profile_set.offered_names(&active_profile);
    let viewer_profiles = profile_groups(
        &profile_set,
        &profile_set.offered(&active_profile),
        &project_default,
    );
    let overview = resolve_overview_profile(&state, &caller, query.overview, &active_profile);
    let overview_profiles: Vec<OverviewProfileOption> = state
        .render_profiles()
        .offered_names(&overview.setting)
        .into_iter()
        .map(|name| OverviewProfileOption {
            faint: crate::render::profile::RenderProfile::overview_name(&name)
                .is_some_and(|own| own != name),
            name,
        })
        .collect();

    // Counted once per entry here and reused below, rather than per card:
    // the same radargram appears in both the flat list and its group, and
    // each count is a directory read plus a JSON parse.
    // One snapshot for the whole page: asking twice is how two halves of
    // it come to disagree after an edit lands between them.
    let catalog = state.catalog();
    let pick_counts: std::collections::HashMap<String, Option<PickCounts>> = match &state.project {
        Some(project) => catalog
            .entries
            .iter()
            .map(|e| {
                (
                    e.radargram_id.to_string(),
                    count_picks(project, &e.radargram_id),
                )
            })
            .collect(),
        None => std::collections::HashMap::new(),
    };
    let summarize_entry = |entry: &super::catalog::CatalogEntry| {
        summarize(
            &state,
            entry,
            pick_counts
                .get(entry.radargram_id.as_str())
                .copied()
                .flatten(),
        )
    };

    // One filter, applied before anything is grouped or counted, so a
    // heading cannot survive its only member being unlisted.
    let visible = listable(catalog.entries.iter(), &caller);
    let entries: Vec<DatasetSummary> = visible.iter().copied().map(&summarize_entry).collect();
    let warnings = readable_warnings(&catalog, &visible, &caller);
    let show_group_maps = resolve_show_group_maps(&state, &caller);

    // Every entry gets one map on the index page (#121): named groups,
    // and "Ungrouped" for entries with none, presented identically
    // rather than as a special case -- entries_in_group(NO_GROUP_ID)
    // already matches group_id.is_none() for exactly this reason.
    let mut group_ids: Vec<&str> = visible
        .iter()
        .filter_map(|e| e.group_id.as_ref().map(|g| g.as_str()))
        .collect();
    group_ids.sort_unstable();
    group_ids.dedup();
    let mut groups: Vec<GroupSummary> = group_ids
        .into_iter()
        .map(|id| {
            let members: Vec<_> = visible
                .iter()
                .copied()
                .filter(|e| e.group_id.as_ref().is_some_and(|g| g.as_str() == id))
                .collect();
            let label = catalog
                .group_names
                .iter()
                .find(|(gid, _)| gid.as_str() == id)
                .map(|(_, name)| name.to_string())
                .unwrap_or_else(|| id.to_string());
            GroupSummary {
                id: id.to_string(),
                label,
                show_map: show_group_maps.shows(members.iter().any(|e| !e.unlisted)),
                length_m: listed_length(&members),
                entries: members
                    .iter()
                    .copied()
                    .filter(|e| !e.unlisted)
                    .map(&summarize_entry)
                    .collect(),
                unlisted_entries: members
                    .iter()
                    .copied()
                    .filter(|e| e.unlisted)
                    .map(&summarize_entry)
                    .collect(),
            }
        })
        .collect();
    // By the heading people read, not by id: an id is fixed when the group
    // is created, so sorting on it leaves a renamed group where its old
    // name was. "Ungrouped" is pushed after, so it stays last.
    groups
        .sort_by(|a, b| super::catalog::group_display_order((&a.label, &a.id), (&b.label, &b.id)));
    let ungrouped: Vec<_> = visible
        .iter()
        .copied()
        .filter(|e| e.group_id.is_none())
        .collect();
    if !ungrouped.is_empty() {
        groups.push(GroupSummary {
            id: NO_GROUP_ID.to_string(),
            label: "Ungrouped".to_string(),
            show_map: show_group_maps.shows(ungrouped.iter().any(|e| !e.unlisted)),
            length_m: listed_length(&ungrouped),
            entries: ungrouped
                .iter()
                .copied()
                .filter(|e| !e.unlisted)
                .map(&summarize_entry)
                .collect(),
            unlisted_entries: ungrouped
                .iter()
                .copied()
                .filter(|e| e.unlisted)
                .map(&summarize_entry)
                .collect(),
        });
    }

    let export_defaults = resolve_export_defaults(&state, &caller);
    // The project's own description, rendered once here (#285). Raw HTML in
    // it is escaped by the renderer, which is what lets the template mark
    // the result safe. The long one wins; the short one is the fallback for
    // a project that set only one.
    let description_html = state
        .project
        .as_ref()
        .and_then(|project| project.description_long().or_else(|| project.description()))
        .filter(|text| !text.trim().is_empty())
        .map(|text| super::markdown::render(&text));
    let env = templates::environment();
    let tmpl = env
        .get_template("index.html.jinja")
        .expect("index template is always registered");
    let html = tmpl
        .render(minijinja::context! {
            entries => entries,
            warnings => warnings,
            groups => groups,
            description_html => description_html,
            profiles => profiles,
            active_profile => active_profile,
            viewer_profiles => viewer_profiles,
            overview_profiles => overview_profiles,
            overview_setting => overview.setting,
            overview_profile => overview.drawn,
            overview_auto => overview.auto,
            project => state.project.is_some(),
            // Whether to offer the Edit properties button at all. Nothing
            // below `operator` can save one, and a control that answers a
            // click with a refusal is a worse way to learn about a
            // permission than never having been offered it.
            can_edit_project => state.project.is_some()
                && caller.may(crate::project::roles::Role::Operator),
            spacings => spacing_options(),
            formats => format_options(),
            active_spacing => export_defaults.0,
            active_format => export_defaults.1,
            // The Edit properties dialog's horizontal scale (#411).
            x_scales => x_scale_options(),
            // Whether each group's cards are listed when the page opens
            // (#314). Each group's button changes it from there without
            // saving.
            show_group_radargrams => resolve_show_group_radargrams(&state, &caller),
            ..map_page_context(&state, &caller),
        })
        .map_err(|e| PageError(ApiError::internal("template_error", e.to_string())))?;
    Ok(Html(html))
}

pub async fn viewer_page(
    State(state): State<Arc<AppState>>,
    Path(radargram_id): Path<String>,
    caller: Caller,
    Query(query): Query<ProfileQuery>,
) -> Result<impl IntoResponse, PageError> {
    let catalog = state.catalog();
    let entry = lookup_dataset(&catalog, &radargram_id).map_err(PageError)?;
    // Someone who may pick has the picker open: what a removal or a change
    // of id asks about before it leaves their unsaved work behind (#500).
    if let Some(user) = caller
        .user
        .as_ref()
        .filter(|_| state.project.is_some() && caller.may(crate::project::roles::Role::Picker))
    {
        state
            .recently_opened
            .note(entry.radargram_id.as_str(), user);
    }
    let active_profile = resolve_profile(&state, &caller, query.profile);
    lookup_profile(&state, &caller, &active_profile).map_err(PageError)?;

    // From the same snapshot the entry came out of, so the service and the
    // entry describe one generation of the catalog.
    let radargram = open_radargram(&catalog, entry.radargram_id.as_str()).map_err(PageError)?;
    let (height, width) = radargram.shape;
    let raster = ViewerRaster::new(width, height);
    let grid = ChunkGrid::new(raster);

    let profile_set = state.render_profiles_for(&caller);
    let offered = profile_set.offered(&active_profile);
    let profile_groups = profile_groups(
        &profile_set,
        &offered,
        &super::render_profile_routes::project_default(&state),
    );
    let active_label = profile_display_name(&profile_set, &active_profile);
    let overview = resolve_overview_profile(&state, &caller, None, &active_profile);
    let lines = lines_beside(&catalog, entry, &caller);
    let position = lines.iter().position(|line| line.current).unwrap_or(0);
    let previous = position
        .checked_sub(1)
        .and_then(|i| lines.get(i))
        .map(|line| line.id.clone());
    let next = lines.get(position + 1).map(|line| line.id.clone());
    // Who may tune a profile in the editor (#183), and so preview one: as
    // `profile_preview_routes::require_preview` decides.
    let edit_personal = caller.user.is_some() && state.personal_project().is_some();
    let edit_project = state.project.is_some() && caller.may(crate::project::roles::Role::Operator);

    // What the picker writes into `coordinates.axes` when it saves (#146),
    // built here because the values live in the radargram and the document
    // is written in the browser. Serialized to a JSON string for the
    // template rather than passed as a structure: it goes into a `<script>`
    // verbatim, and one `tojson` is easier to audit than a nest of them.
    //
    // A radargram that cannot describe its axes yields an empty block, and
    // the picker omits `coordinates` entirely rather than writing half of
    // one. That is the state every interpretation was in before this, so it
    // is a step not taken rather than a regression.
    let axes = match state.absolute_path(entry) {
        Ok(path) => crate::interp::anchors::axes_for_revision(
            &path,
            &entry.radargram_id,
            &entry.revision_id,
        ),
        Err(_) => crate::interp::anchors::Axes::default(),
    };
    let axes_value = axes
        .is_usable()
        .then(|| serde_json::to_value(&axes).ok())
        .flatten()
        .unwrap_or(serde_json::Value::Null);

    // Whether the project holds this radargram's raw files, which the
    // Download menu then offers (#460). Asked only of someone who may take
    // them, and a source that cannot be read offers nothing, as for any
    // download the page cannot back.
    let has_raw_data = caller.may_download(crate::project::roles::DownloadScope::All)
        && state.project.as_ref().is_some_and(|project| {
            matches!(
                crate::project::raw::read_source(project.documents(), &entry.radargram_id),
                Ok(Some(_))
            )
        });

    let export_defaults = resolve_export_defaults(&state, &caller);
    let writable = caller.may(crate::project::roles::Role::Picker);
    let user = caller.user.as_ref().map(|u| u.as_str()).unwrap_or("");
    let show_picks = resolve_show_picks(&state, &caller);
    // What viewer.js and the scripts after it read as `window.RIDAL_VIEWER`.
    // Serialised here and handed over in an attribute rather than written
    // into an inline script, so the page needs no inline JavaScript (#517)
    // and a value cannot close a script block: minijinja escapes an
    // attribute, and the browser unescapes it before `JSON.parse`. The
    // anchor name inside the axes is read straight from an uploaded NetCDF
    // attribute (#147), so that matters.
    let viewer_config = serde_json::json!({
        "radargramId": entry.radargram_id.to_string(),
        "groupId": entry.group_id.as_ref().map(|g| g.to_string()),
        // What draws the thumbnail of another radargram, or null when it
        // follows the viewer profile (each option of the select has its own).
        "overviewProfile": (overview.setting != super::render_profile_routes::AUTO_OVERVIEW)
            .then_some(overview.drawn),
        "chunkSize": crate::render::grid::CHUNK_SIZE,
        "nCols": grid.n_cols,
        "nRows": grid.n_rows,
        "revisionId": entry.revision_id.to_string(),
        // The gprinterp anchor axes for this revision, or null when the
        // radargram cannot describe them.
        "axes": axes_value,
        "viewerWidth": raster.width,
        "viewerHeight": raster.height,
        "sourceWidth": width,
        "sourceHeight": height,
        "maxImageWidth": MAX_IMAGE_WIDTH,
        "maxImagePixels": MAX_IMAGE_PIXELS,
        "writable": writable,
        "user": user,
        // Whether the picks are drawn when this page opens (#143).
        "showPicks": show_picks,
        // Whether the viewer opens on the whole radargram (#315).
        "openZoomedOut": resolve_open_zoomed_out(&state, &caller),
        // Whether the handles of a line being edited carry their tooltips
        // (#363). The checkbox in the editing panel changes and saves it.
        "showVertexTooltips": resolve_show_vertex_tooltips(&state, &caller),
    })
    .to_string();
    let env = templates::environment();
    let tmpl = env
        .get_template("viewer.html.jinja")
        .expect("viewer template is always registered");
    let html = tmpl
        .render(minijinja::context! {
            radargram_id => entry.radargram_id.to_string(),
            viewer_config => viewer_config,
            effective_label => entry.effective_label(),
            // Whether the project owns the file, which replacing and
            // processing it write (#431). Not `in_project`: base.html uses
            // that for whether the page belongs to a project at all.
            radargram_in_project => state.is_writable(entry),
            has_raw_data => has_raw_data,
            group_name => entry.group_name.as_ref().map(|g| g.to_string()),
            group_id => entry.group_id.as_ref().map(|g| g.to_string()),
            lines => lines,
            previous => previous,
            next => next,
            // First 7 hex characters, `git`-style, for the collapsed
            // banner row -- the full ID moves to the metadata dialog.
            revision_short => entry.revision_id.to_string().chars().take(7).collect::<String>(),
            processing_datetime => format_datetime_for_display(&entry.processing_datetime),
            project => state.project.is_some(),
            // Whether *this caller* may pick, which is what the toolbar is
            // asking. Not a property of the server any more.
            writable => writable,
            profile_groups => profile_groups,
            active_label => active_label,
            edit_personal => edit_personal,
            edit_project => edit_project,
            // As text: an `f32` as a template value prints its `f64` widening,
            // -1.7000000476837158, where the profile's JSON says -1.7.
            siglog_default => crate::processing::steps::siglog::DEFAULT_SIGLOG_MINVAL_LOG10.to_string(),
            offset_default => crate::processing::steps::siglog::DEFAULT_ADAPTIVE_SIGLOG_OFFSET.to_string(),
            max_color_stops => crate::render::colormap::MAX_COLOR_STOPS,
            active_profile => active_profile,
            x_scales => x_scale_options(),
            active_x_scale => resolve_x_scale(&state, &caller, query.xscale, entry.x_scale),
            spacings => spacing_options(),
            formats => format_options(),
            active_spacing => export_defaults.0,
            active_format => export_defaults.1,
            // Whether the picks are drawn when the viewer opens (#143). The
            // toggle in the toolbar changes it from there without saving.
            show_picks => show_picks,
            // The checkbox in the editing panel, rendered checked or not.
            show_vertex_tooltips => resolve_show_vertex_tooltips(&state, &caller),
            ..map_page_context(&state, &caller),
        })
        .map_err(|e| PageError(ApiError::internal("template_error", e.to_string())))?;
    Ok(Html(html))
}

/// One radargram in the viewer's list of those beside the one shown.
#[derive(serde::Serialize)]
struct ViewerLine {
    id: String,
    label: String,
    antenna_mhz: Option<f64>,
    unlisted: bool,
    current: bool,
}

/// The radargrams of `entry`'s group as the catalog page lists them for
/// `caller`: the listed ones, then the unlisted ones they may see. `entry`
/// itself is always among them, since they are looking at it.
fn lines_beside(
    catalog: &super::catalog::Catalog,
    entry: &super::catalog::CatalogEntry,
    caller: &Caller,
) -> Vec<ViewerLine> {
    let is_open =
        |e: &super::catalog::CatalogEntry| e.radargram_id.as_str() == entry.radargram_id.as_str();
    let mut lines: Vec<ViewerLine> = catalog
        .entries
        .iter()
        .filter(|e| e.group_id == entry.group_id)
        .filter(|e| is_open(e) || !e.unlisted || caller.may(crate::project::roles::Role::Operator))
        .map(|e| ViewerLine {
            id: e.radargram_id.to_string(),
            label: e.effective_label().to_string(),
            antenna_mhz: e.antenna_mhz,
            unlisted: e.unlisted,
            current: is_open(e),
        })
        .collect();
    lines.sort_by_key(|line| line.unlisted);
    lines
}

/// One option of a render profile select.
#[derive(serde::Serialize)]
struct ProfileOption {
    name: String,
    /// What the option shows: a personal profile without its prefix, as it
    /// is listed under "Mine".
    label: String,
    /// The display adjustment works on the rendered bytes, which for a
    /// colormapped profile are a hue as well as a level, so the viewer
    /// switches it off for these rather than shift their colours.
    colormap: bool,
    /// What draws the catalog's overviews while this is the viewer profile
    /// and the overview profile follows it.
    overview: String,
}

/// One `<optgroup>` of a render profile select.
#[derive(serde::Serialize)]
struct ProfileGroup {
    label: &'static str,
    profiles: Vec<ProfileOption>,
}

/// What the viewer's Display menu calls profile `name`: a personal profile
/// by its name without the prefix, as the select lists it under "Mine",
/// unless an offered built-in or project profile has that name too, when it is
/// "Personal: <name>" so the two cannot be mistaken for each other. Mirrored
/// by `profileDisplayName` in viewer.js, which relabels it on a change.
fn profile_display_name(set: &super::render_profile_routes::ProfileSet, name: &str) -> String {
    match name.strip_prefix(crate::render::profile::PERSONAL_PROFILE_PREFIX) {
        Some(bare) if set.personal(name).is_some() => {
            // The offered ones, which are what the select lists and so
            // what the page's script can check against.
            if set.offered(name).iter().any(|p| p.name == bare) {
                format!("Personal: {bare}")
            } else {
                bare.to_string()
            }
        }
        _ => name.to_string(),
    }
}

/// `offered`, grouped as the viewer's select shows them: built-in, the
/// project's, then the caller's own. Empty groups are left out.
fn profile_groups(
    set: &super::render_profile_routes::ProfileSet,
    offered: &[&crate::render::profile::RenderProfile],
    project_default: &str,
) -> Vec<ProfileGroup> {
    let mut groups = [
        ProfileGroup {
            label: "Built-in",
            profiles: Vec::new(),
        },
        ProfileGroup {
            label: "Project",
            profiles: Vec::new(),
        },
        ProfileGroup {
            label: "Mine",
            profiles: Vec::new(),
        },
    ];
    for profile in offered {
        let (group, label) = if set.is_built_in(&profile.name) {
            (0, profile.name.as_str())
        } else if set.personal(&profile.name).is_some() {
            let label = profile
                .name
                .strip_prefix(crate::render::profile::PERSONAL_PROFILE_PREFIX)
                .unwrap_or(&profile.name);
            (2, label)
        } else {
            (1, profile.name.as_str())
        };
        groups[group].profiles.push(ProfileOption {
            name: profile.name.clone(),
            label: label.to_string(),
            colormap: profile.colormap.is_some(),
            overview: set.overview_of(&profile.name, project_default),
        });
    }
    groups
        .into_iter()
        .filter(|g| !g.profiles.is_empty())
        .collect()
}

/// One vertex of a simplified track, in WGS84.
#[derive(serde::Serialize, utoipa::ToSchema)]
#[schema(as = TrackVertex)]
struct TrackVertexJson {
    /// The trace it is at.
    trace_index: u32,
    lon: f64,
    lat: f64,
}

/// One continuous stretch of a track. A gap between segments is a real gap
/// in the survey, such as a standstill.
#[derive(serde::Serialize, utoipa::ToSchema)]
#[schema(as = TrackSegment)]
struct TrackSegmentJson {
    segment_index: usize,
    /// The first and last trace it covers.
    trace_start: u32,
    trace_end: u32,
    n_traces: u32,
    /// Its length along the ground, in metres.
    length_m: f64,
    vertices: Vec<TrackVertexJson>,
}

/// A radargram's track, simplified for drawing on a map.
#[derive(serde::Serialize, utoipa::ToSchema)]
#[schema(as = Track)]
struct TrackJson {
    segments: Vec<TrackSegmentJson>,
}

fn track_to_json(track: &super::track::Track) -> TrackJson {
    TrackJson {
        segments: track
            .segments
            .iter()
            .map(|s| TrackSegmentJson {
                segment_index: s.segment_index,
                trace_start: s.trace_start,
                trace_end: s.trace_end,
                n_traces: s.n_traces,
                length_m: s.length_m,
                vertices: s
                    .vertices
                    .iter()
                    .map(|v| TrackVertexJson {
                        trace_index: v.trace_index,
                        lon: v.lon,
                        lat: v.lat,
                    })
                    .collect(),
            })
            .collect(),
    }
}

/// The radargram's track, for the map.
#[utoipa::path(
    get,
    path = "/api/v1/datasets/{radargram_id}/track",
    tag = "Radargrams",
    responses(
        (status = 200, description = "Its track.", body = TrackJson),
        (status = 404, description = "No such radargram.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
// This radargram's own track (#121's cursor-sync feature).
pub async fn dataset_track(
    State(state): State<Arc<AppState>>,
    Path(radargram_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let catalog = state.catalog();
    let entry = lookup_dataset(&catalog, &radargram_id)?;
    let path = entry_path(&state, entry)?;
    let track = state.tracks.get(&path).or_internal("track_read_failed")?;
    Ok(Json(track_to_json(&track)))
}

/// Widest image this will render.
///
/// Not a memory limit on its own -- `MAX_IMAGE_PIXELS` is that -- but a
/// guard on the one dimension people reach for. JPEG cannot exceed 65535 in
/// either direction at all, and is rejected separately with that reason.
pub(super) const MAX_IMAGE_WIDTH: usize = 32768;

/// Total pixels a single render may produce.
///
/// The renderer bands its reads, so the source array is never fully
/// resident, but the *output* image is: one byte per pixel for the
/// grayscale buffer plus whatever the encoder holds. 120 MP is roughly
/// 120 MB of buffer, which is a lot to ask for and still a long way from
/// falling over.
pub(super) const MAX_IMAGE_PIXELS: usize = 120_000_000;

/// JPEG stores its dimensions in 16 bits.
const MAX_JPEG_DIMENSION: usize = 65_535;

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ImageQuery {
    /// A render profile, by name.
    profile: Option<String>,
    /// Output width in pixels. Defaults to the radargram's own trace count,
    /// which is the widest that carries any new information.
    width: Option<usize>,
    /// "png" (default) or "jpeg".
    format: Option<String>,
    /// JPEG quality, 1–100. Ignored for PNG.
    quality: Option<u8>,
    // The viewer also appends `fp=<geometry fingerprint>` to corrected-view
    // downloads. It is deliberately not a field here: it exists only to
    // make the URL change when the elevation window does, so the browser
    // cannot serve a stale image for it. The server's answer is decided by
    // the current override, never by this parameter, and serde ignores the
    // unknown key. Do not "tidy it up" out of the frontend.
}

/// The whole radargram as one image file. `width` defaults to one pixel per
/// trace.
#[utoipa::path(
    get,
    path = "/api/v1/datasets/{radargram_id}/views/{view}/image",
    tag = "Images",
    params(ImageQuery),
    responses(
        (status = 200, description = "The image, as an attachment.", content(("image/png"), ("image/jpeg"))),
        (status = 400, description = "A size or format the server will not make.", body = ErrorBody),
        (status = 404, description = "No such radargram.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::download(DownloadScope::Derived)))),
)]
// The whole radargram as one image, at a caller-chosen width -- what the
// viewer shows, composited server-side rather than stitched from chunks in
// the browser.
//
// Sizing is the caller's decision because there is no good default: one
// pixel per trace is the honest answer for analysis and can be 12000 px
// wide, while a figure wants something that fits on a page. Both are
// legitimate, so both are offered and the limits are explained when they
// are hit.
pub async fn dataset_image(
    State(state): State<Arc<AppState>>,
    Path((radargram_id, view)): Path<(String, String)>,
    caller: Caller,
    Query(query): Query<ImageQuery>,
) -> Result<Response, ApiError> {
    // The whole-radargram image is a download; the 256x256 chunks the
    // viewer draws with are not, and are deliberately left open. Gating
    // those would break the viewer for everyone below `all`, which defeats
    // the point of having a viewer -- and anyone who can see the page can
    // script the chunk requests anyway. See `DownloadScope`.
    caller.require_download(
        crate::project::roles::DownloadScope::Derived,
        "the rendered image",
    )?;
    let catalog = state.catalog();
    let entry = lookup_dataset(&catalog, &radargram_id)?;
    let dataset_view = lookup_view(&view)?;
    let base = lookup_profile(
        &state,
        &caller,
        &resolve_profile(&state, &caller, query.profile),
    )?;

    // From the same snapshot the entry came out of, so the service and the
    // entry describe one generation of the catalog.
    let radargram = open_radargram(&catalog, entry.radargram_id.as_str())?;
    let (source_height, source_width) = radargram.shape;
    let elevation_range = entry.elevation_range();
    let radargram_id_owned = entry.radargram_id.to_string();
    let height = resolve_view_height(
        state.render_config().open_readers,
        Arc::clone(&radargram),
        dataset_view,
        source_height,
        elevation_range,
    )
    .await?;

    let format = match query.format.as_deref() {
        None | Some("") | Some("png") => crate::render::profile::ImageFormat::Png,
        Some("jpeg") | Some("jpg") => crate::render::profile::ImageFormat::Jpeg {
            // Clamped rather than rejected: quality is a dial, and every
            // value outside the range has an obvious nearest meaning.
            quality: query.quality.unwrap_or(85).clamp(1, 100),
        },
        Some(other) => {
            return Err(ApiError::bad_request(
                "invalid_format",
                format!("Unknown image format '{other}'. Use 'png' or 'jpeg'."),
            ))
        }
    };

    let width = query.width.unwrap_or(source_width);
    if width == 0 {
        return Err(ApiError::bad_request(
            "invalid_width",
            "Width must be at least 1 pixel.",
        ));
    }
    if width > MAX_IMAGE_WIDTH {
        return Err(ApiError::bad_request(
            "invalid_width",
            format!("Width {width} is above the {MAX_IMAGE_WIDTH} px limit."),
        ));
    }

    // Derived the same way the viewer's own overview is, so the aspect
    // ratio matches what is on screen. Never upscaled past the source: an
    // image wider than the trace count carries no more information, and
    // asking for one is more likely a mistake than an intent. `height` is
    // the raster this view actually covers -- the corrected raster's own
    // (taller) sample count for the topographic view, not the source's.
    let spec = OverviewSpec::new(source_width, height, width.min(source_width));

    if spec.width.saturating_mul(spec.height) > MAX_IMAGE_PIXELS {
        return Err(ApiError::bad_request(
            "image_too_large",
            format!(
                "{}x{} is {} megapixels, above the {} MP limit. Ask for a smaller width.",
                spec.width,
                spec.height,
                spec.width * spec.height / 1_000_000,
                MAX_IMAGE_PIXELS / 1_000_000,
            ),
        ));
    }
    if matches!(format, crate::render::profile::ImageFormat::Jpeg { .. })
        && (spec.width > MAX_JPEG_DIMENSION || spec.height > MAX_JPEG_DIMENSION)
    {
        return Err(ApiError::bad_request(
            "image_too_large",
            format!(
                "JPEG cannot exceed {MAX_JPEG_DIMENSION} px in either direction, and this \
                 would be {}x{}. Use PNG, or ask for a smaller width.",
                spec.width, spec.height
            ),
        ));
    }

    let extension = match format {
        crate::render::profile::ImageFormat::Jpeg { .. } => "jpg",
        crate::render::profile::ImageFormat::Png => "png",
    };
    let content_type = format.content_type();
    let profile = crate::render::profile::RenderProfile { format, ..base };
    let filename = format!(
        "{radargram_id_owned}-{}-{}x{}.{extension}",
        profile.name, spec.width, spec.height
    );
    let bytes = get_or_build_overview(
        state.clone(),
        radargram,
        radargram_id_owned.clone(),
        spec,
        dataset_view,
        profile.clone(),
        elevation_range,
    )
    .await?;

    Ok((
        [
            (header::CONTENT_TYPE, content_type.to_string()),
            attachment(&filename),
        ],
        bytes,
    )
        .into_response())
}

/// A download name built from validated components.
///
/// `RadargramId` and `UserId` are slugs, so nothing here can carry a quote,
/// a newline or a path separator into the header.
pub(super) fn attachment(filename: &str) -> (header::HeaderName, String) {
    (
        header::CONTENT_DISPOSITION,
        format!("attachment; filename=\"{filename}\""),
    )
}

/// The track as GeoJSON in WGS84, one feature per continuous segment.
#[utoipa::path(
    get,
    path = "/api/v1/datasets/{radargram_id}/track.geojson",
    tag = "Downloads",
    responses(
        (status = 200, description = "A GeoJSON FeatureCollection, as an attachment.", content_type = "application/geo+json"),
        (status = 404, description = "No such radargram.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::download(DownloadScope::All)))),
)]
// The same simplified track the viewer's map draws, as a portable file --
// the full one, not the coarser one of the group maps. One Feature
// per segment rather than one MultiLineString, so the per-segment trace
// range survives into the properties -- a gap in a track is a real thing
// (a standstill or a lifted antenna) and collapsing them loses it.
//
// WGS84, per RFC 7946. The track vertices are already in it: `track.rs`
// simplifies in the native projected CRS and reprojects only the vertices
// it keeps.
pub async fn dataset_track_geojson(
    State(state): State<Arc<AppState>>,
    Path(radargram_id): Path<String>,
    caller: Caller,
) -> Result<Response, ApiError> {
    caller.require_download(crate::project::roles::DownloadScope::All, "the track")?;
    let catalog = state.catalog();
    let entry = lookup_dataset(&catalog, &radargram_id)?;
    let path = entry_path(&state, entry)?;
    let track = state.tracks.get(&path).or_internal("track_read_failed")?;

    let id = entry.radargram_id.to_string();
    let features = track_features(entry, &track);

    let body = serde_json::to_string_pretty(&serde_json::json!({
        "type": "FeatureCollection",
        "features": features,
    }))
    .or_internal("serialize_failed")?;

    Ok((
        [
            (header::CONTENT_TYPE, "application/geo+json".to_string()),
            attachment(&format!("{id}-track.geojson")),
        ],
        body,
    )
        .into_response())
}

/// Every track in a group as one GeoJSON file.
#[utoipa::path(
    get,
    path = "/api/v1/groups/{group}/track.geojson",
    tag = "Downloads",
    responses(
        (status = 200, description = "A GeoJSON FeatureCollection, as an attachment.", content_type = "application/geo+json"),
    ),
    extensions(("x-ridal-needs" = json!(Needs::download(DownloadScope::All)))),
)]
// One file rather than one per radargram, because the question a group
// answers is "where did we survey", and that is only visible with all of
// them together. Each Feature names its radargram, so the merge is
// reversible.
//
// A track that fails to read is skipped rather than failing the download,
// matching `group_tracks`: one bad member should not deny the rest.
pub async fn group_track_geojson(
    State(state): State<Arc<AppState>>,
    Path(group): Path<String>,
    caller: Caller,
) -> Result<Response, ApiError> {
    merged_track_geojson(&state, &caller, &MergeScope::Group(group))
}

/// Every track being served as one GeoJSON file.
#[utoipa::path(
    get,
    path = "/api/v1/catalog/track.geojson",
    tag = "Downloads",
    responses(
        (status = 200, description = "A GeoJSON FeatureCollection, as an attachment.", content_type = "application/geo+json"),
    ),
    extensions(("x-ridal-needs" = json!(Needs::download(DownloadScope::All)))),
)]
// about, in one file. The catalog-wide half of [`merged_track_geojson`].
pub async fn catalog_track_geojson(
    State(state): State<Arc<AppState>>,
    caller: Caller,
) -> Result<Response, ApiError> {
    merged_track_geojson(&state, &caller, &MergeScope::Catalog)
}

fn merged_track_geojson(
    state: &AppState,
    caller: &Caller,
    scope: &MergeScope,
) -> Result<Response, ApiError> {
    caller.require_download(crate::project::roles::DownloadScope::All, "tracks")?;
    let catalog = state.catalog();
    let (entries, unlisted) = scope.listed_entries(&catalog);
    if entries.is_empty() {
        return Err(ApiError::not_found(
            scope.empty_code(),
            format!("Nothing to download in {}.", scope.describe()),
        ));
    }

    let mut features = Vec::new();
    for entry in &entries {
        let Ok(path) = state.absolute_path(entry) else {
            continue;
        };
        let Ok(track) = state.tracks.get(&path) else {
            continue;
        };
        features.extend(track_features(entry, &track));
    }

    let body = serde_json::to_string_pretty(&serde_json::json!({
        "type": "FeatureCollection",
        "features": features,
    }))
    .or_internal("serialize_failed")?;

    let mut response = (
        [
            (header::CONTENT_TYPE, "application/geo+json".to_string()),
            attachment(&format!("{}-tracks.geojson", scope.slug())),
        ],
        body,
    )
        .into_response();
    if let Some(note) = unlisted_note(unlisted) {
        if let Ok(value) = format!("199 ridal \"{note}\"").parse() {
            response.headers_mut().insert(header::WARNING, value);
        }
    }
    Ok(response)
}

/// How a merged download reports the members it left out.
///
/// Counted rather than named: the omission is the point of unlisting, and
/// listing the ids in a header anyone can read would undo it for the
/// `picker` who downloaded the file. `None` when nothing was omitted, so
/// the ordinary case carries no header at all.
pub(super) fn unlisted_note(omitted: usize) -> Option<String> {
    match omitted {
        0 => None,
        1 => Some("1 radargram here is unlisted and is not in this file.".to_string()),
        n => Some(format!(
            "{n} radargrams here are unlisted and are not in this file."
        )),
    }
}

/// One GeoJSON Feature per track segment.
///
/// Shared by the single-radargram and group downloads so a merged file is
/// exactly the concatenation of the individual ones -- if the two ever
/// disagreed about properties, joining them up downstream would silently
/// produce ragged records.
fn track_features(
    entry: &super::catalog::CatalogEntry,
    track: &super::track::Track,
) -> Vec<serde_json::Value> {
    let id = entry.radargram_id.to_string();
    track
        .segments
        .iter()
        .filter(|segment| segment.vertices.len() >= 2)
        .map(|segment| {
            let coordinates: Vec<[f64; 2]> = segment
                .vertices
                .iter()
                .map(|vertex| [vertex.lon, vertex.lat])
                .collect();
            serde_json::json!({
                "type": "Feature",
                "geometry": {"type": "LineString", "coordinates": coordinates},
                "properties": {
                    "radargram_id": id,
                    "effective_label": entry.effective_label(),
                    "group_id": entry.group_id.as_ref().map(|g| g.to_string()),
                    "segment_index": segment.segment_index,
                    "trace_start": segment.trace_start,
                    "trace_end": segment.trace_end,
                    "n_traces": segment.n_traces,
                    "length_m": segment.length_m,
                },
            })
        })
        .collect()
}

/// The processed NetCDF file.
#[utoipa::path(
    get,
    path = "/api/v1/datasets/{radargram_id}/download",
    tag = "Downloads",
    responses(
        (status = 200, description = "The file, as an attachment.", content_type = "application/x-netcdf"),
        (status = 404, description = "No such radargram.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::download(DownloadScope::All)))),
)]
// Streamed rather than read into memory: the files this serves run to
// hundreds of megabytes, and buffering one per concurrent request is the
// kind of thing that works in testing and falls over in the field.
pub async fn dataset_download(
    State(state): State<Arc<AppState>>,
    Path(radargram_id): Path<String>,
    caller: Caller,
) -> Result<Response, ApiError> {
    caller.require_download(
        crate::project::roles::DownloadScope::All,
        "the radargram itself",
    )?;
    let catalog = state.catalog();
    let entry = lookup_dataset(&catalog, &radargram_id)?;
    let path = entry_path(&state, entry)?;

    let file = tokio::fs::File::open(&path)
        .await
        .or_internal("radargram_open_failed")?;
    let length = file
        .metadata()
        .await
        .map(|m| m.len())
        .or_internal("radargram_stat_failed")?;

    let stream = tokio_util::io::ReaderStream::new(file);
    let id = entry.radargram_id.to_string();
    Ok((
        [
            (header::CONTENT_TYPE, "application/x-netcdf".to_string()),
            (header::CONTENT_LENGTH, length.to_string()),
            attachment(&format!("{id}.nc")),
        ],
        axum::body::Body::from_stream(stream),
    )
        .into_response())
}

/// Every track in a group, for the maps, keyed by radargram id.
#[utoipa::path(
    get,
    path = "/api/v1/groups/{group}/tracks",
    tag = "Groups",
    responses(
        (status = 200, description = "The tracks.", body = std::collections::HashMap<String, GroupTrack>),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
// Every radargram's track in one group, for sibling-track display on the
// viewer map and the index page's per-group overview map, at the
// resolution those draw at ([`super::track::Track::for_map`]): every
// group map on a catalog page asks for this, and at full resolution a
// catalog of 700 radargrams sent 15 MB of vertices. A track that
// fails to read is silently skipped here rather than failing the whole
// response -- one bad sibling should not break the rest, matching the
// spirit of #122's "one bad candidate does not abort discovery."
pub async fn group_tracks(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path(group): Path<String>,
) -> impl IntoResponse {
    let mut out = serde_json::Map::new();
    let catalog = state.catalog();
    // Filtered like the listing it draws. A track on the group map is a
    // listing by another means: without this, a group with one unlisted
    // member and one listed one would draw both for a `picker`, which is
    // the one thing unlisting does claim to prevent.
    for entry in listable(catalog.entries_in_group(&group).into_iter(), &caller) {
        let Ok(path) = state.absolute_path(entry) else {
            continue;
        };
        if let Ok(track) = state.tracks.get(&path) {
            let member = GroupTrack {
                effective_label: entry.effective_label(),
                // Only operator+ ever receives an unlisted entry here
                // (`listable` filters them for everyone else), and the
                // map uses the flag to draw it as out of focus (#192).
                unlisted: entry.unlisted,
                // Drawn, never looked up in: see `Track::for_map`.
                track: track_to_json(&track.for_map()),
            };
            out.insert(
                entry.radargram_id.to_string(),
                serde_json::to_value(member).expect("a track serializes"),
            );
        }
    }
    Json(out)
}

/// One radargram's track in `GET /api/v1/groups/{group}/tracks`, keyed by
/// its id there.
#[derive(serde::Serialize, utoipa::ToSchema)]
struct GroupTrack {
    /// The name the catalog shows for it.
    effective_label: String,
    /// Whether it is unlisted. Only an `operator` is sent one that is.
    unlisted: bool,
    /// Simplified further than a radargram's own track: for drawing many.
    track: TrackJson,
}

/// Widen an `f32` NetCDF attribute to `f64` via its shortest round-trip
/// decimal string, rather than a plain numeric cast. A plain cast (`v as
/// f64`) preserves the `f32`'s exact binary value, which `f64`'s extra
/// precision then renders as noise (`0.168_f32` -> `0.16799999773502350`).
/// `f32::to_string()` already produces the shortest decimal that
/// round-trips to the same `f32`, so re-parsing it as `f64` recovers the
/// value a human actually meant.
fn f32_to_f64_exact(v: f32) -> f64 {
    v.to_string().parse().unwrap_or(v as f64)
}

fn attribute_value_to_json(value: netcdf::AttributeValue) -> serde_json::Value {
    use netcdf::AttributeValue::*;
    match value {
        Uchar(v) => serde_json::json!(v),
        Uchars(v) => serde_json::json!(v),
        Schar(v) => serde_json::json!(v),
        Schars(v) => serde_json::json!(v),
        Ushort(v) => serde_json::json!(v),
        Ushorts(v) => serde_json::json!(v),
        Short(v) => serde_json::json!(v),
        Shorts(v) => serde_json::json!(v),
        Uint(v) => serde_json::json!(v),
        Uints(v) => serde_json::json!(v),
        Int(v) => serde_json::json!(v),
        Ints(v) => serde_json::json!(v),
        Ulonglong(v) => serde_json::json!(v),
        Ulonglongs(v) => serde_json::json!(v),
        Longlong(v) => serde_json::json!(v),
        Longlongs(v) => serde_json::json!(v),
        Float(v) => serde_json::json!(f32_to_f64_exact(v)),
        Floats(v) => {
            serde_json::json!(v.into_iter().map(f32_to_f64_exact).collect::<Vec<_>>())
        }
        Double(v) => serde_json::json!(v),
        Doubles(v) => serde_json::json!(v),
        Str(v) => serde_json::json!(v),
        Strs(v) => serde_json::json!(v),
    }
}

/// Attribute name -> display label overrides for cases the generic
/// strip-prefix/underscore-to-space/capitalize rule gets wrong (acronyms,
/// mainly).
fn label_override(name: &str) -> Option<&'static str> {
    match name {
        "crs" => Some("CRS"),
        "ridal_group_id" => Some("Group ID"),
        // The generic strip-`ridal_`-prefix rule would otherwise reduce
        // this to a bare "Version", which reads as the *radargram's* own
        // version rather than the tool that processed it.
        "ridal_version" => Some("Ridal version"),
        _ => None,
    }
}

/// `ridal_processing_datetime` -> "Processing datetime",
/// `original_filepaths` -> "Original filepaths": strip the `ridal_`
/// namespace prefix (meaningless to a human reader), replace underscores
/// with spaces, and capitalize only the first letter -- matching how the
/// rest of the dialog's prose is cased.
fn prettify_label(name: &str) -> String {
    if let Some(overridden) = label_override(name) {
        return overridden.to_string();
    }
    let stripped = name.strip_prefix("ridal_").unwrap_or(name);
    let mut words = stripped.split('_');
    let mut out = String::new();
    if let Some(first) = words.next() {
        let mut chars = first.chars();
        if let Some(c) = chars.next() {
            out.extend(c.to_uppercase());
        }
        out.push_str(chars.as_str());
    }
    for word in words {
        out.push(' ');
        out.push_str(word);
    }
    out
}

/// Round a float to 4 decimal places for display, trimming trailing zeros
/// (and a bare trailing `.`) so a whole number like `5.0` still reads as
/// `5`. Fixes the `f32`-precision-widening artifact at the point it
/// actually matters -- what a human reads -- on top of the exact-string
/// recovery `f32_to_f64_exact` already does at parse time.
fn format_rounded(v: f64) -> String {
    if !v.is_finite() {
        return v.to_string();
    }
    let rounded = (v * 10_000.0).round() / 10_000.0;
    let mut s = format!("{rounded:.4}");
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    if s == "-0" {
        s = "0".to_string();
    }
    s
}

fn plain_value_string(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Number(n) if n.is_f64() => format_rounded(n.as_f64().unwrap()),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Array(items) => items
            .iter()
            .map(plain_value_string)
            .collect::<Vec<_>>()
            .join(", "),
        serde_json::Value::Null => String::new(),
        serde_json::Value::Object(_) => value.to_string(),
    }
}

/// Format one attribute's value for display, appending its `*_unit`
/// sibling (if any) in parentheses rather than showing it as a separate
/// row -- "Time interval  0.3 (s)".
fn format_display_value(value: &serde_json::Value, unit: Option<&str>) -> String {
    let base = plain_value_string(value);
    match unit {
        Some(unit) => format!("{base} ({unit})"),
        None => base,
    }
}

/// One row of a radargram's curated metadata.
#[derive(serde::Serialize, utoipa::ToSchema)]
struct MetadataEntry {
    label: String,
    value: String,
}

/// `GET /api/v1/datasets/{radargram_id}/attributes`: a radargram's metadata,
/// curated and raw.
#[derive(serde::Serialize, utoipa::ToSchema)]
struct DatasetAttributes {
    /// Human-readable metadata: labelled, with units, in a curated order.
    entries: Vec<MetadataEntry>,
    /// The processing steps the file was made with.
    processing_steps: Vec<String>,
    /// The processing log, step by step.
    processing_log: String,
    /// The raw files it was processed from.
    original_filepaths: Vec<String>,
    /// Every global attribute of the file, by name.
    #[schema(value_type = Object)]
    raw: serde_json::Map<String, serde_json::Value>,
}

/// Curated priority for known attribute keys: `(tier, order-within-tier)`.
/// Keys not listed fall into tier 3 ("everything else"), ordered
/// alphabetically by their prettified label -- the plan's "identity ->
/// acquisition -> processing -> everything else alphabetically".
///
/// `__revision_id`, `__start_stop_datetime`, `__shape`, `__trace_spacing`
/// and `__survey_speed` are synthetic keys for entries
/// [`build_metadata_entries`] builds itself rather than reading verbatim
/// from `raw`.
fn curated_priority(key: &str) -> (u8, usize) {
    const IDENTITY: &[&str] = &[
        "ridal_radargram_id",
        "__revision_id",
        "ridal_display_name",
        "ridal_group_name",
        "ridal_group_id",
        "__start_stop_datetime",
        "__shape",
    ];
    const ACQUISITION: &[&str] = &[
        "antenna",
        "antenna_separation",
        "frequency_steps",
        "vertical_sampling_frequency",
        "time_interval",
        "medium_velocity",
        "crs",
        "elevation_correction",
        "total_distance",
        "__trace_spacing",
        "__survey_speed",
    ];
    const PROCESSING: &[&str] = &["ridal_processing_datetime", "ridal_version"];

    if let Some(i) = IDENTITY.iter().position(|&k| k == key) {
        return (0, i);
    }
    if let Some(i) = ACQUISITION.iter().position(|&k| k == key) {
        return (1, i);
    }
    if let Some(i) = PROCESSING.iter().position(|&k| k == key) {
        return (2, i);
    }
    (3, 0)
}

/// Attribute keys never shown as their own row: `processing_log` and
/// `processing_steps` get dedicated fields in the response instead (see
/// [`dataset_attributes`]); `start_datetime`/`stop_datetime` are merged
/// into one synthetic "Start/stop datetime" row;
/// `ridal_user_metadata_json` duplicates the flattened user-metadata
/// attributes already shown individually; `original_filepaths` gets its
/// own field and a dedicated `<details>` in the viewer, since it can be
/// arbitrarily long (many merged inputs, each a long path) and would
/// otherwise render as one unreadable comma-joined row; `Conventions` is
/// always `CF-1.7` -- a file has to already be Ridal-produced (and thus
/// CF-1.7) to be recognized as `Supported` at all, so the row is never
/// actionable; `ridal_recipe` is a JSON document of everything the file
/// was made from (#382), for Ridal to compare rather than for a person to
/// read, and its `ridal_recipe_hash` row already identifies it;
/// `antenna_frequency` is shown in the "Antenna" row (#412), and
/// `antenna_separation_effective` in the "Antenna separation" row (#497).
/// `*_unit` keys
/// are consumed by their base attribute, not skipped by name here.
const SKIP_FROM_ENTRIES: &[&str] = &[
    "start_datetime",
    "stop_datetime",
    "processing_log",
    "processing_steps",
    "ridal_user_metadata_json",
    "original_filepaths",
    "Conventions",
    "ridal_recipe",
    "antenna_frequency",
    "antenna_separation_effective",
];

/// What a radargram's `distance` and `time` say of how it was surveyed
/// (#412), worked out when it is asked for, so every file has them.
#[derive(Debug, Clone, Copy, Default)]
struct SurveyFacts {
    /// m.
    trace_spacing: Option<f64>,
    /// m/s.
    speed: Option<f64>,
}

impl SurveyFacts {
    fn of(file: &netcdf::File) -> Self {
        let distance = super::track::read_f64_variable(file, "distance").ok();
        let time = super::track::read_f64_variable(file, "time").ok();
        Self {
            trace_spacing: distance
                .as_deref()
                .and_then(crate::survey::median_trace_spacing),
            speed: distance
                .as_deref()
                .zip(time.as_deref())
                .and_then(|(d, t)| crate::survey::median_survey_speed(d, t)),
        }
    }
}

/// The "Antenna" row: the antenna as the file names it, and the frequency
/// it was processed as -- read from the name, or given in its place, which
/// the recipe records. A file from before either says the name alone.
fn antenna_value(name: &str, raw: &serde_json::Map<String, serde_json::Value>) -> String {
    let overridden = raw
        .get("ridal_recipe")
        .and_then(|v| v.as_str())
        .and_then(|text| serde_json::from_str::<crate::recipe::Recipe>(text).ok())
        .and_then(|recipe| recipe.antenna_mhz_override);
    let parsed = raw.get("antenna_frequency").and_then(|v| v.as_f64());
    match (overridden, parsed) {
        (Some(mhz), _) => format!("{name} (overridden: {} MHz)", format_rounded(mhz as f64)),
        (None, Some(mhz)) => format!("{name} (parsed as {} MHz)", format_rounded(mhz)),
        (None, None) => name.to_string(),
    }
}

/// The "Antenna separation" row: the separation it was acquired with, and
/// the one its `twtt` is relative to (#497) -- 0 once
/// `correct_antenna_separation` has run. A file without the effective
/// separation says the separation alone.
fn antenna_separation_value(
    value: &serde_json::Value,
    raw: &serde_json::Map<String, serde_json::Value>,
) -> String {
    let unit = raw.get("antenna_separation_unit").and_then(|v| v.as_str());
    let separation = format_display_value(value, unit);
    match raw.get("antenna_separation_effective") {
        Some(effective) => {
            let effective_unit = raw
                .get("antenna_separation_effective_unit")
                .and_then(|v| v.as_str());
            let effective = match effective_unit {
                Some(unit) => format!("{} {unit}", plain_value_string(effective)),
                None => plain_value_string(effective),
            };
            format!("{separation} (effective: {effective})")
        }
        None => separation,
    }
}

fn build_metadata_entries(
    raw: &serde_json::Map<String, serde_json::Value>,
    shape: (usize, usize),
    revision_id: &str,
    survey: SurveyFacts,
) -> Vec<MetadataEntry> {
    struct Entry {
        key: String,
        label: String,
        value: String,
    }
    let mut entries = Vec::new();

    // `revision_id` is a server-computed fingerprint
    // (`RevisionId::fingerprint_v1`), never written as a file attribute,
    // so it is never in `raw` -- without this synthetic entry the full
    // checksum would not appear anywhere in the UI at all (only the
    // abbreviated form in the banner).
    entries.push(Entry {
        key: "__revision_id".to_string(),
        label: "Revision".to_string(),
        value: revision_id.to_string(),
    });

    if let (Some(start), Some(stop)) = (
        raw.get("start_datetime").and_then(|v| v.as_str()),
        raw.get("stop_datetime").and_then(|v| v.as_str()),
    ) {
        entries.push(Entry {
            key: "__start_stop_datetime".to_string(),
            label: "Start/stop datetime".to_string(),
            value: format!(
                "{} / {}",
                format_datetime_for_display(start),
                format_datetime_for_display(stop)
            ),
        });
    }

    entries.push(Entry {
        key: "__shape".to_string(),
        label: "Shape (samples \u{d7} traces)".to_string(),
        value: format!("{} \u{d7} {}", shape.0, shape.1),
    });

    // Medians, so stops and the odd fast stretch do not decide them.
    if let Some(spacing) = survey.trace_spacing {
        entries.push(Entry {
            key: "__trace_spacing".to_string(),
            label: "Median trace spacing".to_string(),
            value: format!("{} (m)", format_rounded((spacing * 100.).round() / 100.)),
        });
    }
    if let Some(speed) = survey.speed {
        entries.push(Entry {
            key: "__survey_speed".to_string(),
            label: "Median survey speed".to_string(),
            value: format!("{} (km/h)", format_rounded((speed * 36.).round() / 10.)),
        });
    }

    for (key, value) in raw {
        if SKIP_FROM_ENTRIES.contains(&key.as_str()) || key.ends_with("_unit") {
            continue;
        }
        // The only other raw datetime attribute besides start/stop
        // (merged above): needs the same display formatting, not the raw
        // nanosecond-precision RFC3339 string.
        if key == "ridal_processing_datetime" {
            if let Some(raw_dt) = value.as_str() {
                entries.push(Entry {
                    key: key.clone(),
                    label: prettify_label(key),
                    value: format_datetime_for_display(raw_dt),
                });
                continue;
            }
        }
        if key == "antenna" {
            if let Some(name) = value.as_str() {
                entries.push(Entry {
                    key: key.clone(),
                    label: prettify_label(key),
                    value: antenna_value(name, raw),
                });
                continue;
            }
        }
        if key == "antenna_separation" {
            entries.push(Entry {
                key: key.clone(),
                label: prettify_label(key),
                value: antenna_separation_value(value, raw),
            });
            continue;
        }
        let unit = raw.get(&format!("{key}_unit")).and_then(|v| v.as_str());
        entries.push(Entry {
            key: key.clone(),
            label: prettify_label(key),
            value: format_display_value(value, unit),
        });
    }

    entries.sort_by(|a, b| {
        curated_priority(&a.key)
            .cmp(&curated_priority(&b.key))
            .then_with(|| a.label.cmp(&b.label))
    });

    entries
        .into_iter()
        .map(|e| MetadataEntry {
            label: e.label,
            value: e.value,
        })
        .collect()
}

/// Human-readable metadata, the processing steps and log, and every raw
/// attribute of the file.
#[utoipa::path(
    get,
    path = "/api/v1/datasets/{radargram_id}/attributes",
    tag = "Radargrams",
    responses(
        (status = 200, description = "Its metadata.", body = DatasetAttributes),
        (status = 404, description = "No such radargram.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
// The viewer's metadata dialog: curated, human-readable `entries`
// (prettified labels, merged units, rounded floats, merged start/stop,
// curated order), `processing_steps`/`processing_log` as their own
// fields (the log needs its per-step structure preserved, not squashed
// into a single-line entry value), and the complete `raw` attribute set
// as an escape hatch for anything the curated view doesn't surface.
pub async fn dataset_attributes(
    State(state): State<Arc<AppState>>,
    Path(radargram_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let catalog = state.catalog();
    let entry = lookup_dataset(&catalog, &radargram_id)?;
    let path = entry_path(&state, entry)?;
    let file = netcdf::open(&path)
        .map_err(|e| ApiError::internal("attributes_read_failed", format!("{e}")))?;
    let mut raw = serde_json::Map::new();
    for attr in file.attributes() {
        let name = attr.name().to_string();
        if let Ok(value) = attr.value() {
            raw.insert(name, attribute_value_to_json(value));
        }
    }

    let processing_steps: Vec<String> = raw
        .get("processing_steps")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let processing_log = raw
        .get("processing_log")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    // Its own field (not a curated entry, see `SKIP_FROM_ENTRIES`): can be
    // arbitrarily long, so the viewer gives it a dedicated `<details>`
    // rather than one comma-joined row.
    let original_filepaths: Vec<String> = raw
        .get("original_filepaths")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let survey = SurveyFacts::of(&file);
    let entries = build_metadata_entries(&raw, entry.shape, entry.revision_id.as_str(), survey);

    Ok(Json(DatasetAttributes {
        entries,
        processing_steps,
        processing_log,
        original_filepaths,
        raw,
    }))
}

// Written for the viewer's cursor readout (item 3 of the planning round;
// `elevation` added for #168). All four are written unconditionally by
// `export.rs`, but small hand-built test fixtures
// (`write_test_nc`/`write_test_nc_with_track`) do not write them -- so each
// axis degrades independently to `null` rather than failing the whole
// response.
//
// `elevation` is the file's own raw values -- never the topographic view's
// clamped/interpolated `elev_eff`, since the point of showing this is to let
// someone spot a GPS spike and set a trusted range for it, which a
// silently-corrected readout would hide.
/// `GET /api/v1/datasets/{radargram_id}/axes`: a radargram's axes, read from
/// the file's variables of the same names. An axis the file lacks is `null`.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct DatasetAxes {
    /// Along-track distance per trace, in metres.
    #[schema(required = true)]
    distance: Option<Vec<f64>>,
    /// Two-way travel time per sample, in nanoseconds.
    #[schema(required = true)]
    twtt: Option<Vec<f64>>,
    /// Depth per sample, in metres.
    #[schema(required = true)]
    depth: Option<Vec<f64>>,
    /// Surface elevation per trace, in metres, as the file stores it.
    #[schema(required = true)]
    elevation: Option<Vec<f64>>,
}

/// The `coordinates.axes` block a gprinterp document drawn on the current
/// revision should carry, as the viewer writes it when saving, with the
/// revision it describes. `axes` is `null` when the file cannot describe its
/// axes. Picks saved without it cannot be carried onto a reprocessed revision.
#[utoipa::path(
    get,
    path = "/api/v1/datasets/{radargram_id}/axes/gprinterp",
    tag = "Radargrams",
    responses(
        (status = 200, description = "The axis block.", body = GprinterpAxes),
        (status = 404, description = "No such radargram.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
// gprinterp document drawn on this revision should carry (#328).
//
// The same block the viewer writes into `coordinates.axes` when it saves.
// Without it, picks saved by a script could never be carried onto a
// reprocessed revision.
pub async fn dataset_gprinterp_axes(
    State(state): State<Arc<AppState>>,
    Path(radargram_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let catalog = state.catalog();
    let entry = lookup_dataset(&catalog, &radargram_id)?;
    let axes = state
        .absolute_path(entry)
        .map(|path| {
            crate::interp::anchors::axes_for_revision(
                &path,
                &entry.radargram_id,
                &entry.revision_id,
            )
        })
        .ok()
        .filter(|axes| axes.is_usable())
        .map(|axes| serde_json::to_value(&axes))
        .transpose()
        .or_internal("serialize_failed")?;
    Ok(Json(GprinterpAxes {
        radargram_id: entry.radargram_id.to_string(),
        revision_id: entry.revision_id.to_string(),
        axes,
    }))
}

/// `GET /api/v1/datasets/{radargram_id}/axes/gprinterp`.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct GprinterpAxes {
    radargram_id: String,
    /// The revision the axes describe. A document carrying them should name
    /// it in `source.revision_id`.
    revision_id: String,
    /// The `coordinates.axes` block for a gprinterp document (its SPEC
    /// §7.4), or `null` when the file cannot describe its axes.
    #[schema(required = true, value_type = Option<gprinterp::document::Axes>)]
    axes: Option<serde_json::Value>,
}

/// The `twtt` and `depth` axes per sample and the `distance` and `elevation`
/// per trace. An axis the file lacks is `null`.
#[utoipa::path(
    get,
    path = "/api/v1/datasets/{radargram_id}/axes",
    tag = "Radargrams",
    responses(
        (status = 200, description = "Its axes.", body = DatasetAxes),
        (status = 404, description = "No such radargram.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
pub async fn dataset_axes(
    State(state): State<Arc<AppState>>,
    Path(radargram_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let catalog = state.catalog();
    let entry = lookup_dataset(&catalog, &radargram_id)?;
    let path = entry_path(&state, entry)?;
    let file =
        netcdf::open(&path).map_err(|e| ApiError::internal("axes_read_failed", format!("{e}")))?;
    Ok(Json(DatasetAxes {
        distance: super::track::read_f64_variable(&file, "distance").ok(),
        twtt: super::track::read_f64_variable(&file, "twtt").ok(),
        depth: super::track::read_f64_variable(&file, "depth").ok(),
        elevation: super::track::read_f64_variable(&file, "elevation").ok(),
    }))
}

/// `GET /api/v1/datasets/{radargram_id}/traces/{trace}`: one trace's
/// amplitudes.
#[derive(serde::Serialize, utoipa::ToSchema)]
#[schema(as = Trace)]
struct TraceJson {
    trace: usize,
    n_samples: usize,
    /// One value per sample, top down.
    amplitude: Vec<f32>,
}

/// One trace's amplitudes.
#[utoipa::path(
    get,
    path = "/api/v1/datasets/{radargram_id}/traces/{trace}",
    tag = "Radargrams",
    responses(
        (status = 200, description = "The trace.", body = TraceJson),
        (status = 400, description = "`invalid_trace_index`: not a number.", body = ErrorBody),
        (status = 404, description = "No such radargram, or `trace_not_found`: outside it.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
// One source trace for the viewer's trace panel (#181).
//
// The panel plots `data[:, trace]` directly rather than a rendered image:
// a single column is cheap to read and lets the browser scale it and
// label its vertical axis with the TWTT values `/axes` already provides,
// neither of which an encoded PNG could do.
//
// Read through the render service's already-open handle, under the same
// permit as a render -- see [`with_render_service`] for why. A
// structurally invalid index is a 400 and a well-formed but out-of-range
// one a 404, the same distinction `chunk_image` draws between its two
// coordinates.
pub async fn dataset_trace(
    State(state): State<Arc<AppState>>,
    Path((radargram_id, trace_raw)): Path<(String, String)>,
) -> Result<impl IntoResponse, ApiError> {
    let catalog = state.catalog();
    let entry = lookup_dataset(&catalog, &radargram_id)?;
    let trace: usize = trace_raw.parse().map_err(|_| {
        ApiError::bad_request(
            "invalid_trace_index",
            format!("Invalid trace index: '{trace_raw}'"),
        )
    })?;
    // From the same snapshot the entry came out of, so the service and the
    // entry describe one generation of the catalog.
    let radargram = open_radargram(&catalog, entry.radargram_id.as_str())?;

    let column = with_render_service(
        state.clone(),
        radargram,
        super::activity::RenderKind::Trace,
        entry.radargram_id.to_string(),
        move |service| service.read_trace(trace).or_internal("trace_read_failed"),
    )
    .await?
    .ok_or_else(|| {
        ApiError::not_found(
            "trace_not_found",
            "The requested trace index is outside the radargram bounds.",
        )
    })?;

    Ok(Json(TraceJson {
        trace,
        n_samples: column.len(),
        amplitude: column,
    }))
}

/// The elevation range the corrected view is limited to, in metres. `null`
/// on a side that is not limited.
#[derive(serde::Serialize, utoipa::ToSchema)]
#[schema(as = TopoRange)]
struct TopoRangeJson {
    #[schema(required = true)]
    min: Option<f64>,
    #[schema(required = true)]
    max: Option<f64>,
}

/// How trustworthy the elevation is, for warning about a suspect one.
#[derive(serde::Serialize, utoipa::ToSchema)]
#[schema(as = TopoDiagnostics)]
struct TopoDiagnosticsJson {
    suspect: bool,
    full_span: f64,
    robust_span: f64,
    #[schema(required = true)]
    ratio: Option<f64>,
    finite_count: usize,
    interpolated_count: usize,
    clamped_count: usize,
    cropped_rows: usize,
}

/// `GET /api/v1/datasets/{radargram_id}/views/topo/geometry`: how the
/// topographically corrected view is laid out.
#[derive(serde::Serialize, utoipa::ToSchema)]
#[schema(as = TopoGeometry)]
struct TopoGeometryJson {
    /// The vertical size of one row of the corrected view, in metres.
    dz: f64,
    /// The elevation of its top row, in metres.
    elevation_top: f64,
    /// Rows in the radargram, and in the corrected view.
    source_height: usize,
    raster_height: usize,
    /// Per-trace downward shift, in samples. ~90 KB of JSON on the largest
    /// file in the test corpus, which is not a cheaper form to send: the
    /// client needs the per-trace shift regardless, to place and cull picks
    /// in the corrected view (#168), and it compresses well.
    shift: Vec<f32>,
    /// A stable identifier of this resolved geometry, carried by the
    /// frontend as a chunk-URL query parameter so an elevation-range edit
    /// (which keeps the same view/x/y/profile) busts the browser's own
    /// image cache instead of being served a stale chunk. The server does
    /// not read this back on a chunk request -- the current override is
    /// always the source of truth for what a chunk renders.
    fingerprint: String,
    range: TopoRangeJson,
    diagnostics: TopoDiagnosticsJson,
}

/// The geometry of the topographically corrected view, or why it is
/// unavailable.
#[utoipa::path(
    get,
    path = "/api/v1/datasets/{radargram_id}/views/topo/geometry",
    tag = "Radargrams",
    responses(
        (status = 200, description = "The geometry.", body = TopoGeometryJson),
        (status = 404, description = "No such radargram.", body = ErrorBody),
        (status = 400, description = "`topo_unavailable` or `topo_window_invalid`: the corrected view is unavailable, and why.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
// Resolves (and, after the first call, returns the memoized) topographic
// geometry for the radargram's currently configured elevation range
// (#168). The frontend calls this on page load to decide the corrected
// view's checkbox availability -- disabled, with the `Err` reason here as
// its `title`, rather than offered and failing on the first toggle -- and
// again on toggle, to pick up an elevation-range edit made since the page
// loaded.
pub async fn dataset_topo_geometry(
    State(state): State<Arc<AppState>>,
    Path(radargram_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let catalog = state.catalog();
    let entry = lookup_dataset(&catalog, &radargram_id)?;
    let elevation_range = entry.elevation_range();
    let radargram_id = entry.radargram_id.to_string();

    let radargram = open_radargram(&catalog, &radargram_id)?;

    let readers = state.render_config().open_readers;
    let geometry = tokio::task::spawn_blocking(move || {
        with_locked_service(&readers, &radargram, |service| {
            service
                .topo_geometry(elevation_range)
                .map_err(topo_unavailable_error)
        })
    })
    .await
    .map_err(|e| ApiError::internal("render_task_failed", format!("Render task failed: {e}")))??;

    Ok(Json(TopoGeometryJson {
        dz: geometry.dz,
        elevation_top: geometry.elevation_top,
        source_height: geometry.source_height,
        raster_height: geometry.raster_height,
        shift: geometry.shift.to_vec(),
        fingerprint: geometry.fingerprint(),
        range: TopoRangeJson {
            min: geometry.range.min,
            max: geometry.range.max,
        },
        diagnostics: TopoDiagnosticsJson {
            suspect: geometry.diagnostics.suspect,
            full_span: geometry.diagnostics.full_span,
            robust_span: geometry.diagnostics.robust_span,
            ratio: geometry.diagnostics.ratio,
            finite_count: geometry.diagnostics.finite_count,
            interpolated_count: geometry.diagnostics.interpolated_count,
            clamped_count: geometry.diagnostics.clamped_count,
            cropped_rows: geometry.diagnostics.cropped_rows,
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::{
        antenna_value, build_metadata_entries, f32_to_f64_exact, format_datetime_for_display,
        format_rounded, prettify_label, ApiError, SurveyFacts, RENDER_BUSY_RETRY_AFTER_SECS,
    };
    use axum::http::{header, StatusCode};
    use axum::response::IntoResponse;

    #[test]
    fn service_unavailable_carries_a_retry_after_hint() {
        // A 503 without Retry-After leaves the client guessing how long
        // to back off. The envelope still carries the code and message.
        let response = ApiError::service_unavailable("render_busy", "busy")
            .with_header(
                header::RETRY_AFTER,
                RENDER_BUSY_RETRY_AFTER_SECS.to_string(),
            )
            .into_response();

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response.headers().get(header::RETRY_AFTER).unwrap(),
            &RENDER_BUSY_RETRY_AFTER_SECS.to_string()
        );
    }

    #[test]
    fn only_a_fired_interrupt_becomes_an_interrupted_error() {
        use crate::render::interrupt::Interrupt;
        // Unfired: the render failed for its own reason, which the caller
        // reports as it would have before #473.
        assert!(super::interrupted_error(&Interrupt::never()).is_none());
        let timed_out =
            super::interrupted_error(&Interrupt::never().with_deadline(std::time::Duration::ZERO))
                .unwrap()
                .into_response();
        assert_eq!(timed_out.status(), StatusCode::SERVICE_UNAVAILABLE);
        let (interrupt, guard) = Interrupt::on_drop();
        drop(guard);
        assert!(super::interrupted_error(&interrupt).is_some());
    }

    #[test]
    fn or_internal_is_a_500_with_the_errors_own_message() {
        use super::OrInternal;

        let failed: Result<(), String> = Err("disk full".to_string());
        let error = failed.or_internal("write_failed").unwrap_err();
        assert_eq!(error.status_code(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(error.code, "write_failed");
        assert_eq!(error.message(), "disk full");

        let failed: Result<(), std::io::Error> = Err(std::io::Error::other("no such file"));
        assert_eq!(
            failed.or_internal("read_failed").unwrap_err().message(),
            "no such file"
        );

        assert!(matches!(Ok::<_, String>(7).or_internal("unused"), Ok(7)));
    }

    #[test]
    fn errors_without_extra_headers_are_unaffected() {
        let response = ApiError::internal("boom", "went wrong").into_response();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(response.headers().get(header::RETRY_AFTER).is_none());
    }

    #[test]
    fn display_datetime_drops_subsecond_noise() {
        // The real shape written by export.rs: nanosecond precision plus a numeric offset.
        assert_eq!(
            format_datetime_for_display("2026-08-26T20:57:41.407887786+00:00"),
            "2026-08-26 20:57"
        );
    }

    #[test]
    fn display_datetime_handles_z_suffix_and_whole_seconds() {
        assert_eq!(
            format_datetime_for_display("2020-01-01T00:00:00Z"),
            "2020-01-01 00:00"
        );
    }

    #[test]
    fn display_datetime_falls_back_to_the_raw_value() {
        // A file from a future or third-party writer should still show
        // something rather than an empty cell.
        assert_eq!(
            format_datetime_for_display("not a datetime"),
            "not a datetime"
        );
        assert_eq!(format_datetime_for_display(""), "");
    }

    #[test]
    fn f32_widening_recovers_the_shortest_decimal() {
        // The exact reported artifact: 0.168_f32 cast plainly to f64
        // reads back as 0.16799999773502350.
        assert_eq!(f32_to_f64_exact(0.168_f32), 0.168_f64);
    }

    #[test]
    fn prettify_label_strips_ridal_prefix_and_title_cases() {
        assert_eq!(
            prettify_label("ridal_processing_datetime"),
            "Processing datetime"
        );
        assert_eq!(prettify_label("original_filepaths"), "Original filepaths");
        assert_eq!(prettify_label("crs"), "CRS");
    }

    #[test]
    fn format_rounded_trims_to_four_decimals() {
        assert_eq!(format_rounded(0.168_f32 as f64), "0.168");
        assert_eq!(format_rounded(5.0), "5");
        assert_eq!(format_rounded(1.0 / 3.0), "0.3333");
        assert_eq!(format_rounded(-0.00001), "0");
    }

    #[test]
    fn metadata_entries_merge_units_and_start_stop_and_curate_order() {
        let raw: serde_json::Map<String, serde_json::Value> = serde_json::json!({
            "ridal_radargram_id": "dronbreen-2022",
            "ridal_group_name": "Drønbreen",
            "ridal_group_id": "dronbreen",
            "ridal_processing_datetime": "2026-08-26T20:57:41.407887786+00:00",
            "ridal_version": "ridal version 0.5.2 by Erik Schytt Mannerfelt",
            "ridal_recipe": "{\"format\":1,\"steps\":[]}",
            "ridal_recipe_hash": "abc123",
            "start_datetime": "2022-03-29T00:00:00Z",
            "stop_datetime": "2022-03-29T01:00:00Z",
            "time_interval": 0.3,
            "time_interval_unit": "s",
            "processing_log": "step 1 (duration: 1s):\tdid a thing",
            "processing_steps": ["step 1"],
            "ridal_user_metadata_json": "{}",
            "original_filepaths": ["a.rd3", "b.rd3"],
            "Conventions": "CF-1.7",
            "crs": "EPSG:32633",
            "antenna": "25 MHz RTA=11",
            "antenna_frequency": 25.0,
            "antenna_frequency_unit": "MHz",
        })
        .as_object()
        .unwrap()
        .clone();

        let survey = SurveyFacts {
            trace_spacing: Some(0.7372),
            speed: Some(3.71),
        };
        let entries = build_metadata_entries(&raw, (400, 1200), "0123456789abcdef", survey);
        let by_label: std::collections::HashMap<&str, &str> = entries
            .iter()
            .map(|e| (e.label.as_str(), e.value.as_str()))
            .collect();

        assert_eq!(
            by_label["Start/stop datetime"],
            "2022-03-29 00:00 / 2022-03-29 01:00"
        );
        assert_eq!(by_label["Time interval"], "0.3 (s)");
        assert_eq!(by_label["Shape (samples \u{d7} traces)"], "400 \u{d7} 1200");
        assert_eq!(by_label["Group name"], "Drønbreen");
        assert_eq!(by_label["Group ID"], "dronbreen");
        // ridal_processing_datetime gets the same display formatting as
        // start/stop, not the raw nanosecond-precision RFC3339 string.
        assert_eq!(by_label["Processing datetime"], "2026-08-26 20:57");
        // The full revision checksum: a server-computed fingerprint, never
        // a file attribute, so it must come from the explicit parameter,
        // not from `raw`.
        assert_eq!(by_label["Revision"], "0123456789abcdef");
        // ridal_version gets a clearer label than the generic strip-prefix
        // rule would produce ("Version" reads as the radargram's own).
        assert_eq!(
            by_label["Ridal version"],
            "ridal version 0.5.2 by Erik Schytt Mannerfelt"
        );
        // Merged-unit and internal-use attributes must not also appear as
        // their own separate rows.
        assert!(!by_label.contains_key("Time interval unit"));
        assert!(!by_label.contains_key("Processing log"));
        assert!(!by_label.contains_key("Processing steps"));
        assert!(!by_label.contains_key("User metadata json"));
        // Unbounded (could be many long paths) and always-constant
        // attributes get their own handling elsewhere, not a curated row.
        assert!(!by_label.contains_key("Original filepaths"));
        assert!(!by_label.contains_key("Conventions"));
        // The frequency is in the antenna row, not one of its own (#412).
        assert_eq!(by_label["Antenna"], "25 MHz RTA=11 (parsed as 25 MHz)");
        assert!(!by_label.contains_key("Antenna frequency"));
        assert_eq!(by_label["Median trace spacing"], "0.74 (m)");
        assert_eq!(by_label["Median survey speed"], "13.4 (km/h)");
        // The recipe is for Ridal; its hash is the row a person needs.
        assert!(!by_label.contains_key("Recipe"));
        assert_eq!(by_label["Recipe hash"], "abc123");

        // Identity tier (radargram ID, revision) sorts ahead of
        // acquisition (CRS).
        let id_pos = entries
            .iter()
            .position(|e| e.label == "Radargram id")
            .unwrap();
        let revision_pos = entries.iter().position(|e| e.label == "Revision").unwrap();
        let crs_pos = entries.iter().position(|e| e.label == "CRS").unwrap();
        assert!(id_pos < revision_pos);
        assert!(revision_pos < crs_pos);
        // The survey's medians close the acquisition tier.
        let speed_pos = entries
            .iter()
            .position(|e| e.label == "Median survey speed")
            .unwrap();
        let version_pos = entries
            .iter()
            .position(|e| e.label == "Ridal version")
            .unwrap();
        assert!(crs_pos < speed_pos && speed_pos < version_pos);

        // Without the survey's facts, no rows rather than empty ones.
        let entries = build_metadata_entries(&raw, (400, 1200), "r", SurveyFacts::default());
        assert!(!entries.iter().any(|e| e.label.starts_with("Median")));
    }

    #[test]
    fn the_antenna_row_says_what_frequency_it_was_processed_as() {
        let raw = |pairs: serde_json::Value| pairs.as_object().unwrap().clone();
        let mut recipe = crate::recipe::Recipe {
            format: 1,
            core_version: crate::recipe::CORE_PROCESSING_VERSION,
            bundles: vec![],
            dem: None,
            dem_resampling: crate::dem::Resampling::Bilinear,
            crs: "EPSG:32633".to_string(),
            medium_velocity: 0.168,
            antenna_mhz_override: None,
            antenna_separation_override: None,
            date_override: None,
            sampling_mhz_override: None,
            altitude_offset_m_override: None,
            steps: vec![],
        };
        // Read from the name.
        let parsed = raw(serde_json::json!({
            "antenna_frequency": 100.0,
            "ridal_recipe": recipe.to_json(),
        }));
        assert_eq!(
            antenna_value("100 MHz unshielded", &parsed),
            "100 MHz unshielded (parsed as 100 MHz)"
        );
        // Given in its place.
        recipe.antenna_mhz_override = Some(50.);
        let overridden = raw(serde_json::json!({
            "antenna_frequency": 50.0,
            "ridal_recipe": recipe.to_json(),
        }));
        assert_eq!(
            antenna_value("RTA unshielded", &overridden),
            "RTA unshielded (overridden: 50 MHz)"
        );
        // A file from before either.
        assert_eq!(
            antenna_value("100 MHz", &raw(serde_json::json!({}))),
            "100 MHz"
        );
    }

    #[test]
    fn the_effective_antenna_separation_is_in_the_separation_row() {
        let raw = serde_json::json!({
            "antenna_separation": 4.0,
            "antenna_separation_unit": "m",
            "antenna_separation_effective": 0.0,
            "antenna_separation_effective_unit": "m",
        })
        .as_object()
        .unwrap()
        .clone();
        let entries = build_metadata_entries(&raw, (1, 1), "r", SurveyFacts::default());
        let by_label: std::collections::HashMap<_, _> = entries
            .iter()
            .map(|e| (e.label.as_str(), e.value.as_str()))
            .collect();
        assert_eq!(by_label["Antenna separation"], "4 (m) (effective: 0 m)");
        assert!(!entries.iter().any(|e| e.label.contains("ffective")));

        // A file without it says the separation alone.
        let mut before = raw.clone();
        before.remove("antenna_separation_effective");
        before.remove("antenna_separation_effective_unit");
        let entries = build_metadata_entries(&before, (1, 1), "r", SurveyFacts::default());
        let row = entries
            .iter()
            .find(|e| e.label == "Antenna separation")
            .unwrap();
        assert_eq!(row.value, "4 (m)");
    }
}
