//! Notes and tasks on radargrams, groups and the project (#587).
//!
//! ```text
//! GET    /api/v1/notes/summary                              every thread at a glance
//! GET    /api/v1/notes/recent                               the latest entries, all threads
//! GET    /api/v1/notes/threads/{thread}                     one thread
//! POST   /api/v1/notes/threads/{thread}                     post a note, task or reply
//! PUT    /api/v1/notes/threads/{thread}/seen                read up to an entry
//! PATCH  /api/v1/notes/threads/{thread}/entries/{entry}     edit its text
//! DELETE /api/v1/notes/threads/{thread}/entries/{entry}     delete it
//! POST   /api/v1/notes/threads/{thread}/entries/{entry}/convert
//! POST   /api/v1/notes/threads/{thread}/entries/{entry}/resolve
//! POST   /api/v1/notes/threads/{thread}/entries/{entry}/reopen
//! GET    /api/v1/notes/archive                              archived threads
//! GET    /api/v1/notes/archive/{radargram_id}/{archive}     one, whole
//! POST   /api/v1/notes/archive/{radargram_id}/{archive}/restore
//! ```
//!
//! `{thread}` is `project`, `group:<id>` or `radargram:<id>`.
//!
//! # Who may do what
//!
//! Reading is a role the administrator sets, `operator` unless they choose
//! otherwise ([`members::MemberSet::notes_read_role`]), and it needs an
//! account: an anonymous reader of a public project does not see the
//! team's notes. A viewer who may read only ever reads.
//!
//! - Post, reply: may read, and at least `picker`.
//! - Post blind: a `picker` or `operator` who may not read, to a radargram,
//!   not as a reply ([`notes::Sight::OwnPosts`]).
//! - Edit: the author. Delete and convert: the author, or an `admin`.
//! - Resolve: an `operator`. Reopen: an `operator`, or the author.
//!
//! - The archive of removed radargrams' threads: an `admin`.
//!
//! A read-only server or an archived project caps everyone at `viewer`
//! for what they may *do*, but not for what they may read
//! ([`Caller::reader_role`]).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;

use super::app::AppState;
use super::auth::Caller;
use super::needs::{Needs, Who};
use super::routes::{entry_path, ApiError, ErrorBody};
use crate::identity::RadargramId;
use crate::identity::UserId;
use crate::interp::anchors::Axes;
use crate::interp::place::{Display, Place, Placed, Shape, Target};
use crate::project::members;
use crate::project::notes::{
    self, Anchor, Archived, Entry, Event, Kind, NotesError, Post, Sight, Stamp, Summary,
};
use crate::project::revisions::ledger::{self, RevisionFacts};
use crate::project::roles::Role;
use crate::project::Project;

/// The most entries `GET /api/v1/notes/recent` answers with.
const MAX_RECENT: usize = 500;

/// What the caller may do with notes in this project.
struct Access<'a> {
    project: &'a Project,
    user: UserId,
    sight: Sight,
    /// May post notes, tasks and replies to any thread.
    post: bool,
    /// May post blind to a radargram instead.
    blind: bool,
    /// May resolve and reopen anyone's task.
    resolve: bool,
    /// May delete and convert anyone's entry.
    moderate: bool,
    read_role: Role,
}

impl Access<'_> {
    fn is_author(&self, entry: &Entry) -> bool {
        entry.by == self.user.as_str()
    }

    fn reads(&self) -> bool {
        self.sight == Sight::All
    }
}

/// Who the caller is to notes, or why they cannot see any.
fn access<'a>(state: &'a AppState, caller: &Caller) -> Result<Access<'a>, ApiError> {
    let project = state.project.as_ref().ok_or_else(|| {
        ApiError::conflict(
            "not_a_project",
            "This catalog is not a Ridal project, so there is nowhere to keep \
             notes. Run `ridal project init` in the directory you are \
             serving, then restart.",
        )
    })?;
    let user = caller.user.clone().ok_or_else(|| {
        ApiError::unauthorized("authentication_required", "Sign in to read notes.")
    })?;
    let read_role = members::read_for_access(project.documents()).notes_read_role();
    let reads = caller.reader_role >= read_role;
    let sight = if reads {
        Sight::All
    } else if caller.reader_role >= Role::Picker {
        Sight::OwnPosts(user.as_str().to_string())
    } else {
        return Err(ApiError::forbidden(
            "notes_not_shared",
            format!(
                "Notes in this project are read by the {read_role} role and above, \
                 and you are a {}.",
                caller.reader_role
            ),
        ));
    };
    let writes = caller.may(Role::Picker);
    Ok(Access {
        project,
        user,
        post: reads && writes,
        blind: !reads && writes,
        resolve: reads && caller.may(Role::Operator),
        moderate: caller.may(Role::Admin),
        sight,
        read_role,
    })
}

/// Refuse a change unless the caller may make any at all, naming the
/// reason the way every other write does: read-only, archived, or a role.
fn require_writes(caller: &Caller, action: &str) -> Result<(), ApiError> {
    caller.require(Role::Picker, action)
}

fn parse_thread(thread: &str) -> Result<Anchor, ApiError> {
    Anchor::parse(thread).map_err(|e| ApiError::bad_request("invalid_thread", e))
}

fn notes_error(error: NotesError) -> ApiError {
    match error {
        NotesError::NoSuchEntry(_) => ApiError::not_found("no_such_entry", error.to_string()),
        NotesError::Refused(code @ ("already_resolved" | "not_resolved"), message) => {
            ApiError::conflict(code, message)
        }
        NotesError::Refused(code, message) => ApiError::bad_request(code, message),
        NotesError::Store(_) | NotesError::Malformed { .. } => {
            ApiError::internal("notes_failed", error.to_string())
        }
    }
}

/// One entry, as the caller may see it, or a 404 as if it did not exist.
fn visible_entry(access: &Access<'_>, anchor: &Anchor, id: u64) -> Result<Entry, ApiError> {
    notes::read(access.project.documents(), anchor)
        .map_err(notes_error)?
        .and_then(|thread| thread.get(id).cloned())
        .filter(|entry| access.sight.sees(entry))
        .ok_or_else(|| notes_error(NotesError::NoSuchEntry(id)))
}

/// The most radargrams whose axes [`NoteAxes`] holds.
const MAX_NOTE_AXES: usize = 64;

/// The axes of current revisions, kept in memory because a thread is read
/// again every half minute while it is open, and reading them opens the
/// NetCDF. Keyed by the file's modification time as well as its revision,
/// so a file edited in place is read again.
#[derive(Default)]
pub(super) struct NoteAxes(std::sync::Mutex<HashMap<RadargramId, (AxesKey, Arc<Axes>)>>);

type AxesKey = (String, Option<std::time::SystemTime>);

impl NoteAxes {
    fn get(&self, id: &RadargramId, key: &AxesKey) -> Option<Arc<Axes>> {
        let held = self.0.lock().unwrap_or_else(|e| e.into_inner());
        held.get(id)
            .filter(|(k, _)| k == key)
            .map(|(_, a)| a.clone())
    }

    fn put(&self, id: RadargramId, key: AxesKey, axes: Arc<Axes>) {
        let mut held = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if held.len() >= MAX_NOTE_AXES {
            held.clear();
        }
        held.insert(id, (key, axes));
    }
}

/// The current revision of one radargram, for placing notes on it (#593).
struct Current {
    revision: String,
    axes: Arc<Axes>,
    n_traces: usize,
    n_samples: usize,
    facts: BTreeMap<String, RevisionFacts>,
}

impl Current {
    /// `None` for a thread that is not a served radargram's. The axes are
    /// read only when `carries` says they are needed.
    fn of(
        state: &AppState,
        project: &Project,
        anchor: &Anchor,
        carries: impl FnOnce(&str) -> bool,
    ) -> Option<Self> {
        let Anchor::Radargram(id) = anchor else {
            return None;
        };
        let catalog = state.catalog();
        let entry = catalog.find_entry(id.as_str())?;
        let revision = entry.revision_id.as_str().to_string();
        let (n_samples, n_traces) = entry.shape;
        let (mut axes, mut facts) = (Arc::new(Axes::default()), BTreeMap::new());
        if carries(&revision) {
            if let Ok(path) = entry_path(state, entry) {
                let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
                let key = (revision.clone(), modified);
                axes = state.note_axes.get(id, &key).unwrap_or_else(|| {
                    let read = Arc::new(super::interp_routes::current_axes(project, &path, entry));
                    // A failed read is tried again rather than remembered.
                    if read.is_usable() {
                        state.note_axes.put(id.clone(), key, read.clone());
                    }
                    read
                });
            }
            if let Ok((ledger, _)) = ledger::read(project.documents()) {
                facts = ledger
                    .radargrams
                    .get(id.as_str())
                    .into_iter()
                    .flatten()
                    .map(|r| {
                        let of = ledger::facts(&ledger, id.as_str(), &r.revision_id);
                        (r.revision_id.clone(), of)
                    })
                    .collect();
            }
        }
        Some(Self {
            revision,
            axes,
            n_traces,
            n_samples,
            facts,
        })
    }

    /// For showing `entries`: the axes matter only when a place among them
    /// was marked on another revision.
    fn showing(
        state: &AppState,
        project: &Project,
        anchor: &Anchor,
        entries: &[Entry],
    ) -> Option<Self> {
        if entries.iter().all(|entry| entry.place.is_none()) {
            return None;
        }
        Self::of(state, project, anchor, |revision| {
            entries
                .iter()
                .filter_map(|entry| entry.place.as_ref())
                .any(|place| place.revision != revision)
        })
    }

    fn facts(&self, revision: &str) -> RevisionFacts {
        self.facts.get(revision).copied().unwrap_or_default()
    }

    fn target(&self) -> Target<'_> {
        Target {
            revision: &self.revision,
            axes: &self.axes,
            n_traces: self.n_traces,
            n_samples: self.n_samples,
            facts: self.facts(&self.revision),
        }
    }
}

/// A place on a radargram, in a new or edited entry.
#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PlaceBody {
    shape: Shape,
    /// The revision `traces` and `samples` are on, which must be the
    /// radargram's current one.
    revision: String,
    /// First and last trace, as fractional indices where a whole number is
    /// the centre of a trace. The same twice for a point.
    traces: [f64; 2],
    /// First and last sample, likewise.
    samples: [f64; 2],
    /// For an extent, how the radargram was displayed, to attach a view.
    #[serde(default)]
    display: Option<Display>,
}

/// The largest adjustment of contrast and brightness the viewer offers, as
/// log2 of the factor.
const MAX_ADJUSTMENT: f64 = 2.0;

/// Mark the place `body` describes on the current revision of the
/// radargram `anchor` names.
fn mark(
    state: &AppState,
    caller: &Caller,
    project: &Project,
    anchor: &Anchor,
    body: PlaceBody,
) -> Result<Place, ApiError> {
    let invalid = |message: String| ApiError::bad_request("invalid_place", message);
    let Some(current) = Current::of(state, project, anchor, |revision| revision == body.revision)
    else {
        return Err(invalid(
            "Only a note on a radargram in the catalog can have a place.".to_string(),
        ));
    };
    if current.revision != body.revision {
        return Err(ApiError::conflict(
            "revision_mismatch",
            "The radargram has been reprocessed since this page was opened, so the place \
             may not be where you marked it. Reload the page and mark it again.",
        ));
    }
    if let Some(display) = &body.display {
        super::routes::lookup_profile(state, caller, &display.profile)?;
        if !super::routes::is_offered_x_scale(display.x_scale) {
            return Err(invalid(format!(
                "{} is not a horizontal scale the viewer offers.",
                display.x_scale
            )));
        }
        if [display.contrast, display.brightness]
            .iter()
            .any(|v| !v.is_finite() || v.abs() > MAX_ADJUSTMENT)
        {
            return Err(invalid(format!(
                "Contrast and brightness are from -{MAX_ADJUSTMENT} to {MAX_ADJUSTMENT}."
            )));
        }
    }
    Place::mark(
        body.shape,
        body.traces,
        body.samples,
        body.display,
        &current.target(),
    )
    .map_err(invalid)
}

/// Where on the radargram an entry is about.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct PlaceView {
    shape: Shape,
    /// The revision it was marked on.
    revision: String,
    /// First and last trace on that revision, as fractional indices.
    traces: [f64; 2],
    /// First and last sample on that revision.
    samples: [f64; 2],
    /// For a view, how the radargram was displayed.
    #[schema(required = true)]
    display: Option<Display>,
    /// Where it is on the radargram's current revision, which is what to
    /// draw. `null` in listings of several threads and in the archive,
    /// where it is not worked out.
    #[schema(required = true)]
    current: Option<Placed>,
}

impl PlaceView {
    fn new(place: Place, current: Option<&Current>) -> Self {
        Self {
            current: current.map(|c| place.on(&c.target(), c.facts(&place.revision))),
            shape: place.shape,
            revision: place.revision,
            traces: place.traces,
            samples: place.samples,
            display: place.display,
        }
    }
}

/// One entry of a thread, as the API answers with it: every field present,
/// `null` where the entry has none.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct EntryView {
    /// Unique within the thread, and increasing.
    id: u64,
    /// When it was written. RFC 3339, UTC.
    at: String,
    /// The account that wrote it, or did what an event records. `null`
    /// for something Ridal noticed rather than someone did, such as a
    /// revision written on the command line.
    #[schema(required = true)]
    by: Option<String>,
    kind: Kind,
    /// The note or task this replies to, and quotes.
    #[schema(required = true)]
    reply_to: Option<u64>,
    /// Markdown. Empty for an event, and for an entry that was deleted.
    text: String,
    /// `text` rendered from Markdown to HTML, with raw HTML in it escaped
    /// and unsafe link targets removed, as the project description is.
    html: String,
    /// Where on the radargram it is about, when it says.
    #[schema(required = true)]
    place: Option<PlaceView>,
    /// For a radargram's thread, the radargram's revision when it was
    /// written.
    #[schema(required = true)]
    revision: Option<String>,
    /// Posted by someone who may not read the thread.
    blind: bool,
    /// When its text was last changed.
    #[schema(required = true)]
    edited_at: Option<String>,
    /// For a task, who resolved it; `null` while it is open.
    #[schema(required = true)]
    resolved: Option<Stamp>,
    /// Who deleted it.
    #[schema(required = true)]
    deleted: Option<Stamp>,
    /// For an event, what happened.
    #[schema(required = true)]
    event: Option<Event>,
}

impl EntryView {
    /// `entry`, with its place on `current` when that is given.
    fn new(entry: Entry, current: Option<&Current>) -> Self {
        Self {
            place: entry.place.map(|place| PlaceView::new(place, current)),
            id: entry.id,
            at: entry.at,
            by: (!entry.by.is_empty()).then_some(entry.by),
            kind: entry.kind,
            reply_to: entry.reply_to,
            html: if entry.text.is_empty() {
                String::new()
            } else {
                super::markdown::render(&entry.text)
            },
            text: entry.text,
            revision: entry.revision,
            blind: entry.blind,
            edited_at: entry.edited_at,
            resolved: entry.resolved,
            deleted: entry.deleted,
            event: entry.event,
        }
    }

    /// The answer to a change of one entry.
    fn saved(state: &AppState, access: &Access<'_>, anchor: &Anchor, entry: Entry) -> Self {
        let current = Current::showing(state, access.project, anchor, std::slice::from_ref(&entry));
        Self::new(entry, current.as_ref())
    }
}

/// What the caller may do in a thread, for the page to offer only that.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct Abilities {
    /// Whether they read notes, rather than only their own blind posts.
    read: bool,
    /// Whether they may post notes, tasks and replies.
    post: bool,
    /// Whether they may post blind: not as a reply, to a radargram, without
    /// reading the thread.
    blind: bool,
    /// Whether they may resolve and reopen anyone's task.
    resolve: bool,
    /// Whether they may delete and convert anyone's entry.
    moderate: bool,
    /// The role that reads notes in this project.
    read_role: Role,
}

impl Abilities {
    fn of(access: &Access<'_>) -> Self {
        Self {
            read: access.reads(),
            post: access.post,
            blind: access.blind,
            resolve: access.resolve,
            moderate: access.moderate,
            read_role: access.read_role,
        }
    }
}

/// `GET /api/v1/notes/threads/{thread}`.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct ThreadView {
    /// The thread, as `project`, `group:<id>` or `radargram:<id>`.
    thread: String,
    /// Its entries the caller may see, oldest first.
    entries: Vec<EntryView>,
    /// The last entry the caller has read, by id.
    seen: u64,
    /// The caller's account, which their own entries name.
    you: String,
    may: Abilities,
}

/// One thread: every entry, or for someone who may only post blind, their
/// own posts. An empty thread is not an error.
#[utoipa::path(
    get,
    path = "/api/v1/notes/threads/{thread}",
    tag = "Notes",
    responses(
        (status = 200, description = "The thread.", body = ThreadView),
        (status = 400, description = "`invalid_thread`.", body = ErrorBody),
        (status = 403, description = "`notes_not_shared`: the caller's role does not read notes here.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Picker))))),
)]
// A `picker` reads their own blind posts; reading the rest needs the
// project's notes role, `operator` unless an administrator chose another.
pub(super) async fn get_thread(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path(thread): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let access = access(&state, &caller)?;
    let anchor = parse_thread(&thread)?;
    let mut entries = notes::read(access.project.documents(), &anchor)
        .map_err(notes_error)?
        .unwrap_or_default()
        .entries;
    entries.retain(|entry| access.sight.sees(entry));
    let current = Current::showing(&state, access.project, &anchor, &entries);
    let entries = entries
        .into_iter()
        .map(|entry| EntryView::new(entry, current.as_ref()))
        .collect();
    let seen = notes::read_seen(access.project.documents(), &access.user)
        .get(&anchor.key())
        .copied()
        .unwrap_or(0);
    Ok(Json(ThreadView {
        thread: anchor.key(),
        entries,
        seen,
        you: access.user.as_str().to_string(),
        may: Abilities::of(&access),
    }))
}

/// The body of `POST /api/v1/notes/threads/{thread}`.
#[derive(serde::Deserialize, utoipa::ToSchema)]
pub struct PostBody {
    /// Markdown, at most 10 000 characters.
    text: String,
    /// `note` or `task`; `note` when left out.
    #[serde(default)]
    kind: Option<Kind>,
    /// The note or task this replies to, and quotes.
    #[serde(default)]
    reply_to: Option<u64>,
    /// Where on the radargram it is about. Only for a radargram's thread.
    #[serde(default)]
    place: Option<PlaceBody>,
}

/// Post a note, a task or a reply. Someone who may not read notes posts
/// blind: to a radargram, not as a reply, and sees only their own posts
/// afterwards.
#[utoipa::path(
    post,
    path = "/api/v1/notes/threads/{thread}",
    tag = "Notes",
    request_body = PostBody,
    responses(
        (status = 201, description = "The entry as saved.", body = EntryView),
        (status = 400, description = "`invalid_thread`, `empty_text`, `text_too_long`, `invalid_kind`, `invalid_reply`, `invalid_place` or `unknown_render_profile`.", body = ErrorBody),
        (status = 403, description = "`notes_not_shared`: the caller may not read this thread, and a blind post goes only to a radargram.", body = ErrorBody),
        (status = 404, description = "No such radargram or group, or no such entry to reply to.", body = ErrorBody),
        (status = 409, description = "`revision_mismatch`: the place is on a revision that is no longer the current one.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Picker))))),
)]
pub(super) async fn post_entry(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path(thread): Path<String>,
    Json(body): Json<PostBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_writes(&caller, "post notes")?;
    let access = access(&state, &caller)?;
    let anchor = parse_thread(&thread)?;
    let kind = body.kind.unwrap_or(Kind::Note);

    // Blind posts go to a radargram and never reply, so the operators who read
    // them see them where the problem is.
    let blind = !access.post;
    if blind && !(matches!(anchor, Anchor::Radargram(_)) && body.reply_to.is_none()) {
        return Err(ApiError::forbidden(
            "notes_not_shared",
            format!(
                "Notes in this project are read by the {} role and above. You can \
                 still flag something on a radargram for them to see.",
                access.read_role
            ),
        ));
    }

    // Only something that is there can be written about. Reading stays
    // open for anything, so a thread outlives its group's last member.
    let catalog = state.catalog();
    let revision = match &anchor {
        Anchor::Project => None,
        Anchor::Group(id) => {
            if catalog.entries_in_group(id.as_str()).is_empty() {
                return Err(ApiError::not_found(
                    "no_such_group",
                    format!("No radargram is in a group called '{id}'."),
                ));
            }
            None
        }
        Anchor::Radargram(id) => {
            let entry = catalog.find_entry(id.as_str()).ok_or_else(|| {
                ApiError::not_found(
                    "no_such_radargram",
                    format!("There is no radargram called '{id}'."),
                )
            })?;
            Some(entry.revision_id.as_str().to_string())
        }
    };

    drop(catalog);
    let place = body
        .place
        .map(|place| mark(&state, &caller, access.project, &anchor, place))
        .transpose()?;

    let post = Post {
        by: access.user.as_str().to_string(),
        at: notes::now(),
        kind,
        reply_to: body.reply_to,
        text: body.text,
        place,
        revision,
        blind,
    };
    let entry = notes::update(access.project.documents(), &anchor, |thread| {
        let id = thread.post(post.clone())?;
        Ok(thread.get(id).cloned())
    })
    .map_err(notes_error)?
    .ok_or_else(|| ApiError::internal("notes_failed", "The entry was not saved."))?;
    // What they wrote is something they have read.
    let _ = notes::mark_seen(access.project.documents(), &access.user, &anchor, entry.id);
    let entry = EntryView::saved(&state, &access, &anchor, entry);
    Ok((StatusCode::CREATED, Json(entry)))
}

/// The body of `PATCH /api/v1/notes/threads/{thread}/entries/{entry}`.
#[derive(serde::Deserialize, utoipa::ToSchema)]
pub struct EditBody {
    /// The new text: Markdown, at most 10 000 characters.
    text: String,
    /// A new place on the radargram, or `null` to take it away. Left out,
    /// the place stays as it is.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<PlaceBody>)]
    place: Option<Option<PlaceBody>>,
}

/// A field that is there, `null` included, as `Some`: with `default`, what
/// tells `null` from left out.
fn present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    serde::Deserialize::deserialize(deserializer).map(Some)
}

/// Change the text of one's own note or task, and optionally its place. It
/// is marked as edited.
#[utoipa::path(
    patch,
    path = "/api/v1/notes/threads/{thread}/entries/{entry}",
    tag = "Notes",
    request_body = EditBody,
    responses(
        (status = 200, description = "The entry as saved.", body = EntryView),
        (status = 400, description = "`invalid_thread`, `empty_text`, `text_too_long`, `not_editable`, `invalid_place` or `unknown_render_profile`.", body = ErrorBody),
        (status = 403, description = "`not_yours`: someone else's entry.", body = ErrorBody),
        (status = 404, description = "No such entry the caller may see.", body = ErrorBody),
        (status = 409, description = "`revision_mismatch`: the place is on a revision that is no longer the current one.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Picker)).own()))),
)]
pub(super) async fn edit_entry(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path((thread, id)): Path<(String, u64)>,
    Json(body): Json<EditBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_writes(&caller, "edit notes")?;
    let access = access(&state, &caller)?;
    let anchor = parse_thread(&thread)?;
    let entry = visible_entry(&access, &anchor, id)?;
    if !access.is_author(&entry) {
        return Err(not_yours("edit"));
    }
    let place = match body.place {
        None => None,
        Some(None) => Some(None),
        Some(Some(place)) => Some(Some(mark(&state, &caller, access.project, &anchor, place)?)),
    };
    let at = notes::now();
    let entry = notes::update(access.project.documents(), &anchor, |thread| {
        thread.edit(id, &body.text, place.clone(), &at)?;
        Ok(thread.get(id).cloned())
    })
    .map_err(notes_error)?
    .ok_or_else(|| notes_error(NotesError::NoSuchEntry(id)))?;
    Ok(Json(EntryView::saved(&state, &access, &anchor, entry)))
}

fn not_yours(action: &str) -> ApiError {
    ApiError::forbidden(
        "not_yours",
        format!("Only the person who wrote an entry may {action} it."),
    )
}

/// Delete a note or task. Its text is gone; a stub saying who deleted it
/// stays, so its replies still read as replies. The author may, and an
/// `admin` may delete anyone's.
#[utoipa::path(
    delete,
    path = "/api/v1/notes/threads/{thread}/entries/{entry}",
    tag = "Notes",
    responses(
        (status = 204, description = "Deleted."),
        (status = 400, description = "`invalid_thread` or `not_deletable`.", body = ErrorBody),
        (status = 403, description = "`not_yours`: someone else's entry, and the caller is not an `admin`.", body = ErrorBody),
        (status = 404, description = "No such entry the caller may see.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Picker)).own()))),
)]
pub(super) async fn delete_entry(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path((thread, id)): Path<(String, u64)>,
) -> Result<impl IntoResponse, ApiError> {
    require_writes(&caller, "delete notes")?;
    let access = access(&state, &caller)?;
    let anchor = parse_thread(&thread)?;
    let entry = visible_entry(&access, &anchor, id)?;
    if !access.is_author(&entry) && !access.moderate {
        return Err(not_yours("delete"));
    }
    let at = notes::now();
    notes::update(access.project.documents(), &anchor, |thread| {
        thread.delete(id, access.user.as_str(), &at)
    })
    .map_err(notes_error)?;
    Ok(StatusCode::NO_CONTENT)
}

/// The body of `POST …/entries/{entry}/convert`.
#[derive(serde::Deserialize, utoipa::ToSchema)]
pub struct ConvertBody {
    /// `note` or `task`.
    kind: Kind,
}

/// Make a note a task, or a task a note. A resolved task that becomes a
/// note loses its resolution. The author may, and an `admin` may convert
/// anyone's.
#[utoipa::path(
    post,
    path = "/api/v1/notes/threads/{thread}/entries/{entry}/convert",
    tag = "Notes",
    request_body = ConvertBody,
    responses(
        (status = 200, description = "The entry as saved.", body = EntryView),
        (status = 400, description = "`invalid_thread`, `invalid_kind` or `not_convertible`: a reply, an event or a deleted entry.", body = ErrorBody),
        (status = 403, description = "`not_yours`: someone else's entry, and the caller is not an `admin`.", body = ErrorBody),
        (status = 404, description = "No such entry the caller may see.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Picker)).own()))),
)]
pub(super) async fn convert_entry(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path((thread, id)): Path<(String, u64)>,
    Json(body): Json<ConvertBody>,
) -> Result<impl IntoResponse, ApiError> {
    require_writes(&caller, "convert notes")?;
    let access = access(&state, &caller)?;
    let anchor = parse_thread(&thread)?;
    let entry = visible_entry(&access, &anchor, id)?;
    if !access.is_author(&entry) && !access.moderate {
        return Err(not_yours("convert"));
    }
    let at = notes::now();
    let entry = notes::update(access.project.documents(), &anchor, |thread| {
        thread.convert(id, body.kind, access.user.as_str(), &at)?;
        Ok(thread.get(id).cloned())
    })
    .map_err(notes_error)?
    .ok_or_else(|| notes_error(NotesError::NoSuchEntry(id)))?;
    Ok(Json(EntryView::saved(&state, &access, &anchor, entry)))
}

/// Mark a task done. Reversible: anyone who may resolve, and the author,
/// may reopen it, and both are recorded in the thread.
#[utoipa::path(
    post,
    path = "/api/v1/notes/threads/{thread}/entries/{entry}/resolve",
    tag = "Notes",
    responses(
        (status = 200, description = "The task as saved.", body = EntryView),
        (status = 400, description = "`invalid_thread` or `not_a_task`.", body = ErrorBody),
        (status = 404, description = "No such entry.", body = ErrorBody),
        (status = 409, description = "`already_resolved`.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Operator))))),
)]
pub(super) async fn resolve_entry(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path((thread, id)): Path<(String, u64)>,
) -> Result<impl IntoResponse, ApiError> {
    caller.require(Role::Operator, "resolve tasks")?;
    let access = access(&state, &caller)?;
    let anchor = parse_thread(&thread)?;
    if !access.resolve {
        return Err(ApiError::forbidden(
            "notes_not_shared",
            "Resolving a task needs both the operator role and reading notes.",
        ));
    }
    let at = notes::now();
    let entry = notes::update(access.project.documents(), &anchor, |thread| {
        thread.resolve(id, access.user.as_str(), &at)?;
        Ok(thread.get(id).cloned())
    })
    .map_err(notes_error)?
    .ok_or_else(|| notes_error(NotesError::NoSuchEntry(id)))?;
    Ok(Json(EntryView::saved(&state, &access, &anchor, entry)))
}

/// Open a resolved task again. An `operator` may, and so may the task's
/// author.
#[utoipa::path(
    post,
    path = "/api/v1/notes/threads/{thread}/entries/{entry}/reopen",
    tag = "Notes",
    responses(
        (status = 200, description = "The task as saved.", body = EntryView),
        (status = 400, description = "`invalid_thread` or `not_a_task`.", body = ErrorBody),
        (status = 404, description = "No such entry the caller may see.", body = ErrorBody),
        (status = 409, description = "`not_resolved`: it is already open.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Operator))))),
)]
// Declared as `operator`, which is who may reopen anyone's. The author of
// a task may reopen their own at any role that posts, which the
// declaration cannot say; the module documentation does.
pub(super) async fn reopen_entry(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path((thread, id)): Path<(String, u64)>,
) -> Result<impl IntoResponse, ApiError> {
    require_writes(&caller, "reopen tasks")?;
    let access = access(&state, &caller)?;
    let anchor = parse_thread(&thread)?;
    if !access.resolve {
        let own = visible_entry(&access, &anchor, id).is_ok_and(|entry| access.is_author(&entry));
        if !own {
            caller.require(Role::Operator, "reopen someone else's task")?;
            return Err(ApiError::forbidden(
                "notes_not_shared",
                "Reopening someone else's task needs both the operator role and reading notes.",
            ));
        }
    }
    let at = notes::now();
    let entry = notes::update(access.project.documents(), &anchor, |thread| {
        thread.reopen(id, access.user.as_str(), &at)?;
        Ok(thread.get(id).cloned())
    })
    .map_err(notes_error)?
    .ok_or_else(|| notes_error(NotesError::NoSuchEntry(id)))?;
    Ok(Json(EntryView::saved(&state, &access, &anchor, entry)))
}

/// The body of `PUT /api/v1/notes/threads/{thread}/seen`.
#[derive(serde::Deserialize, utoipa::ToSchema)]
pub struct SeenBody {
    /// The last entry read, by id.
    entry: u64,
}

/// `PUT /api/v1/notes/threads/{thread}/seen`.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct SeenView {
    thread: String,
    /// The last entry read, by id. Never lower than it was: a tab opened
    /// earlier does not mark newer entries unread again.
    seen: u64,
}

/// Record that the caller has read a thread up to an entry, which clears
/// its unread marker.
#[utoipa::path(
    put,
    path = "/api/v1/notes/threads/{thread}/seen",
    tag = "Notes",
    request_body = SeenBody,
    responses(
        (status = 200, description = "What is now read.", body = SeenView),
        (status = 400, description = "`invalid_thread`.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Picker))))),
)]
// Not a change to the project, so a read-only server and an archived
// project still keep it: it is the reader's own state, like a preference.
pub(super) async fn mark_seen(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path(thread): Path<String>,
    Json(body): Json<SeenBody>,
) -> Result<impl IntoResponse, ApiError> {
    let access = access(&state, &caller)?;
    let anchor = parse_thread(&thread)?;
    // No further than the thread goes, so an id from the future cannot
    // hide entries that have not been written yet.
    let last = notes::read(access.project.documents(), &anchor)
        .map_err(notes_error)?
        .map_or(0, |thread| thread.last_id());
    let seen = notes::mark_seen(
        access.project.documents(),
        &access.user,
        &anchor,
        body.entry.min(last),
    )
    .map_err(notes_error)?;
    Ok(Json(SeenView {
        thread: anchor.key(),
        seen,
    }))
}

/// Whether what `anchor` is about has gone from the catalog.
fn orphaned(catalog: &super::catalog::Catalog, anchor: &Anchor) -> bool {
    match anchor {
        Anchor::Project => false,
        Anchor::Group(id) => catalog.entries_in_group(id.as_str()).is_empty(),
        Anchor::Radargram(id) => catalog.find_entry(id.as_str()).is_none(),
    }
}

/// `GET /api/v1/notes/summary`.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct SummaryView {
    /// Every thread with something the caller may see in it.
    threads: Vec<Summary>,
    may: Abilities,
}

/// Every thread at a glance: how many notes and open tasks, and whether
/// someone else wrote something since the caller last read it.
#[utoipa::path(
    get,
    path = "/api/v1/notes/summary",
    tag = "Notes",
    responses((status = 200, description = "The threads.", body = SummaryView)),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Picker))))),
)]
pub(super) async fn notes_summary(
    State(state): State<Arc<AppState>>,
    caller: Caller,
) -> Result<impl IntoResponse, ApiError> {
    let access = access(&state, &caller)?;
    let store = access.project.documents();
    let seen = notes::read_seen(store, &access.user);
    let catalog = state.catalog();
    let mut threads = Vec::new();
    for anchor in notes::anchors(store).map_err(notes_error)? {
        let Some(thread) = notes::read(store, &anchor).map_err(notes_error)? else {
            continue;
        };
        let summary = notes::summarize(
            &anchor,
            &thread,
            &access.sight,
            access.user.as_str(),
            seen.get(&anchor.key()).copied().unwrap_or(0),
        );
        if summary.last_activity.is_some() {
            threads.push(Summary {
                orphaned: orphaned(&catalog, &anchor),
                ..summary
            });
        }
    }
    Ok(Json(SummaryView {
        threads,
        may: Abilities::of(&access),
    }))
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
pub struct RecentQuery {
    /// How many entries, newest first: 50 when left out, at most 500.
    #[serde(default)]
    limit: Option<usize>,
}

/// One entry of `GET /api/v1/notes/recent`, with the thread it is in.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct RecentEntry {
    thread: String,
    entry: EntryView,
}

/// `GET /api/v1/notes/recent`.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct RecentView {
    /// Newest first.
    entries: Vec<RecentEntry>,
}

/// The latest entries in every thread the caller may see, events included,
/// newest first.
#[utoipa::path(
    get,
    path = "/api/v1/notes/recent",
    tag = "Notes",
    params(RecentQuery),
    responses((status = 200, description = "The entries.", body = RecentView)),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Picker))))),
)]
pub(super) async fn recent_notes(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Query(query): Query<RecentQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let access = access(&state, &caller)?;
    let store = access.project.documents();
    let limit = query.limit.unwrap_or(50).min(MAX_RECENT);
    let mut entries = Vec::new();
    for anchor in notes::anchors(store).map_err(notes_error)? {
        let Some(thread) = notes::read(store, &anchor).map_err(notes_error)? else {
            continue;
        };
        let key = anchor.key();
        entries.extend(
            thread
                .entries
                .into_iter()
                .filter(|entry| access.sight.sees(entry))
                .map(|entry| RecentEntry {
                    thread: key.clone(),
                    entry: EntryView::new(entry, None),
                }),
        );
    }
    // RFC 3339 in UTC with a fixed width sorts as text; the thread and id
    // break ties so two calls agree on the order.
    entries.sort_by(|a, b| {
        (&b.entry.at, &b.thread, b.entry.id).cmp(&(&a.entry.at, &a.thread, a.entry.id))
    });
    entries.truncate(limit);
    Ok(Json(RecentView { entries }))
}

/// `GET /api/v1/notes/archive`.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct ArchiveView {
    /// By radargram, then by when it was removed.
    archived: Vec<Archived>,
}

/// The archived threads of removed radargrams.
#[utoipa::path(
    get,
    path = "/api/v1/notes/archive",
    tag = "Notes",
    responses((status = 200, description = "The archive.", body = ArchiveView)),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Admin))))),
)]
pub(super) async fn notes_archive(
    State(state): State<Arc<AppState>>,
    caller: Caller,
) -> Result<impl IntoResponse, ApiError> {
    let access = archive_access(&state, &caller, "see archived notes")?;
    let archived = notes::list_archived(access.project.documents()).map_err(notes_error)?;
    Ok(Json(ArchiveView { archived }))
}

/// The archive is an administrator's, as the archive of picks is: it holds
/// whatever was said about data that is gone, and restoring it writes other
/// people's words back.
fn archive_access<'a>(
    state: &'a AppState,
    caller: &Caller,
    action: &str,
) -> Result<Access<'a>, ApiError> {
    if caller.reader_role < Role::Admin {
        caller.require(Role::Admin, action)?;
    }
    access(state, caller)
}

fn parse_radargram(radargram_id: &str) -> Result<RadargramId, ApiError> {
    RadargramId::new(radargram_id).map_err(|e| ApiError::bad_request("invalid_radargram_id", e))
}

/// `GET /api/v1/notes/archive/{radargram_id}/{archive}`.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub(super) struct ArchivedThreadView {
    radargram_id: String,
    archive: String,
    /// Every entry, oldest first, ending with the removal.
    entries: Vec<EntryView>,
}

/// One archived thread, to read before deciding to restore it.
#[utoipa::path(
    get,
    path = "/api/v1/notes/archive/{radargram_id}/{archive}",
    tag = "Notes",
    responses(
        (status = 200, description = "The archived thread.", body = ArchivedThreadView),
        (status = 400, description = "`invalid_radargram_id` or `invalid_removal`.", body = ErrorBody),
        (status = 404, description = "`no_such_archive`.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Admin))))),
)]
pub(super) async fn archived_thread(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path((radargram_id, archive)): Path<(String, String)>,
) -> Result<impl IntoResponse, ApiError> {
    let access = archive_access(&state, &caller, "see archived notes")?;
    let radargram = parse_radargram(&radargram_id)?;
    let thread = notes::read_archived(access.project.documents(), &radargram, &archive)
        .map_err(notes_error)?
        .ok_or_else(|| {
            ApiError::not_found(
                "no_such_archive",
                format!("'{radargram}' has no archived notes from {archive}."),
            )
        })?;
    Ok(Json(ArchivedThreadView {
        radargram_id: radargram.to_string(),
        archive,
        entries: thread
            .entries
            .into_iter()
            .map(|entry| EntryView::new(entry, None))
            .collect(),
    }))
}

/// Put an archived thread back on its radargram, ahead of anything written
/// there since, and record the restoration in it. The radargram must be in
/// the catalog again.
#[utoipa::path(
    post,
    path = "/api/v1/notes/archive/{radargram_id}/{archive}/restore",
    tag = "Notes",
    responses(
        (status = 204, description = "Restored."),
        (status = 400, description = "`invalid_radargram_id` or `invalid_removal`.", body = ErrorBody),
        (status = 404, description = "`no_such_radargram`, or `no_such_archive`.", body = ErrorBody),
    ),
    extensions(("x-ridal-needs" = json!(Needs::new(Who::Role(Role::Admin))))),
)]
pub(super) async fn restore_archived_thread(
    State(state): State<Arc<AppState>>,
    caller: Caller,
    Path((radargram_id, archive)): Path<(String, String)>,
) -> Result<impl IntoResponse, ApiError> {
    caller.require(Role::Admin, "restore archived notes")?;
    let access = access(&state, &caller)?;
    let radargram = parse_radargram(&radargram_id)?;
    // So a removal cannot archive the radargram between the check that it
    // is there and the write, as restoring picks does.
    let _lifecycle = state.lifecycle_lock().await;
    if state.catalog().find_entry(radargram.as_str()).is_none() {
        return Err(ApiError::not_found(
            "no_such_radargram",
            format!(
                "There is no radargram called '{radargram}' to restore its notes onto. \
                 Add it again first."
            ),
        ));
    }
    notes::restore(
        access.project.documents(),
        &radargram,
        &archive,
        access.user.as_str(),
        &notes::now(),
    )
    .map_err(|e| match e {
        NotesError::Refused("no_such_archive", message) => {
            ApiError::not_found("no_such_archive", message)
        }
        other => notes_error(other),
    })?;
    Ok(StatusCode::NO_CONTENT)
}
