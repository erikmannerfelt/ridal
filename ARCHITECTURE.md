# Ridal web server architecture

> **Scope:** this document describes only the optional `server` cargo
> feature — the web server and browser GUI under `src/server/` (`ridal
> gui` / `ridal server start`). It is not an architecture overview of
> Ridal as a whole, which is primarily a GPR processing CLI/library; see
> [`README.md`](README.md) for that. A CLI-only build (`cargo build
> --no-default-features -F cli`) never links Axum, MiniJinja, or blake3,
> and none of this applies to it.

This is the narrative companion to the module docs in `src/server/` —
run `cargo doc --no-deps -F cli,server --open` for the in-code map, with
intra-doc links between every type mentioned below. This document is
where the *reasoning* lives; the module docs are where the *contract*
for each piece lives, kept next to the code it describes so it can't
drift as easily as prose.

## What this is

A read-only viewer for radargrams Ridal has already processed into its
NetCDF output format: an index page listing every discovered radargram
(grouped, with a map of each group's track), and a chunked pan/zoom
viewer per radargram, similar in spirit to a tile-based map viewer but
serving amplitude renders instead of map tiles. Two launch modes share
one implementation:

```console
ridal gui <PROJECT>          # local, one project, ephemeral port, opens a browser
ridal server start <SITE>    # persistent, 127.0.0.1:8000 by default
```

`ridal server start` serves a **site**: many projects from one root, behind
one list of accounts. `ridal gui` serves a site of one — a single project
(or a bare directory) as the project `default`, at `/p/default/`, with no
accounts. Both go through the same router, so a project's pages and API
have one shape wherever they are served — see [Sites](#sites-214) below.

## Request lifecycle

1. **Startup** (`src/server/launch.rs`). `ridal gui` discovers every
   radargram under its root *eagerly* — the target catalog size is on the
   order of 100 files, and eager construction turns a broken file into a
   clear startup warning instead of a request-time surprise — and builds one
   shared `AppState` (`src/server/app.rs`), which it hands to a
   `SiteState::local`. `ridal server start` builds a `SiteState` over a site
   directory, listing project keys without opening any of them; each
   project's `AppState` is built lazily on its first request.
2. **Discovery** (`src/server/catalog.rs`) walks the directory (or
   accepts a single file), recognising processed output via
   `io::inspect_ridal_netcdf` (`src/io/ridal.rs`) — a metadata-only recogniser that lives
   *outside* `src/server/` and outside the `server` feature entirely, so
   CLI-only code (`process`, `batch`) can use it too. Duplicate
   radargram IDs resolve deterministically (newest `processing_datetime`
   wins, ties broken by path order), always with a warning, never a
   silent drop.
3. **Routing** (`src/server/routes.rs`) handles every HTTP request. It
   composes the catalog and render-service layers rather than containing
   new logic itself — no NetCDF, catalog, or rendering code belongs
   here. Page HTML comes from `src/server/templates.rs` (MiniJinja,
   embedded via `include_str!`); CSS/JS/images come from
   `src/server/assets.rs` (embedded via `include_bytes!`). A deployed
   binary needs no frontend directory alongside it — everything is
   compiled in.
4. **Rendering** a chunk or overview acquires a permit from
   `AppState::render_permits` (bounded by `--n-workers`), then runs on a
   `spawn_blocking` thread against the matching radargram's
   `RenderService`. See [Render pipeline](#render-pipeline) below.
5. **Tracks** (`src/server/track.rs`) are extracted and simplified for
   both the index page's per-group map and the viewer's cursor readout.

The one rule every submodule below `app`/`routes`/`launch`/`templates`
follows: **no dependency on Axum, MiniJinja, or other HTTP/template
types.** The render pipeline in particular is plain Rust, unit-tested
against synthetic arrays with no HTTP server anywhere near the tests.

## Sites (#214)

One server hosts many projects from one root. A **site** is a directory with
a `ridal-site.toml`, an `accounts.json`, a site `session.key`, an
`audit.jsonl`, and a `projects/` directory of ordinary project directories.
`ridal server start` takes a site; `ridal gui` is a site of one. The split
is state, not only layout:

- **`SiteState`** (`src/server/site.rs`) owns what it serves — a `Host`,
  either a site directory or `ridal gui`'s `Local` project — one `Semaphore`
  shared by every project so that `--n-workers` means *site-wide*, and a
  cache of per-project `ProjectRuntime { state, router }`. Routes that
  manage the site ask `SiteState::site()`, which is a `404` under `ridal
  gui`.
- **A project runtime** is built lazily on the first request that names its
  key: open the project, build an `AppState` with a `SiteContext`, and call
  `app::build_router`, which knows nothing of keys or accounts. Building
  every project at startup would open every radargram for rendering; the
  lazy cache is what keeps a site with many projects cheap. Before building
  one, the site checks that the caller may see it, so a stranger cannot make
  the server open a private project. The catalog size it discovers is
  recorded in the project's `catalog-summary.json`, which the landing page
  reads rather than opening the project itself. `ridal gui` builds its one
  runtime at startup instead, as it always did.
- **Identity is decided once, by the site.** An account lives in
  `accounts.json`; a project holds only memberships in `users.json` (role
  and download scope, never a password — the file refuses fields it does not
  know, so it cannot silently lose any). The site middleware resolves the
  account behind the session cookie as a `SiteCaller`; for a project
  request, the fallback turns that and the project's memberships into the
  project `Caller` (`auth::project_caller`) and passes it to the project
  router in the request extensions. A project router served by a site that
  receives no `Caller` fails closed. A server administrator acts as `admin`
  in every project; a signed-in non-member of a project that requires a
  login gets a `404`, not a `403`, and someone not signed in is sent to sign
  in, for a key that exists and one that does not alike, so neither answer
  confirms a project. Under `ridal gui` the caller is the local default
  user, an `operator` (`auth::local_caller`).
- **API tokens (#194)** live in the site's `tokens.json` (`src/site/tokens.rs`),
  as `blake3` hashes, each an account plus a list of grants — a project, a
  role ceiling and a download ceiling. `Authorization: Bearer` is resolved
  by the same middleware, into a `SiteCaller` carrying a `SiteToken`; a bad
  token is a `401` there and never an anonymous caller. Two choices keep
  the rest small. The `SiteCaller` *extractor* refuses a token, so every
  site route, including one added later, needs a session unless it asks
  for `TokenOrSession` (only `auth/me`, the project list and project info
  do). And for a project request the fallback refuses an ungranted key
  before anything else, refuses a token whose account has left the project,
  and hands `project_caller` the grant, which lowers the role and scope to
  `min(membership, ceiling)` and records `RoleCap::Token` so a refusal
  names the token. `Caller::audit_name` is what project audit entries use,
  so a script's change reads as `anna via token ci`. The site settings page
  manages them (#341) through the same routes; it renders each grantable
  project's membership as the ceiling on its `<option>`, and the secret
  exists only in the creating response, never in a rendered page.
- **Routing** is one flat `build_site_router`: site routes under
  `/api/v1/…`, project pages under `/p/{key}/…`, project API under
  `/api/v1/projects/{key}/…`. A fallback rewrites a project-prefixed path to
  the project-relative one `build_router` expects (`/api/v1/datasets`,
  `/view/{id}`, …) and dispatches in-process with `tower::ServiceExt`.
- **The front end** learns where it is from the body's `data-api-base` /
  `data-site-api-base` / `data-page-base`, so `app.js` builds every URL from
  the key it was served under. `site.js` drives the landing and site
  settings; `settings.js` drives a project's settings, including its
  members, which only a site has.
- **Site settings** are per account and site-wide
  (`preferences/<name>.json` at the site root): the theme is one choice that
  follows a person into every project. Project preferences stay per project.
  Under `ridal gui` the "site" is the one project, so its site settings are
  kept in that project's own preferences.
- **The ledger** (`src/site/audit.rs`) appends every account, membership,
  project-lifecycle and access change to the site root's `audit.jsonl`, with
  the actor. JSON Lines, appended and never rewritten, so an append costs the
  same however long the history is and an interrupted one damages only its
  own line; the file is rotated to `audit.1.jsonl` at 2 MiB. Server
  administrators read it whole; project administrators read their project's
  slice. Like the per-project catalog audit, it is a record to
  work out what happened, **not** a security control.

## Identity model

Four concepts that are easy to conflate and load-bearing to keep apart
(`src/identity.rs`, `src/server/catalog.rs`):

| Concept | Type | Stable across reprocessing? |
|---|---|---|
| Radargram identity | `RadargramId` | yes |
| Display label | `DisplayName` | n/a — cosmetic only |
| Group name / id | `GroupName` / `GroupId` | n/a — cosmetic only |
| Processed revision | `RevisionId` | **no** — changes when the inputs or processing do |

A site adds two more validated slugs of the same shape: `ProjectKey`, a
project's immutable directory name under `projects/` (the editable display
name lives in `ridal.toml`), and `UserId`, an account name.

`RadargramId` and `GroupId` are validated ASCII slugs (`[a-z0-9_-]`, ≤128
characters, no reserved names, never starting with `_` or `-`).
`RevisionId` has two schemes, chosen in one place,
`RevisionId::declared`, so the catalog, `ridal info`, the replace report
and the axis checks cannot disagree about a file:

- **v2 (#382)**, for every file processed from raw data since: a blake3
  fingerprint of `(radargram_id, ridal_recipe_hash)`. The recipe
  (`src/recipe.rs`, stored as `ridal_recipe` beside its hash) is what the
  file was made from: each raw file's blake3 by role, in merge order (the
  `--cor` override in place of a recording's own), the DEM's blake3, the
  CRS, medium velocity, antenna overrides, each step's canonical call with
  its `Step::version`, and `CORE_PROCESSING_VERSION`. The same raw data
  processed the same way is the same revision, whenever and wherever it
  was processed, so reprocessing identically changes nothing: the
  overview cache stays valid, picks stay on the current revision, and a
  replace is refused as having nothing to replace. Readers trust the
  stored hash rather than recomputing it, so a later change to how
  recipes are serialized cannot move an existing file's id.
- **v1**, for files without a recipe: a blake3 fingerprint of
  `(radargram_id, processing_datetime)`. Reprocessing always gives a new
  revision, and a file edited in another tool and given back its old
  datetime gives the same one, which is what the ledger's axis checksum
  is there to catch.

Both deliberately exclude path, filesystem timestamps, filesize, display
name, group and user metadata: moving or renaming a processed file does
not invalidate its cache. v2 also excludes file names and the Ridal
release, so a GUI-only release changes no revision.

**Versions are what keep v2 honest.** A change to what a step writes bumps
that step's `Step::version` (an exhaustive match, so a new step has to
choose one); a change outside the steps that reaches the file (reading a
format, merging, coordinates, travel time and depth geometry, writing the
NetCDF) bumps `CORE_PROCESSING_VERSION`. A changed default needs neither,
since the canonical call records defaults filled in. The golden test in
`src/processing/steps/digests.rs` processes `dronbreen-20220329-DAT_0237_A1`, digests
every exported variable and numeric attribute (relative to each
variable's first value, with two projections onto fixed pseudo-random
weights so that a shift by one sample cannot hide in unchanged sums), and
compares against `src/processing/steps/digests.json` with a tolerance that holds
across thread counts and platforms. It fails when output moves and the
guarding version does not, and `UPDATE_STEP_DIGESTS=1` refuses to record
such a change; `=force` is for numerically insignificant ones only.

`RadargramId` and the recognition logic live outside the `server`
feature specifically so the CLI's `process`/`batch` commands can use the
same identity types (`--radargram-id`, `--display-name`, `--group-name`,
`--group-id`) without linking anything server-only.

A radargram with no group gets its own "Ungrouped" section on the index
page — same map, same card grid, not a lesser presentation — via a
reserved id (`_none`, `NO_GROUP_ID` in `app.rs`) that can never collide
with a real slug, since real slugs can't start with `_`. The same
underscore-prefix convention is used for the metadata dialog's synthetic
entries (`__revision_id`, `__shape`, `__start_stop_datetime`). This is
an implicit convention rather than a typed one — if slug validation
rules ever change, grep for these sentinels first.

## Carrying picks across revisions (#148, #370)

Picks are stored in sample and trace indices of the revision they were
drawn on. `interp::carry` places them on another revision through
gprinterp's anchor axes: `trace_time` for `x`, and for `y`
`recording_time`, the original recording's clock, or, failing a shared one,
the travel time (`twtt`, or `twtt_normal_incidence` after an
antenna-separation correction). `interp::anchors` builds those axes from the
file; `project::revisions` keeps a snapshot of a revision's axes, and the
ledger (`revisions.json`) its history.

- **The recording clock comes first (#470, gprinterp 0.5).** A pick belongs
  on the same horizon however a reprocessing located time zero: onset or
  peak, another method, crop or margin. The clock puts it on the same
  recorded sample; travel time, measured from time zero, moved it by
  however far time zero moved (8 samples on Drønbreen for onset → peak).
  Travel time is still used where either side has no regular clock, and
  then `carry::time_zero_warning` says how far time zero moved, from the
  ledger's `time_zero_ns`. It also notes a depth change when the clock
  carried across a moved time zero, and a carry between a revision without
  a zero correction and one with it. `interp::carry_time_zero_tests` pins
  each case on the committed Malå file.

- **A corrected revision's recording clock is reconstructed, not
  assumed (#370).** `correct_antenna_separation` resamples onto a depth
  grid, so the clock is not regular there. `interp::separation` inverts
  the correction's depth function from what the file records (method and
  direct velocity in `processing_steps`, separation and velocity as
  attributes, the legacy grid spacing from the processing log) and the
  axis is offered as tiepoints. When it cannot be reconstructed, no clock
  is offered: no carry is better than a misplaced one.
- **The slant grid is the one the coordinates describe (#379).** It steps
  by `v · dt / 2` from the first sample's `twtt · v / 2`, so a corrected
  file needs nothing beyond its existing coordinates to be inverted.
- **The old regular clock is set aside wherever it turns up**: in a
  document's own axes beside `twtt_normal_incidence`, in a snapshot
  (`AlternateAnchor::is_stale_for`), or on the ledger's word for a
  corrected revision that never located time zero. A snapshot taken since
  supplies the reconstructed clock (`with_kept_axes`, used by the carried
  view, adopting and the replace report alike).
- **The ledger records what processing did** (`separation_corrected`,
  `migrated`) where the file is read for a snapshot, because the file of a
  superseded revision is gone. A difference in migration is a warning on
  the carry, never a refusal: migration moves reflections, not the grid.
- **Snapshots are taken when a revision is first discovered (#434)**, as
  well as when Ridal supersedes or removes one (`AppState::keep_new_axes`).
  A file reprocessed and replaced on disk is never superseded, and a
  document without anchors of its own (saved before the picker wrote them,
  or converted from the legacy format without `--axes`) carries only
  through the snapshot of the revision it names. Discovery reads one
  file's axes per new revision and checks a file's existence after that.
  It runs synchronously, so a removal cannot race it to the same snapshot.
  Discovery also marks the revision it replaced as superseded in the
  ledger (`ledger::note_discovered`), which nothing did for an on-disk
  replacement.
- **Snapshots nothing needs are swept** (`revisions::sweep`): one is kept
  while its revision is current, while any interpretation names it (live
  or archived), and for 30 days after the ledger says it ended. When a
  document cannot be read, nothing is removed. The sweep runs over every
  radargram at startup, which also catches what a removal or purge left,
  and on rediscovery for the radargrams whose revision changed.
- **A line that runs past the edge of the target is cut there, not
  dropped (#434).** gprinterp 0.4 clips a line where it crosses the edge
  and reports each cut feature with how far past the edge it reached.
  A cut of at most half an index is an overshoot of the edge, not lost
  picks, and leaves the tier alone; a longer one makes the carry
  `partial`. A line whose inside part is in two pieces is still dropped.
- **Everyone's picks are carried, not only the caller's (#434).**
  `GET .../contributors` returns each document's carried `view` and
  `carry` report beside the stored `document`. The layer panel draws the
  view; a document that cannot be carried is drawn as stored, dashed, and
  listed, which is what figures do too.
- **Derived layers are evaluated over carried picks** (`carry::for_evaluation`),
  in the viewer's routes, exports and figures, so a consensus is computed
  over the lines the viewer draws. Picks that cannot be carried count as
  stored, which keeps existing results (legacy imports name no revision)
  and matches the dashed lines; the preview and item responses list them
  in `not_carried`, the editor and figures say so, and downloads log it.

## The pick manager and the archive (#178, #162)

`GET /api/v1/interpretations` summarizes every stored interpretation:
live ones under `interpretations/<id>/`, and archived ones under
`interpretations/_archived/<id>/<removal>/`. `pick_routes::scan_live` is
also what `/layers/usage` counts from.

- **Statistics, never geometry.** A row is counts, layers and coverage, so
  an operator sees everyone's rows while reading the picks behind one is
  still the `picks` download scope's decision. Anyone below operator gets
  their own rows only.
- **Coverage is of what the viewer shows.** It is the share of traces
  under a line, measured in index space (`project::pick_summary`), with no
  NetCDF opened for current picks. Picks on an earlier revision are carried
  onto the current one first, through the same checked axes as the carried
  view (`interp_routes::current_axes`). When a carry is refused they are
  measured as stored, and `coverage_basis` says so.
- **Nothing authored is destroyed by a routine action.** No one edits or
  deletes another person's picks (#131). What an admin gets instead is
  *archive*: `interpretations::archive_and_remove` copies the document into
  `_archived/<id>/<time>/`, then removes it at exactly the version copied.
  This is the same place a radargram's removal puts its picks, so archived
  picks have one home and one way out.
- **Restoring copies the archived file back, unchanged (#435).**
  `interpretations::restore_archived` writes it only where there is no
  document (`Expectation::Absent`), then removes it from the archive, so a
  failure between the two leaves a duplicate. The document still names the
  revision it was drawn on, so on a reprocessed radargram it is simply
  stale: the viewer carries it and its owner adopts it, and the snapshot
  it needs survived because `revisions::sweep` keeps those an archived
  document names. Admin only, as it undoes an archive; refused when the
  radargram is not in the catalog or the user has picks on it, which are
  never merged. It takes the lifecycle lock, so a removal cannot archive
  the radargram between the check and the write.
- **A bulk download names its rows** (#435). The pick manager filters in
  the browser, so `POST /interpretations/download` takes the rows it shows
  rather than repeating the filters on the server. It is gated like the
  one-file downloads, by the `picks` scope; paths in the zip are built from
  parsed ids and listed removals, never the request's strings, and anything
  not found is listed in `manifest.json` rather than failing the zip.
- **Purging is the only destructive step, and it is the admin's.** It
  takes one archived document or a whole removal. `removal` is matched
  against the directories that exist, never joined from the request.
  Archiving, restoring and purging are audited (`Archived`, `Restored`,
  `Purged`) with whose picks they were.

## Changing a radargram's id (#500)

An id is never changed in place. It is hashed into the revision id, and it
keys `interpretations/<id>/`, `raw/sources/<id>.json`, the profile
assignment and `overrides.json`, so a rename in place would be a migration
across many files that cannot be atomic, and every pick would read it as a
reprocess. "Change id" in the catalog is three requests instead, each of
which stands alone (`server::rename_routes`):

- **`POST …/copy`** installs the same processed file under the new id:
  copied, `ridal_radargram_id` rewritten (the only place a file names its
  id; the recipe does not), and installed through
  `lifecycle_routes::install_locked`, the upload's own path, so the
  collision, ignore and size checks, the ledger record and the audit entry
  are the upload's. Catalog overrides, the raw source and the profile
  assignment are copied after it; a failure there is a warning, since the
  radargram is installed and each can be set by hand. Operator.
- **`POST …/transfer`** (`project::transfer`) writes each user's document
  onto the new id with `key` and `source.id` rewritten and a
  `ridal_transferred_from` note in `meta`, only where that user has none
  (`Expectation::Absent`, as a restore from the archive is), so it never
  replaces picks and can be retried. Whether the picks line up is checked:
  when the two current revisions' kept axes describe the same mapping, a
  document drawn on the old current revision is pointed at the new one.
  Otherwise each document keeps its revision, and that revision's snapshot
  and ledger record are copied under the new id, marked as ended by the new
  id's current revision. Carry looks a revision up by `(radargram,
  revision)` and never asks which id it was declared for, so the copies are
  all it needs: the owner adopts the picks as after a reprocess. Operator
  when every document is the caller's own (the only way a `ridal gui`
  user, who is never an admin, can rename), admin otherwise.
- **`remove_source: true`** removes the old radargram through
  `lifecycle_routes::remove_locked` in the same hold of the lifecycle lock,
  so a save on the old id lands either before the transfer, and is moved,
  or after the removal. Then `audit::moved_to` finds the `Transferred`
  entry (the one audit read outside tests) and the save is refused with
  `dataset_moved`, naming the new id. The id is not redirected: the old one
  is often reused.

**Unsaved work** cannot be moved, so `GET …/activity` says who saved
(`date_modified`, which the picker stamps and a transfer keeps; the file's
time is renewed by the transfer itself) or opened the viewer
(`RecentlyOpened`, in memory, for anyone who may pick) in the last day,
naming them only to admins, and the dialog asks for the id to be retyped
when anyone but the caller was active.

## Notes (#587)

Notes and tasks attached to a radargram, a group or the project
(`project::notes`, served by `server::notes_routes`). Each anchor has one
thread, a JSON document under `notes/`, changed by `notes::update`: a
read-modify-write under a process-wide lock, retried on a store conflict
for writers in another process. Not JSON Lines: `jsonl` rotates and forgets.

- **Reading is a role, not a download scope.** Notes are a departure from
  independent picking, so `MemberSet::notes_read_role` (operator unless an
  admin chooses `picker` or `viewer`) decides who reads. A viewer who reads
  never writes. Someone below it who may pick posts *blind*: to a
  radargram, not as a reply, and sees afterwards only their own posts and
  their resolution (`notes::Sight`). Replies to a blind post are hidden from its
  author on purpose, so the operators can agree before answering.
- **Reading survives a role cap.** A read-only server or an archived
  project caps `Caller::role` at viewer; `Caller::reader_role` is the role
  before that cap, and is what notes read at. Nothing else uses it.
- **A thread is one flat feed.** A reply is an ordinary entry, note or
  task, that quotes the one it answers (`reply_to`), as a chat app quotes,
  rather than nesting under it. Nested replies hid the order things
  happened in: a task, a reprocessing and the reply that closed the task
  read as two separate places.
- **Changes to a task are events in the thread** (`Event::Resolved`,
  `Reopened`, `Converted`). Any operator may resolve because resolving is
  visible and reversible; only the author edits their words.
- **A radargram's thread is its history.** `notes::record_revision` is
  called where the server installs a revision (`install_locked`,
  `commit_replacement`) *before* it rediscovers the catalog, with who did
  it. Discovery (`AppState::register_current_revisions`) then records only
  a revision the ledger had never heard of that replaced one it had: a file
  written on the command line, named as nobody's. A radargram seen for the
  first time is not recorded, so a project started over a directory of
  files does not open with a line in every thread. `record_revision` writes
  nothing when the thread is already at that revision.
- **The thread follows the radargram, as picks do.** A rename
  (`transfer` with `remove_source`) moves it with `notes::move_thread`,
  which also moves everyone's place in it. A removal archives it to
  `notes/archived/<id>/<removal>.json`, ending with a `removed` event, so a
  different file under the same id starts afresh; an admin restores it
  once the radargram is back, ahead of anything written since, with ids
  renumbered so replies and events still point at their entries.
- **Unread is per person** (`notes/seen/<user>.json`, the last entry id
  read per thread), not a preference: it is written whenever a thread is
  opened. Events never make a thread unread, so a batch reprocessing does
  not light up the catalog. The summary and recent lists read every thread;
  they are small documents, and nothing caches them yet.
- **A place on the radargram is carried, never rewritten (#593).** An entry
  may hold an `interp::place::Place`: a point or an extent in the indices of
  the revision it was marked on, with the value of each anchor axis at its
  two ends. `Place::on` places it on the current revision when it is read,
  through the same axes in the same order of preference as picks. It keeps
  values rather than relying on the revision's axis snapshot, as a set of
  picks may, so renaming, archiving and `revisions::sweep` need to know
  nothing about notes. An extent is cut at the edge of the target, where
  gprinterp would drop an area; a place with nothing inside is `outside`,
  never moved to the edge. `NoteAxes` keeps the current revision's axes in
  memory, since an open thread is read every 30 seconds.
- **Places are hidden until asked for**, on every load, because a pin on a
  reflector biases whoever has not picked it. For the same reason a view
  (an extent with a `Display`) records how the radargram was drawn and not
  which picks and layers were. `note_places.js` owns the map side: marking
  goes through a sheet laid over the map, so the picker and the trace view
  never see the press and need no mode for it.
- **Timestamps are one form** (`notes::now`: UTC, seconds, `Z`), so the
  recent list can sort them as text.

## Raw data and sources (#382)

`project::raw` keeps raw files under `ridal_data/raw/files/<aa>/<blake3>`,
each stored once by content however many radargrams use it, and one
**source** document per radargram id under `raw/sources/<id>.json`: its
recordings in merge order, each a `recipe::Bundle` (the type a recipe
records, so a source and the recipe of what was processed from it compare
directly), plus an optional CRS and DEM. The routes are in
`server::raw_routes`.

- **Roles come from names.** A client sends each recording as the files
  it is made of, by name and hash. `bundles_of` lays them out under their
  own names (symlinks, one directory per recording so two may share a
  name) and lets `formats::resolve_input` say which is the header, the data
  and the positions, as it would for files on disk. A file the reader does
  not use is refused: a source says exactly what a radargram is made from.
  `PUT` reads every recording before saving, and answers what each header
  says.
- **Nothing counts references.** `sweep` deletes a stored file when no
  source names it and it is older than an hour, recomputing the set from
  the sources each time, so it cannot drift and survives a crash halfway
  through a delete. The hour is what keeps a file uploaded just before its
  source is written; uploading a stored file again makes it young again. A
  source that cannot be parsed stops a sweep rather than counting as naming
  nothing.
- **A source is keyed by id, not by a served radargram**, so one can exist
  before the radargram has been processed. Removing a radargram that lives
  in the project removes its source; ignoring one outside it does not,
  since that can be lifted.
- Raw files count toward `max_bytes` because the quota measures the whole
  project directory; the laid-out symlinks count as links.
- **Which CRS a job uses**: the source's own `crs`, else the project's
  `[processing] crs` (`Project::processing_crs`, an EPSG code or an error
  naming the setting), else none, and the job picks the UTM zone that suits
  the track (`UtmCrs::optimal_crs`). `processing::state_of` compares a
  file's recipe against the same order, so changing the project's CRS makes
  the radargrams that rely on it stale. Removing it does not: with no
  setting, whatever zone a file was processed in is right.
- **DEMs are project resources** (`raw/dems/<id>.json`, routes in
  `server::dem_routes`): a name, an id and a stored file, uploaded once and
  linked to by any number of sources. A source's `dem` is a `SourceDem`:
  the DEM's id and its file's hash at the time of linking, so recipes and
  staleness compare hashes exactly as before and need not read the DEM
  documents. The two cannot drift because a DEM's file is replaced, or the
  DEM deleted, only while nothing links to it; who links is computed from
  the sources (`dem_users`), never counted. `AppState::dem_links` is held
  over "who links to it" and the write that depends on it, in both
  directions, and a source write re-checks that its DEM still has the file
  its recordings were read with. `sweep` keeps every DEM's file as well as
  every source's. A DEM is checked with `gdalinfo` when its file is set,
  and setting or linking a source reads the recordings with it, so one that
  does not cover them is refused there rather than by a draft.
- **What a radargram says of its antenna and survey** (#412). The
  frequency it was processed as, from its `antenna` or an override, is
  written to the `.nc` as `antenna_frequency` (MHz), and the recipe says
  whether it was overridden; the viewer shows which. Writing it changed
  what processing writes, hence `CORE_PROCESSING_VERSION` 2. Trace spacing
  and survey speed are not stored: `survey::median_trace_spacing` and
  `median_survey_speed` compute them from `distance` and `time` per trace
  when the metadata is shown. **Medians, not means**, over the intervals
  where the survey moved: a survey stops, turns, loses its GPS and stands
  still, and a mean of those would describe none of it. Speed is taken
  interval by interval rather than over windows, since every format Ridal
  reads gives times finer than the trace interval.

## Uploads in chunks (#396)

A file too large for one request is sent in chunks: `POST /api/v1/uploads`
declares a name and size, `PUT /api/v1/uploads/{upload}` appends a chunk at
the `Content-Range` it gives, and the finished upload is used by naming it
as `?upload=` where a body would go. `project::uploads` keeps each upload as
`ridal_data/uploads/<id>.json` (what was declared, and whose it is) and
`<id>.part` (what arrived); the routes are `server::upload_routes`.

- **The offset is the `.part`'s length.** Nothing else records how far an
  upload got, so nothing can disagree with the disk after a crash or a chunk
  that broke off. What arrived of a broken chunk is kept; a chunk that does
  not start at the offset is refused with it (`Upload-Offset`), and the
  client resumes from there. Chunks are not hashed on their own: the file is
  hashed when it is used, as a body is, so its blake3 is the same however it
  was sent.
- **One protocol, several consumers.** `POST /raw`, `POST /datasets` and
  `POST /datasets/{id}/replace` each split at the point where a body has
  been streamed to a temporary file (`upload_routes::receive`): the upload's
  `.part` is moved there instead, and everything after is unchanged. The
  upload is consumed whatever the answer, as a body is. It is claimed
  (`upload_routes::claim`) before the handler does anything, so one that is
  incomplete, someone else's or busy is refused before any work.
- **The lifecycle lock is not held while a chunk arrives**, for the reason
  #414 took it off whole-file uploads. It is taken to measure the room for a
  chunk before writing it, and by the consumer to install, as for a body.
  `AppState::uploads` (`Sending`) is what stops two requests appending to,
  or taking, one upload at once: the second is refused with `upload_busy`
  rather than queued. A `DELETE` does not claim it, so a cancel straight
  after an abandoned chunk is not refused; the chunk then finds its upload
  gone.
- **Raw uploads hash outside the lock.** `raw::install_hashed` takes a hash
  computed beforehand, so a multi-GB file is no longer hashed while every
  other upload, removal and replace waits.
- **An upload is its sender's** (`owner`, the account; `None` in `ridal gui`).
  Anyone else gets `404 no_such_upload`, never `403`, so an id says nothing
  about whose it is. Ids are 128 random bits.
- **Swept after a day without a chunk** (`uploads::MAX_IDLE`), by the newest
  mtime of the upload's files, on every `POST /uploads` and at startup. A day
  rather than the hour of `raw::SWEEP_MIN_AGE`: resuming after a laptop slept
  overnight is the point. Uploads count toward `max_bytes` as they grow; the
  declared size is checked when one starts but not reserved.
- **Clients.** Both send files over 64 MiB in 32 MiB chunks and retry a
  failed chunk from the server's offset with backoff (1, 2, 5, 10, 30 s).
  The Python client (`_http.Http.upload`) deletes the upload when it gives
  up, and does not resume across processes. The browser (`RIDAL.uploadFile`
  in `app.js`, which every upload form uses) keeps the upload's id in
  `localStorage` under the project's API path and the file's name, size and
  modification time, so the same file chosen again after a reload or after
  giving up resumes; it deletes the upload only on a cancel or a refusal
  that will not change, such as a full project.

## Processing profiles (#382)

`project::processing` keeps **processing profiles** under
`ridal_data/processing/profiles/<id>.json` and which radargram uses which in
`processing/assignments.json`. A profile is not a catalog group: a group is
a place or a year, and one profile (an antenna, a medium) spans many.

- **Every version is kept.** A profile document holds all its versions,
  oldest first. Changing the steps or the velocity appends one; changing
  the name or description does not, since it processes nothing
  differently. Steps are stored canonical, with defaults written out, as a
  recipe records them, so a changed default is not a silent change to a
  profile.
- **Pre-steps only select.** An assignment may give a radargram steps of
  its own that run before the profile's, and `Step::selects_only` (an
  exhaustive match, like `Step::version`) limits them to `subset` and
  `remove_traces`. Anything else would be processing the radargram
  differently while it still claims the profile.
- A profile in use cannot be deleted; the refusal names who uses it.
- **Only a radargram with raw data joins a profile**: `PUT
  /processing/assignments/{id}` refuses `no_source` without a source, as
  there would be nothing to process. One whose source is removed later
  stays, as `no_raw_data`.
- **Removing a radargram takes it out of its profile; ignoring one does
  not** (#409). `DELETE /datasets/{id}` on a file in the project's own
  store calls `lifecycle_routes::take_out_of_profile`, as removing its
  source does, since the profile would otherwise list a radargram that is
  not there. On a file outside the store it only records an ignore, which
  `restore` can lift, and the radargram comes back in the profile it was
  in.
- **Staleness is computed, never stored.** `processing::state_of` compares
  what a served file's recipe records (`io::read_recipe`) with what the
  radargram's profile and source say now: the profile version whose steps
  (after the radargram's pre-steps) and velocity match, the raw files, the
  DEM and the CRS. Any difference is `stale`, with a reason per difference.
  The same steps run by an older `Step::version` or
  `CORE_PROCESSING_VERSION` is `older_processing`, not stale. A served
  file without a recipe is stale, since it cannot be compared; a radargram
  without raw data is `no_raw_data` and never stale, since nothing can
  reprocess it. `GET /processing/status` opens each served file once to
  read its recipe.
- **The Processing page** (`/processing`, `assets/processing.js`) shows one
  profile at a time, chosen at the left or by its address
  (`#profile-<id>`), with its current steps, members and each member's state, with
  the reasons folded under it. An operator creates profiles (name first,
  id derived from it; `If-None-Match: *`, so a new one cannot replace an
  existing id), changes them (with the `ETag` read when the form opened),
  puts radargrams with raw data in and out (`GET /sources` says which),
  edits their pre-steps, starts a batch, and opens the process dialog on
  any member: the page includes `process_dialog.html.jinja` and
  `process.js`, which handles `button[data-process-radargram]` by
  delegation, so rows drawn after load work as the catalog's cards do.
- **Raw data not processed yet** is a section of its own on that page:
  every source whose id is not served (`GET /sources` less the catalog),
  with its profile if it has one, and a **Process…** that opens the dialog
  at its steps. Processing is optional, so raw data uploaded and never
  processed, in a profile or not, has to be findable somewhere; it has no
  card in the catalog.

## Drafts (#382)

A draft is a radargram processed on the server, from the raw data its
source names, to look at before it becomes the radargram
(`server::draft_routes`).

- **Processing goes through the site's queue.** `POST
  /sources/{id}/drafts` lays the source's files out under
  `raw/jobs/<job>/` (symlinks), writes a `JobSpec` whose output is
  `cache/drafts/<job>.nc`, and submits it as a `Draft` job with an
  estimate of eight times the raw data's size. `AppState::processing` is
  the site's queue, handed to every project runtime as the render permits
  are; `AppState::drafts` remembers, while the server runs, whose each
  draft is and what it was made against. The sweep of raw files keeps
  whatever a draft still being processed reads.
- **One key per person and request**: the source's document version, the
  canonical steps, the velocity and the overrides. Not the revision the
  draft will produce: that depends on the CRS a job resolves from the
  positions, which is the job's work.
- **Private.** Another operator's draft answers `404`, the same as none.
- **Committing reuses what exists.** It refuses with `radargram_moved`
  when the catalog's revision is not the one recorded when the draft was
  asked for, which is the compare-and-swap #382 describes. Then, for a
  served radargram, it calls `stage_replacement` with the draft as the
  body, so the answer is the consequence report and a token committed by
  the existing replace route; for a new id, it calls `upload_dataset`.
  Neither path has a second implementation.
- **Looking at a draft** opens a `RenderService` over its file on first
  request and keeps it with the draft. The overview goes through the same
  `get_or_build_overview` as a served radargram's.
- Drafts are forgotten once unused for `--draft-ttl` (a day), or, least
  recently used first, when a project's finished drafts take more than
  `--draft-cache-mb` (the most recently used one always stays). Using one
  is anything its owner asks of it. Only finished drafts are forgotten, so
  forgetting costs a rerun, never work. Their laid-out raw files go as
  soon as they finish. A restart forgets them all.
- **Who is processing what** is advice, not a lock:
  `GET /processing/activity` lists each radargram with an unfinished draft
  (`Drafts::active`) or batch item (`Batches::active`), and whose. A draft
  gives away only that it exists and whose it is. The viewer says so above
  the radargram, the Process dialog says applying may race it, and the
  catalog's badge reads "Processing" from it, for everyone.
- **The process dialog** (`templates/process_dialog.html.jinja`,
  `assets/process.js`) is one template included by the viewer, the catalog
  and the Processing page. It starts from the served file's
  `processing_steps`, polls the draft while it runs, shows its overview
  with a toggle to the current one, and applies through the draft's commit
  route and then the replace token. One button does both when the
  consequence report says no one's picks move or are left out; otherwise
  the report is shown first. A change to the steps, velocity or profile
  after a draft withdraws the button, since applying would not apply what
  the boxes say. Cancel (closing) throws the draft away. For a radargram in
  a profile it shows, in the order they run, the pre-steps in a box of
  their own, the profile, and the profile's steps and velocity folded
  under a line that says when they differ from the profile's; it saves
  changed pre-steps to the assignment when it processes, and says where
  the radargram stands (`GET /processing/status?radargram_id=`) with a
  button back to the profile's steps. Applying steps or a velocity that are
  not the profile's current ones ends on an offer instead of a reload: make
  them the profile's next version (`PUT` with the profile's `ETag`, after
  checking it is still at the version the dialog saw) and start a batch for
  its other radargrams with no review, as decided in #382. The radargram
  just applied matches the new version, so the batch passes it over. Steps
  that read the same once canonical make no version, and it says so.
  Verified in headless Chromium driven over the DevTools protocol (Node's
  built-in `WebSocket`), not `--dump-dom`: virtual time races past a job
  that takes real seconds.

## Batches (#382)

A batch reprocesses a profile's out-of-date radargrams and applies each
with no review (`server::batch_routes`).

- **What it takes**: every member `stale` or `not_processed` (and
  `older_processing` when asked), from the same `processing_routes::statuses`
  the status route uses, at the profile version current when it starts,
  or only those of them in `radargram_ids` (a catalog group's). Members
  without raw data are listed as skipped, and so is one an unfinished
  item of another batch already has: checked and registered under the
  `Batches` lock, so two batches started at once never share a radargram.
- **Jobs are drafts' jobs.** `draft_routes::prepare` lays out the raw
  files and builds the `JobRequest` for both, so the two process alike.
  Items go to the queue `IN_FLIGHT` (two) at a time as `Priority::Batch`,
  which the queue runs after drafts, so a batch neither fills the queue
  nor uses up the starter's per-person allowance; `TooMany`, and
  `ProjectBusy` when the project's share is in use, wait a tick.
- **Applying is a commit as a person makes one**: the item's base revision
  must still be the catalog's (else `skipped`), then `stage_replacement` and
  `commit_replacement` (or `upload_dataset` for a radargram not served
  yet), so their refusals hold. A revision collision means it was already
  current. A newer profile version supersedes the items not yet started.
- **The history is a JSONL ledger**, `processing/batches/audit.jsonl`:
  a `started` entry with every item, one per finished item, `finished`.
  Reading it rebuilds each batch; one with no `finished` and nothing
  running it (a restart) reads its unfinished items as `interrupted`.
  `AppState::batches` holds the running ones, and the raw sweep keeps the
  files their items read.
- **On the page**, "Process N out-of-date radargrams…" asks inline, then
  follows `GET /processing/batches/{id}` until it ends.
- **In the catalog** (`index.js`), every card of a radargram in a profile
  gets a badge from one `GET /processing/status` for the whole page:
  current, stale, custom steps (`custom`: stale with steps or a velocity
  that match no version of the profile, as opposed to left behind by it),
  older processing, not processed or no raw data. For an operator,
  "processing" and "failed" come from the batches (newest first, so the
  latest word on a radargram wins) and their own drafts, and the page
  looks again every ten seconds while anything is processing. Each group's
  heading counts its stale and not-processed radargrams; an operator's
  "Process N out-of-date…" starts one batch per profile involved, each
  limited to the group's radargrams. A badge links to its profile on the
  Processing page (`#profile-<id>`).
- **The report** names, per applied item, whose picks did not carry whole
  (`picks_not_carried`, from the staged replacement's consequence report:
  approximate, partial or refused), so nobody has to open each radargram
  to find out. Whoever started a batch is told once it has ended, by a
  banner in `base.html.jinja` that `app.js` fills from
  `GET /processing/batches/unseen` on any project page. Following its link
  or dismissing it appends a `seen` entry to the ledger, so it is gone on
  every device, not just in one browser.

## The ingest planner (#382)

Many recordings in, the radargrams they would make out
(`server::ingest_routes`, `POST /ingest/plan`).

- **Stateless.** The browser sends the whole request on every edit:
  every recording, the threshold, the exclusions, joins and splits, the
  patterns and the typed ids and names. Nothing is kept between calls
  but `AppState::ingest_reads`, what each recording's header and
  positions say, keyed by its files, the CRS and the DEM, so re-planning
  after a pattern edit reads nothing. There is no plan document to
  expire, lock or clean up.
- **Recordings are named by key**, a hash of their files' hashes, so an
  edit sticks to its recording however the list around it changes. Not
  the header's hash alone: two RAMAC recordings with the same settings and
  length have byte-identical `.rad` files. The same files twice are one
  recording twice, which is refused. An output is named by its first
  recording's key, which is what typed ids and display names are keyed
  by.
- **One grouping.** `processing::grouping::group_chronologically` groups headers already
  read, applying joins, splits and exclusions; `batch-process` and the
  planner both call it, and neither reads the data to group. Whether two
  recordings merge is `MergeKey::refusal`, which `GPR::merge` asks too,
  so the header check and the merge cannot drift. A join `MergeKey`
  refuses is not made, and is a problem.
- **Antenna overrides are per antenna, as the headers name it** (#409):
  `PlanRequest::antennas` maps each distinct antenna string to a
  frequency and a separation, and the plan lists every antenna the
  recordings name (`PlannedAntenna`) with what their files say of it.
  Not one override per upload, which would be wrong for an upload that
  mixes antennas, and not one per recording, which would ask the same
  question once per file. They apply before grouping, so `{freq}` in an id
  pattern, `per=freq` and merging see the overridden frequency, and each
  output's source carries them as its own overrides, since the source is
  the only place they come from (#415).
- **Ids** render per output (`id_pattern::render_each_id`), so the plan
  shows each problem where it is rather than stopping at the first:
  a pattern that does not parse (with its character span), an invalid or
  colliding id, and `id_taken` for an id that is served or already has raw
  data (`served`, `has_source`). Taken ids count as existing for
  `from=next`. A plan with problems is answered in full; creating is for
  one with none.
- **Creating has no route of its own.** The page creates each output
  with `PUT /sources/{id}` and `If-None-Match: *`, so a source that
  appeared since the plan is refused, not replaced; then the processing
  assignment and batch routes. What was created before a refusal stays,
  and the next plan reports it as `id_taken`.
- **Names for a radargram not served yet** are in its source
  (`Source::names`), which `draft_routes::prepare` uses when the catalog
  has no entry for the id. Once served, the catalog's names win and
  renaming is an override. A `PUT /sources` without `names` keeps the
  ones the source had, so switching a recording does not forget them.
- **The page** (`/ingest`, `assets/ingest.js`, linked from the catalog's
  "Raw data in bulk…" and the Processing page) groups dropped files into
  recordings by stem, uploads them one at a time, and re-plans
  (debounced, one request at a time) after each upload and each edit. It
  asks for tracks only when a recording is new and keeps them by key.
  The timeline is inline SVG, one row per output, gaps drawn as chips
  rather than to scale, since a gap may be days: a gap inside a row
  splits there, a row's leading chip joins it to the one before (not
  when the headers refuse it). Typed ids and names are sent as
  overrides; a box being typed in keeps its value while the plan
  catches up. Create follows "Creating" above and stops at the first
  refusal, saying what was stored before it.
- **The sweep.** Each plan refreshes its files' mtimes
  (`raw::refresh`), since planned uploads are named by no source until
  they are created.

## The OpenAPI description (#330)

`docs/reference/openapi.json` is generated by `utoipa` from the server's own
types (`src/server/openapi.rs`), committed, served at `GET
/api/v1/openapi.json`, and checked by `openapi_json_is_up_to_date`
(`UPDATE_OPENAPI=1` regenerates it). It describes every `/api` route, and
the tables of `http-api.md` are generated from it.

- **A described route cannot be registered any other way.** The routes it
  covers are registered through `utoipa-axum`'s `OpenApiRouter` and
  `routes!()`, in `site::site_api` and `app::project_api`, which take the
  path and method from the handler's `#[utoipa::path]`. HTML pages and
  static assets stay on the plain `Router`, and the middleware and state
  are applied after the merge, as before.
- **A project's routes are described once.** `project_api` registers them
  in the project's own shape (`/api/v1/settings`), which is what
  `build_router` serves and the site's fallback rewrites into. The spec
  moves them under `/api/v1/projects/{key}` and declares `key` once per
  path; the docs show them in the project's shape again.
- **Permissions are declared and tested, not inferred.** Each operation
  carries `x-ridal-needs` (`src/server/needs.rs`): `nobody`, `anyone`,
  `signed_in`, or a role, optionally a download scope, `own` for an
  operation only on what the caller made (a draft, a batch's report, their
  own interpretation), and `or_own` where the download scope is waived for
  the caller's own (reading an interpretation: one's own, or anyone's with
  `picks`). The spec derives
  each operation's 401/403/409 responses from it, the docs render the *Needs* column from it, and
  `needs_tests` sends every operation the same request as a caller just
  below the declaration on each axis it names (who must be refused) and one
  at it (who must succeed), so a declaration cannot drift from the
  handler's `require` or `require_download`. Every operation needs a `Case`
  there, against a fresh site per probe. A case's setup is a list of
  requests, each answer filling the path parameters and bodies after it
  (upload raw files, then name them in a source, then draft it); for an
  `own` operation the setup runs as the caller probed at, and a second
  account with the same role must be refused. `{user}` is always the
  account the setup acted as. A shell script stands in for
  `ridal process-job` on Unix, so drafts and batches finish; elsewhere the
  cases that need a finished job are skipped.
- **Path parameters are described once**, in `openapi::PATH_PARAMETERS`,
  and added to every path that uses them; a path with an unknown one fails
  `every_operation_is_described`. A file sent as the whole body is the
  `NetcdfFile` schema (a binary string), not `Vec<u8>`.
- **Doc comments are public.** A handler's doc comment is its description
  in the spec and on the docs site, and a type's is its schema's. Rationale
  for maintainers goes in `//` comments instead.
- **Response fields are always present.** `every_response_field_is_required`
  holds every response schema to that; schemas only requests use (read
  from each `requestBody`, with what they contain) are exempt, since their
  fields are optional on purpose.
- **The docs render the committed file.** `docs/_ext/ridal_http.py`'s
  `http-endpoints` directive makes one table per tag, so Read the Docs
  never builds Ridal for it; `:full-paths:` keeps the site's own routes
  in the shape the spec writes them. `http_reference_tests` checks that no
  `/api` route is registered by hand without being described (only
  `/api/v1/health` is, in `build_router`, for a project on its own), that
  the page has no hand-written rows, and that every tag has a directive.
- **A project administrator is the `admin` role** in that project, so the
  site's membership routes declare `admin`; a server administrator is
  `server_admin`. In `needs_tests` the members with the `admin` role are not
  server administrators, and `root` is, so neither can pass for the other.

## The Python client (#328)

`ridal.client` is pure Python, in `python/ridal/client/`, beside the Rust
extension `ridal._ridal`, which `python/ridal/__init__.py` re-exports
(maturin's mixed layout). Rust is used only to read local files: identity
through `ridal.info`, and the replace preflight's body through the private
`ridal._ridal._preflight_body`, which serializes the same
`interp::source::RevisionDeclarations` type the server deserializes, so the
two ends of that request are one type.

- **The HTTP layer is one module.** Everything that touches the network goes
  through `_http.Http`, one `httpx.Client`: the error envelope becomes an
  exception chosen by status (keeping the server's stable `code`),
  downloads stream to a temporary sibling and are moved into place whole,
  uploads stream with a `Content-Length`. The `httpx.Client` is shared
  between threads, which is what lets `plan()` and `download_radargrams()`
  run several requests at once (`_client._map`, #346) without the layer
  changing; that is why `httpx` was chosen over `urllib`, at the cost of a
  dependency.
- **`apply` uploads one file at a time.** The server no longer makes
  uploads wait for each other: the add and stage routes measure the room
  under the lifecycle lock, stream the body outside it, and measure again
  under the lock before installing (#413, #420). That second check is why
  the client stays serial: several files sent at once could each pass the
  first check and then be refused at the end, and staged replacements
  would pile up against the project's size limit.
- **Dependencies are extras.** `ridal[client]` is `httpx`; `ridal[geo]`
  is pandas and geopandas, imported only inside `to_pandas()` and
  `to_geopandas()`. The base install stays numpy only. Progress is a
  callback (`ProgressEvent`), with `tqdm_progress()` importing tqdm lazily.
- **Records are held to the server.** Each frozen dataclass in `models.py`
  mirrors a schema in `docs/reference/openapi.json`, and
  `tests/client/test_schema.py` checks field names and nullability against
  it, so a server change that the Rust test regenerates into the spec fails
  the client's test rather than a user's script. A flattened field is an
  `allOf` there and a tagged enum (a draft's `state`, a batch item's
  `outcome`) a `oneOf`; the test merges them, and a field only some
  variants have is optional in the record. The `etag` a record carries for
  a conditional change comes from the header, so the test lets it be. For
  that to hold, a response never leaves a field out when it is empty: the
  processing documents (a source's `crs` and `dem`, a profile's
  `description`, an assignment's `pre_steps`, a batch's `seen_at`) are
  written with `null` or `[]` too.
- **Processing from a script** (#382) mirrors the browser: `upload_raw`,
  `set_source`, `create_draft`, `wait_for_draft` (polling, with an
  `on_update` callback for the step it is on), `commit_draft`, and
  `process()` for all of it, which applies a replacement only within
  `allow`, as `replace()` does. Profiles, assignments, status, batches and
  DEMs each have their calls; `wait_for_batch` polls as `wait_for_draft`
  does.
- **`plan()` asks before it uploads.** Local files are sorted by identity
  against the catalog (`new`, `unchanged`, `safe`, `risky`, `legacy`);
  only a file that would replace a picked radargram is sent to the preflight.
  `plan()` looks at several files at once; `apply()` then works one file
  at a time and decides on the server's report
  for the staged file, not the preflight's, which is advice. There is no
  "collision" status: the revision id hashes the radargram id and the
  processing date, not the contents, so a file edited elsewhere without
  reprocessing is indistinguishable from the served one without a download.
- **A script's picks need the revision's axes.** The browser writes
  `coordinates.axes` from data embedded in the viewer page;
  `GET …/axes/gprinterp` serves the same block, and
  `interpretation_template()` starts a document from it. Without it, picks
  saved by a script are refused when carried onto a reprocessed revision.
  The client never stamps axes onto a document itself, since one drawn on an
  older revision must not be labelled with the current one's.
- **Calls are held to the server's operations** (#454).
  `tests/client/test_contract.py` runs every public `Client` method against
  a fake server that answers from `openapi.json`: each request must match an
  operation, send only the query parameters and body fields it declares,
  and parse the answer made from its response schema (every property
  filled, the first of each enum and `oneOf`, never `null`, with a few
  fields pinned in `ANSWERS` so polling methods finish). Every operation is
  either called by some method or listed in `NOT_WRAPPED` with the reason,
  so a new endpoint is a decision rather than an oversight.
- **Testing** is in four layers: the schema check, the contract check,
  unit tests against an `httpx.MockTransport`, and integration tests
  against a real `ridal gui` and site (`RIDAL_BIN`, plus PROJ to process
  the fixture), which run in CI's `client-integration` job.

## Dates and times (#585)

`src/datetime.rs` is the only module that uses the date library; everything
else calls it. The text of a date or time is part of what Ridal promises: it is
in stored documents, in `.nc` attributes, in the HTTP API, and (a date) in the
hash behind a revision id. Libraries differ in it: whether UTC is written `Z` or
`+00:00`, how many decimals a fraction gets, and which spellings of a timestamp
are accepted. The rules are therefore written out in that module and pinned by
its tests as literal text. A change of library has to pass those tests
unedited, since a difference would reach files that already exist.

Two forms of UTC are written, and both are kept as they are: `+00:00` for most
documents and `.nc` attributes (`rfc3339`), and `Z` to the whole second for
notes and invitations (`rfc3339_z_seconds`), which sort as text.

## Processing steps and the log (#8, #85)

A step is a free function in its module of `src/processing/steps/`
(`rolling::run_dewow`, `zero_corr::run_zero_corr`, ...), next to the array
kernel it applies, which keeps the plain name (`rolling::dewow`), since
`render/` and other steps call the kernels on arrays of their own. It takes
`&mut GPR` and its typed arguments and returns a `StepReport`, or an error
for an argument the data make impossible. `Step::apply` is the only caller;
`GPR::process` parses the step, times `apply`, checks that the per-trace
metadata still describe the data and that no sample became non-finite, and
then records the call twice: the report as a line of `processing_log`, and
the canonical step in `processing_steps`.

- **One report, one line, per step.** A step cannot forget to log, because
  the type requires a report, and it cannot log twice: `auto_gain` used to
  add a `gain` line of its own, and now says "and applied it" (core
  version 4). The timing is the dispatcher's, of the whole step.
- **A warning is a flag, not only words.** `StepReport::warning` is for a
  step that met data it could not handle as asked and fell back, usually
  to changing nothing, rather than failing a batch over one file. Its
  event starts `Warning: `, as before; `warn_if` flags a report whose
  warning is a note after what was done. `processing::run` prints flagged
  reports unless quiet.
- **`processing_log` is a file format**, read back from files of any age,
  and `gpr::processing_log` owns it: `line` writes
  `{name} (duration: {s:.2}s):\t{event}`, the format since 2022, and
  `parse` takes a line apart, including the nameless
  `duration: {:?}\t{event}` lines from before then and lines another tool
  wrote, which are all event. Readers go through `parse` and match on the
  name: `export` takes the merged files from `merge` lines, and
  `interp::separation::logged_resolution` the legacy grid spacing from
  `correct_antenna_separation` lines. `GPR::merge` is not a step but
  writes a line through `line` too.
- The log is not covered by the step digests, and durations make it differ
  between runs anyway, so a change to a step's wording needs no
  `Step::version` bump. A change to which lines a file gets bumps
  `CORE_PROCESSING_VERSION`.

## Radargrams from other tools

`ridal.write_netcdf` writes data processed elsewhere as a Ridal NetCDF file,
so it can be picked in the GUI; `ridal.impdar.from_radardata` maps an ImpDAR
`RadarData` onto it. `src/external.rs` validates the arrays and builds a
`GPR` (`GPR::from_external`), which exports through `GPR::export` like any
processed radargram, so the layout has one owner. The scope is picking:
nothing else in the server treats these files differently.

- **The file says what the caller knows about the vertical axis, and no
  more.** `time_zero_ns` is required but may be `None`, which writes the
  existing `0` sentinel ("never located"); zero itself is refused as
  ambiguous. The crop is derived (`twtt_ns[0] + time_zero_ns`, or
  `twtt_ns[0]` when time zero is unknown), so `twtt[0] == crop - time_zero`
  holds by construction and the anchors of [carrying](#carrying-picks-across-revisions-148-370)
  mean what they mean for any file.
- **`antenna_separation_effective` is the acquisition separation or `0`**,
  the two states `GPR::twtt_anchor_name` reads. An external NMO sets `0`; it
  records none of the parameters `interp::separation` needs, so such a file
  offers no recording clock, only `twtt_normal_incidence`.
- **No recipe.** Without `inputs`, the revision id comes from the radargram
  id and the write time, so every write is a new revision of the same
  radargram, discovered and carried as such.
- **External history goes in `processing_log`, never `processing_steps`**,
  which holds only Ridal's step names: `interp::separation` and #329 parse
  them.
- **Every per-trace value is required and finite** (positions, times,
  elevations or a DEM); an error lists the offending traces. Positions come
  as longitude/latitude or as x/y with a CRS, never both.
- **ImpDAR's time zero** is located only where ImpDAR asserted it: a crop
  from the top leaving `trig == 0`, at `flags.crop[1]` samples into the
  recording. A nonzero `trig` is not trusted, since the RAMAC loader always
  sets 36. Elevation-corrected data is refused: its vertical axis is not
  time.

## Positions and the coordinate CSV (#13)

A recording's positions are a sparse `GPRLocation` (fixes at some traces)
that `range_fill` interpolates by trace. Every source of positions produces
one, so a `.cor`, a pulseEKKO `.gp2`, a GSSI `.DZG` and Ridal's coordinate
CSV (`src/io/coords_csv.rs`) are interchangeable readers.

- **`ridal process` infers nothing; `ridal coords` infers everything.**
  `process` reads one positions file per recording and has no flags for
  start points, tracks or made-up times. All of that is in
  `src/positions.rs` (`ridal coords`, `ridal.coords`), which writes a CSV a
  person can read, edit and pass back. The CSV is then an ordinary input,
  hashed into the recipe like a `.cor`.
- **Which positions file a recording uses is decided in input resolution**
  (`formats::resolve_input`, `formats::with_coordinates`), so the reader and
  `recipe::bundle_of` cannot disagree about it: `--cor FILE` (one recording
  only, since trace numbers restart in each), `--cor DIR` by stem, else a
  `<stem>.coords.csv` beside the header, else the format's own. A server
  source names its files explicitly, and the same resolution gives a
  `.coords.csv` among them the coordinates role. The GUI's uploads group
  files the same way (`RIDAL.recordingStem`), and leave out a recording's
  own positions file when a CSV replaces it (`RIDAL.sourceFiles`), since a
  source names only what a radargram is made from.
- **Each row says where its time and altitude came from**
  (`time_source`, `alt_source`). Processing keeps only what matters
  downstream: a `synthetic` time anywhere makes `TimeSource::Synthetic`,
  written as a `time_source` attribute only then (so files with real times
  are unchanged) and making `remove_standstills` leave the GPS out; a `dem`
  altitude makes `LocationCorrection::InCoordinates`, named in
  `elevation_correction`.
- **Precedence in `ridal coords`.** Positions: `--positions`, `--start`/
  `--end` or `--track`, else the recording's own. Times: the given ones,
  else the recording's clock, else a start time plus the trace interval
  (synthetic). Altitudes: `--dem` always first. A track is matched by time
  on the recording's clock (plus `--time-offset`), so it needs the
  recording's own times or an explicit start time, and one track can cover
  many recordings.
- **Positions are interpolated where processing would.** Given positions
  and the recording's own go through the same `range_fill` that processing
  uses, in the working UTM zone, so `ridal coords` with no options writes
  exactly what `process` reads from the `.cor`. Tracks are interpolated in
  degrees by time: fixes are seconds apart, where the difference is far
  below a fix's error.
- **Missing positions are an error, not an empty location.** Processing
  without positions (#13's original request) would need every step that
  uses them to check; a clear error that names `ridal coords` was chosen
  instead.

## Files that hold several recordings (IceRadar, GSSI)

An IceRadar file (`src/io/iceradar.rs`) is header, data and positions at
once, and can hold several lines. A line is one recording: everything after
input resolution treats it as one file would be treated.

- **The part is in the resolved input.** `ResolvedInput::part` is a
  `formats::Part`, the whole file (every field `None`) for every other
  format and for a file of one line, and `formats::with_lines` expands a
  multi-line file into one input per selected line (`--lines`,
  `LineSelection`). `Part` is internal and general, and the flags use the
  instrument's word: lines are recorded one after another and may be
  merged, where channels (GSSI, and possibly IceRadar's `datacapture_N`)
  are recorded side by side and must not be, so `channel` beside `line`
  comes with its own `--channel` rather than a shared `--parts`. The expansion runs before
  `with_coordinates`, which counts the lines of one file as one recording:
  a single coordinate CSV holds every line of a file, as the file does,
  with a `line` column (`io::CsvPart`) that each line reads its own rows
  by, and which is required for a file of several lines, so a CSV written
  for one cannot silently position them all. Per-line file names
  (`<stem>_line_<N>.coords.csv`) were the alternative; they would have
  been ambiguous with a recording named `<stem>_line_<N>`, and every
  place that groups files by stem (sidecar discovery, `--cor DIR`, the
  server's raw sources) would have had to know them. Several lines then go through the
  ordinary merge loop, so their compatibility is `GPR::merge`'s, with its
  reasons, and no IceRadar-specific check.
- **The recipe records the part** (`Bundle::part`, `null` for a whole
  file), and the date when one was given (`Recipe::date_override`). Both are hashed after the steps,
  tagged and only when present, as `dem_resampling` is, so every recipe
  without them keeps its hash.
- **Read through `hdf5-sys`, not `netcdf`.** netcdf-c reads every group's
  metadata on open, about 0.5 s for a file of 9000 traces, and the pipeline
  reads header, positions and data separately; HDF5 reads only what is
  asked for, and reaches the group comments that hold a v1 file's date. The
  calls hold `netcdf_sys::libnetcdf_lock`, the reentrant lock the `netcdf`
  crate takes, since both share one HDF5 library. What remains of the read
  time is v1's layout: one HDF5 chunk per sample.
- **What the files do not say is given or assumed visibly**: the antenna
  frequency is required, the separation defaults to 0 m with a warning, the
  date is the PC clock's with a warning (or refused at its 2000-01-01 reset
  value), and positions are taken as north and east.
- **The server records the part (#537).** A source's `Bundle::part` is
  the line or channel it is, set from `parts` beside `recordings` in
  `PUT /sources/{id}` (checked by `formats::with_part`), restored by
  `raw::materialize_bundles`, and passed to inspection (`InfoParams::parts`)
  and jobs (`JobSpec::parts`), so every read of a source, reprocessing
  included, is of the same part. Two bundles may name the same files as
  different parts. A bundle's sidecar values are its part's (`[lines.N]`,
  `[channels.N]` resolved by `sidecar::overrides_of`). The ingest planner
  expands each file with `formats::recordings_of`, as `batch-process`
  does, keys a part as `<hash>-line<N>`/`<hash>-ch<N>`, and groups with
  `grouping::group_each_stream`. A channel's antenna is named with its
  channel (`300/800D, channel 2`), so an antenna override applies to one
  channel: a dual antenna's channels share a name but not a frequency.
- **GSSI channels: one per run, never merged.** `formats::with_channel`
  sets `Part::channel` from `--channel` on every GSSI input, where
  `with_lines` expands one input into several: one run reads one channel,
  of every file given, and writes `<stem>_ch_<N>.nc`, so no option can
  merge two channels. Channels are numbered from 1, as GSSI's own software
  and `.DZX` files number them, unlike IceRadar's lines, which keep the
  file's own `line_N` numbering. A channel is hashed into the recipe only
  when set, so recipes with a line keep their hash.
- **A batch plans recordings, not files.** `batch::batch_recordings`
  expands each IceRadar file of several lines into one `Recording` per
  line, and each GSSI file of several channels into one per channel (or
  keeps the `--channel` given). Each `PlannedOutput` lists the `Part` of
  each input, which the run takes as `ProcessingOptions::parts` in place of
  `lines` and `channel`: a merge can join line 3 of one file to line 0 of
  the next, which no single `--lines` could say, and the same file appears
  once per line it gives. `group_each_channel` groups each channel in
  time on its own (`grouping::group_each_stream`, shared with the ingest
  planner), and orders the outputs by start: channels of one file
  share their times, so in one chronological stream they would alternate
  and nothing would merge. Without channels it is the one stream it always
  was. An id pattern gets `{channel}`; a pattern that neither uses it nor a
  `{freq}` that tells a file's channels apart is warned about rather than
  refused, since its ids are still unique (duplicates are refused anyway).
  Lines are one stream with whole files, since they are recorded one after
  another; `{line}` is the line of an output's first recording (the only
  line of a one-line file, which is still read as the whole file), and an
  error for a recording of another format rather than a made-up number.
- **Each channel is read through its own header.** A DZT starts with one
  1024-byte header per channel (each with its own `range`, so its own
  sample interval), then the scans, each one trace of every channel in
  turn. `io::gssi::DztLayout` reads the headers from the first 16 KiB and
  the file's length alone, so listing channels and reading a header do not
  read the data. Channels of different sample counts or widths are refused
  rather than guessed at. A dual-frequency antenna's name (`300/800D`) says
  both frequencies but not which channel has which; the higher on channel 1
  was checked on a SIR 4000 recording by the two channels' spectra, and is
  the only dual-frequency name mapped.

## A format that records too little (VIRL)

A VIRL `.DSR` file (`src/io/virl.rs`) is header, data and positions at
once, like an IceRadar file of one line, but records neither the sampling
frequency, nor the date, nor the antenna frequency, nor the separation.
The format was worked out from one campaign's files (2014), and the
sampling frequency from fitting them to that campaign's published
thicknesses, so the reader is strict where a guess would scale every
depth.

- **What is missing comes from the sidecar.** `load_meta` passes the
  sidecar's `sampling_mhz` to `load_virl_meta`, which refuses without it,
  and the date reaches `load_virl_positions` as `--override date=` and a
  sidecar `date` reach every format that `formats::takes_date`. Nothing is
  defaulted but the separation, which is 0 m with the usual warning, as for
  GSSI and IceRadar.
- **The server gives them as the source's (#537).** `Source` has
  `sampling_mhz` and `date` beside the antenna overrides, with the same
  precedence over a recording's sidecar. They are not run options:
  `Source::bundles_to_read` writes them into each bundle's sidecar values
  (each where its `OverrideKey::applies` says, #564), which is what
  `materialize_bundles` lays out for a draft, a check and the raw-data zip,
  so they reach the reader as a sidecar's would, and the recipe records
  them in the bundle as it would. `expected_bundles` starts from the same,
  so changing either makes what is served stale. A date for a source of
  recordings that give their own is refused. The readers raise
  `io::UnknownSamplingFrequency` and `io::UnknownDate` as they raise
  `UnknownAntennaFrequency`, so `read_recordings` answers
  `antenna_frequency_unknown`, `sampling_frequency_unknown` or
  `date_unknown` in place of a message that names command-line options,
  and the GUI points at its box. The ingest planner reads with one plan-wide
  `date` (only where the format takes one) and re-reads a recording that
  needs a frequency with its antenna's `mhz` and `sampling_mhz`; the
  sampling override applies only to files that do not record it, so a
  typed value cannot rescale a RAMAC recording. A date-less read keeps its
  antenna (read again from the header alone), so its row and its boxes stay
  on the page. `load_meta` takes the sampling frequency as an argument
  for the planner only; the command line still has no option for it.
- **The record size is found, not assumed.** A file has no header of its
  own: its record size is where `#00002,` starts, at an even sample count
  that divides the file. Only the 112-byte text header is fixed.
- **A fix is a sentence, checked.** Each trace carries the GPS's last GGA
  sentence, so a position is kept at the first trace of each new one, and a
  sentence whose NMEA checksum is wrong is skipped (one 2014 file has a
  dropped comma). The counter before it wraps and overwrites a comma, so
  the sentence is found by `$GPGGA`.

## UAV SEG-Y from SkyHub (#561)

`src/io/skyhub.rs` reads the SEG-Y that SPH Engineering's SkyHub writes for
a Radsys zGPR. It is a small purpose-built parser, not a SEG-Y library:
only the file headers, a few fixed trace-header fields and int32 samples
are needed, and the file breaks the standard (little-endian, ASCII textual
header, NMEA positions as float32). A `.sgy` that is not SkyHub's is
refused with what its header says.

- **Positions are found by name, by layout.** `formats::resolve_files`
  and `own_positions` call `io::skyhub_positions_beside`: a
  `<stamp>-gpr.sgy`'s `<stamp>-position.csv`, a part `<stem>_NNN.sgy`'s
  `<stem>.txt`, or else the `.sgy` itself for its trace headers. The
  reader tells which it was given from the name, so `--cor` can name any of
  them. `formats::is_coords_csv` excludes `-position.csv`, which would
  otherwise be read as a Ridal coordinate CSV. `with_coordinates` with a
  directory looks for the same names there.
- **Traces are matched by number, never by row.** `tracl` is the trace's
  number in the whole recording, so a cut part's first trace is not 0, and
  a `-position.csv` lacks rows for a few traces and has rows for none
  (GNSS-only events). Times come from `Elapsed` by trace number,
  interpolated over missing rows; positions from the first row of each run
  of identical values (the GNSS updates less often than rows are logged),
  interpolated in time. RTK columns are used when any row's status is
  `ON`, and only those rows.
- **The marker sample is a crop.** `input::load_skyhub_gpr` reads every
  sample and crops sample 0 with `GPR::crop_samples`, so `twtt_crop` says
  so and time zero is left for `zero_corr`: `delrt` is absent in one
  layout, and the `Pulse delay` is a hardware setting, not a time.
- **What altitude it is.** The reader records which source it used in a
  `read` line of the processing log (`GPR::merge` now keeps a merged
  recording's own lines before its `merge` line), and `ridal info` lists it
  in `InfoRecord::settings` with the textual header's settings and the
  share of clipped samples. Whether an altitude refers to the surface, the
  antenna or take-off is not yet a property of the file (#560);
  `processing::assumptions` warns without a DEM, and also asks for
  `altitude_offset_m` for an altitude relative to take-off.
- **The GUI groups by the same names.** `RIDAL.recordingStem` puts a
  `-position.csv` with its `-gpr.sgy`, `RIDAL.sharedBy` adds a `.txt` to
  every part it belongs to (one stored file in several bundles), and
  `RIDAL.ignoredRawFile` leaves out `-system.log` files, which SkyHub also
  writes for sessions without a recording.

## Sidecars (#527)

A recording's `<stem>.ridal.toml` (`src/sidecar.rs`) holds values that take
precedence over its header: corrections in `[overrides]`, and in
`[native.<format>]` fields only one format records, kept for that format's
writer once there are writers (#99). The user-facing description is
`docs/reference/sidecar.md`.

- **An overlay applied in one place.** Every reader takes its antenna values
  through `processing::input::load_meta`, which fills in what the arguments
  do not give from `sidecar::overrides_of`. Processing, batch grouping,
  `ridal info` and the ingest planner therefore all see the same effective
  values, and `MergeKey` and `GPR::merge` refuse recordings whose effective
  values differ with no sidecar-specific check. Precedence is argument >
  `[lines.<N>]` > `[overrides]` > header.
- **Discovery is input resolution**, as for the coordinate CSV:
  `ResolvedInput::sidecar` is set by `formats::resolve_input` and replaced
  or cleared by `sidecar::with_sidecar` (`--sidecar`, `--no-sidecar`). Only
  the path is resolved there; the file is parsed where it is used, so
  resolving inputs cannot fail on a sidecar's contents. Parsing a small
  TOML file several times per run costs nothing measurable.
- **Strict where it changes results, loose where it does not.**
  `Overrides` and the table structure are `deny_unknown_fields`, so a typo
  is an error, and a native table's format name is checked, but its
  contents are not. serde ignores `deny_unknown_fields` on a struct that
  flattens, which is why the top level repeats `Tables`' fields rather than
  flattening them.
- **The recipe records what the sidecar decided, by value**
  (`Bundle::overrides`): only the values no argument took precedence over,
  hashed tagged and only when present, as `part` is, so recipes without a
  sidecar keep their hash. Like `part`, it is written as `null` without
  one, since a response field is never left out (`openapi`'s
  `every_response_field_is_required`); a recipe from before reads as
  having none.
  Hashing values rather than the file's bytes means a comment or a
  reformatted sidecar is the same revision. A value given as an argument is
  a different recipe from the same value in a sidecar.
  `sampling_mhz`, `date` and `altitude_offset_m`, added later, are hashed
  only when set, so a recipe from before them keeps its hash; one with a
  sidecar is now written with them as `null`.
- **Not every key is a number.** `date` is a `NaiveDate`, read from a
  TOML local date or a string, so `Overrides::entries` yields
  `sidecar::Value`. `sampling_mhz` replaces the header's sampling frequency
  and the time window with it in `load_meta`, for any format. A sidecar
  `date` goes where `--override date=` does, through `input::date_of`, and
  is refused where that is (`formats::takes_date`).
- **`altitude_offset_m` is applied in `input::load_positions` (#558)**,
  to the recording's own positions only: a coordinate CSV's altitudes are
  the user's, so an offset is refused beside one, from the run or the
  sidecar, as the date is. Applying it there rather than in the readers
  means `ridal coords` writes the offset into the CSV it makes, and says
  so. `GPRLocation::offset_altitudes` records it as
  `LocationCorrection::AltitudeOffset`, which `elevation_correction` names;
  merged recordings keep each distinct offset (`LocationCorrection::merged`,
  0 for one without), and a DEM replaces it as it replaces the altitudes. A
  server source's own value is put in place of each bundle's as
  `sampling_mhz` is (`Source::bundles_to_read`).
- **A server source's overrides are one `Overrides` too** (after #563):
  `Source::overrides`, which `PUT /sources` and the Python client take as
  `overrides`. Its JSON, stored and served, is `SourceDocument`
  (`serde(from, into)`): `overrides` and, derived from it, the per-key
  fields that came before (`antenna_mhz`, `antenna_separation`,
  `sampling_mhz`, `date`, `altitude_offset_m`), so a client or a Ridal from
  before reads a new source as it did, and a source written before reads
  its per-key fields into `overrides`. In a request, a key given both ways
  is refused (`override_given_twice`). The antenna keys still go to a job
  as arguments and the rest into each bundle's sidecar values, as before.
- **`OVERRIDE_KEYS` is the one description of a key (#564).** Beside its
  name, unit and description, an `OverrideKey` says what the GUI and the
  server need: a `label`, its `kind` (`ValueKind`: positive, non-negative,
  any number, a date), where it `applies` (`Applies`: every recording, those
  with dated positions, those with their own positions), the `refusal`
  code reading gives without it, and whether bulk ingest takes it
  `per_antenna` and whether it is usually `per_recording`. Every field is
  required in the literal, so a new key cannot be listed without deciding
  each. From the list: `Overrides::check` holds each number to its kind;
  `Source::bundles_to_read` gives each key but the run arguments
  (`raw::RUN_ARGUMENT_KEYS`) to the bundles it applies to, and `PUT
  /sources` refuses a key for a recording it does not apply to
  (`override_not_applicable`, or the older codes for `date` and
  `altitude_offset_m`); `sidecar::not_applicable` is what `SourceView` and
  the ingest plan report as not applying. The pages get the list as
  `#override-keys` (the `override_keys_json` template global), and
  `RIDAL.overridesEditor` (app.js) builds both raw-data forms from it: a
  key a refusal names (by `refusal`) up front with the server's reason, the
  rest under "More settings", what the recordings' sidecars set beside
  each, and a key that does not apply turned off with why. The ingest page
  makes the antenna table's columns of the `per_antenna` keys and the
  upload's editor of the rest; the plan takes the upload's as `overrides`
  and an antenna's as `antennas.<name>.overrides`, and gives each output
  the `overrides` its source is to have. A new key therefore needs: the
  `Overrides` field (and its lines in `under`, `without`, `entries`, which
  `every_override_key_is_listed` checks), its `OVERRIDE_KEYS` entry, the
  Python `SidecarOverrides` field, and where the reader uses it. The
  forms and the server's sources follow without change; the recipe still
  needs a field if it can be a run argument (below).
- **One argument for every key (#559).** A run's values are an
  `Overrides` too (`ProcessingOptions::overrides`, `InfoParams::overrides`),
  from `--override KEY=VALUE`, `overrides=` in Python, and the per-key
  options and keyword arguments that came before them, which are kept
  (hidden from `-h`, and a `DeprecationWarning` in Python). Each is a
  `sidecar::Assignment` read by `sidecar::from_assignments`: the key is
  checked against `OVERRIDE_KEYS`, and the value deserialized into
  `Overrides` and checked as a sidecar's is, so the two cannot disagree. A
  command-line value is parsed as a TOML value (`date=2014-04-05` is a
  date), falling back to a string. A key given twice, in either form, is
  refused rather than one winning. A new key therefore needs no CLI or
  Python change, but the recipe records each argument by its own field
  (`antenna_mhz_override`, ..., `sampling_mhz_override`), the later ones
  hashed tagged and only when set, so a new key also needs one there.
- **Per line and per channel.** `[lines.<N>]` and `[channels.<N>]` mirror
  `formats::Part`, each checked against the file (`check_lines`,
  `check_channels`), and `ridal override --lines`/`--channel` writes them.
  A template for a file of several channels lists each channel's header
  values in commented-out `[channels.<N>.overrides]` tables, since the file
  has no single header to describe.
- **On a server, values, not files.** A source keeps a recording's
  sidecar as `Bundle::overrides`, the type its recipe records, so
  `state_of` compares the two directly (through
  `Source::expected_bundles`, which leaves out what the source's own
  antenna settings take precedence over, as processing does). An uploaded
  `<stem>.ridal.toml` is found by input resolution when the recording is
  laid out, read into the bundle by `raw::bundles_of` and left unnamed by
  the source, so the sweep removes it; `raw::materialize_bundles` writes
  one from the values whenever a source is laid out to be read, so jobs
  and reads go through the same `load_meta` as the CLI. Storing the file
  instead would have kept `[native.*]` and its text, but made recipes and
  staleness special-case a file whose bytes do not count, and made editing
  a value an upload. A recording given again without a sidecar keeps the
  values of the bundle made of the same files, because the GUI saves a
  source with its own files when only its antenna settings change; an
  empty sidecar removes them.
- **Writing them** (`sidecar::edit`, `ridal override`, `ridal.override()`)
  edits in place with `toml_edit`, since a sidecar may be hand-written:
  comments, `[native.*]` tables and layout survive, and a new `[lines.N]`
  table is made with implicit parents, so it reads as one
  `[lines.N.overrides]` header. Every recording's result is parsed and
  checked as a reader would before any file is written, and each write is a
  temporary sibling renamed over the old file. Numbers are written as the
  shortest decimal that reads back as the same `f32`, so `0.1` stays `0.1`.
  `--template` writes every key commented out with the header's value
  (`load_meta` without the sidecar), and never replaces a sidecar. A
  `.ridal.toml` stands for its recording in `formats::resolve_input`, as a
  `.coords.csv` does, so a glob of a survey's directory names each
  recording however many of its files match.

## Render pipeline

Fixed order, enforced by module structure rather than just convention:
**source amplitude → dataset view → source transform → resample →
normalize → colormap → encode.** Everything lives under
`src/render/`.

- **Geometry** (`grid.rs`) is pure, with no I/O: `ViewerRaster` is the
  source array at 1:1 — **the viewer does not resample** — `ChunkGrid`
  divides it into addressable 256×256 chunks, and `OverviewSpec`
  describes a whole-radargram thumbnail (~512 px wide), which does
  downscale.

  The viewer raster used to be capped at 8192×4096, with anything
  larger scaled down to fit. That silently cost a 12187-trace radargram
  a third of its trace resolution *and* a third of its sample
  resolution, since one scale factor was applied to both axes. The cap
  was bounding client cost — every chunk is a decoded 256×256 bitmap in
  the browser — which is now handled by loading chunks only as the view
  reaches them (see Frontend). Removing it took the server from 320 to
  720 chunks on that file but cold render time only from 34.3 s to
  37.9 s: total work is dominated by reading the source array either
  way, and 1:1 chunks each read exactly one storage chunk instead of a
  window spanning several.
- **Reading** (`renderer.rs`, via `source.rs`) never materializes a
  full-resolution image. A chunk reads exactly its source window; an
  overview reads the source in bounded-size horizontal bands (a 64 MB
  budget by default), since an overview's *input* is the entire
  radargram regardless of how small the output is — banding this
  dropped peak memory on the largest file in the test corpus from
  268 MB to 159 MB with render time unchanged.

  An overview is **coloured before it is shrunk** (#300): every source
  sample goes through the source transform, the stretch and the colormap at
  full resolution, and the colours are area-averaged into the ~512 px
  output. That is what a browser does when it scales a full-resolution
  render, and what a person compares an overview against. Resampling
  amplitude first, as overviews once did, is wrong at overview footprints
  (10–25 samples a side) because the display mapping is not linear:
  signed traces cancel towards zero before the colormap sees them, so
  `seismic` came out white, `siglog-positive` (through `LanczosRectified`)
  twice as bright as at full resolution, and `abslog`/`positive` lost their
  contrast. Measured against a downscale of the full-resolution render on
  the three in-repo Malå files, the mean error fell from 15–48 to 2–6 grey
  levels for those profiles and did not grow for the others.

  Each source row adds its weighted colours to the output rows it
  overlaps, NaN samples adding nothing (a footprint with no valid sample
  is padded), so an overview is bit-identical whatever the band height and
  needs no halo. `overview_rows_per_band` reserves
  `AmplitudeSource::vertical_read_overhead` — the shear span of a
  topographically corrected source, zero for every other — out of the
  budget before sizing a band.
- **Resampling** (`resample.rs`) is amplitude resampling for **chunks
  and nothing else**; overviews average colours (above). Chunks are
  rendered 1:1, where every method is an identity, so a profile's method
  matters only to a chunk that downsamples. It offers four methods, each required to
  degrade gracefully to the exact raw sample at a true 1:1 footprint —
  the same behaviour a naive box filter has, and a real bug (see below)
  when a method fails to have it:
  - `Mean` — area-weighted, NaN-aware, weight-renormalizing. The
    default. Nearest-neighbour is deliberately excluded; it preserves
    this data's high-frequency noise badly.
  - `Peak` — largest value in the footprint, unweighted. Exists because
    radar traces oscillate around zero, so averaging a downsampled
    footprint cancels signed amplitude toward zero.
  - `Lanczos` — windowed-sinc, applied as two separable 1-D passes (a
    2-D kernel would be tens of thousands of taps per output pixel at a
    typical overview downsample ratio). Still a *linear* filter, so it
    has the same cancellation problem as `Mean` on signed oscillating
    data.
  - `LanczosRectified` — Lanczos on `|amplitude|`. Removes the
    cancellation while keeping proper anti-aliasing, unlike `Peak`'s
    upward bias. **Rectification is gated per axis** on that axis
    actually downsampling (`step > 1.0`); an earlier version rectified
    unconditionally, which silently defeated any sign-dependent
    profile's stretch even at native resolution, since every value
    reaching the colormap was already non-negative regardless of the
    source's true sign. Any future nonlinear or order-sensitive
    resampling method must have this same graceful-degradation property
    or it will reproduce that bug.
- **Profiles** (`profile.rs`) are typed configuration, never free-form
  render parameters on a request, per the explicit warning against
  unbounded client-driven render work. Nine built-ins, each `siglog-*`
  sitting next to the profile it is the log view of, plus a project's own
  (see [Project render profiles](#project-render-profiles-183) below):

  | Profile | Source transform | Display transform | Resampling | Notes |
  |---|---|---|---|---|
  | `default` | None | Linear | Mean | 1–99% quantile |
  | `siglog-default` | AdaptiveSigLog (−1.7) | Linear | Mean | the `default` view on log-compressed source |
  | `positive` | None | Positive (asymmetric) | LanczosRectified | biases toward positive returns, clips negative toward black |
  | `siglog-positive` | AdaptiveSigLog (−1.7) | Positive | LanczosRectified | `positive`'s tuning on log-compressed source; it displays the rectified envelope, so it keeps `positive`'s reducer |
  | `abslog` | None | `log10\|A\|` | LanczosRectified | sign-agnostic by construction, so rectifying changes nothing about what it means |
  | `high-contrast` | None | Linear | Mean | 5–95% quantile |
  | `siglog-high-contrast` | AdaptiveSigLog (−1.7) | Linear | Mean | the `high-contrast` view on log-compressed source |
  | `seismic` | None | Linear | Mean | diverging `seismic` colormap, symmetric limits (white at zero amplitude) |
  | `siglog-seismic` | AdaptiveSigLog (−0.2) | Linear | Mean | `seismic` on log-compressed source; sign-preserving tone compression for a diverging ramp |

  A profile has **two** transforms, and their order is the reason
  `siglog-*` needs no new resampler. `source_transform` is applied to
  each source sample *before* resampling; `transform` maps the already
  resampled value into the display domain afterwards. The `siglog-*`
  profiles set `SourceTransform::AdaptiveSigLog` — the processing step's
  own `(log10|A| − strength).max(0)·sign(A)` — so the compression happens
  before whatever the base profile's reducer does, exactly reproducing
  the order a `siglog` processing step would have. Each `siglog-*` also
  keeps its base profile's resampling method, and that is load-bearing
  for `siglog-positive`: `positive` displays the rectified envelope, so
  it filters `|siglog(A)|` with `LanczosRectified`. Reducing that with
  `Mean` would average the signed siglog values back toward zero, which
  `Positive`'s black level then clips to an almost entirely black
  overview — while "run `siglog`, then render with `positive`" looks
  right, because it rectifies.

  Compressing *before* any reducer is what keeps a downsampled image
  meaningful; a post-resample log would compute `siglog(mean(A))`, and a
  footprint of oscillating signed data averages toward zero, which the
  log then truncates to a flat image. The same split is why limits are
  sampled in the source-transform domain (`stats.rs`). An overview no
  longer reduces amplitude at all, so for overviews the reducer coupling
  above is moot.

  There is deliberately no `siglog-abslog`: `abslog` is already a log
  transform, so its siglog view would be a log of a log rather than a
  distinct picture.

  The `siglog-*` profiles are **adaptive** (#254): the strength is
  `log10(noise floor) + offset`, not a fixed exponent, because a fixed one
  only suits data on one amplitude scale — `siglog(0)` sits well below
  the noise of mV-scale 25 MHz data but truncates everything in data
  whose amplitudes are all below one. The noise floor is the
  median `log10|A|` over the whole radargram (zeros excluded;
  `processing::steps::siglog::noise_floor_log10`), with no depth window: noise is
  most of any record that runs past the ice, and on the lines tested it
  sat 0.08–0.10 below a median taken only below the bed. The offset lives
  in `siglog_noise_offset`; `siglog_minval_log10` is still the fixed
  strength a `SourceTransform::SigLog` profile file may set, and each
  field is rejected under the other transform.

  The offset is per profile. The grayscale `siglog-*` use −1.7
  (`DEFAULT_ADAPTIVE_SIGLOG_OFFSET`, also the `adaptive_siglog` step's
  default), which reproduces the old `siglog(0)` look on 25/100 MHz data:
  grayscale shows noise as neutral texture and wants a strength well
  below it. `siglog-seismic` uses −0.2
  (`DIVERGING_ADAPTIVE_SIGLOG_OFFSET`): a diverging ramp draws zero as
  white and magnitude as colour, so noise left above the truncation is
  saturated red/blue speckle, and the strength has to sit just below the
  noise. Widening that profile's limits instead was tried and does not
  work — it rescales noise and signal together.

  The strength depends on the data, so an adaptive profile cannot be
  rendered as-is. Every render entry point (`RenderService::resolve_limits`,
  `oneshot`) first calls `stats::pin_profile`, which estimates the noise
  floor from the same fixed-seed trace runs as the limits (whole traces,
  independent of the profile) and turns the profile into a fixed-strength
  `SigLog` one via `RenderProfile::pin_siglog_strength`; the limits and
  the renderer both use that pinned profile. The server keeps the noise
  floor once per radargram, since it depends on no profile. Image cache
  keys are computed from the requested profile, so
  they carry the offset (`|siglog-adaptive:…`) and never the resolved
  strength, which is a function of the revision the key already names.
  Rendering an unpinned adaptive profile panics in `to_source_domain`
  rather than silently using whatever `siglog_minval_log10` holds.

  **Colormaps** (#246) are an optional `Option<Colormap>` on the
  profile: `None` keeps the original single-channel grayscale path, byte
  for byte, and `Some` maps the normalized byte through a 256-entry RGB
  LUT built once per render. Interpolation between stops is a straight
  sRGB lerp, matching matplotlib's `LinearSegmentedColormap` and QGIS's
  gradient editor, since reproducing their output is the point; a
  perceptual space would ramp more evenly but no longer match. The LUT
  test pins the `seismic` ramp against matplotlib's own output at
  eighths.

  A diverging ramp only means something if its midpoint colour sits at a
  meaningful value — zero amplitude for signed data — so the profile
  carries a `symmetric_limits` flag that `resolve_limits` applies after
  estimation (`vmax = max(|low|, |high|)`, `vmin = -vmax`), composing
  with both explicit and percentile limits. The `seismic` pair also
  pins the three couplings that keep the sign intact: resampling stays
  `Mean` (never `LanczosRectified`, which filters `|amplitude|`),
  `transform` stays `Linear`, and `contrast`/`black_level` stay neutral.

  Purple at overview zoom is **not** a bug: the ramp contains no purple,
  but adjacent samples land on opposite sides of the white midpoint and
  anything that averages pixels (browser scaling, JPEG 4:2:0 chroma
  subsampling, the eye) blends red and blue. Overviews average colours,
  so they show that purple too, as the full-resolution image does when
  scaled; averaging amplitude instead sent ± values to zero and painted
  reflective ice white (#300).

  `positive`'s asymmetry is why `RenderProfile`'s display transform is
  an enum rather than a boolean: it needs a different domain for
  *statistics* (percentile bounds from `|x|`) than for *display* (the
  signed value, so negatives can clip). `colormap.rs`'s
  `to_stats_domain`/`to_display_domain` keep that split explicit.
- **Statistics** (`stats.rs`) estimates percentile bounds **once per
  revision and limit settings**, never per chunk — per-chunk estimation would let
  adjacent chunks normalize differently and turn every chunk boundary
  into a visible seam. Sampling reads 128 runs of 16 contiguous traces
  each (a fixed seed derived from the revision ID, so limits are
  reproducible across restarts): whole, contiguous traces rather than
  scattered pixels, both because a trace carries the full vertical
  structure needed to represent the source wavelet's contribution in
  correct proportion, and because contiguous reads stay inside a
  handful of HDF5 storage chunks — measured at ~7.6× faster than
  evenly-strided single-trace reads.
- **`RenderService`** (`service.rs`) is the entry point everything above
  is reached through: resolve amplitude limits (cached separately from
  images) → check the in-memory cache → render on a miss → insert →
  return. Cache keys fold in `RevisionId` plus every profile field that
  affects pixels, so a reprocessed file or a changed profile can never
  return a stale image. The limits are keyed on
  `RenderProfile::limits_key_fragment` instead, the fields that move them
  (source transform and its strength, display transform, window, symmetry,
  skipped rows), so profiles differing only in colour, contrast, black
  level, resampling or no-data colour share one estimate (#183), in an LRU
  of 32 per radargram.
- **Overviews are also kept on disk** (#180), in
  `cache/overviews/<revision>/` of the project (`server/overview_cache.rs`),
  between the memory cache and a render. A hit reads one small file and
  touches neither the NetCDF nor the amplitude limits, so a restart no
  longer means a full read of every radargram the index shows. The file
  name hashes the render variant, the size, and the source file's length
  and mtime: `RevisionId` deliberately ignores the filesystem (#117), which
  is right for a memory cache and wrong for one that outlives the process
  and could otherwise serve a file rewritten in place its old image.
  Writes are temp-plus-rename; a failed write is reported once and the
  render is still served. Revision directories the catalog no longer has
  are removed at every discovery, and so are files whose name does not
  start with the `profile_tag` (a hash of the profile's cache fragment) of
  a profile the project still has: an edited or deleted project
  profile's overviews go then (#183). A bare directory without a project has
  nowhere to keep them and stays memory-only. Chunks are not persisted.
- **One image cache per server** (#288). Every `RenderService` built from
  one `RenderServiceConfig` shares its `RenderCache`, so
  `--cache-memory-mb` bounds the whole process, across every radargram
  and every project of a site, and eviction works across radargrams. Its
  lock is held only for a lookup or an insert, never during a render.
  Each service also folds a process-unique *scope* into its keys: a
  revision id is only a fingerprint of what a file says about itself, and
  two projects on one site must not be able to reach each other's images
  through a matching id and processing time. A replaced service gets a
  new scope, so its predecessor's images age out rather than being served.
- **Annotated figures** (`render/figure/`, #142) are an excerpt with axes,
  as SVG or PNG, described by one JSON `FigureSpec`. `ridal render
  --figure` and `ridal.render(figure=...)` call `render_figure`, and the
  HTTP API and the GUI are to call the same function, so a spec renders
  the same figure from any of them.
  - The raster is `Renderer::render_window_rgba`: the overview's
    colour-then-average accumulation (`accumulate_colours`, shared with
    overviews, whose bytes it leaves unchanged) over any fractional window,
    at the plot's pixel size, with no-data transparent. Drawn larger than
    its sample count, a sample is repeated, never interpolated. Contrast is
    the whole radargram's (`oneshot::resolve_limits`), as in the viewer.
  - The plot's aspect is the viewer's: `traces * x_scale` wide for `rows`
    tall. The extent is in the viewer's raster coordinates; a topographic
    spec can give elevation instead, because its rows move when the
    elevation window is edited, and a spec that names a `revision_id` is
    refused by another revision.
  - Ticks are `anchor + k * spacing` at their coordinate's true raster
    position (`figure/axis.rs`), never resampled to an even spacing:
    distance is uneven in trace number, and resampling would change the
    samples shown. A coordinate value for index `i` sits at position `i`,
    the viewer's convention for picks.
  - SVG is the composition format (presentation attributes only, which
    Office reads). PNG is resvg drawing the same SVG's lines and text over
    the raster, composited directly rather than round-tripped through a
    data URI, which also keeps resvg's image decoders out of the build.
    Text is the bundled DejaVu Sans only, with no system fonts, so a PNG
    is identical on every machine; `skrifa` measures labels for layout.
  - Picks and derived layers (`figure/overlays.rs`) are gathered from a
    project into plain `Overlays` by `gather`, which takes a `LayerAccess`
    built by the caller, so the permission rules stay with their owner (the
    command line passes `everything()`). Picks are carried as the viewer's
    `.../carried` route carries them (`interp::carry::carried_for_drawing`,
    with `with_kept_axes` and `drawn_on_facts` moved there from the server);
    picks that cannot be carried (naming no revision, or one that shares no
    axis with this one) are drawn as stored, the way the contributor overlay
    and derived evaluation already use them. Derived items are
    evaluated per trace, once per audience over exactly the picks it permits.
    Overlays are clipped to the plot in geometry rather than with an SVG
    `clipPath`, and fills split where their bounds cross, as `fillRings` does.
  - Over HTTP (`server/figure_routes.rs`), `POST …/figure` takes the spec
    as its body. The profile is looked up by name only, never as a file.
    `RenderService::render_figure` draws through the service's open reader
    with its cached limits, so a figure has the viewer's contrast exactly and
    the server's SVG is byte-identical to `ridal render --figure` of the same
    file. Overlays are gathered under the render permit but outside the
    service's lock. The `LayerAccess` comes from `derived_routes`
    (`may_see_others_picks`, `readable_for`), the rules the contributor
    overlay and derived routes already apply; a spec naming another user's
    picks the caller may not see is a 403, not a figure without them.
  - The viewer's **Figure…** dialog (`assets/figure.js`) builds a spec and
    asks that route for both the preview and the download. The preview is
    the same spec at the preview's width with the dpi scaled by the same
    factor, so it is the download in proportion. Its extent is kept in raster
    trace/row and sent as elevation in the topographic view. Settings persist
    in localStorage per project, the extent in sessionStorage per radargram.

### Project render profiles (#183)

A project can keep render profiles of its own beside the built-ins, in
`ridal_data/render/profiles/<name>.json` (`project::render_profiles`), made
and changed by operators through `/api/v1/render-profiles`.

- **Whole profiles, not overrides.** A project profile is a complete
  `RenderProfile`, usually started from a copy of a built-in. Inheriting
  from one would let a later release that tunes the built-in change the
  project's picture.
- **Edited in place, with no versions.** A render is made again from the
  profile whenever it is asked for, so an old version would reproduce
  nothing. Keys are content-derived, so an edit is never served a stale
  image.
- **Three namespaces that cannot collide.** A project profile may not take a
  built-in's name or start with `personal-`, which only personal profiles'
  names do. Lookup is built-ins first, so a project
  profile made before a release added a built-in of its name is shadowed,
  not mistaken for it, and a warning names it.
- **`server::render_profile_routes::ProfileSet`** is the one answer to
  "which profiles are there": every lookup (`routes::lookup_profile`), every
  dropdown, the settings validation and the overview harvest go through it.
  `AppState` keeps the project's profiles in memory, because every chunk
  looks its profile up, and reloads them after each write under the same
  lock as the write, and at every rediscovery so a hand edit is picked up.
  A file that does not parse or validate is skipped with a warning.
- **Hiding, not deleting, built-ins.** `[render] hidden_profiles` leaves a
  built-in out of the lists while it still resolves by name, so links and
  stored preferences keep working. The effective default can be neither
  hidden nor (for a project profile) deleted.
- **A name that stops resolving falls back.** `routes::resolve_profile`
  skips a name nothing answers to at every layer of the cascade, as
  `resolve_x_scale` skips a retired scale, so a deleted profile in a link or
  a preference opens the page on the next choice rather than a 400. A tile
  URL names its profile in its path and still gets a 400.
- **`RenderProfile::validate`** is shared by the TOML loader and the HTTP
  store and refuses what cannot be meant (NaN or inverted limits, a
  contrast of 0 or over 10, a colormap without stops or with more than 32,
  a siglog field without its transform). It does not judge combinations
  that are merely unwise, such as a colormap with `LanczosRectified`.
- **Personal profiles** (`render/personal/<user>/<name>.json`, a
  `PersonalProfile`) are one person's, in one project. A name is looked up
  among the caller's own, so two people can each have `personal-faint`.
  `AppState::render_profiles_for(caller)` adds them to the set for pages
  and lists; a tile reads its one profile with
  `render_profile_routes::lookup_personal`, a single small file, rather than
  listing them all.
  - **They never fill the disk.** Overviews are kept on disk, and only shared
    profiles, whose number the project controls, may make them: the overview
    route draws a personal profile's `thumbnail_profile` (a built-in or
    project profile, else the project's default) instead, and
    `RenderService::overview_keys` keeps a personal profile's overview (an
    image download) in memory only. Their tiles go through the in-memory
    cache like any other, which its byte bound already limits; the cost of
    many people's profiles is fewer shared cache hits, not more storage.
  - **`[render] personal_profiles = false`** keeps them but stops them
    being offered, drawn or added to (a 409); listing and deleting your own
    still work. It is the bound on how many different tile sets one class can
    have the server render.
  - At most `MAX_PERSONAL_PROFILES` (20) per person per project. They go
    with the account, as preferences do (`Site::remove_account`).
  - Making one the project's is a `PUT` of it under a shared name; there is
    no separate "share" route, since that is all one would do.
- **`nodata_color`** paints empty footprints in tiles and overviews.
  A grey profile with one renders RGB through an identity grey LUT
  (`RenderProfile::rgb_lut`), so its data pixels match the one-channel
  path; figures keep no-data transparent.
- **The editor previews, it does not tile.** Tuning a profile through the
  viewer's tiles would render and cache a full tile set at every zoom level
  for each intermediate setting. `profile_preview_routes` instead draws one
  image of the viewer's extent through `RenderService::render_figure` with
  axes off, from an unsaved profile in the body, and caches nothing (the
  limits estimate is shared through `limits_key_fragment`, so a colour change
  samples nothing). It is bounded by size (2000 x 1500, a tall extent getting
  a narrower image), by the figure permits, and by one preview in flight per
  person: `Previews` keeps a `CancelHandle` per user, and claiming the slot
  fires the previous preview's interrupt. Only saving makes the viewer draw
  tiles with the profile, once; the chunk URLs then carry a `v=` per saved
  name, as `fp=` does for an elevation edit, so the page does not reuse the
  images it already holds for that name.
- **The editor leaves out resampling and the tile format.** A preview
  averages colours, as a figure does, so resampling (which only acts on
  zoomed-out tiles) could never be judged in it; the editor sets it from
  the transform as the built-ins pair them, keeping the starting profile's
  while its transform is unchanged. The format is kept as it was. Both stay
  settable through a profile file or the API.
- **One save control in the editor.** A name and a place (mine or the
  project's) cover saving in place (`If-Match` on the version loaded),
  saving a copy (`If-None-Match: *`, asking before replacing), duplicating a
  built-in and sharing one's own with the project.

## Concurrency and resource bounds

- Rendering runs on `spawn_blocking` threads, not tokio's async workers,
  under a semaphore permit sized by `--n-workers`. The permit is
  acquired *before* spawning, so a client that disconnects while queued
  never starts a render at all — one already in flight cannot be
  cancelled, since `spawn_blocking` tasks aren't cancellable, but it
  completes into the cache rather than being wasted work.
- Permit acquisition times out (30 s) into a `503` with a `Retry-After`
  header rather than queueing without limit.
- **Overview builds have their own, smaller bound** (#301):
  `max(1, n_workers / 4)` permits, shared site-wide through
  `RenderServiceConfig::overview_builds`. A build reads the whole
  radargram, where a chunk reads one storage chunk, so under the render
  permits alone a cold card grid could put every worker on a full-file
  read and leave none for the viewer. The overview route asks the memory
  and disk caches first (`RenderService::cached_overview`) and takes a
  build permit only on a miss, so a warm catalog never queues behind a
  build. The build wait is 120 s rather than 30, because index
  thumbnails are plain `<img>` elements that do not retry a 503.
- **Files are opened on demand** (#306). A `RenderService` built by
  `open_lazily` opens its NetCDF on first use; `ReaderPool`
  (`RenderServiceConfig::open_readers`, `max(16, 2 × n_workers)`) records
  each use after the service's lock is released and closes the least
  recently used readers beyond the cap, with `try_lock` only, so a busy
  service is skipped rather than waited for and the pool cannot deadlock
  against a render. Every route that locks a service goes through
  `with_locked_service`, which is what keeps the count honest. Closing
  keeps amplitude limits, topographic geometry and cached images; a
  closed service costs one reopen.
- **What actually held the memory** (#306), measured with 120 radargrams
  requested at once on a 32-core machine. `main` peaked at 2.6 GB and
  stayed there; with the changes below it peaks at ~0.33 GB and settles
  at ~70 MB. Three things, none of them the image cache:
  - *netcdf-c's chunk cache*, 64 MiB per variable by default, filled by an
    overview build or a limits sample and only freed when the file closes.
    Every always-open radargram kept its share. `source::limit_chunk_cache`
    lowers the default to 16 MiB (4 MiB made a cold pass 40% slower: the
    limits sample re-reads a chunk column per run of traces), and
    `get_or_render_overview` closes the file straight after a build, which
    left nothing useful in the cache. Since #577 a file in Ridal's layout
    reads `data` around this cache, through `source::raw_chunks`, which
    keeps its own cache of decoded chunks at the same 16 MiB.
  - *glibc's per-thread arenas.* Renders run on tokio's blocking pool, and
    glibc gives each of its threads an arena it rarely returns memory from;
    a burst of builds ratcheted the process up by ~1 GB of freed memory.
    `launch::limit_malloc_arenas` caps arenas at four (unless
    `MALLOC_ARENA_MAX` is set), for a cold pass ~10% slower.
  - *Free lists.* After a build, `release_freed_memory` runs HDF5's
    `H5garbage_collect` and glibc's `malloc_trim`, which return what HDF5's
    free lists and the arenas hold. Before the arena cap, `malloc_trim`
    took a burst's leftover from 1.9 to 1.0 GB and `H5garbage_collect`
    from there to 0.8 GB; neither is enough without the cap.
- Each radargram's `RenderService` sits behind a `Mutex` held for the
  whole read-and-render, so two chunks of the *same* radargram never
  render concurrently. It was not split while every read went through
  the NetCDF lock anyway. Reads no longer do (#577), but splitting it was
  estimated there as still not worth it for speed: a cold radargram
  waits on its amplitude sample, which every chunk needs, and a chunk
  renders in about 3 ms. What a split would change is #473's case, a
  long render holding up that radargram's viewer. That same `Mutex` plus the cache re-check
  on entry is also what makes concurrent requests for one chunk
  generate it only once — a queued request finds the result already
  cached rather than re-rendering, which is pinned by a test rather
  than implemented as separate single-flight machinery.
- **Processing never runs in the server's process** (#382). A job is a
  `JobSpec` (`src/job.rs`) written to a file and run as `ridal process-job
  <spec>`, a hidden subcommand that reports each step as a line of JSON on
  stdout and writes the `.nc` to a temporary sibling, renamed into place
  only when complete. A crash, an out-of-memory kill or a timeout takes the
  child and nothing else, the child's memory goes back to the system when
  it exits (the glibc-arena trap above does not apply), and it does not
  share the server's NetCDF lock with every render. `server::processing`
  is the site-wide queue in front of it, on `SiteState::processing`:
  `--processing-jobs` children at once, a `--processing-memory-mb` budget
  that admits jobs by an estimate (one larger than the whole budget is
  refused at once rather than queued forever), `--processing-threads` as
  each child's `RAYON_NUM_THREADS`, a `--processing-timeout` after which
  the child is killed, `--max-queued-per-user`, and
  `--max-queued-per-project`, which a project's `[processing]
  max_queued_jobs` can only lower (each `JobRequest` carries its project's
  key and own limit; the smaller applies, never below one). Drafts go
  before batch items, and one key (the revision a job would produce) is one job.
  There is no scheduler loop: `dispatch` starts what fits whenever a job is
  submitted or finishes. After a kill, the child's pipes are waited for for
  two seconds only, so a grandchild still holding them cannot keep a slot.
- **netcdf-c/HDF5 is not thread-safe.** A global lock serialises every
  netcdf call. It used to be the ceiling on how fast the server read:
  busy 93-98 % of the time on a cold catalog or with several users
  (#577). `source::raw_chunks` takes it out of reading `data` for files
  in Ridal's layout (2-D chunked little-endian `f32`, shuffle then
  deflate): at open, under the lock, HDF5 gives the address of every
  chunk (`H5Dget_chunk_info_by_coord`), and a read after that is a
  `pread`, an inflate and an unshuffle with no lock, so renders of
  different radargrams decode in parallel. Opening a file, the 1-D axes,
  any other layout and any window over a chunk never written still go
  through netcdf and the lock. With reads lock-free, the amplitude
  sample reads its runs in parallel (`SourceReader::sample_trace_runs`),
  which is most of a cold radargram's first image. The overview build
  permits stay at a quarter of `--n-workers`: at all of them the cold
  catalog was 2x faster again, but at two to three times the peak memory
  (#301). Tests that open NetCDF files are
  `#[serial_test::serial(netcdf)]`. A `Netcdf(-101)` is not a known flake:
  the one that was, a child process inheriting HDF5's `flock` on an open
  file, is fixed by starting every tool through `tools::spawn_tool` (#324),
  so one now means something new is wrong. On Windows the same leak shows
  as a rename refused with os error 32: a tool inherits HDF5's handle (the
  C runtime's `_wopen` makes it inheritable) and keeps the file open, so
  `spawn_tool` makes every C runtime descriptor above stderr
  non-inheritable before it spawns (#534).

## Server logging (#282, #391)

`server::telemetry` installs the `tracing` subscriber both server commands
start with, and everything goes to stderr for whoever runs the server:
events the code raises, an access log (target `ridal::access`) and a
heartbeat every `--heartbeat-seconds`.

- **The access log names nobody.** One line per request: method, route
  template (`/api/v1/datasets/{radargram_id}`, never the path), status and
  time. No user, and no flag to add one; that waits until someone asks for
  it. The template keeps ids out as well, and keeps the line shape fixed.
- **Processing job lines do name the owner.** Started, finished, failed and
  cancelled each carry `job`, `project`, `owner` and `radargram`. Jobs are
  rare and deliberate, and who ran one is what answers "why did this job
  fail". The two rules are kept apart on purpose: the access log is every
  request, the job log is a handful of deliberate acts.
- The heartbeat's numbers (`Heartbeat::peek`, without resetting the
  counters `take` reports) are also served to server administrators at
  `GET /api/v1/site/status` and shown in site settings with the queue.

## What was measured, and what it settled

`scripts/bench_server.py` benchmarks the server over real HTTP against a
real catalog — cold vs. warm separately, since they differ by orders of
magnitude. On a release build, the largest radargram in the test
catalog (12187×3678):

- Chunks (the viewer's actual unit of work) cost **2–6 ms cold, 0.2 ms
  warm.** Pan and zoom are already far faster than perceptible.
- The one expensive request is a **cold overview at ~1.8 s** — this is
  index first-paint cost, not a viewer responsiveness problem.
- The warm/cold ratio is **~9000×**, which is why persisting renders
  across restarts matters more than any further rendering optimisation.
  Overviews are now kept on disk (`server::overview_cache`, #180); chunks
  are not, being cheap and far too many.

Measured again when the viewer cap was removed, on the same file: a
cold overview costs 13.9 s, the full 720-chunk grid 37.7 s, and the
360 chunks an opening viewport actually requests 24.0 s (debug build,
ratios only). Per-chunk marginal cost is ~38 ms against a ~10 s fixed
cost for opening and estimating amplitude limits, so viewport culling
saves 36% here — and proportionally far more the longer the radargram,
which is what makes an uncapped raster affordable.

**This settles that multiresolution server-side `(z, x, y)` tiling is
not currently justified and should not be started speculatively.** The
viewer's horizontal-scale control is a pure client-side transform for
exactly this reason — it re-lays existing overlays rather than asking
the server for a different render, which is cheap and, per the above,
sufficient. If real usage ever shows otherwise, tiling would replace
that control rather than extend it, and should be justified by new
measurements, not assumed from first principles.

## Frontend

No build step: Leaflet is vendored (not loaded from a CDN, so the
viewer works offline — a realistic deployment for field use) via
`scripts/vendor_leaflet.sh`, and all first-party CSS/JS is embedded the
same way as the templates. **First-party assets must not live under
`assets/vendor/`** — the vendor script does `rm -rf` on that directory,
so anything placed there is silently deleted on the next Leaflet
refresh.

**The GUI is moving to one set of components, a page at a time.** They are in
`assets/ui.css`, every one is shown on `assets/components.html` (served at
`/static/components.html`), and `docs/project/gui-design.md` has the rules for
using them. `app.css` is the old stylesheet and shrinks as pages move: a new
part goes in `ui.css`, not there. All of `ui.css`'s classes start with `ui-`,
so it does nothing to a page that has not moved, and `ui_tests.rs` keeps it
that way.

A page that shows one of several sections at a time (project settings, site
settings, Processing) uses `RIDAL.pages`: each is a `section[data-page]`, the
address names the one shown, and the id of anything inside a section finds
it, so `/processing#batch-…` and `/settings#tokens-section` both work.

Page-specific JavaScript lives in `assets/index.js` / `assets/viewer.js`
(shared helpers in `assets/app.js`), not inline in the templates. The site
pages have their own: `assets/site.js` for the landing and site settings
(projects, accounts, memberships, history) and `assets/settings.js` for a
project's settings (preferences, defaults, basemaps, overlays, members,
access, history). Fetch calls go through `RIDAL.fetchJson`, which surfaces the
server's structured error envelope (`{"error": {"code", "message"}}`) instead
of a bare `.then(r => r.json())` silently proceeding with a malformed object
on failure.

**Indices are pixel centres (#509)**, as gprinterp's SPEC defines: a stored
`(trace, sample)` of `(j, s)` is the centre of the pixel showing trace `j` and
sample `s`, while raster and figure positions measure pixel edges (the pixel
of trace `j` spans `[j, j + 1)`). In the viewer the half pixel is added and
taken off in one place, `indexToRaster`/`rasterToIndex` in `viewer.js`, behind
`RIDAL_TO_LATLNG`/`RIDAL_TO_INDEX`, which `picker.js` and `panel.js` call
rather than keeping copies. In figures it is `axis::PIXEL_CENTRE`, applied by
`AxisValues` and `Placement::to_px`. Level 2 and the derived layers already
read an index as a sample, so they need no offset.

**The trace view (#181)** is a canvas beside the radargram, toggled by
`#trace-toggle` and fed by `GET /api/v1/datasets/{id}/traces/{trace}`,
which returns the raw `data[:, trace]` column (no render profile — the
processed amplitudes already carry their gain). Rendering was treated as
expensive, so the panel is click-driven: a click on the radargram selects
the trace under it, and the panel does not follow the cursor. Its vertical
axis is the radargram's *visible* sample window, converted per row through
`shiftAt` at the selected trace, so it stays aligned in the topographically
corrected view rather than being disabled there. A black vertical line is
drawn on the radargram at the selected trace (in its own
`radargram-trace` pane) so it is obvious where the panel is reading from;
it is removed when the panel closes and re-projected through
`RIDAL_REDRAW_TRACE` after a topographic or horizontal-scale change. Two
behaviours keep the panel feeling attached to the map: a zoom animates its
sample window over the same 250 ms as Leaflet's own CSS zoom (from the
`zoomanim` event's target centre/zoom, since `getBounds()` is still the old
view until `zoomend`), and dragging the canvas pans the radargram
vertically so the two scroll together.

**The viewer's two drag handles (#199).** `#map` and `#trace-view` share
`.radar-region`; `#trace-resizer` sizes them against each other, and
`#split-resizer` sizes the whole region against `#overview-map`. Both
`.layout` and `.radar-region` are `flex-wrap: nowrap` on a wide screen and
stack only through the narrow-screen media query, so a handle can never be
hidden by the state its own drag created — the feedback loop that made #199
unrecoverable, including after a browser zoom out. `.radar-region` carries
a CSS `min-width` (the radargram alone, or radargram + trace handle + trace
panel + gutters when the trace is open) that `#split-resizer`'s clamp reads
back, so shrinking the region can only take the trace to its minimum and
never push it onto a row of its own. Each clamp reserves the panes' minimums
plus the 1px borders that `box-sizing: content-box` keeps outside the
flex-basis, and both flex gaps; a double-click resets that handle's split.
Both handles set `touch-action: none` (and a widened `::before` hit area),
without which a touchscreen claims the drag for scrolling and the pointer
events never arrive. `#trace-resizer` keeps its 8px in flow when hidden
(`visibility`, not `display`) so hiding it cannot change whether the trace
panel wraps below the radargram.

**Operator-only affordances (#173, #175, #192).** The settings page shows a
project's current size and its upload cap to `operator` and above; only an
`admin` may change the cap, and `PUT /api/v1/project/settings` enforces that
separately from the operator gate that lets the request in. Uploads report
progress through `RIDAL.postFile`, an XHR wrapper, because `fetch` cannot
observe request-body progress. An unlisted radargram is drawn muted and
dashed for an operator on the index group maps and the viewer overview, and
does not define the map bounds; `listable` still removes it entirely for
everyone below `operator`, so the flag never reaches a picker.

## Known constraints and gaps

Durable, load-bearing decisions rather than oversights:

- **Ridal never terminates TLS, and the guardrails are keyed on the
  bind address because of it.** Behind a TLS-terminating proxy the
  server sees plain HTTP on loopback, which is correct and safe, so
  "is this connection TLS?" always answers no and is useless as a
  check. A loopback bind is therefore trusted; a public one refuses
  password logins without `--allow-insecure-login`, and a site with no
  accounts is served only `--read-only`, wherever it binds. The reverse
  proxy is the supported way to serve this remotely (#131).
- **Sessions are a signed cookie, with no server-side table.**
  `blake3::keyed_hash` over `user|version|expiry`, verified by
  constant-time `blake3::Hash` comparison against a 32-byte key.
  The credential version in the cookie is what makes a stateless
  session revocable: changing a password or the server-administrator flag
  bumps it, and the outstanding cookie stops verifying; a membership is read
  on every request, so a change to a role or download scope applies to the
  next one. A site keeps the key in its root `session.key` and signs
  everyone with it. `ridal gui` has no accounts and so no key, which keeps
  any secret out of a survey directory that is zipped and shared (#187). A
  site's accounts live in the root `accounts.json`; a project's
  `users.json` holds only memberships, so the project directory stays
  portable — `ridal gui` over a project taken out of a site ignores the
  memberships and leaves them as they are.
- **Bulk teaching accounts have two deliberately different paths.** Invite
  batches create one single-use link per account, so each student chooses a
  password without the administrator knowing it. A second batch mode can create
  random passwords for small workshops, but it requires an explicit per-request
  acknowledgement, warns more strongly for picker and operator accounts, and
  refuses administrator accounts. Generated passwords are returned once and
  only their Argon2id hashes are stored; the browser's print/CSV result is the
  administrator's responsibility to protect (#202). On a site both modes exist
  twice: site-wide (`/api/v1/accounts/bulk/…`, a server administrator) and
  scoped to one project (`/api/v1/projects/{key}/members/bulk/…`, a project
  administrator), the latter able to grant only the project in its path.
- **A project's state is one directory, and `ridal.toml` is not in
  it.** Everything Ridal owns lives under `ridal_data/`; the marker
  stays at the project root so the project root remains the directory
  the user points Ridal at, and every relative path in the marker
  resolves against the directory holding it. This is what lets a
  project be initialized in a survey directory that is already full of
  the user's files without colliding with them, and what makes "back
  this up" and "delete this project" single operations. The layout is
  recorded as `format_version` in the marker rather than inferred from
  which files exist, so a future move is detectable: an older Ridal
  refuses a newer project instead of writing into the wrong places
  (#187).
- **Amplitude limits are global per revision+profile**, which is what
  keeps chunks seamless — a radargram with strongly varying gain
  down-profile cannot be locally renormalised without breaking that
  guarantee. Per-region normalisation and seamlessness are mutually
  exclusive under the current design.
- **Edge chunks are returned at their true size, not padded** to
  256×256 — padding was tried and left a visible border of dead pixels.
  A client consuming the chunk API must compute the valid extent itself;
  it isn't currently advertised in a response header or manifest
  endpoint.
- **`RenderServiceConfig::source_cache_mb` is not wired to anything.**
  It's reserved for a deferred HDF5-chunk-aligned source-read cache and
  is not even exposed as a CLI flag today — always its default value.

Not yet implemented: **user-defined render profiles**, named, validated
and persisted server-side beside the built-in ones (`RenderProfile::by_name`)
rather than accepted as free-form per-request parameters. The latter is
explicitly rejected, since `?min=…&max=…&contrast=…` on every chunk request
would make each one a distinct, uncacheable render variant and let a client
trivially thrash the cache.

## Topographic correction

`DatasetView::Topographic` (#168) is a render-time-only vertical shear of
the `data` array, applied by `render::topo::TopoSource` — a decorator
over `AmplitudeSource`, exactly like every other stage of the [render
pipeline](#render-pipeline): it reports a taller, sheared shape and
assembles each output row from the appropriately shifted source row(s),
so chunks, overview banding, `ridal render`, the GUI image download and
even the amplitude-limits sampler (which deliberately does *not* read
through it — see below) all work unchanged. Nothing is precomputed or
stored, and no interpretation is ever saved in the corrected coordinate
space — distinct from `correct_topography`'s `data_topocorr`,
which writes a NetCDF product on a slightly different (`height /
max_depth`) vertical scale, by design (see `topo.rs`'s module docs).

- **Geometry** (`TopoGeometry`, resolved by `topo::resolve_topo_geometry`
  from the `elevation`/`depth` axes) is the one place the numbers are
  computed: `dz` (median positive diff of `depth`), `E_top` (max
  effective elevation) and a per-trace `shift`, memoized per
  `RenderService` and re-resolved only when the requested elevation range
  changes. `routes.rs` resolves it (via `RenderService::topo_raster_height`)
  *before* building a chunk/overview's geometry — a corrected-view chunk
  below the source's own row count is perfectly valid in the taller
  raster, and routes built from the source shape the way every other view
  is would 404 it forever.
- **Amplitude limits are always sampled from the standard source**,
  regardless of which view was requested: the distribution a shear
  relocates is unchanged by relocating it, so resampling through
  `TopoSource` would read its NaN wedges into the percentile estimate and
  shift contrast every time the checkbox is toggled.
- **Erroneous elevations** (GPS spikes) never silently inflate the
  raster, and the two directions are guarded differently, because they
  are different problems. `elevation_max` caps a trace's *surface*: a
  surface above it is clamped down, so an upward spike is flattened to
  the cap rather than lifting the whole raster's top to meet it.
  `elevation_min` is the *floor of the rendered raster*: nothing below it
  is drawn, which bounds the view from beneath without moving any trace
  off its true position. Both live in `overrides.json` and are edited
  from the catalog's properties dialog — a property of the survey, not of
  whoever is viewing it. A *missing* elevation is the one case that is
  interpolated from neighbours (a trace with no elevation has no vertical
  position at all, so "leave it alone" is not available), and is counted
  in the diagnostics. A spread that looks like spikes (full span far
  exceeding the 1-99th percentile span) is flagged in the geometry
  response and surfaced as a viewer warning, never auto-corrected.
- **Unavailability says what can fix it.** `TopoUnavailableCause`
  separates a file that cannot support the view (no `elevation`, no
  `depth` — permanent, reported quietly as a disabled checkbox
  explaining itself on hover) from a configured window that excludes its
  own data (`topo_window_invalid` — somebody's edit, fixable, and given a
  visible warning naming the reason). One code for both is what made a
  bad window look like an unsupported file.
- **The sub-sample shift is a windowed-sinc fractional delay**, not a
  two-tap linear blend. Linear interpolation is a low-pass filter whose
  strength depends on the fractional shift, scaling amplitude by
  `sqrt((1-f)^2 + f^2)` — 1.00 at `f = 0`, 0.71 at `f = 0.5` — and since
  `f` sweeps `[0, 1)` as the surface rises and falls, that 29% swing
  lands across traces as vertical banding and its average as an overall
  darkening. Measured at a 30% peak-to-peak contrast swing on a real
  profile before the fix, 6-10% after. See
  `topo::SHIFT_KERNEL_HALF_WIDTH`.
- **The catalog's own index overviews stay `Standard`** — only the
  viewer offers the corrected view, and its checkbox is disabled with the
  unavailability reason as its `title` when a radargram lacks usable
  axes, both from an on-load availability check and from
  `ridal render --topo` failing the same way on the command line.

## Derived layers and reducers (#205–#210)

A **derived item** is a named Rhai expression over the project's picked
layers, e.g. `median(bed)` or `std(concatenate(bed, bed_no_temperate))`.
Whether it is a **layer** or an **attribute** is inferred, never declared: an
expression that yields a position is a derived layer (a line, available as
depth, TWTT and sample number); anything else is a derived attribute (a
per-position number exported in its own unit). The evaluator lives in
`interp::derive` (pure, no I/O) and the document model in `project::derived`
(`ridal_data/derived/derived.json`).

There are exactly two kinds, matching the two words the UI uses. An earlier
`length`/`scalar` split was never acted on by any branch — the only decisions
are "is it a layer" — and the stored `unit` already distinguishes a thickness
from a count, so the extra terms only reached the UI and confused it. The
`percentile(a, p)` built-in is the order statistic at `floor(p/100 * (n-1))`;
it deliberately does not interpolate, so it always returns a value a
contributor actually picked (see the Mannerfelt consensus).

### Reducers turn multi-valued geometry into one line per user

A reflector is supposed to be a function of trace, but a layer may be drawn
in several pieces, or a fold may have two limbs. `Layer::reducer` decides
how several picked values for one user at one position collapse to one:
`shallowest` (the project default), `deepest`, `median`, `mean`. The default
is shallowest because stray picks on multiples and ringing lie *below* the
true reflector, so the minimum depth is the defensible choice — for a folded
reflector it keeps only the upper limb. Reducers apply **at evaluation
time**; stored picks are never rewritten, so changing one is
non-destructive and reversible.

### Exclusivity groups

`LayerSet::groups` declares sets of layers that cannot all hold a value for
one user at one position. Two layers conflict iff they share a group, and
membership is deliberately not transitive. When one user holds values for
two conflicting layers at a position, *every* layer involved becomes NaN for
that user there, so group evaluation order cannot matter. A group naming an
undefined layer is reported, never dropped.

That NaN rule is the fallback for picks that already conflict. New ones are
stopped earlier: `interp::checks` refuses a save in which two lines on
conflicting layers share more than one trace of span (`ExclusiveOverlap`),
with the same tolerance as two lines on one layer, and `picker.js` marks and
refuses the same thing while drawing. Unlike the same-layer rule it ignores
`allow_overhangs` and `warn_on_duplicates`: those say how many values one
layer may have, not which layer may be present.

### Units

Every layer value is converted into the expression's unit (`meters`,
`nanoseconds`, or `samples`, positive **down**) before the expression runs,
and a position result is converted back to the other two. Sample numbers may
be fractional. An attribute result is exported in its own unit and never
converted.

A fourth unit, `dimensionless`, exists for counts, ratios and flags. A
*layer* may not be declared dimensionless — a layer is a depth, and a depth
has a unit — which `Unit::allows` enforces at evaluation time, where the
inferred kind is known. (`validate` cannot: it has no layer vocabulary, so it
cannot know an expression's kind.)

### Two engines, one function table

Kind inference and evaluation are **two Rhai engines over parallel type
tables**: evaluation binds a layer as a `UserArray` and a reference to another
derived item as a plain `f64`; inference binds both as a `Kinded`, which
carries the kind and whether the value is still per-user.

That split is what makes `median(bed)` inferable without any picks, and it is
also the standing hazard: **a function registered on one engine and not the
other makes them disagree about what is a valid expression**, and the
disagreement is silent in the worst direction. Inference runs when an item is
*saved*; evaluation when it is *read*. An expression that infers but cannot
evaluate saves cleanly, reports its kind in the editor, and then fails on
every read afterwards.

So every element-wise helper has a scalar twin (`clamp`, `shallowest`,
`deepest`, `where`), the mixed array/scalar forms exist on both engines with
the number on either side, and inference refuses an array-valued result
exactly as evaluation does — `bed - temperate_ice` is a length *per
contributor*, not an item; `median(bed) - median(temperate_ice)` is. Rhai's
standard library already supplies scalar `min`, `max`, `abs` and `is_nan`, so
those need only a `Kinded` mirror, and that mirror refuses a layer wherever
evaluation has no layer form (all but `abs`). A comparison in inference
mirrors evaluation too: a `Kinded` mask when a layer is involved, a `bool`
otherwise, so `if bed > 50` fails on save rather than on every read.

**There is one number type.** `build_engine` rewrites every integer literal
into a float token before parsing (`on_parse_token`, behind Rhai's
`internals` feature), so `50` is `50.0` everywhere (#270). Before that, every
function here was registered for `f64` only and a whole number matched none
of them — and a comparison with no matching operator is a constant `false`
in Rhai, so `where(bed > 50, ..)` silently took the `else` branch for every
contributor. Registering `i64` twins instead would have doubled both tables
and still left `1 / 2` as integer division. For the same reason a
comparison between a layer (or a `Kinded`) and anything that is not a
number is registered to *fail*, rather than left to Rhai's fallback.

Errors are rewritten by `describe_error` into the reference's terms (a
layer, a number); no message names `Kinded`, `UserArray` or `f64`.

**A derived layer may lie outside the radargram, and is extrapolated, not
clamped or dropped.** `median(bed) + 5.0` for a known time-zero error, or
`10.0 - median(bed)`, is a real position past the first or last sample.
`axis_at`/`axis_invert` used to clamp to the edge, which drew and exported it
as a line along the top or bottom; NaN would have lost it instead. They now
continue the axis from its outermost non-flat segment (`edge_slope`). That
is exact for samples and nanoseconds, exact for depth above time zero
(`t·v/2`), and close to exact below the antenna separation. The GUI has its
own copy in `panel.js` (`invertAxis`), which must do the same. Picks are not
affected: `reduce_picks` drops a pick outside the radargram before any
conversion.

`inference_and_evaluation_accept_the_same_expressions` enforces this over a
table of expressions. **Add a row whenever a function is registered** — the
test exists to catch the class, not the three instances that prompted it.

### Who sees a result computed from whose picks

Three rules, and they are the whole permission model for derived results:

1. **Anyone may see a result computed from their own picks.** It is a
   function of data they already have, so it needs nobody's permission. This
   is `Audience::OwnPicks`, the default.
2. **A cross-user result is an admin decision**, recorded as
   `Audience::Released` on the item. Releasing needs `Role::Admin`, not the
   `Role::Operator` that *authoring* an item needs, because releasing
   publishes other contributors' work in aggregate.
3. **An operator sees the cross-user result either way**, so a consensus can
   be defined and watched while picking is still open, without pickers seeing
   each other's work — which is the bias the study design exists to avoid.

`audience` is deliberately separate from `scope`: `scope` decides who can see
that an item *exists*, `audience` decides *whose data feeds it*. A download
that mixes audiences evaluates once per audience and serves each item only
from its own evaluation, because serving both from one wider evaluation and
filtering afterwards is how a consensus leaks into an unreleased item.

`DownloadScope::Results` sits **below** `Picks` in the scope ladder, and is
the one rung where "more" inverts: an aggregate over many contributors
discloses less than any single contributor's raw picks. It is what expresses
"you may have the consensus but not the individual interpretations", and
without it that setting is unreachable — the lowest scope permitting a result
also permitted every pick behind it.

**Which velocity model the expressions assume:** the depth axis of a
processed radargram, i.e. the single `medium_velocity` the file was processed
with. A derived expression in `meters` therefore inherits that velocity, and
changing it means reprocessing the radargram; the picks themselves are in
trace/sample space and are unaffected.

### Permissions

An expression is evaluated over the picks the caller may see: an operator
(or a project that never opted into authentication) gets the full consensus,
an ordinary picker only their own picks. Defining a project-wide item needs
the operator role; a private item belongs to one user and any signed-in user
may keep one. Results have their own download scope, separate from picks.

The **interpretation documents** follow the same visibility, not only the
routes that advertise a download (#212). `GET /interpretations/{user}` and
`.../carried` return the same document as `.../raw`, so all three take a
`Caller`: a caller may always read their own picks — a picker whose download
scope sits below `Picks` still has to open their own document to work — and
reading another contributor's requires `DownloadScope::Picks`. A route on
this resource added without a `Caller` extractor fails closed, and a
route-level test pins the below-`Picks` and anonymous cases.

A worked example — the layers, exclusivity group and seven expressions used
to reproduce the Mannerfelt et al. (2026) consensus — is in
`assets/examples/dronbreen-20250327-DAT_0066_A1_1/`.

## Interpolation

`src/spatial/` turns values along lines into a surface within polygons. It
knows nothing of radargrams, picks or people; `server/interpolation_routes.rs`
gathers those and is the only caller.

**Saved maps** (`project/maps.rs`, `server/map_routes.rs`) keep the result and
not only the settings, since the picks behind it change. The two GeoTIFFs are the
only copy of the numbers: `geotiff::read` reads back what `geotiff::write`
writes, and the page's picture is made from that. `map.json` is small and holds
all that a list needs, is written last and removed first, so a directory without
one is left from an interrupted save, and the next save clears it. Sizes are
measured from the files and never counted. `inputs` is a hash of the values and
outlines, not of the documents they come from, so that opening a map can say
whether they changed. Only its maker can be told, or anyone when the item is a
released consensus: others see other picks.

Sharing one follows the permission model of derived results: a map of everyone's
unreleased picks (`everyones`), or of someone else's, is shared only by an
administrator, or saving would be a way around `Audience::Released`.

**A grid cannot be made too fine by mistake** (`Resolution::finest`). Values at a
distance `apart` say nothing of detail finer than half of it. The limit is a
round step below half of *that*, so as not to stop somebody with a reason, and
coarser where there would be over 4 million cells. Those also bound the size of a
saved map (about 25 MiB before compression, under 10 MiB on a real glacier), each
person has an allowance, and the project's `max_bytes` counts maps too.

**Crossovers are levelled before kriging, not inside it.** Errors of radar lines
are correlated along the line, and the textbook answer is to put that
correlation in the kriging system. That was tried first: where two lines cross,
the surface came out below both, and up to 25 m too thin even when the lines
agreed, because the system explains part of the thickness itself as line error.
`level.rs` therefore estimates each line's error from the crossings alone, which
split the difference and let it fade out along the line, and the levelled lines
are kriged with a small independent error. The correlated error is used only for
the uncertainty.

**The kriging is global**, with every observation in one system per glacier.
A moving neighbourhood leaves steps where the neighbours change. The lines are
thinned to keep the system small.

**Edges.** A known value at the edge is a row of observations along the outline.
Whether an edge is a divide is tested by stepping 10 m out of and into the
polygon: a neighbour is outside and not inside, which tells it from another
year's outline of the same glacier in the same file. Polygons that share an edge
are interpolated together. A part with no values is left empty.

**The line error is a quantile, not a root mean square** (68.3 % of the absolute
crossover differences). On Drønbreen 2022 the median difference is 1.3 m and a
few crossings differ by up to 51 m; the root mean square made that 6.3 m, and the
temperate ice was then 15 m off the 2025 survey where it is now 9 m off.

**A domain cuts, and does nothing else** (`Within`). Outside it the values and
the edge are used as before, so the surface does not change when a part of it is
asked for. The alternative, clipping the outline, would have made the cut an edge
of the glacier where the thickness is 0.

**The recommended cell** (`Resolution`) holds the change from one cell to the
next against the line error. Nothing else depends on the cell: the edge is
sampled at a spacing of its own, so that choosing another only resamples. On
Drønbreen it says 10 m. Scored against the published thickness of 2024, cells of
5, 10 and 20 m are equally good (6.8 to 6.9 m) and 50 and 100 m are worse (7.3
and 8.4 m).

**The method is chosen by leaving out whole lines**, and levelling again without
them. Leaving out single points would score every method as nearly perfect,
since the next value along the line is a few metres away.

**Whose picks.** A stored item is evaluated for the caller under the item's own
audience, as everywhere else. A free expression is always of the caller's own
picks, or it would be a way round that. The scope is `results`.

**Outlines** (`project/outlines.rs`) are kept in `ridal_data/outlines/` as WGS84
polygons with their attributes, and not as the file that was sent.

## The layer panel, fills and the expression editor (#209)

The viewer's controls for all of this live in `assets/panel.js`, which fills
**Layers** in the left side of the viewer. Its order is draw order.

- **Own layers are on by default; derived items are off.** A new expression
  is likelier to be wrong than the layers it is built from, so `show` starts
  false. An item the caller may not see is absent from `GET /api/v1/derived`
  entirely — `scope` is applied server-side before the panel ever sees it.
- **One "show all contributors" toggle**, not a per-layer variant. It is
  offered only when the server says so (`can_see_others`), never inferred
  from a role string. Other contributors' lines are fetched through
  `GET /api/v1/datasets/{id}/contributors`, which applies the caller's own
  visibility; the ungated `.../interpretations/{user}` route (#212) is
  deliberately not used.
- **A project-wide item read as a personal number says so.** When an
  `OwnPicks` item is shown to someone who cannot see cross-user results, its
  label carries "(your picks)". Silently showing a personal evaluation under
  a name like "Consensus" is wrong in a way nobody can see, which is the
  failure this phase most needs to avoid.

### Range fills

A `fill_to` on a derived position draws a matplotlib `fill_between` band
toward another item. It is filled **per trace interval** and split wherever
the two bounds cross, so a fill can never render as a bowtie; it **breaks at
a NaN gap** on either side rather than bridging it; and it is drawn in its
own Leaflet pane **behind every line**, so it is visible with both bound
lines toggled off. It is drawn only when the caller can see both bounds — a
fill against an invisible bound would disclose that bound's position exactly
— and only in the radargram viewer, where a depth range has meaning.

### The expression editor

The editor previews a line on the radargram as you type, without saving:
`POST /api/v1/datasets/{id}/derived/preview` evaluates the expression over
the same picks the caller may see and returns the inferred kind and unit.
That live line is the best guard against a sign or unit mistake, and an
invalid expression clears it rather than leaving a stale line pretending to
be current. Highlighting is hand-rolled for the twenty-token grammar (layer
ids, built-ins, numbers, `if`/`else`, `NaN`) rather than vendoring Prism, and
autocomplete is a `<datalist>` fed from the layer vocabulary and the built-in
list. `layers_unusable_in_expressions` is shown beside it: a legacy id with a
hyphen parses as a minus and would otherwise fail with no hint that the id
was the problem.

The built-ins are **two classes, coloured apart** (#241). The reducers
(`count`, `median`, `mean`, `std`, `nmad`, `min`, `max`, `percentile`) collapse
every contributor into one value per position; the rest are element-wise.
`median(bed) - median(surface)` and `median(bed - surface)` are different
quantities, so the editor colours reducers with `.tok-reduce` and element-wise
builtins with `.tok-builtin`, and a one-line legend under the editor says which
is which. The `IDENTIFIER_REDUCERS` list must match the `UserArray -> f64`
registrations in `interp::derive`. The preview response also carries
`contributors`, and the editor appends "over N contributors" to the preview
line, so the count is visible where the expression is read.

### Where derived items are managed, and why in two places

The viewer's layer panel is the **main** place to create, edit and delete a
derived item, because that is where the expression's effect is visible: the
live preview only exists next to a radargram. It is not the **only** place.
A project's derived items are project state, and a project should be
manageable without opening a radargram, so the `/layers` page lists and edits
them too. The two are one form, `RIDAL.derivedEditor` in `app.js`, and
each page supplies what it alone can. The viewer opens it as a dialog, with a
`preview` callback that draws a line, and it does the `PUT` itself. `/layers`
mounts it at the side of the page, with no preview, and keeps the item with
the page's other unsaved changes until Save. That page writes the layers
before the derived items, since a new expression may use a new layer; what
the server refuses stays in the page to be corrected.

Both editors send only the items the caller can see, and `PUT
/api/v1/derived` merges: items the caller cannot see are preserved, an
incoming id that collides with one is refused, and a delete that would orphan
another item's reference is refused naming the dependent. That is why the
client never has to fetch or resend the invisible partition, which it cannot
see by design.

`audience` is a permission control, not a display setting, and the editor
labels it as publishing every contributor's picks in aggregate ("Visible to
everyone"). It is shown only to a caller who may set it (`can_release`), and
the server's `Role::Admin` check on `Audience::Released` remains the real
gate; a 403 is shown verbatim rather than folded into a generic failure.

### Listed vs shown, and the used-by counter

A derived item has two independent viewer-facing flags. `show` is whether it
is **drawn** when the viewer opens; `listed` is whether it appears in the
viewer's layer panel **at all**. The distinction exists for intermediate
layers: a layer that exists only as an input to another derived item should
not clutter the panel, so it is unlisted while staying fully usable in
expressions and fully visible on the `/layers` page. The editor names both
plainly ("Show in the viewer's layer list", "Draw it when the viewer opens"),
because the earlier single "Show by default" left it unclear how to take a
layer out of the list. The panel's own count is the number of layer rows it
shows -- picked layers plus listed derived layers -- and not the contributor
toggle.

The `/layers` page names the derived items that use an item in an expression,
and does not offer to delete it while any do. The server sends a **used-by**
count over the *whole* stored set, so that a dependent the person may not see
is counted too -- otherwise its refusal to delete the item would look
arbitrary. Only the count leaves the server, never who depends on it.

### Downloading derived layers

The download menus offer **Picked layer points** and **Derived layer points**.
They share the spacing, format and coordinate options, but not their shape.

Both sample the radargram's own **arc-distance grid**, built once from the
radargram start (distance 0 by construction) at exact multiples of the step,
so a 5 m export gives 0, 5, 10 m for every layer and every user. A layer emits
the grid nodes inside its span; "per-trace" is the integer-trace axis and
"vertices" is the line as drawn.

**Picked layer points** are long: one point per picked line per position, each
row tagged with its layer. **Derived layer points** are wide: one point per
position, and every visible derived item -- layer or attribute -- is a property
of it. A derived layer is a depth, so it is written in all three vertical units
(`thickness_m`, `thickness_ns`, `thickness_samples`); a derived attribute is
written in its own unit (`thickness_user_std_m`, or the bare id when
dimensionless). A thickness and a cts depth therefore share a row, with the
statistics that summarise them beside them. A property name is reserved
against the point's own fields and against every other item's: `easting`,
`northing` or `trace` as a dimensionless attribute, or any id whose `<id>_m`
is `distance_m`, is refused at save -- while the author can still choose
another id -- and refused again at export if it reached the store another
way. "Include unlisted" brings in items
marked `listed: false`, off by default to match the viewer panel. The
single-radargram route is `GET /api/v1/datasets/{id}/derived/level2`; the merged
group/catalog menus select the same path with `derived=true` on the existing
`level2` route, so one dialog serves both. A merged derived file's CSV columns
are the union across its radargrams, with missing values empty -- the shape
`assets/interp/.../expected_consensus.csv` uses.

An admin also gets **For every user** on picked layer points: one file with
every contributor's points, each row still tagged with its user. It is an
`Role::Admin` decision (the server checks it, not just the checkbox), because
it discloses individual picks in aggregate.
