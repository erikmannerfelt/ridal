//! Notes and tasks on a radargram, a group or the project (#587).
//!
//! ```text
//! notes/project.json               the project's thread
//! notes/groups/<group>.json        one group's thread
//! notes/radargrams/<id>.json       one radargram's thread
//! notes/seen/<user>.json           how far each person has read each thread
//! ```
//!
//! # A thread per anchor
//!
//! Every entry is attached to one [`Anchor`], and each anchor has a thread
//! of its own. The scopes are anchor types rather than separate features,
//! so "everything in this project" is a walk over the threads, not a fourth
//! data model to keep in step with the other three.
//!
//! A thread is one JSON document in the project's store, written with the
//! store's conditional writes and retried on a conflict, as the membership
//! list is. Not [`super::jsonl`]: that history rotates and forgets its
//! oldest lines, which an audit log may and a discussion may not.
//!
//! # What an entry is
//!
//! A [`Kind::Note`], a [`Kind::Task`] that someone can resolve, or a
//! [`Kind::Event`] that Ridal wrote: a task resolved, reopened or converted,
//! or a radargram given a new revision, renamed or removed. Each change to a
//! task is an event in the same thread, so resolving is never silent and
//! anyone reading the thread sees who did what.
//!
//! # A radargram's history
//!
//! A note about a radargram is a note about one revision of it, so a
//! radargram's thread records every new revision ([`record_revision`]) as
//! it arrives: from the server, which knows who did it, or noticed by
//! catalog discovery when a file was written on the command line, which
//! does not. A note above a "reprocessed" line is visibly older than the
//! data.
//!
//! The thread follows the radargram. A rename moves it ([`move_thread`]),
//! and a removal archives it, as the radargram's picks are archived
//! ([`archive`]): a different file added later under the same id starts a
//! new thread rather than inheriting one about other data. An administrator
//! can restore an archived thread ([`restore`]).
//!
//! A thread is one feed in time order, with no nesting: a reply is an
//! entry like any other that quotes the note or task it answers
//! (`reply_to`), as in a chat. A reply can itself be replied to, and can
//! be a task. Kept flat so that "task opened, radargram reprocessed, task
//! answered and resolved" reads top to bottom in the order it happened.
//!
//! # Where on the radargram
//!
//! An entry on a radargram may name a [`Place`] there (#593): a point, an
//! extent, or an extent with how it was displayed. It is stored as it was
//! marked and carried to the current revision when it is read, so a
//! reprocessing never rewrites what someone pointed at.
//!
//! # Who sees what
//!
//! Notes are a deliberate departure from independent picking, so reading
//! them is a role the project's administrator sets
//! ([`super::members::MemberSet::notes_read_role`]). Someone below it who
//! may still pick can post *blind*: to a radargram, not as a reply, and seeing
//! afterwards only their own posts and whether each is resolved. Replies to
//! a blind post are not shown to its author, so the people who read notes
//! can discuss it before answering. [`Sight`] is that rule, applied to
//! every read.

#![cfg_attr(
    not(feature = "server"),
    allow(
        dead_code,
        reason = "notes are written and read through the server's HTTP \
                  routes; a CLI-only build still needs the types for the \
                  events it writes"
    )
)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::store::{DocumentStore, Expectation, StoreError};
use crate::identity::{GroupId, RadargramId, UserId};
use crate::interp::place::Place;

/// Where the threads live, relative to the store's root.
pub const NOTES_DIR: &str = "notes";
const GROUPS_DIR: &str = "groups";
const RADARGRAMS_DIR: &str = "radargrams";
const SEEN_DIR: &str = "seen";
const PROJECT_FILE: &str = "project.json";
const SUFFIX: &str = ".json";

/// The longest text an entry may hold, in characters. Long enough for a
/// careful paragraph or three; short enough that a pasted log is refused
/// rather than stored.
pub const MAX_TEXT_CHARS: usize = 10_000;

/// How many times a write is retried when someone else's write landed
/// between the read and the write. Within one server [`WRITES`] already
/// orders them, so a collision means another process -- the command line
/// writing an event -- and a third in a row means something other than bad
/// luck.
const ATTEMPTS: usize = 3;

/// Orders this process's read-modify-writes of notes documents.
///
/// The store's conditional write refuses a lost update but cannot prevent
/// one writer from losing every race to a busier one. Taken around the
/// whole read, change and write, it makes the retry the exception (another
/// process) rather than the rule. One lock for every thread, like the
/// store's: posts arrive at human speed.
static WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn writes() -> std::sync::MutexGuard<'static, ()> {
    // A panic while holding it leaves no half-written state behind: every
    // write is the store's atomic rename.
    WRITES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Now, as every entry records a time: RFC 3339 in UTC, to the second,
/// with a `Z`. One form throughout, so that times from different threads
/// sort as text.
pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// What a thread is attached to.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Anchor {
    Project,
    Group(GroupId),
    Radargram(RadargramId),
}

impl Anchor {
    /// Parse the form [`Self::key`] writes: `project`, `group:<id>` or
    /// `radargram:<id>`.
    pub fn parse(key: &str) -> Result<Anchor, String> {
        if key == "project" {
            return Ok(Anchor::Project);
        }
        match key.split_once(':') {
            Some(("group", id)) => GroupId::new(id).map(Anchor::Group),
            Some(("radargram", id)) => RadargramId::new(id).map(Anchor::Radargram),
            _ => Err(format!(
                "'{key}' is not a thread. Use 'project', 'group:<id>' or 'radargram:<id>'."
            )),
        }
    }

    /// The thread's name in the API and in the seen state.
    pub fn key(&self) -> String {
        match self {
            Anchor::Project => "project".to_string(),
            Anchor::Group(id) => format!("group:{id}"),
            Anchor::Radargram(id) => format!("radargram:{id}"),
        }
    }

    fn path(&self) -> PathBuf {
        let dir = PathBuf::from(NOTES_DIR);
        match self {
            Anchor::Project => dir.join(PROJECT_FILE),
            Anchor::Group(id) => dir.join(GROUPS_DIR).join(format!("{id}{SUFFIX}")),
            Anchor::Radargram(id) => dir.join(RADARGRAMS_DIR).join(format!("{id}{SUFFIX}")),
        }
    }
}

/// What an entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Something said.
    Note,
    /// Something to be done, which someone can resolve.
    Task,
    /// Something that happened, written by Ridal.
    Event,
}

/// Who did something, and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub struct Stamp {
    /// The account.
    pub by: String,
    /// RFC 3339, UTC.
    pub at: String,
}

/// What an event records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// The task `entry` was resolved.
    Resolved { entry: u64 },
    /// The task `entry` was reopened.
    Reopened { entry: u64 },
    /// The entry `entry` became a note or a task.
    Converted { entry: u64, to: Kind },
    /// The radargram's file became revision `to`, from `from` when it had
    /// one before.
    Revised {
        #[cfg_attr(feature = "server", schema(required = true))]
        from: Option<String>,
        to: String,
        how: Arrival,
    },
    /// The radargram used to be called `from`, and its thread moved here.
    Renamed { from: String },
    /// The radargram was removed from the catalog, and this thread archived.
    Removed,
    /// An administrator restored this thread from the archive.
    Restored,
}

/// How a revision arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Arrival {
    /// Uploaded, processed on the server or copied, as a new radargram.
    Added,
    /// Put behind the existing radargram: a replacement, a draft committed
    /// or a batch reprocessing.
    Replaced,
    /// Found by catalog discovery, so written outside the server, typically
    /// by `ridal process` on the command line. Nobody is named.
    Discovered,
}

/// One entry in a thread, as it is stored: what an entry does not have is
/// left out of the file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Unique within the thread, and increasing: a later entry has a larger
    /// id, which is what the seen state counts by.
    pub id: u64,
    /// When it was written. RFC 3339, UTC.
    pub at: String,
    /// The account that wrote it, or did what an event records. Empty for
    /// something Ridal noticed rather than someone did.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub by: String,
    pub kind: Kind,
    /// The note or task this replies to, which it quotes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<u64>,
    /// Markdown. Empty for an event, and for an entry that was deleted.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// Where on the radargram it is about, as it was marked (#593).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
    /// The radargram's revision when it was written, for a radargram's
    /// thread: what "written before the last reprocessing" compares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// Posted by someone who may not read the thread (#587). Its replies
    /// are not shown to them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub blind: bool,
    /// When its text was last changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<String>,
    /// For a task: who resolved it, unless it is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved: Option<Stamp>,
    /// Who deleted it. Its text is gone; the entry stays so that its
    /// replies still read as replies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted: Option<Stamp>,
    /// For an event: what happened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<Event>,
}

impl Entry {
    /// Whether it is a task nobody has resolved or deleted.
    pub fn is_open_task(&self) -> bool {
        self.kind == Kind::Task && self.resolved.is_none() && self.deleted.is_none()
    }

    /// Whether someone said it, rather than Ridal recording something.
    fn is_said(&self) -> bool {
        self.kind != Kind::Event && self.deleted.is_none()
    }
}

/// The entries attached to one anchor, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Thread {
    #[serde(default)]
    pub entries: Vec<Entry>,
}

/// What a new entry says, before the thread gives it an id.
#[derive(Debug, Clone)]
pub struct Post {
    pub by: String,
    pub at: String,
    pub kind: Kind,
    pub reply_to: Option<u64>,
    pub text: String,
    pub place: Option<Place>,
    pub revision: Option<String>,
    pub blind: bool,
}

#[derive(Debug)]
pub enum NotesError {
    Store(StoreError),
    Malformed {
        path: PathBuf,
        message: String,
    },
    /// No entry with this id, or none the caller may see.
    NoSuchEntry(u64),
    /// What was asked for does not fit the entry or the thread, with a
    /// sentence saying why.
    Refused(&'static str, String),
}

impl std::fmt::Display for NotesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NotesError::Store(e) => write!(f, "{e}"),
            NotesError::Malformed { path, message } => {
                write!(
                    f,
                    "{} is not a valid notes document: {message}",
                    path.display()
                )
            }
            NotesError::NoSuchEntry(id) => write!(f, "There is no entry {id} in this thread."),
            NotesError::Refused(_, message) => f.write_str(message),
        }
    }
}

impl std::error::Error for NotesError {}

impl From<StoreError> for NotesError {
    fn from(e: StoreError) -> Self {
        NotesError::Store(e)
    }
}

fn refused(code: &'static str, message: impl Into<String>) -> NotesError {
    NotesError::Refused(code, message.into())
}

/// The text of a new or edited entry, trimmed, or why it cannot be kept.
fn checked_text(text: &str) -> Result<String, NotesError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(refused("empty_text", "A note needs some text."));
    }
    let chars = text.chars().count();
    if chars > MAX_TEXT_CHARS {
        return Err(refused(
            "text_too_long",
            format!("A note may be at most {MAX_TEXT_CHARS} characters; this one is {chars}."),
        ));
    }
    Ok(text.to_string())
}

impl Thread {
    fn next_id(&self) -> u64 {
        self.entries.last().map_or(1, |entry| entry.id + 1)
    }

    pub fn get(&self, id: u64) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    fn get_mut(&mut self, id: u64) -> Result<&mut Entry, NotesError> {
        self.entries
            .iter_mut()
            .find(|entry| entry.id == id)
            .ok_or(NotesError::NoSuchEntry(id))
    }

    /// The highest id in the thread, or 0 when it is empty.
    pub fn last_id(&self) -> u64 {
        self.entries.last().map_or(0, |entry| entry.id)
    }

    /// The revision the thread last recorded the radargram arriving at.
    pub fn last_revision(&self) -> Option<&str> {
        self.entries
            .iter()
            .rev()
            .find_map(|entry| match &entry.event {
                Some(Event::Revised { to, .. }) => Some(to.as_str()),
                _ => None,
            })
    }

    /// Append `other`'s entries after this thread's, renumbered so ids keep
    /// increasing, with their replies and events still pointing at the
    /// entries they meant.
    fn append(&mut self, other: Thread) {
        let offset = self.last_id();
        let shift = |id: u64| id + offset;
        for mut entry in other.entries {
            entry.id = shift(entry.id);
            entry.reply_to = entry.reply_to.map(shift);
            entry.event = entry.event.map(|event| match event {
                Event::Resolved { entry } => Event::Resolved {
                    entry: shift(entry),
                },
                Event::Reopened { entry } => Event::Reopened {
                    entry: shift(entry),
                },
                Event::Converted { entry, to } => Event::Converted {
                    entry: shift(entry),
                    to,
                },
                other => other,
            });
            self.entries.push(entry);
        }
    }

    fn push_event(&mut self, by: &str, at: &str, event: Event) {
        let id = self.next_id();
        self.entries.push(Entry {
            id,
            at: at.to_string(),
            by: by.to_string(),
            kind: Kind::Event,
            reply_to: None,
            text: String::new(),
            place: None,
            revision: None,
            blind: false,
            edited_at: None,
            resolved: None,
            deleted: None,
            event: Some(event),
        });
    }

    /// Add a note, task or reply. Returns its id.
    pub fn post(&mut self, post: Post) -> Result<u64, NotesError> {
        if post.kind == Kind::Event {
            return Err(refused("invalid_kind", "Only Ridal writes events."));
        }
        let text = checked_text(&post.text)?;
        if let Some(quoted) = post.reply_to {
            let replied = self.get(quoted).ok_or(NotesError::NoSuchEntry(quoted))?;
            if replied.kind == Kind::Event {
                return Err(refused(
                    "invalid_reply",
                    "Replies quote a note or task, not something Ridal recorded.",
                ));
            }
            if replied.deleted.is_some() {
                return Err(refused(
                    "invalid_reply",
                    "That entry was deleted, so it cannot be replied to.",
                ));
            }
            if post.blind {
                return Err(refused(
                    "invalid_reply",
                    "A post by someone who cannot read the thread is never a reply.",
                ));
            }
        }
        let id = self.next_id();
        self.entries.push(Entry {
            id,
            at: post.at,
            by: post.by,
            kind: post.kind,
            reply_to: post.reply_to,
            text,
            place: post.place,
            revision: post.revision,
            blind: post.blind,
            edited_at: None,
            resolved: None,
            deleted: None,
            event: None,
        });
        Ok(id)
    }

    /// Change an entry's text, and its place unless `place` is `None`:
    /// `Some(None)` takes it away. Who may is the caller's decision.
    pub fn edit(
        &mut self,
        id: u64,
        text: &str,
        place: Option<Option<Place>>,
        at: &str,
    ) -> Result<(), NotesError> {
        let text = checked_text(text)?;
        let entry = self.get_mut(id)?;
        if !entry.is_said() {
            return Err(refused(
                "not_editable",
                "Only a note or task that is still there can be edited.",
            ));
        }
        let place = place.unwrap_or_else(|| entry.place.clone());
        if entry.text != text || entry.place != place {
            entry.text = text;
            entry.place = place;
            entry.edited_at = Some(at.to_string());
        }
        Ok(())
    }

    /// Delete an entry's text and place, leaving a stub that says who did.
    pub fn delete(&mut self, id: u64, by: &str, at: &str) -> Result<(), NotesError> {
        let entry = self.get_mut(id)?;
        if !entry.is_said() {
            return Err(refused(
                "not_deletable",
                "Only a note or task that is still there can be deleted.",
            ));
        }
        entry.text.clear();
        entry.place = None;
        entry.deleted = Some(Stamp {
            by: by.to_string(),
            at: at.to_string(),
        });
        Ok(())
    }

    /// Make a note a task, or a task a note. A task that becomes
    /// a note loses its resolution, so nothing can sit resolved and hidden
    /// as a note.
    pub fn convert(&mut self, id: u64, to: Kind, by: &str, at: &str) -> Result<(), NotesError> {
        if to == Kind::Event {
            return Err(refused("invalid_kind", "Only Ridal writes events."));
        }
        let entry = self.get_mut(id)?;
        if !entry.is_said() {
            return Err(refused(
                "not_convertible",
                "Only a note or task that is still there can be converted.",
            ));
        }
        if entry.kind == to {
            return Ok(());
        }
        entry.kind = to;
        entry.resolved = None;
        self.push_event(by, at, Event::Converted { entry: id, to });
        Ok(())
    }

    /// Mark a task done.
    pub fn resolve(&mut self, id: u64, by: &str, at: &str) -> Result<(), NotesError> {
        let entry = self.get_mut(id)?;
        if entry.kind != Kind::Task || entry.deleted.is_some() {
            return Err(refused("not_a_task", "Only a task can be resolved."));
        }
        if let Some(resolved) = &entry.resolved {
            return Err(refused(
                "already_resolved",
                format!("{} resolved this task at {}.", resolved.by, resolved.at),
            ));
        }
        entry.resolved = Some(Stamp {
            by: by.to_string(),
            at: at.to_string(),
        });
        self.push_event(by, at, Event::Resolved { entry: id });
        Ok(())
    }

    /// Open a resolved task again.
    pub fn reopen(&mut self, id: u64, by: &str, at: &str) -> Result<(), NotesError> {
        let entry = self.get_mut(id)?;
        if entry.kind != Kind::Task || entry.deleted.is_some() {
            return Err(refused("not_a_task", "Only a task can be reopened."));
        }
        if entry.resolved.is_none() {
            return Err(refused("not_resolved", "This task is already open."));
        }
        entry.resolved = None;
        self.push_event(by, at, Event::Reopened { entry: id });
        Ok(())
    }
}

/// How much of a thread someone may see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sight {
    /// Everything: they may read notes.
    All,
    /// Their own posts that are not replies, and nothing else: someone who may post
    /// blind but not read (#587).
    OwnPosts(String),
}

impl Sight {
    pub fn sees(&self, entry: &Entry) -> bool {
        match self {
            Sight::All => true,
            Sight::OwnPosts(user) => {
                &entry.by == user && entry.reply_to.is_none() && entry.kind != Kind::Event
            }
        }
    }
}

/// One thread at a glance, as one person sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub struct Summary {
    /// The thread, as [`Anchor::key`] names it.
    pub thread: String,
    /// Notes and tasks still there, replies included.
    pub notes: usize,
    pub open_tasks: usize,
    /// Whether someone else said something after what they last read.
    /// Events never make a thread unread: a batch reprocessing must not
    /// light up the whole catalog.
    pub unread: bool,
    /// When anything in it last happened, events included.
    #[cfg_attr(feature = "server", schema(required = true))]
    pub last_activity: Option<String>,
    /// Whether what it is about is gone from the catalog: a group with no
    /// radargrams left, or a radargram that is not served. Its notes stay
    /// readable, and come back into use if the id does.
    pub orphaned: bool,
}

/// `thread` at a glance for `user`, who has read up to `seen`.
pub fn summarize(
    anchor: &Anchor,
    thread: &Thread,
    sight: &Sight,
    user: &str,
    seen: u64,
) -> Summary {
    let visible = || thread.entries.iter().filter(|entry| sight.sees(entry));
    Summary {
        thread: anchor.key(),
        notes: visible().filter(|entry| entry.is_said()).count(),
        open_tasks: visible().filter(|entry| entry.is_open_task()).count(),
        unread: visible().any(|entry| entry.id > seen && entry.is_said() && entry.by != user),
        last_activity: visible().map(|entry| entry.at.clone()).max(),
        orphaned: false,
    }
}

/// Read one thread, or `None` when nobody has written to it.
pub fn read(store: &DocumentStore, anchor: &Anchor) -> Result<Option<Thread>, NotesError> {
    let path = anchor.path();
    let Some(document) = store.read(&path)? else {
        return Ok(None);
    };
    serde_json::from_str(&document.text)
        .map(Some)
        .map_err(|e| NotesError::Malformed {
            path: store.root().join(&path),
            message: e.to_string(),
        })
}

/// Change one thread, retrying when another write landed in between.
///
/// `change` sees the thread as it is on disk, so a retry decides again
/// against what the other writer left: a task resolved meanwhile is refused
/// as already resolved, not resolved twice.
pub fn update<T>(
    store: &DocumentStore,
    anchor: &Anchor,
    mut change: impl FnMut(&mut Thread) -> Result<T, NotesError>,
) -> Result<T, NotesError> {
    let path = anchor.path();
    let _writes = writes();
    let mut attempts = 0;
    loop {
        attempts += 1;
        let (mut thread, expectation) = match store.read(&path)? {
            Some(document) => (
                serde_json::from_str::<Thread>(&document.text).map_err(|e| {
                    NotesError::Malformed {
                        path: store.root().join(&path),
                        message: e.to_string(),
                    }
                })?,
                Expectation::Version(document.version),
            ),
            None => (Thread::default(), Expectation::Absent),
        };
        let before = thread.entries.len();
        let outcome = change(&mut thread)?;
        // A change that decided there was nothing to add writes nothing, so
        // a thread is never created empty.
        if thread.entries.len() == before && expectation == Expectation::Absent {
            return Ok(outcome);
        }
        let mut text =
            serde_json::to_string_pretty(&thread).map_err(|e| NotesError::Malformed {
                path: store.root().join(&path),
                message: e.to_string(),
            })?;
        text.push('\n');
        match store.write(&path, &text, &expectation) {
            Ok(_) => return Ok(outcome),
            Err(StoreError::Conflict { .. }) if attempts < ATTEMPTS => continue,
            Err(e) => return Err(e.into()),
        }
    }
}

/// Every thread that has been written to, project first, then groups, then
/// radargrams, each in id order.
///
/// A file whose name is not a valid id is skipped: it cannot have been
/// written by Ridal, and one stray file should not hide every thread.
pub fn anchors(store: &DocumentStore) -> Result<Vec<Anchor>, NotesError> {
    let dir = PathBuf::from(NOTES_DIR);
    let mut anchors = Vec::new();
    if store.version(&dir.join(PROJECT_FILE))?.is_some() {
        anchors.push(Anchor::Project);
    }
    for stem in store.list_stems(&dir.join(GROUPS_DIR), SUFFIX)? {
        if let Ok(id) = GroupId::new(stem) {
            anchors.push(Anchor::Group(id));
        }
    }
    for stem in store.list_stems(&dir.join(RADARGRAMS_DIR), SUFFIX)? {
        if let Ok(id) = RadargramId::new(stem) {
            anchors.push(Anchor::Radargram(id));
        }
    }
    Ok(anchors)
}

/// Record that `radargram` is now at revision `to`.
///
/// `from` is the revision it replaced when the caller knows it; otherwise
/// the thread's own last record stands in. Nothing is written when the
/// thread already says it is at `to`: the server records a replacement
/// before the catalog is rediscovered, and discovery must not record the
/// same arrival again as one nobody made.
pub fn record_revision(
    store: &DocumentStore,
    radargram: &RadargramId,
    from: Option<&str>,
    to: &str,
    how: Arrival,
    by: &str,
    at: &str,
) -> Result<(), NotesError> {
    update(store, &Anchor::Radargram(radargram.clone()), |thread| {
        let last = thread.last_revision();
        if last == Some(to) {
            return Ok(());
        }
        let from = from.or(last).map(str::to_string);
        thread.push_event(
            by,
            at,
            Event::Revised {
                from,
                to: to.to_string(),
                how,
            },
        );
        Ok(())
    })
}

/// Move the thread of `from` onto `to`, after whatever `to` has already,
/// and record the rename there (#500). Everyone's place in the old thread
/// moves with it, so a rename does not make old notes unread.
pub fn move_thread(
    store: &DocumentStore,
    from: &RadargramId,
    to: &RadargramId,
    by: &str,
    at: &str,
) -> Result<(), NotesError> {
    let old = Anchor::Radargram(from.clone());
    let new = Anchor::Radargram(to.clone());
    let Some(moved) = read(store, &old)? else {
        return Ok(());
    };
    // `to` is normally a copy made a moment ago, holding one event: that it
    // was added. The old thread goes first, so the history reads in order
    // and the ids people have read up to still mean the same entries.
    update(store, &new, |thread| {
        let arrived = std::mem::replace(thread, moved.clone());
        thread.append(arrived);
        thread.push_event(
            by,
            at,
            Event::Renamed {
                from: from.to_string(),
            },
        );
        Ok(())
    })?;
    store.remove(&old.path(), &Expectation::Any)?;

    let old_key = old.key();
    let seen_dir = PathBuf::from(NOTES_DIR).join(SEEN_DIR);
    for stem in store.list_stems(&seen_dir, SUFFIX)? {
        let Ok(user) = UserId::new(stem) else {
            continue;
        };
        if let Some(id) = read_seen(store, &user).get(&old_key).copied() {
            mark_seen(store, &user, &new, id)?;
        }
    }
    Ok(())
}

const ARCHIVE_DIR: &str = "archived";

fn archive_dir(radargram: &RadargramId) -> PathBuf {
    PathBuf::from(NOTES_DIR)
        .join(ARCHIVE_DIR)
        .join(radargram.as_str())
}

/// Archive the thread of a radargram being removed, ending it with the
/// removal. Returns the archive's name, or `None` when there was no thread.
///
/// Named by when, as an archived radargram's picks are: `:` is not a
/// filename character on Windows, and a second removal in the same second
/// gets a suffix rather than replacing the first.
pub fn archive(
    store: &DocumentStore,
    radargram: &RadargramId,
    by: &str,
    at: &str,
) -> Result<Option<String>, NotesError> {
    let anchor = Anchor::Radargram(radargram.clone());
    if read(store, &anchor)?.is_none() {
        return Ok(None);
    }
    let thread = update(store, &anchor, |thread| {
        thread.push_event(by, at, Event::Removed);
        Ok(thread.clone())
    })?;
    let base = at.replace(':', "-");
    let dir = archive_dir(radargram);
    let taken = store.list_stems(&dir, SUFFIX)?;
    let name = std::iter::once(base.clone())
        .chain((2..).map(|n| format!("{base}-{n}")))
        .find(|name| !taken.contains(name))
        .unwrap_or(base);
    let mut text = serde_json::to_string_pretty(&thread).map_err(|e| NotesError::Malformed {
        path: store.root().join(anchor.path()),
        message: e.to_string(),
    })?;
    text.push('\n');
    // Written before the original is removed, so a failure between the two
    // leaves a copy rather than nothing.
    store.write(
        &dir.join(format!("{name}{SUFFIX}")),
        &text,
        &Expectation::Absent,
    )?;
    store.remove(&anchor.path(), &Expectation::Any)?;
    Ok(Some(name))
}

/// One archived thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub struct Archived {
    pub radargram_id: String,
    /// Which archive of it, by when it was removed.
    pub removal: String,
    /// Notes and tasks in it, replies included.
    pub notes: usize,
    pub open_tasks: usize,
}

/// Every archived thread, by radargram and then removal.
pub fn list_archived(store: &DocumentStore) -> Result<Vec<Archived>, NotesError> {
    let root = PathBuf::from(NOTES_DIR).join(ARCHIVE_DIR);
    let mut archived = Vec::new();
    for id in store.list_subdirectories(&root)? {
        let Ok(radargram) = RadargramId::new(id) else {
            continue;
        };
        for removal in store.list_stems(&archive_dir(&radargram), SUFFIX)? {
            let Some(thread) = read_archived(store, &radargram, &removal)? else {
                continue;
            };
            archived.push(Archived {
                radargram_id: radargram.to_string(),
                notes: thread.entries.iter().filter(|e| e.is_said()).count(),
                open_tasks: thread.entries.iter().filter(|e| e.is_open_task()).count(),
                removal,
            });
        }
    }
    Ok(archived)
}

fn archived_path(radargram: &RadargramId, removal: &str) -> Result<PathBuf, NotesError> {
    // A removal names a file in the archive and nothing else.
    if removal.is_empty()
        || !removal
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err(refused(
            "invalid_removal",
            format!("'{removal}' is not an archive of this radargram."),
        ));
    }
    Ok(archive_dir(radargram).join(format!("{removal}{SUFFIX}")))
}

/// One archived thread, whole.
pub fn read_archived(
    store: &DocumentStore,
    radargram: &RadargramId,
    removal: &str,
) -> Result<Option<Thread>, NotesError> {
    let path = archived_path(radargram, removal)?;
    let Some(document) = store.read(&path)? else {
        return Ok(None);
    };
    serde_json::from_str(&document.text)
        .map(Some)
        .map_err(|e| NotesError::Malformed {
            path: store.root().join(&path),
            message: e.to_string(),
        })
}

/// Put an archived thread back on its radargram, before whatever the
/// radargram's thread has gained since, and record that it was restored.
///
/// For an administrator to decide: the id may now name different data,
/// which is why a removal archives rather than leaving the thread to
/// reattach by itself.
pub fn restore(
    store: &DocumentStore,
    radargram: &RadargramId,
    removal: &str,
    by: &str,
    at: &str,
) -> Result<(), NotesError> {
    let path = archived_path(radargram, removal)?;
    let archived = read_archived(store, radargram, removal)?.ok_or_else(|| {
        refused(
            "no_such_archive",
            format!("'{radargram}' has no archived notes from {removal}."),
        )
    })?;
    update(store, &Anchor::Radargram(radargram.clone()), |thread| {
        let since = std::mem::replace(thread, archived.clone());
        thread.append(since);
        thread.push_event(by, at, Event::Restored);
        Ok(())
    })?;
    store.remove(&path, &Expectation::Any)?;
    Ok(())
}

/// How far one person has read each thread: the last entry id they saw,
/// by [`Anchor::key`].
///
/// A document of its own rather than a field in their preferences: it is
/// written every time they open a thread, and preferences are written when
/// they change their mind about how to look at something.
pub type Seen = BTreeMap<String, u64>;

fn seen_path(user: &UserId) -> PathBuf {
    PathBuf::from(NOTES_DIR)
        .join(SEEN_DIR)
        .join(format!("{user}{SUFFIX}"))
}

/// What `user` has read. A damaged file reads as nothing read, which costs
/// them some unread markers rather than every page with notes on it.
pub fn read_seen(store: &DocumentStore, user: &UserId) -> Seen {
    store
        .read(&seen_path(user))
        .ok()
        .flatten()
        .and_then(|document| serde_json::from_str(&document.text).ok())
        .unwrap_or_default()
}

/// Record that `user` has read `anchor` up to entry `id`. Never moves
/// backwards: a tab opened earlier must not mark newer entries unread again.
pub fn mark_seen(
    store: &DocumentStore,
    user: &UserId,
    anchor: &Anchor,
    id: u64,
) -> Result<u64, NotesError> {
    let path = seen_path(user);
    let _writes = writes();
    let mut attempts = 0;
    loop {
        attempts += 1;
        let (mut seen, expectation) = match store.read(&path)? {
            Some(document) => (
                serde_json::from_str::<Seen>(&document.text).unwrap_or_default(),
                Expectation::Version(document.version),
            ),
            None => (Seen::new(), Expectation::Absent),
        };
        let at = seen.entry(anchor.key()).or_insert(0);
        if *at >= id {
            return Ok(*at);
        }
        *at = id;
        let text = serde_json::to_string_pretty(&seen).unwrap_or_default() + "\n";
        match store.write(&path, &text, &expectation) {
            Ok(_) => return Ok(id),
            Err(StoreError::Conflict { .. }) if attempts < ATTEMPTS => continue,
            Err(e) => return Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, DocumentStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = DocumentStore::new(dir.path().to_path_buf());
        (dir, store)
    }

    fn radargram(id: &str) -> Anchor {
        Anchor::Radargram(RadargramId::new(id).unwrap())
    }

    fn post(by: &str, kind: Kind, text: &str) -> Post {
        Post {
            by: by.to_string(),
            at: "2026-12-08T12:00:00Z".to_string(),
            kind,
            reply_to: None,
            text: text.to_string(),
            place: None,
            revision: None,
            blind: false,
        }
    }

    const AT: &str = "2026-12-08T13:00:00Z";

    #[test]
    fn anchors_round_trip_through_their_keys() {
        for key in ["project", "group:campaign-2022", "radargram:line-01"] {
            assert_eq!(Anchor::parse(key).unwrap().key(), key);
        }
        for bad in [
            "",
            "projects",
            "group:",
            "radargram:../x",
            "layer:bed",
            "group:_x",
        ] {
            assert!(Anchor::parse(bad).is_err(), "{bad} should not parse");
        }
    }

    #[test]
    fn entries_get_increasing_ids_and_replies_quote_any_note_or_task() {
        let mut thread = Thread::default();
        let task = thread
            .post(post("erik", Kind::Task, "Needs more gain"))
            .unwrap();
        let reply = thread
            .post(Post {
                reply_to: Some(task),
                ..post("noterik", Kind::Note, "Agreed")
            })
            .unwrap();
        assert_eq!((task, reply), (1, 2));

        // Flat, as a chat is: a reply to a reply, and a reply that is a
        // task, are entries like any other.
        let to_reply = thread
            .post(Post {
                reply_to: Some(reply),
                ..post("erik", Kind::Note, "A reply to a reply")
            })
            .unwrap();
        let task_reply = thread
            .post(Post {
                reply_to: Some(task),
                ..post("erik", Kind::Task, "Rerun with gain(10)")
            })
            .unwrap();
        assert_eq!(thread.get(to_reply).unwrap().reply_to, Some(reply));
        assert!(thread.get(task_reply).unwrap().is_open_task());

        thread.resolve(task_reply, "erik", AT).unwrap();
        let event = thread.last_id();
        assert!(matches!(
            thread.post(Post {
                reply_to: Some(event),
                ..post("erik", Kind::Note, "To an event")
            }),
            Err(NotesError::Refused("invalid_reply", _))
        ));
        thread.delete(reply, "noterik", AT).unwrap();
        assert!(matches!(
            thread.post(Post {
                reply_to: Some(reply),
                ..post("erik", Kind::Note, "To a deleted entry")
            }),
            Err(NotesError::Refused("invalid_reply", _))
        ));
        assert!(matches!(
            thread.post(Post {
                reply_to: Some(99),
                ..post("erik", Kind::Note, "x")
            }),
            Err(NotesError::NoSuchEntry(99))
        ));
    }

    #[test]
    fn text_is_trimmed_and_bounded() {
        let mut thread = Thread::default();
        assert!(matches!(
            thread.post(post("erik", Kind::Note, "   ")),
            Err(NotesError::Refused("empty_text", _))
        ));
        assert!(matches!(
            thread.post(post("erik", Kind::Note, &"x".repeat(MAX_TEXT_CHARS + 1))),
            Err(NotesError::Refused("text_too_long", _))
        ));
        // Characters, not bytes: ø is two bytes.
        let id = thread
            .post(post("erik", Kind::Note, &"ø".repeat(MAX_TEXT_CHARS)))
            .unwrap();
        thread.edit(id, "  Drønbreen  ", None, AT).unwrap();
        assert_eq!(thread.get(id).unwrap().text, "Drønbreen");
        assert_eq!(thread.get(id).unwrap().edited_at.as_deref(), Some(AT));
    }

    #[test]
    fn an_unchanged_edit_is_not_marked_as_edited() {
        let mut thread = Thread::default();
        let id = thread.post(post("erik", Kind::Note, "Same")).unwrap();
        thread.edit(id, "Same", None, AT).unwrap();
        assert_eq!(thread.get(id).unwrap().edited_at, None);
    }

    #[test]
    fn resolving_and_reopening_write_events_and_refuse_repeats() {
        let mut thread = Thread::default();
        let id = thread
            .post(post("erik", Kind::Task, "Increase the gain"))
            .unwrap();
        thread.resolve(id, "noterik", AT).unwrap();
        assert!(!thread.get(id).unwrap().is_open_task());
        assert!(matches!(
            thread.resolve(id, "erik", AT),
            Err(NotesError::Refused("already_resolved", _))
        ));
        thread.reopen(id, "erik", AT).unwrap();
        assert!(thread.get(id).unwrap().is_open_task());
        assert!(matches!(
            thread.reopen(id, "erik", AT),
            Err(NotesError::Refused("not_resolved", _))
        ));

        let events: Vec<_> = thread
            .entries
            .iter()
            .filter_map(|entry| entry.event.clone().map(|event| (entry.by.clone(), event)))
            .collect();
        assert_eq!(
            events,
            vec![
                ("noterik".to_string(), Event::Resolved { entry: id }),
                ("erik".to_string(), Event::Reopened { entry: id }),
            ]
        );
    }

    #[test]
    fn a_note_cannot_be_resolved() {
        let mut thread = Thread::default();
        let id = thread
            .post(post("erik", Kind::Note, "Just a note"))
            .unwrap();
        assert!(matches!(
            thread.resolve(id, "erik", AT),
            Err(NotesError::Refused("not_a_task", _))
        ));
    }

    #[test]
    fn converting_a_resolved_task_to_a_note_clears_its_resolution() {
        let mut thread = Thread::default();
        let id = thread
            .post(post("erik", Kind::Task, "Check the DEM"))
            .unwrap();
        thread.resolve(id, "noterik", AT).unwrap();
        thread.convert(id, Kind::Note, "erik", AT).unwrap();
        let entry = thread.get(id).unwrap();
        assert_eq!(entry.kind, Kind::Note);
        assert_eq!(entry.resolved, None);

        // Back to a task: open, not silently resolved again.
        thread.convert(id, Kind::Task, "erik", AT).unwrap();
        assert!(thread.get(id).unwrap().is_open_task());
        assert_eq!(
            thread.entries.last().unwrap().event,
            Some(Event::Converted {
                entry: id,
                to: Kind::Task
            })
        );
    }

    #[test]
    fn converting_to_what_it_already_is_writes_no_event() {
        let mut thread = Thread::default();
        let id = thread.post(post("erik", Kind::Note, "x")).unwrap();
        thread.convert(id, Kind::Note, "erik", AT).unwrap();
        assert_eq!(thread.entries.len(), 1);
    }

    #[test]
    fn a_reply_converts_and_keeps_what_it_quotes() {
        let mut thread = Thread::default();
        let task = thread.post(post("erik", Kind::Task, "x")).unwrap();
        let reply = thread
            .post(Post {
                reply_to: Some(task),
                ..post("erik", Kind::Note, "y")
            })
            .unwrap();
        thread.convert(reply, Kind::Task, "erik", AT).unwrap();
        let converted = thread.get(reply).unwrap();
        assert!(converted.is_open_task());
        assert_eq!(converted.reply_to, Some(task));
    }

    #[test]
    fn a_deleted_entry_keeps_its_place_but_not_its_text() {
        let mut thread = Thread::default();
        let task = thread.post(post("erik", Kind::Task, "Secret")).unwrap();
        thread
            .post(Post {
                reply_to: Some(task),
                ..post("noterik", Kind::Note, "Reply")
            })
            .unwrap();
        thread.delete(task, "admin", AT).unwrap();
        let entry = thread.get(task).unwrap();
        assert!(entry.text.is_empty());
        assert_eq!(entry.deleted.as_ref().unwrap().by, "admin");
        assert!(!entry.is_open_task());
        assert_eq!(thread.entries.len(), 2);
        assert!(thread.edit(task, "Back", None, AT).is_err());
        assert!(thread.resolve(task, "erik", AT).is_err());
        assert!(thread
            .post(Post {
                reply_to: Some(task),
                ..post("erik", Kind::Note, "Late reply")
            })
            .is_err());
    }

    #[test]
    fn a_blind_poster_sees_only_their_own_posts() {
        let mut thread = Thread::default();
        let blind = thread
            .post(Post {
                blind: true,
                ..post("picker", Kind::Task, "DEM looks off at trace 400")
            })
            .unwrap();
        thread
            .post(Post {
                reply_to: Some(blind),
                ..post("erik", Kind::Note, "Is this the 2008 DEM?")
            })
            .unwrap();
        thread.post(post("erik", Kind::Note, "Unrelated")).unwrap();
        thread.resolve(blind, "erik", AT).unwrap();

        let sight = Sight::OwnPosts("picker".to_string());
        let seen: Vec<u64> = thread
            .entries
            .iter()
            .filter(|entry| sight.sees(entry))
            .map(|entry| entry.id)
            .collect();
        assert_eq!(seen, vec![blind]);
        // They still learn it was resolved: that is on the entry itself.
        assert!(thread.get(blind).unwrap().resolved.is_some());
        assert_eq!(
            thread
                .entries
                .iter()
                .filter(|entry| Sight::All.sees(entry))
                .count(),
            4
        );
    }

    #[test]
    fn a_blind_post_is_never_a_reply() {
        let mut thread = Thread::default();
        let task = thread.post(post("erik", Kind::Task, "x")).unwrap();
        assert!(thread
            .post(Post {
                reply_to: Some(task),
                blind: true,
                ..post("picker", Kind::Note, "y")
            })
            .is_err());
    }

    #[test]
    fn unread_counts_what_others_said_but_not_events_or_own_entries() {
        let anchor = radargram("line-01");
        let mut thread = Thread::default();
        let mine = thread.post(post("erik", Kind::Task, "Mine")).unwrap();
        let summary = summarize(&anchor, &thread, &Sight::All, "erik", 0);
        assert!(!summary.unread, "your own entries are never unread");
        assert_eq!((summary.notes, summary.open_tasks), (1, 1));

        thread.resolve(mine, "noterik", AT).unwrap();
        let summary = summarize(&anchor, &thread, &Sight::All, "erik", mine);
        assert!(!summary.unread, "events never make a thread unread");
        assert_eq!(summary.open_tasks, 0);
        assert_eq!(summary.last_activity.as_deref(), Some(AT));

        let theirs = thread.post(post("noterik", Kind::Note, "Done")).unwrap();
        assert!(summarize(&anchor, &thread, &Sight::All, "erik", mine).unread);
        assert!(!summarize(&anchor, &thread, &Sight::All, "erik", theirs).unread);
    }

    #[test]
    fn a_blind_posters_summary_counts_only_their_own() {
        let anchor = radargram("line-01");
        let mut thread = Thread::default();
        thread
            .post(post("erik", Kind::Task, "Operators' task"))
            .unwrap();
        thread
            .post(Post {
                blind: true,
                ..post("picker", Kind::Task, "Mine")
            })
            .unwrap();
        let summary = summarize(
            &anchor,
            &thread,
            &Sight::OwnPosts("picker".to_string()),
            "picker",
            0,
        );
        assert_eq!((summary.notes, summary.open_tasks), (1, 1));
        assert!(!summary.unread);
    }

    #[test]
    fn threads_are_stored_per_anchor_and_listed() {
        let (dir, store) = store();
        let group = Anchor::Group(GroupId::new("campaign-2022").unwrap());
        for anchor in [
            radargram("line-02"),
            radargram("line-01"),
            group.clone(),
            Anchor::Project,
        ] {
            update(&store, &anchor, |thread| {
                thread.post(post("erik", Kind::Note, &anchor.key()))
            })
            .unwrap();
        }
        assert!(dir.path().join("notes/project.json").is_file());
        assert!(dir.path().join("notes/groups/campaign-2022.json").is_file());
        assert!(dir.path().join("notes/radargrams/line-01.json").is_file());
        assert_eq!(
            anchors(&store).unwrap(),
            vec![
                Anchor::Project,
                group,
                radargram("line-01"),
                radargram("line-02")
            ]
        );
        let thread = read(&store, &radargram("line-01")).unwrap().unwrap();
        assert_eq!(thread.entries[0].text, "radargram:line-01");
        assert_eq!(read(&store, &radargram("line-03")).unwrap(), None);
    }

    #[test]
    fn an_update_that_is_refused_writes_nothing() {
        let (dir, store) = store();
        let outcome = update(&store, &radargram("line-01"), |thread| {
            thread.post(post("erik", Kind::Note, " "))
        });
        assert!(outcome.is_err());
        assert!(!dir.path().join("notes/radargrams/line-01.json").exists());
    }

    #[test]
    fn concurrent_posts_both_land() {
        let (_dir, store) = store();
        let store = std::sync::Arc::new(store);
        let anchor = radargram("line-01");
        let handles: Vec<_> = (0..2)
            .map(|i| {
                let store = std::sync::Arc::clone(&store);
                let anchor = anchor.clone();
                std::thread::spawn(move || {
                    for j in 0..10 {
                        update(&store, &anchor, |thread| {
                            thread.post(post("erik", Kind::Note, &format!("{i}-{j}")))
                        })
                        .unwrap();
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        let thread = read(&store, &anchor).unwrap().unwrap();
        assert_eq!(thread.entries.len(), 20);
        let ids: Vec<u64> = thread.entries.iter().map(|entry| entry.id).collect();
        assert_eq!(ids, (1..=20).collect::<Vec<_>>());
    }

    #[test]
    fn seen_never_moves_backwards() {
        let (_dir, store) = store();
        let erik = UserId::new("erik").unwrap();
        let anchor = radargram("line-01");
        assert_eq!(mark_seen(&store, &erik, &anchor, 5).unwrap(), 5);
        assert_eq!(mark_seen(&store, &erik, &anchor, 3).unwrap(), 5);
        assert_eq!(read_seen(&store, &erik).get("radargram:line-01"), Some(&5));
        assert!(read_seen(&store, &UserId::new("noterik").unwrap()).is_empty());
    }

    #[test]
    fn the_file_leaves_out_what_an_entry_does_not_have() {
        let (dir, store) = store();
        update(&store, &radargram("line-01"), |thread| {
            thread.post(post("erik", Kind::Note, "Plain"))
        })
        .unwrap();
        let text =
            std::fs::read_to_string(dir.path().join("notes/radargrams/line-01.json")).unwrap();
        for absent in [
            "reply_to",
            "revision",
            "blind",
            "edited_at",
            "resolved",
            "deleted",
            "event",
        ] {
            assert!(!text.contains(absent), "{absent} should be absent:\n{text}");
        }
    }
    fn revised(thread: &Thread) -> Vec<(Option<String>, String, Arrival)> {
        thread
            .entries
            .iter()
            .filter_map(|entry| match &entry.event {
                Some(Event::Revised { from, to, how }) => Some((from.clone(), to.clone(), *how)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_revision_is_recorded_once_and_remembers_the_one_before() {
        let (_dir, store) = store();
        let id = RadargramId::new("line-01").unwrap();
        record_revision(&store, &id, None, "r1", Arrival::Added, "erik", AT).unwrap();
        record_revision(&store, &id, Some("r1"), "r2", Arrival::Replaced, "erik", AT).unwrap();
        // Discovery finding what the server already recorded writes nothing.
        record_revision(&store, &id, None, "r2", Arrival::Discovered, "", AT).unwrap();
        // Discovery finding something new takes `from` from the thread.
        record_revision(&store, &id, None, "r3", Arrival::Discovered, "", AT).unwrap();
        let thread = read(&store, &radargram("line-01")).unwrap().unwrap();
        assert_eq!(
            revised(&thread),
            vec![
                (None, "r1".to_string(), Arrival::Added),
                (Some("r1".to_string()), "r2".to_string(), Arrival::Replaced),
                (
                    Some("r2".to_string()),
                    "r3".to_string(),
                    Arrival::Discovered
                ),
            ]
        );
        assert_eq!(thread.entries[2].by, "");
    }

    #[test]
    fn appending_a_thread_keeps_its_replies_and_events_pointing_at_their_entries() {
        let mut first = Thread::default();
        first.post(post("erik", Kind::Note, "Old")).unwrap();
        let mut second = Thread::default();
        let task = second.post(post("erik", Kind::Task, "New task")).unwrap();
        second
            .post(Post {
                reply_to: Some(task),
                ..post("noterik", Kind::Note, "Reply")
            })
            .unwrap();
        second.resolve(task, "noterik", AT).unwrap();

        first.append(second);
        let ids: Vec<u64> = first.entries.iter().map(|entry| entry.id).collect();
        assert_eq!(ids, vec![1, 2, 3, 4]);
        assert_eq!(first.entries[2].reply_to, Some(2));
        assert_eq!(first.entries[3].event, Some(Event::Resolved { entry: 2 }));
    }

    #[test]
    fn two_removals_in_one_second_are_two_archives() {
        let (_dir, store) = store();
        let id = RadargramId::new("line-01").unwrap();
        let anchor = radargram("line-01");
        assert_eq!(
            archive(&store, &id, "erik", AT).unwrap(),
            None,
            "no thread, no archive"
        );
        for text in ["First", "Second"] {
            update(&store, &anchor, |thread| {
                thread.post(post("erik", Kind::Note, text))
            })
            .unwrap();
            archive(&store, &id, "erik", AT).unwrap().unwrap();
        }
        let archived = list_archived(&store).unwrap();
        let removals: Vec<&str> = archived.iter().map(|a| a.removal.as_str()).collect();
        assert_eq!(removals, ["2026-12-08T13-00-00Z", "2026-12-08T13-00-00Z-2"]);
        assert_eq!(read(&store, &anchor).unwrap(), None);
    }

    #[test]
    fn an_archive_is_named_only_by_its_own_characters() {
        let (_dir, store) = store();
        let id = RadargramId::new("line-01").unwrap();
        for bad in ["", "../x", "a/b", "..", "2026.json"] {
            assert!(
                matches!(
                    restore(&store, &id, bad, "erik", AT),
                    Err(NotesError::Refused("invalid_removal", _))
                ),
                "{bad}"
            );
        }
    }
}
