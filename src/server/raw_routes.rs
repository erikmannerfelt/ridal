//! Raw files and radargram sources (#382, phase 4).
//!
//! ```text
//! POST   /api/v1/raw?filename=…          upload one file; answers its blake3
//! POST   /api/v1/raw?upload=…            store one sent in chunks (#396)
//! GET    /api/v1/raw/{blake3}            download a stored file
//! GET    /api/v1/sources                 which radargram ids have raw data
//! GET    /api/v1/sources/{radargram_id}  what a radargram is made from
//! GET    /api/v1/sources/{radargram_id}/raw.zip  its raw files, as one zip (#460)
//! PUT    /api/v1/sources/{radargram_id}  set or switch it, and read each recording
//! DELETE /api/v1/sources/{radargram_id}  forget it
//! ```
//!
//! DEMs, which a source links to by id, are [`super::dem_routes`].
//!
//! A source is keyed by radargram id, not by a served radargram, so one can
//! be set for an id that has no processed file yet: that is where server
//! processing starts. The files themselves live in [`crate::project::raw`].

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};

use super::app::AppState;
use super::auth::Caller;
use super::interp_routes::{expectation_from, parse_radargram, readable_project};
use super::needs::{Needs, Who};
use super::openapi::NetcdfFile;
use super::routes::{ApiError, ErrorBody, OrInternal};
use crate::project::raw::{self, NamedFile, Source, SourceNames};
use crate::project::roles::{DownloadScope, Role};
use crate::project::store::{StoreError, Version};

pub(super) fn project_for<'a>(
    state: &'a AppState,
    caller: &Caller,
    action: &str,
) -> Result<&'a crate::project::Project, ApiError> {
    caller.require(Role::Operator, action)?;
    state.project.as_ref().ok_or_else(|| {
        ApiError::conflict(
            "not_a_project",
            "This catalog is not a Ridal project, so there is nowhere to keep raw \
             data. Run `ridal project init` in the directory you are serving, then \
             restart.",
        )
    })
}

pub(super) fn store_error(error: &StoreError) -> ApiError {
    match error {
        StoreError::Conflict { .. } => {
            ApiError::precondition_failed("version_conflict", error.to_string())
        }
        _ => ApiError::internal("store_failed", error.to_string()),
    }
}

fn with_etag(version: &Version) -> [(header::HeaderName, String); 1] {
    [(header::ETAG, version.to_string())]
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct UploadQuery {
    /// The file's name, which says what it is to its recording
    /// (`DAT_0001_A1.rd3`). Required, unless `upload` is given, whose name
    /// it is otherwise.
    pub filename: Option<String>,
    /// A finished upload sent in chunks (`POST /api/v1/uploads`), to store in
    /// place of a request body, which is then left empty.
    pub upload: Option<String>,
}

/// `POST /api/v1/raw`: the file was stored, or was already.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct StoredFile {
    pub name: String,
    pub blake3: String,
    pub bytes: u64,
}

/// Upload one raw file as the request body, or store one sent in chunks
/// (`upload`). `filename` is required for a body, since a file's name says what
/// it is to its recording (`DAT_0001_A1.rd3`). Uploading a file the project
/// already has stores nothing new.
#[utoipa::path(
    post,
    path = "/api/v1/raw",
    tag = "Raw data",
    params(UploadQuery),
    request_body(content = NetcdfFile, content_type = "application/octet-stream", description = "The file."),
    responses(
        (status = 201, description = "Stored, or already there.", body = StoredFile),
        (status = 400, description = "`filename_required`.", body = ErrorBody),
        (status = 404, description = "`no_such_upload`.", body = ErrorBody),
        (status = 409, description = "`upload_incomplete` or `upload_busy`.", body = ErrorBody),
        (status = 413, description = "`project_full`: the project's size limit would be exceeded.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Operator))))),
)]
pub async fn upload_raw_file(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Query(query): Query<UploadQuery>,
    headers: HeaderMap,
    body: axum::body::Body,
) -> Result<impl IntoResponse, ApiError> {
    let project = project_for(&state, &caller, "upload raw data")?;
    let claimed = query
        .upload
        .as_deref()
        .map(|id| super::upload_routes::claim(&state, project, &caller, id))
        .transpose()?;
    let name = query
        .filename
        .or_else(|| claimed.as_ref().map(|c| c.upload.name.clone()))
        .ok_or_else(|| {
            ApiError::bad_request(
                "filename_required",
                "Say what the file is called with `?filename=`: its name is what tells \
             Ridal what it is to its recording.",
            )
        })?;
    // The same measure as a radargram upload, under the same lock, so that
    // the two kinds of upload cannot each see room for one file. The lock is
    // not held while the body streams (#396): a multi-GB file over a slow
    // link would otherwise hold up every other upload, removal and replace
    // in the project for as long as it takes. The room is checked again
    // under the lock before the file is installed instead.
    let cap = project.max_bytes();
    let room = {
        let _lifecycle = state.lifecycle_lock().await;
        let room = cap.saturating_sub(project.size_bytes());
        let declared = super::upload_routes::declared_length(&headers, claimed.as_ref());
        if declared.is_some_and(|declared| declared > room) {
            return Err(super::lifecycle_routes::too_large(
                declared.unwrap_or_default(),
                room,
                cap,
            ));
        }
        room
    };
    let incoming = raw::incoming_path(project.data_dir()).or_internal("upload_failed")?;
    let cleanup = super::lifecycle_routes::TempFile(incoming.clone());
    // A body stops at `room`, so a wrong Content-Length cannot overfill.
    let bytes = super::upload_routes::receive(claimed, project, body, &incoming, room, cap).await?;
    // Outside the lock: a file of several GB takes a while to hash.
    let hashed = {
        let incoming = incoming.clone();
        tokio::task::spawn_blocking(move || crate::recipe::hash_file(&incoming))
            .await
            .or_internal("upload_failed")?
            .or_internal("upload_failed")?
    };

    let lifecycle = state.lifecycle_lock().await;
    // The project's size includes this upload's own `.part` file, which is
    // what is being asked about, so it is taken out rather than counted
    // twice. Other uploads still streaming are counted: of two that each
    // fit alone, the first to finish is installed.
    let room = cap.saturating_sub(project.size_bytes().saturating_sub(bytes));
    if bytes > room {
        // Removed before the lock is let go, so the next upload to finish
        // does not count this one's file too.
        drop(cleanup);
        return Err(super::lifecycle_routes::too_large(bytes, room, cap));
    }
    let data_dir = project.data_dir().to_path_buf();
    let stored = tokio::task::spawn_blocking(move || {
        raw::install_hashed(&data_dir, &incoming, &name, &hashed.blake3)
    })
    .await
    .or_internal("upload_failed")?
    .or_internal("upload_failed")?;
    cleanup.installed();
    drop(lifecycle);
    Ok((
        StatusCode::CREATED,
        Json(StoredFile {
            name: stored.name,
            blake3: stored.blake3,
            bytes,
        }),
    ))
}

/// A stored raw file.
#[utoipa::path(
    get,
    path = "/api/v1/raw/{blake3}",
    tag = "Raw data",
    responses(
        (status = 200, description = "The file, as an attachment.", content_type = "application/octet-stream"),
        (status = 404, description = "`no_such_file`.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::download(DownloadScope::All)))),
)]
pub async fn download_raw_file(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path(hash): Path<String>,
) -> Result<Response, ApiError> {
    // Raw data is taken away under the same scope as the processed file.
    caller.require_download(DownloadScope::All, "raw data")?;
    let project = readable_project(&state)?;
    let path = raw::file_path(project.data_dir(), &hash)
        .filter(|path| path.is_file())
        .ok_or_else(|| {
            ApiError::not_found("no_such_file", "This project has no file with that hash.")
        })?;
    let file = tokio::fs::File::open(&path)
        .await
        .or_internal("raw_open_failed")?;
    let length = file
        .metadata()
        .await
        .map(|m| m.len())
        .or_internal("raw_stat_failed")?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (header::CONTENT_LENGTH, length.to_string()),
        ],
        axum::body::Body::from_stream(tokio_util::io::ReaderStream::new(file)),
    )
        .into_response())
}

/// A file name to put in a `Content-Disposition` header: a stored name is
/// whatever an uploader called the file, and a quote or a control character
/// in it would end the header's value early.
pub(super) fn header_filename(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c == '"' || c == '\\' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect()
}

/// What a zip entry holds: a stored file, or a recording's sidecar,
/// written from the overrides the source keeps.
enum ZipContent {
    Stored(std::path::PathBuf),
    Text(String),
}

/// Where each of a source's files goes in its zip, and what it holds.
///
/// Under a directory named after the radargram, so that unpacking two zips
/// side by side keeps them apart. A merged source has one numbered
/// directory per recording, in merge order, as [`raw::materialize`] lays
/// them out to be read: two recordings may share file names. A recording
/// with overrides gets its `<stem>.ridal.toml` beside it, so the files
/// unpacked are read as the source is.
fn source_zip_entries(
    data_dir: &std::path::Path,
    id: &crate::identity::RadargramId,
    source: &Source,
) -> Result<Vec<(String, ZipContent)>, ApiError> {
    let merged = source.bundles.len() > 1;
    let mut entries = Vec::new();
    // As the recordings are read: with the source's sampling frequency and
    // date in each one's sidecar.
    for (index, bundle) in source.bundles_to_read().iter().enumerate() {
        let in_zip = |name: &str| {
            if merged {
                format!("{id}/{}/{name}", index + 1)
            } else {
                format!("{id}/{name}")
            }
        };
        if let Some(overrides) = &bundle.overrides {
            let header = bundle
                .files
                .iter()
                .find(|f| f.role == crate::recipe::FileRole::Header)
                .ok_or_else(|| {
                    ApiError::internal(
                        "source_read_failed",
                        format!("A recording of '{id}' has no header."),
                    )
                })?;
            let stem = std::path::Path::new(&header.file.name)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            entries.push((
                in_zip(&format!("{stem}{}", crate::sidecar::SIDECAR_SUFFIX)),
                ZipContent::Text(crate::sidecar::to_toml(overrides)),
            ));
        }
        for file in &bundle.files {
            let name = raw::plain_name(&file.file.name).or_internal("source_read_failed")?;
            let stored = raw::file_path(data_dir, &file.file.blake3)
                .filter(|path| path.is_file())
                .ok_or_else(|| {
                    ApiError::internal(
                        "raw_missing",
                        format!(
                            "{name} ({}) of '{id}' is not stored in this project.",
                            file.file.blake3
                        ),
                    )
                })?;
            entries.push((in_zip(name), ZipContent::Stored(stored)));
        }
    }
    Ok(entries)
}

/// What a zip being written sends on: the response body, in chunks.
struct ChannelWriter {
    sender: tokio::sync::mpsc::Sender<std::io::Result<axum::body::Bytes>>,
    buffer: Vec<u8>,
}

impl ChannelWriter {
    /// Large enough that a raw file of several GB is not millions of
    /// messages, small enough that a slow reader holds back little.
    const CHUNK: usize = 256 * 1024;

    fn send(&mut self) -> std::io::Result<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        let chunk = std::mem::replace(&mut self.buffer, Vec::with_capacity(Self::CHUNK));
        // Fails only once the response is gone, as when the download is
        // cancelled, which is what stops the writing.
        self.sender
            .blocking_send(Ok(chunk.into()))
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::BrokenPipe))
    }
}

impl std::io::Write for ChannelWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.buffer.extend_from_slice(bytes);
        if self.buffer.len() >= Self::CHUNK {
            self.send()?;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.send()
    }
}

/// Write `entries` as a zip into `writer`, each file stored as it is.
///
/// Stored, not deflated: raw radar data is mostly noise to a compressor,
/// and a file of several GB is not worth the CPU. Zip64 throughout, since
/// a stream cannot go back to widen a header once a file turns out large.
fn write_zip(entries: &[(String, ZipContent)], writer: impl std::io::Write) -> std::io::Result<()> {
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .large_file(true);
    let mut zip = zip::ZipWriter::new_stream(writer);
    for (name, content) in entries {
        let path = match content {
            ZipContent::Stored(path) => path,
            ZipContent::Text(text) => {
                zip.start_file(name.as_str(), options)
                    .map_err(std::io::Error::other)?;
                std::io::Write::write_all(&mut zip, text.as_bytes())?;
                continue;
            }
        };
        let mut file = std::fs::File::open(path)?;
        // When the file was stored, which is when it was uploaded: what a
        // stored file has to say about its age. Left at the format's
        // 1980 where that cannot be read or put in a zip's date.
        let stored_at = file
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| {
                let t = crate::datetime::from_system_time(t);
                let (year, month, day) = crate::datetime::date_parts(crate::datetime::utc_date(t));
                let (hour, minute, second) = crate::datetime::utc_time_parts(t);
                zip::DateTime::from_date_and_time(
                    u16::try_from(year).ok()?,
                    month as u8,
                    day as u8,
                    hour as u8,
                    minute as u8,
                    second as u8,
                )
                .ok()
            });
        let options = match stored_at {
            Some(time) => options.last_modified_time(time),
            None => options,
        };
        zip.start_file(name.as_str(), options)
            .map_err(std::io::Error::other)?;
        std::io::copy(&mut file, &mut zip)?;
    }
    let mut inner = zip.finish().map_err(std::io::Error::other)?.into_inner();
    inner.flush()
}

/// A radargram's raw files as one zip, laid out as they were uploaded: under
/// a directory named after the radargram, and with one numbered directory
/// per recording, in merge order, when there are several. The DEM it links
/// to is not included; that is `GET /api/v1/dems/{dem}/file`.
#[utoipa::path(
    get,
    path = "/api/v1/sources/{radargram_id}/raw.zip",
    tag = "Raw data",
    responses(
        (status = 200, description = "The zip, as an attachment.", content_type = "application/zip"),
        (status = 404, description = "`no_source`.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::download(DownloadScope::All)))),
)]
// Streamed as it is written (#460): a merged source can be several GB, so
// neither memory nor a temporary copy on disk is the place to build it.
pub async fn download_source(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path(radargram_id): Path<String>,
) -> Result<Response, ApiError> {
    caller.require_download(DownloadScope::All, "raw data")?;
    let project = readable_project(&state)?;
    let id = parse_radargram(&radargram_id)?;
    let (source, _) = raw::read_source(project.documents(), &id)
        .or_internal("source_read_failed")?
        .ok_or_else(|| {
            ApiError::not_found(
                "no_source",
                format!("'{id}' has no raw data in this project."),
            )
        })?;
    // Every file is found before the response starts, so a missing one is
    // an error status rather than a zip cut short.
    let entries = source_zip_entries(project.data_dir(), &id, &source)?;

    let (sender, receiver) = tokio::sync::mpsc::channel(4);
    tokio::task::spawn_blocking(move || {
        let mut writer = ChannelWriter {
            sender: sender.clone(),
            buffer: Vec::with_capacity(ChannelWriter::CHUNK),
        };
        if let Err(e) = write_zip(&entries, &mut writer) {
            // An error item ends the body unfinished, which the client
            // sees as a failed download rather than a short, valid zip.
            if e.kind() != std::io::ErrorKind::BrokenPipe {
                let _ = sender.blocking_send(Err(e));
            }
        }
    });
    let body = futures_util::stream::unfold(receiver, |mut receiver| async move {
        receiver.recv().await.map(|chunk| (chunk, receiver))
    });
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip".to_string()),
            super::routes::attachment(&format!("{id}-raw.zip")),
        ],
        axum::body::Body::from_stream(body),
    )
        .into_response())
}

/// `GET /api/v1/sources`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct SourceList {
    /// Sorted. Served or not: raw data uploaded for a radargram that has
    /// not been processed yet is listed too.
    pub radargram_ids: Vec<String>,
    /// The names each source gives its radargram until it is served, for
    /// those that give any (#382 phase 7).
    pub names: std::collections::BTreeMap<String, SourceNames>,
}

/// The ids of every radargram the project has raw data for, whether or not it
/// has been processed yet, and the names each source gives its radargram until
/// it is served.
#[utoipa::path(
    get,
    path = "/api/v1/sources",
    tag = "Raw data",
    responses(
        (status = 200, description = "The sources.", body = SourceList),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
pub async fn list_sources(
    State(state): State<Arc<AppState>>,
    caller: Caller,
) -> Result<Json<SourceList>, ApiError> {
    caller.require(Role::Viewer, "see which radargrams have raw data")?;
    let project = readable_project(&state)?;
    let mut radargram_ids =
        raw::source_ids(project.documents()).or_internal("source_read_failed")?;
    radargram_ids.sort();
    let mut names = std::collections::BTreeMap::new();
    for id in &radargram_ids {
        let Ok(id) = crate::identity::RadargramId::new(id) else {
            continue;
        };
        if let Some((Source { names: Some(n), .. }, _)) =
            raw::read_source(project.documents(), &id).or_internal("source_read_failed")?
        {
            names.insert(id.to_string(), n);
        }
    }
    Ok(Json(SourceList {
        radargram_ids,
        names,
    }))
}

/// `GET`/`PUT /api/v1/sources/{radargram_id}`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct SourceView {
    pub radargram_id: String,
    #[schema(value_type = raw::SourceDocument)]
    pub source: Source,
    /// What each recording's header and positions say, in merge order.
    /// Only `PUT` reads the recordings; `GET` leaves this empty.
    pub recordings: Vec<crate::inspect::InfoRecord>,
    /// The keys of `overrides` that do not apply to every one of its
    /// recordings, which a `PUT` giving them refuses, each with why not.
    #[schema(value_type = BTreeMap<String, String>)]
    pub not_applicable: BTreeMap<&'static str, &'static str>,
}

impl SourceView {
    pub fn new(
        radargram_id: String,
        source: Source,
        recordings: Vec<crate::inspect::InfoRecord>,
    ) -> Self {
        Self {
            not_applicable: source.not_applicable(),
            radargram_id,
            source,
            recordings,
        }
    }
}

/// What the radargram is made from, with an `ETag`.
#[utoipa::path(
    get,
    path = "/api/v1/sources/{radargram_id}",
    tag = "Raw data",
    responses(
        (status = 200, description = "Its source.", body = SourceView),
        (status = 404, description = "`no_source`.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Anyone)))),
)]
pub async fn get_source(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path(radargram_id): Path<String>,
) -> Result<Response, ApiError> {
    caller.require(Role::Viewer, "see what a radargram is made from")?;
    let project = readable_project(&state)?;
    let id = parse_radargram(&radargram_id)?;
    let (source, version) = raw::read_source(project.documents(), &id)
        .or_internal("source_read_failed")?
        .ok_or_else(|| {
            ApiError::not_found(
                "no_source",
                format!("'{id}' has no raw data in this project."),
            )
        })?;
    Ok((
        with_etag(&version),
        Json(SourceView::new(id.to_string(), source, Vec::new())),
    )
        .into_response())
}

/// The body of `PUT /api/v1/sources/{radargram_id}`.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct SourceBody {
    /// The recordings, in merge order, each the files it is made of by name
    /// and hash, as `POST /api/v1/raw` answered. Which file is the header,
    /// the data and the positions is read from the names. A
    /// `<stem>.ridal.toml` among them is the recording's sidecar: its
    /// overrides are kept as the bundle's `overrides`, and the file itself
    /// is not. A recording given without one keeps the overrides it had,
    /// when it is made of the same files; an empty sidecar removes them.
    pub recordings: Vec<Vec<NamedFile>>,
    /// Which part of its file each recording is, in the order of
    /// `recordings`: a line of an IceRadar file or a channel of a GSSI file
    /// that holds several, as the ingest plan's recordings give it. Empty
    /// (the default) reads every recording as its whole file, which a file
    /// of several lines or channels cannot be.
    #[serde(default)]
    pub parts: Vec<crate::formats::Part>,
    /// An EPSG code, such as `EPSG:32633`. Without it, the positions go in
    /// the UTM zone that suits them best.
    #[serde(default)]
    pub crs: Option<String>,
    /// One of the project's DEMs, by id (`GET /api/v1/dems`).
    #[serde(default)]
    pub dem: Option<String>,
    /// Values for every recording, by the keys of a sidecar's
    /// `[overrides]`, which take precedence over what each recording's
    /// sidecar and files say: `antenna_mhz`, `sampling_mhz` and `date` for
    /// files that do not record them (VIRL records none), or an
    /// `altitude_offset_m` to add to every altitude of the recordings' own
    /// positions. A `date` is only for recordings whose positions record
    /// a time of day (IceRadar, pulseEKKO and VIRL), and an
    /// `altitude_offset_m` not for those whose positions are a
    /// `.coords.csv`.
    #[serde(default)]
    pub overrides: crate::sidecar::Overrides,
    /// Deprecated: `overrides.antenna_mhz`. Giving a key both ways is
    /// refused.
    #[serde(default)]
    pub antenna_mhz: Option<f32>,
    /// Deprecated: `overrides.antenna_separation_m`.
    #[serde(default)]
    pub antenna_separation: Option<f32>,
    /// Deprecated: `overrides.sampling_mhz`.
    #[serde(default)]
    pub sampling_mhz: Option<f32>,
    /// Deprecated: `overrides.date`, as `YYYY-MM-DD`.
    #[serde(default)]
    pub date: Option<String>,
    /// Deprecated: `overrides.altitude_offset_m`.
    #[serde(default)]
    pub altitude_offset_m: Option<f32>,
    /// What to call the radargram until it is served (#382 phase 7).
    /// Absent keeps what the source had; `null` removes it.
    #[serde(default, deserialize_with = "super::preference_routes::present")]
    pub names: Option<Option<SourceNames>>,
}

/// `names` as a source keeps them: a display name, and a group whose id is
/// derived from its name unless given. Every part empty is none.
pub(super) fn source_names(names: SourceNames) -> Result<Option<SourceNames>, ApiError> {
    let display_name = names
        .display_name
        .as_deref()
        .and_then(crate::identity::DisplayName::from_input);
    if names.group_id.is_some()
        && names
            .group_name
            .as_deref()
            .and_then(crate::identity::GroupName::from_input)
            .is_none()
    {
        return Err(ApiError::bad_request(
            "group_id_without_name",
            "A group id is the URL-safe form of a group's name, so give the name too.",
        ));
    }
    let group = crate::identity::resolve_group(
        names.group_name.as_deref(),
        names.group_id.as_deref(),
        None,
        None,
    )
    .map_err(|e| ApiError::bad_request("invalid_group_id", e))?;
    if display_name.is_none() && group.is_none() {
        return Ok(None);
    }
    Ok(Some(SourceNames {
        display_name: display_name.map(|n| n.to_string()),
        group_name: group.as_ref().map(|(name, _)| name.to_string()),
        group_id: group.map(|(_, id)| id.to_string()),
    }))
}

/// An antenna override: a positive number, or the files are read as
/// though it were, and every draft from them fails or comes out wrong.
/// The overrides a source body gives: `overrides`, and the deprecated
/// per-key fields, each checked. A key given both ways is refused rather
/// than one taking precedence, as on the command line (#559).
fn source_overrides(body: &SourceBody) -> Result<crate::sidecar::Overrides, ApiError> {
    let per_key = crate::sidecar::Overrides {
        antenna_mhz: body.antenna_mhz,
        antenna_separation_m: body.antenna_separation,
        sampling_mhz: body.sampling_mhz,
        date: body.date.as_deref().map(source_date).transpose()?,
        altitude_offset_m: body.altitude_offset_m,
    };
    for ((key, old), (_, new)) in per_key.entries().into_iter().zip(body.overrides.entries()) {
        if old.is_some() && new.is_some() {
            return Err(ApiError::bad_request(
                "override_given_twice",
                format!("{key} is given both in overrides and on its own; give it in overrides."),
            ));
        }
    }
    let overrides = per_key.under(body.overrides);
    antenna_override(
        overrides.antenna_mhz,
        "invalid_antenna_mhz",
        "antenna frequency (MHz)",
    )?;
    antenna_override(
        overrides.antenna_separation_m,
        "invalid_antenna_separation",
        "antenna separation (m)",
    )?;
    antenna_override(
        overrides.sampling_mhz,
        "invalid_sampling_mhz",
        "sampling frequency (MHz)",
    )?;
    if overrides.altitude_offset_m.is_some_and(|m| !m.is_finite()) {
        return Err(ApiError::bad_request(
            "invalid_altitude_offset",
            "The altitude offset (m) must be a number, or empty to use the recorded altitudes.",
        ));
    }
    // Every other key, by its kind in `OVERRIDE_KEYS`.
    overrides
        .check()
        .map_err(|e| ApiError::bad_request("invalid_override", e))?;
    Ok(overrides)
}

pub(super) fn antenna_override(
    value: Option<f32>,
    code: &'static str,
    what: &str,
) -> Result<Option<f32>, ApiError> {
    match value {
        Some(v) if !(v.is_finite() && v > 0.) => Err(ApiError::bad_request(
            code,
            format!("The {what} must be a positive number, not {v}."),
        )),
        _ => Ok(value),
    }
}

/// A source's CRS, as an EPSG code: `EPSG:32633` ([`raw::epsg_code`]).
fn source_crs(text: &str) -> Result<String, ApiError> {
    raw::epsg_code(text).ok_or_else(|| {
        ApiError::bad_request(
            "invalid_crs",
            format!("'{text}' is not an EPSG code; write it as `EPSG:32633`."),
        )
    })
}

/// Set or switch what the radargram is made from. Every recording is read
/// before anything is saved, and what its header and positions say is in the
/// answer. Recordings that cannot be merged into one radargram (different CRS,
/// antenna frequency, time window or antenna separation) are refused. Every
/// draft and batch made from the source uses its CRS, DEM, antenna overrides,
/// sampling frequency and date, and changing them makes what was processed
/// without them `stale`.
/// Takes `If-Match`.
#[utoipa::path(
    put,
    path = "/api/v1/sources/{radargram_id}",
    tag = "Raw data",
    request_body = SourceBody,
    responses(
        (status = 200, description = "The source as saved, with its `ETag`.", body = SourceView),
        (status = 400, description = "`recordings_not_mergeable`, `source_unreadable` (such as a DEM that does not cover the recordings, a file of several lines or channels without `parts`, or a part its file does not have), `antenna_frequency_unknown`, `sampling_frequency_unknown` or `date_unknown` (files that do not record it, such as VIRL's, without `antenna_mhz`, `sampling_mhz` or `date`), `invalid_antenna_mhz`, `invalid_antenna_separation`, `invalid_sampling_mhz`, `invalid_date` (not YYYY-MM-DD, or for recordings that give their own dates), `invalid_altitude_offset` (not a number, or for recordings whose positions are a `.coords.csv`), `invalid_override` or `override_not_applicable` (the same, for a key added since), or `override_given_twice` (a key in `overrides` and in its deprecated field).", body = ErrorBody),
        (status = 412, description = "`version_conflict`: the `If-Match` is not the current version.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Operator))))),
)]
pub async fn put_source(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path(radargram_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<SourceBody>,
) -> Result<Response, ApiError> {
    let project = project_for(&state, &caller, "set what a radargram is made from")?;
    let id = parse_radargram(&radargram_id)?;
    if body.recordings.is_empty() {
        return Err(ApiError::bad_request(
            "no_recordings",
            "A source needs at least one recording.",
        ));
    }
    let expected = expectation_from(&headers);
    let data_dir = project.data_dir().to_path_buf();
    let crs = body.crs.as_deref().map(source_crs).transpose()?;
    let overrides = source_overrides(&body)?;
    // Compared against `expected` with the rest when the new one is written.
    let previous = raw::read_source(project.documents(), &id)
        .or_internal("source_read_failed")?
        .map(|(source, _)| source);
    let names = match body.names {
        Some(names) => names.map(source_names).transpose()?.flatten(),
        // Kept, so that switching the recordings of a radargram not
        // processed yet does not forget what it is to be called.
        None => previous.as_ref().and_then(|source| source.names.clone()),
    };
    // A recording given without a sidecar keeps the overrides it had (#527).
    let kept = previous.map(|source| source.bundles).unwrap_or_default();
    let dem = body
        .dem
        .as_deref()
        .map(|id| super::dem_routes::link_to(project, &super::dem_routes::parse_dem(id)?))
        .transpose()?;

    // Reading recordings parses headers and projects positions, which runs
    // PROJ: off the async executor.
    let result = tokio::task::spawn_blocking(move || {
        let work = raw::incoming_path(&data_dir)
            .map_err(Unreadable::other)?
            .with_extension("source");
        let outcome = (|| -> Result<_, Unreadable> {
            let bundles = raw::bundles_of(&data_dir, &body.recordings, &body.parts, &work, &kept)
                .map_err(Unreadable::other)?;
            // Each key given, by where `OVERRIDE_KEYS` says it applies:
            // refused for the whole source when one recording is not one
            // it applies to, rather than given to some of them only.
            for (name, value) in overrides.entries() {
                let key = crate::sidecar::OVERRIDE_KEYS
                    .iter()
                    .find(|k| k.name == name)
                    .expect("every key is listed");
                let Some(bundle) = value.and_then(|_| {
                    bundles
                        .iter()
                        .find(|b| !key.applies.to(raw::bundle_traits(b)))
                }) else {
                    continue;
                };
                return Err(Unreadable {
                    code: match name {
                        // The codes these had before any other key did.
                        "date" => "invalid_date",
                        "altitude_offset_m" => "invalid_altitude_offset",
                        _ => "override_not_applicable",
                    },
                    message: format!(
                        "{} ({name}) does not apply to {}. {} Leave it empty.",
                        key.label,
                        bundle.files[0].file.name,
                        key.applies.reason()
                    ),
                });
            }
            let source = Source {
                bundles,
                crs: crs.clone(),
                dem,
                overrides,
                names,
            };
            let records = read_recordings(&data_dir, &source, &work.join("read"))?;
            Ok((source, records))
        })();
        let _ = std::fs::remove_dir_all(&work);
        outcome
    })
    .await
    .or_internal("source_failed")?;
    let (source, recordings) = result.map_err(ApiError::from)?;
    // Refused now rather than when the first draft fails to merge them.
    crate::inspect::check_mergeable(&recordings)
        .map_err(|e| ApiError::bad_request("recordings_not_mergeable", e))?;

    let version = write_with_dem(&state, project, &id, &source, &expected)?;
    // A switched source may leave files nothing names any more.
    sweep(&state, project);
    Ok((
        with_etag(&version),
        Json(SourceView::new(id.to_string(), source, recordings)),
    )
        .into_response())
}

/// Why a source's recordings cannot be read: `source_unreadable`, or what
/// the source has to give for them to be, which a person can then be asked
/// for where they give it.
#[derive(Debug)]
pub(super) struct Unreadable {
    pub code: &'static str,
    pub message: String,
}

impl Unreadable {
    pub fn other(message: String) -> Self {
        Self {
            code: "source_unreadable",
            message,
        }
    }
}

impl From<Unreadable> for ApiError {
    fn from(unreadable: Unreadable) -> Self {
        ApiError::bad_request(unreadable.code, unreadable.message)
    }
}

/// What each of `source`'s recordings says, read as a draft would read
/// them: with its CRS, DEM and overrides, so a DEM that does not cover them
/// is refused here, and a value the files cannot give is accepted when the
/// source gives it. Lays them out under `work`, which the caller removes.
pub(super) fn read_recordings(
    data_dir: &std::path::Path,
    source: &Source,
    work: &std::path::Path,
) -> Result<Vec<crate::inspect::InfoRecord>, Unreadable> {
    let (headers, parts): (Vec<std::path::PathBuf>, Vec<crate::formats::Part>) =
        raw::materialize_bundles(data_dir, &source.bundles_to_read(), work)
            .map_err(Unreadable::other)?
            .into_iter()
            .map(|resolved| (resolved.header, resolved.part))
            .unzip();
    let dem = source.dem.as_ref();
    let records = crate::inspect::inspect(crate::inspect::InfoParams {
        filepaths: headers,
        dem_path: dem.and_then(|d| raw::file_path(data_dir, &d.file.blake3)),
        cor_path: None,
        medium_velocity: 0.168,
        crs: source.crs.clone(),
        overrides: crate::sidecar::Overrides {
            antenna_mhz: source.overrides.antenna_mhz,
            antenna_separation_m: source.overrides.antenna_separation_m,
            ..Default::default()
        },
        channel: None,
        // The line or channel each bundle is; a file of several read as
        // a whole is refused here, listing them.
        parts: Some(parts),
        // The one `materialize_bundles` wrote from the bundle's overrides,
        // with the source's sampling frequency and date.
        sidecar: crate::sidecar::Choice::Beside,
    })
    .map_err(|e| {
        // What the files do not say: asked of the source by its field,
        // not by the command-line option the reader's message names.
        if let Some(unknown) = e.downcast_ref::<crate::io::UnknownAntennaFrequency>() {
            return Unreadable {
                code: "antenna_frequency_unknown",
                message: format!(
                    "The recordings' antenna, '{}', does not say its frequency. Give the \
                     antenna frequency in MHz (antenna_mhz).",
                    unknown.antenna
                ),
            };
        }
        if e.is::<crate::io::UnknownSamplingFrequency>() {
            return Unreadable {
                code: "sampling_frequency_unknown",
                message: "The recordings' files do not record their sampling frequency, as \
                          VIRL files do not. Give the sampling frequency in MHz \
                          (sampling_mhz)."
                    .to_string(),
            };
        }
        if e.is::<crate::io::UnknownDate>() {
            return Unreadable {
                code: "date_unknown",
                message: "The recordings' positions record only the time of day, and their \
                          files give no date, as VIRL files do not. Give the UTC date of the \
                          recordings (date, as YYYY-MM-DD)."
                    .to_string(),
            };
        }
        Unreadable::other(match dem {
            Some(dem) => format!(
                "the recordings cannot be read with the DEM '{}': {e}",
                dem.id
            ),
            None => format!("the recordings cannot be read: {e}"),
        })
    })?;
    Ok(records
        .into_iter()
        .filter_map(|record| match record {
            crate::inspect::Inspected::Raw(record) => Some(record),
            crate::inspect::Inspected::Processed(_) => None,
        })
        .collect())
}

/// A source's date, `YYYY-MM-DD`.
pub(super) fn source_date(text: &str) -> Result<crate::datetime::Date, ApiError> {
    crate::datetime::parse_date(text.trim()).map_err(|_| {
        ApiError::bad_request(
            "invalid_date",
            format!("'{text}' is not a date; write it as YYYY-MM-DD, such as 2014-04-05."),
        )
    })
}

/// Write `source`, checking first that the DEM it links to, if any, still
/// has the file it was read with. The DEM's file cannot change while a
/// source links to it, but this one may not be linked yet.
pub(super) fn write_with_dem(
    state: &AppState,
    project: &crate::project::Project,
    id: &crate::identity::RadargramId,
    source: &Source,
    expected: &crate::project::store::Expectation,
) -> Result<Version, ApiError> {
    let _links = state.dem_links();
    if let Some(dem) = &source.dem {
        if super::dem_routes::link_to(project, &dem.id)? != *dem {
            return Err(ApiError::conflict(
                "dem_changed",
                format!(
                    "The DEM '{}' was given another file while the recordings were \
                     read. Try again.",
                    dem.id
                ),
            ));
        }
    }
    raw::write_source(project.documents(), id, source, expected).map_err(|e| store_error(&e))
}

/// Forget what the radargram is made from, and take it out of its processing
/// profile. Files no other source names are deleted after an hour.
#[utoipa::path(
    delete,
    path = "/api/v1/sources/{radargram_id}",
    tag = "Raw data",
    responses(
        (status = 204, description = "Forgotten."),
        (status = 404, description = "`no_source`.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Operator))))),
)]
pub async fn delete_source(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path(radargram_id): Path<String>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let project = project_for(&state, &caller, "remove a radargram's raw data")?;
    let id = parse_radargram(&radargram_id)?;
    let removed = raw::remove_source(project.documents(), &id, &expectation_from(&headers))
        .map_err(|e| store_error(&e))?;
    if !removed {
        return Err(ApiError::not_found(
            "no_source",
            format!("'{id}' has no raw data in this project."),
        ));
    }
    // With no raw data there is nothing to process it from.
    super::lifecycle_routes::take_out_of_profile(project, &id);
    sweep(&state, project);
    Ok(StatusCode::NO_CONTENT)
}

/// Delete the raw files nothing needs any more: no source names them, and
/// no draft or batch item still being processed reads them. Not fatal: what it fails to
/// delete, the next sweep will.
pub(super) fn sweep(state: &AppState, project: &crate::project::Project) {
    let mut keep: HashSet<String> = state.drafts.in_use(state.processing.as_deref());
    keep.extend(state.batches.in_use());
    if let Err(e) = raw::sweep(
        project.documents(),
        project.data_dir(),
        &keep,
        raw::SWEEP_MIN_AGE,
    ) {
        tracing::warn!(error = e.as_str(), "raw data left unswept");
    }
}
