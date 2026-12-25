//! Shared Axum application and typed state (#120).
//!
//! Route handlers here should primarily compose the already-tested
//! catalog (M3) and render-service (M4/M5) components -- no new NetCDF,
//! catalog, or rendering logic belongs in this module.

use std::collections::{HashMap, HashSet};
use std::path::{Path as StdPath, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use axum::routing::get;
use axum::Router;
use tokio::sync::Semaphore;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::catalog::{Catalog, CatalogRoot, RevisionId};
use crate::identity::{ProjectKey, RadargramId};
use crate::project::store::DocumentStore;
use crate::server::overview_cache::OverviewDiskCache;
use crate::server::render_service::{RenderService, RenderServiceConfig};
use crate::server::track_cache::TrackCache;

/// One open radargram: its render service plus the metadata needed to
/// answer dataset-detail and viewer-page requests without re-inspecting
/// the file.
pub struct OpenRadargram {
    /// Shared so the server-wide [`crate::server::render_service::ReaderPool`]
    /// can hold a weak reference to it and close its file when idle.
    pub service: Arc<Mutex<RenderService>>,
    pub shape: (usize, usize),
}

/// What this server permits, independent of who is asking.
///
/// A struct rather than two bare `bool` parameters, which would be
/// adjacent, same-typed and easy to transpose at a call site -- and one of
/// them decides whether passwords may cross a network in the clear.
#[derive(Debug, Clone, Copy)]
pub struct AccessOptions {
    /// `--read-only`: cap every caller at `viewer`, whatever their account
    /// says.
    pub read_only: bool,
    /// Whether a password may be sent to this server at all.
    ///
    /// Decided from the bind address (see [`super::launch`]) and carried
    /// here rather than checked once at startup, because "does this
    /// project have accounts" can become true while the server is running
    /// -- an administrator created on the machine takes effect on the next
    /// request, so a guard sampled at boot would be bypassed by exactly
    /// the sequence that makes it matter.
    pub allow_password_login: bool,
    /// `--allow-cross-site-requests`: let browsers write from other origins,
    /// and `ridal gui` answer any `Host` (#514; see
    /// [`super::request_guard`]).
    pub allow_cross_site_requests: bool,
}

impl Default for AccessOptions {
    /// Writable, logins permitted. The loopback case, and what tests want:
    /// a bind that is either genuinely local or behind a proxy.
    fn default() -> Self {
        Self {
            read_only: false,
            allow_password_login: true,
            allow_cross_site_requests: false,
        }
    }
}

/// The site a project is served from, when it is (#214).
///
/// A project served by a site receives its caller from the site (see
/// [`super::auth::project_caller`]), so this carries only what the project's
/// own pages need: where the site keeps each account's site-wide settings,
/// and whether the project is archived.
pub struct SiteContext {
    /// The site root, which holds each account's site-wide preferences.
    pub store: DocumentStore,
    /// Archived projects are read-only and named as such in a refusal.
    pub archived: bool,
}

pub struct AppState {
    /// How render services are configured, kept so [`Self::rediscover`]
    /// can open one for a radargram that arrives after startup.
    render_config: RenderServiceConfig,
    /// Held for the whole of any operation that changes which radargrams
    /// exist (#147).
    ///
    /// Add and remove are each a sequence — measure the project, write,
    /// check for a collision, install, rediscover — and every step of it
    /// reads state the other steps change. Run two at once and each
    /// individually correct sequence produces a wrong result together: two
    /// uploads both see room for one file, both see no id collision and
    /// the second rename replaces the first, and two rediscoveries
    /// complete out of order so the newer catalog is replaced by one built
    /// from an older disk.
    ///
    /// One lock rather than a check at each step, because the steps are not
    /// individually fixable: what each needs is that nothing else changed
    /// in between, which is what a lock says and a check cannot.
    ///
    /// A `std` mutex held across `.await` would not do — this is
    /// `tokio::sync` so an upload can be awaited while holding it.
    lifecycle: tokio::sync::Mutex<()>,
    /// Every place radargrams are found, the served tree first (#147).
    ///
    /// A list rather than one path because a project may point at archives
    /// outside itself. The first is the writable upper layer; the rest are
    /// read-only lower ones, and the upper layer wins where they overlap.
    pub roots: Vec<CatalogRoot>,
    /// The catalog and its render services, swappable at runtime (#147).
    ///
    /// One lock over both, not one each. Two locks taken in a fixed order
    /// prevent deadlock; they do not prevent *tearing*, and a reader that
    /// took the catalog from one generation and a render service from the
    /// next would render a radargram at the wrong shape, or be told a
    /// freshly added one is unavailable.
    ///
    /// `Arc` rather than the value so a reader takes a snapshot in O(1) and
    /// drops the guard immediately. That matters more than it looks: these
    /// are `async` handlers, a `std` read guard is not `Send`, and holding
    /// one across an `.await` would not compile -- so the choice is between
    /// copy-on-write and cloning a hundred entries per request. Mutation
    /// builds a whole new snapshot and swaps the pointer, which also means
    /// a request that started before an edit finishes against the state it
    /// started with rather than seeing it change mid-flight.
    snapshot: RwLock<Arc<CatalogSnapshot>>,
    /// The project this catalog belongs to, when it belongs to one.
    ///
    /// `None` is the read-only case Ridal has always supported: a bare
    /// directory of `.nc` files, or a single file, with nowhere to save
    /// anything. Every write route checks this rather than assuming.
    pub project: Option<crate::project::Project>,
    /// What this server permits regardless of who is asking.
    ///
    /// `read_only` is a cap on the caller's role rather than a separate
    /// switch on the write routes, because "what may this request do" has
    /// exactly one answer -- the caller's effective role -- and a second,
    /// parallel gate is how the two drift apart. See
    /// [`super::auth::Caller`].
    pub access: AccessOptions,
    /// The key this project is served under: `/p/{key}` for its pages and
    /// `/api/v1/projects/{key}` for its API. `default` for `ridal gui`.
    pub key: ProjectKey,
    /// The site this project is served from, when it is (#214). `None` is
    /// `ridal gui`, whose one person is the local user.
    pub site: Option<Arc<SiteContext>>,
    /// Bounds how many renders may be in flight at once, across every
    /// radargram, sized from `--n-workers`.
    ///
    /// Rendering is CPU-bound and runs on `spawn_blocking` threads, whose
    /// pool tokio sizes at 512 by default -- far more than is useful for
    /// work that is already competing for cores, and enough that a card
    /// grid requesting one overview per catalog entry could start
    /// hundreds of simultaneous renders, each holding its own source
    /// band in memory. The permit is acquired *before* spawning so a
    /// client that disconnects while queued never starts one at all.
    pub render_permits: Arc<Semaphore>,
    /// The site's processing queue (#382), shared by every project: the
    /// limits on processing are site-wide. `None` for a state built
    /// without a site, which then cannot process.
    pub processing: Option<Arc<super::processing::ProcessingQueue>>,
    /// The drafts made in this project since the server started.
    pub drafts: super::draft_routes::Drafts,
    /// The batches running in this project.
    pub batches: super::batch_routes::Batches,
    /// What the ingest planner has read of each recording.
    pub ingest_reads: Arc<super::ingest_routes::ReadCache>,
    /// Every radargram's track, read once per version of its file. Kept
    /// across rediscoveries, which then read only the files that changed.
    pub tracks: TrackCache,
    /// Held while a DEM's links are checked and written
    /// ([`super::dem_routes`]), so a DEM's file is never replaced or
    /// deleted between "nothing links to it" and the write, nor linked in
    /// between. Only ever held over document reads and writes.
    dem_links: Mutex<()>,
    /// The chunked uploads a request is sending to or taking right now
    /// ([`super::upload_routes`]), so two cannot append to one at once.
    pub uploads: super::upload_routes::Sending,
    /// The project's own render profiles (#183), read from its store at
    /// startup and at every rediscovery, and replaced by every edit made
    /// through [`Self::edit_render_profiles`]. In memory because every
    /// chunk request looks its profile up.
    project_render_profiles: RwLock<Arc<Vec<crate::project::render_profiles::ProjectProfile>>>,
    /// The render profile previews in flight, one per person (#183).
    pub previews: super::profile_preview_routes::Previews,
    /// Who opened which radargram's viewer in the last day (#500), for the
    /// confirmation before it is removed or renamed.
    pub recently_opened: super::rename_routes::RecentlyOpened,
    /// Axes read to carry notes' places onto current revisions (#593).
    pub(super) note_axes: super::notes_routes::NoteAxes,
}

/// Record a project's catalog size after a scan, for the site landing
/// (#214). Best effort: a failure costs the landing one count, not the
/// project its catalog.
fn record_catalog_summary(project: Option<&crate::project::Project>, catalog: &Catalog) {
    let Some(project) = project else {
        return;
    };
    let summary = crate::project::catalog_summary::Summary {
        radargrams: catalog.entries.len(),
    };
    if let Err(e) = crate::project::catalog_summary::write(project.documents(), &summary) {
        eprintln!("Warning: could not record the catalog summary: {e}");
    }
}

/// The project's on-disk overview store (#180), after clearing out the
/// revisions `catalog` no longer has and the overviews of profiles that are
/// not in `profiles` (#183). `None` without a project: a bare directory has
/// nowhere of its own to keep a cache, so its overviews stay in memory as
/// before.
fn overview_disk_cache(
    project: Option<&crate::project::Project>,
    catalog: &Catalog,
    profiles: &super::render_profile_routes::ProfileSet,
) -> Option<OverviewDiskCache> {
    let project = project?;
    // Creates and tags the directory, so a project made before the cache
    // existed is marked as derived data before anything lands in it.
    let cache_dir = match project.ensure_cache_dir() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("Warning: overviews will not be kept on disk: {e}");
            return None;
        }
    };
    let cache = OverviewDiskCache::new(&cache_dir);
    let live: HashSet<String> = catalog
        .entries
        .iter()
        .map(|entry| entry.revision_id.to_string())
        .collect();
    cache.harvest(&live, &profiles.overview_tags());
    Some(cache)
}

/// The project's track store, on disk under its cache directory. Only in
/// memory without a project, or when that directory cannot be made.
fn track_cache(project: Option<&crate::project::Project>) -> TrackCache {
    let Some(project) = project else {
        return TrackCache::in_memory();
    };
    match project.ensure_cache_dir() {
        Ok(dir) => TrackCache::on_disk(&dir),
        Err(e) => {
            eprintln!("Warning: tracks will not be kept on disk: {e}");
            TrackCache::in_memory()
        }
    }
}

/// Where each of the catalog's radargrams is, for
/// [`TrackCache::retain`]. An entry whose path cannot be resolved is left
/// out, and its track forgotten: it cannot be served either.
fn live_paths(roots: &[CatalogRoot], catalog: &Catalog) -> Vec<PathBuf> {
    catalog
        .entries
        .iter()
        .filter_map(|entry| {
            let root = roots.get(entry.root)?;
            AppState::resolve_absolute_path(root, entry).ok()
        })
        .collect()
}

fn with_overview_disk_cache(
    service: RenderService,
    cache: Option<&OverviewDiskCache>,
    source_path: &StdPath,
) -> RenderService {
    match cache {
        Some(cache) => service.with_overview_disk_cache(cache.clone(), source_path),
        None => service,
    }
}

impl AppState {
    /// Discover the catalog under `root` and build a [`RenderService`] for
    /// every entry. Each file is opened once here, so a broken file still
    /// surfaces as a clear startup warning rather than a request-time
    /// surprise, and then closed: services open their file on first use
    /// and the server-wide reader pool closes idle ones (#306), so a
    /// catalog of hundreds does not hold hundreds of HDF5 handles.
    ///
    /// `root` is canonicalized once here, the single point every later
    /// filesystem operation on it (`Catalog::discover`, every
    /// `resolve_absolute_path` call, and the stored `self.root` used by
    /// `absolute_path()`) flows from. This is the CLI's own
    /// `ridal gui <PATH>` / `ridal server start <PATH>` argument, fixed
    /// once at process startup and never influenced by an HTTP request --
    /// `AppState::build` has exactly one production caller (`launch.rs`).
    /// Canonicalizing it anyway, rather than trusting that, is what CodeQL's
    /// path-injection analysis recognises as validating a path before use,
    /// and it's a genuine improvement on its own merits regardless: a
    /// nonexistent root now fails clearly at startup instead of silently
    /// producing an empty catalog, and every later comparison against it
    /// (this function's own containment check below) is symlink-resolved
    /// and consistent.
    /// `project` is `None` for a bare directory or single file, which has
    /// nowhere to write and is therefore read-only whatever `access` says.
    pub fn build_with_project(
        root: &StdPath,
        config: &RenderServiceConfig,
        project: Option<crate::project::Project>,
        access: AccessOptions,
    ) -> Result<Self, String> {
        let root = root
            .canonicalize()
            .map_err(|e| format!("Invalid catalog root {}: {e}", root.display()))?;
        let root_is_file = root.is_file();
        let root = root.as_path();
        // What the project says over what the files say (#145). Read
        // leniently: a hand-broken overrides document should cost the
        // project its labels, not every page it serves.
        let overrides = project
            .as_ref()
            .map(|p| crate::project::overrides::read_lenient(p.documents()))
            .unwrap_or_default();

        // The served tree first, then anything `[radargrams] roots` points
        // at (#147). What makes a root writable is being *inside the
        // project*, not being the path the CLI was given: `ridal gui
        // project/radargrams/line.nc` discovers the project upwards, and
        // `project/radargrams` does not start with that file — so keying
        // off the served path marked the project's own directory read-only
        // and every radargram in it as not in the project.
        let project_root = project
            .as_ref()
            .map(|p| p.root().to_path_buf())
            .and_then(|p| p.canonicalize().ok());
        let owned = |path: &StdPath| {
            project_root
                .as_ref()
                .is_some_and(|inside| path.starts_with(inside))
        };

        // The project's own radargram directories, canonicalized. A file
        // sitting directly in one of these is ungrouped: `radargrams/` is
        // where a project keeps its files, not a group anyone chose. See
        // `CatalogRoot::group_bases`.
        let declared: Vec<PathBuf> = project
            .as_ref()
            .map(|p| {
                p.radargram_roots()
                    .into_iter()
                    .filter_map(|d| d.canonicalize().ok())
                    .collect()
            })
            .unwrap_or_default();
        let bases_under = |root: &StdPath| -> Vec<PathBuf> {
            declared
                .iter()
                .filter(|d| d.starts_with(root))
                .cloned()
                .collect()
        };

        let mut roots = vec![CatalogRoot {
            path: root.to_path_buf(),
            is_file: root_is_file,
            writable: owned(root),
            group_bases: bases_under(root),
        }];
        if let Some(project) = &project {
            for extra in project.radargram_roots() {
                // Canonicalized here, next to the containment checks it
                // feeds, so a symlinked root cannot look external and then
                // resolve back inside -- or the reverse.
                let Ok(extra) = extra.canonicalize() else {
                    eprintln!(
                        "Warning: radargram root {} does not exist and was skipped.",
                        extra.display()
                    );
                    continue;
                };
                // Already covered by the served tree. Scanning it twice
                // would make every radargram in it its own duplicate.
                if extra.starts_with(root) {
                    continue;
                }
                let is_file = extra.is_file();
                let writable = owned(&extra);
                // The root *is* a declared directory, so its own name is
                // structure too: an external archive listed under
                // `[radargrams] roots` groups by what is inside it, not by
                // what the directory happens to be called.
                let group_bases = bases_under(&extra);
                roots.push(CatalogRoot {
                    path: extra,
                    is_file,
                    writable,
                    group_bases,
                });
            }
        }

        let tracks = track_cache(project.as_ref());
        let catalog = Catalog::discover_roots(&roots, &overrides, &tracks);
        tracks.retain(&live_paths(&roots, &catalog));
        record_catalog_summary(project.as_ref(), &catalog);
        let project_render_profiles = Arc::new(
            super::render_profile_routes::load_project_profiles(project.as_ref()),
        );
        let overview_disk = overview_disk_cache(
            project.as_ref(),
            &catalog,
            &super::render_profile_routes::ProfileSet::of_project(
                project.as_ref(),
                Arc::clone(&project_render_profiles),
            ),
        );
        let mut radargrams = HashMap::new();

        for entry in &catalog.entries {
            let Some(entry_root) = roots.get(entry.root) else {
                continue;
            };
            let absolute_path = match Self::resolve_absolute_path(entry_root, entry) {
                Ok(path) => path,
                Err(e) => {
                    eprintln!(
                        "Warning: refusing unsafe catalog path {}: {e}",
                        entry.relative_path
                    );
                    continue;
                }
            };
            let revision_id: RevisionId = entry.revision_id.clone();
            let (service, shape) =
                match RenderService::open_lazily(&absolute_path, revision_id, config) {
                    Ok(opened) => opened,
                    Err(e) => {
                        eprintln!(
                            "Warning: could not open {} for rendering: {e}",
                            entry.relative_path
                        );
                        continue;
                    }
                };
            let service = with_overview_disk_cache(service, overview_disk.as_ref(), &absolute_path);
            radargrams.insert(
                entry.radargram_id.as_str().to_string(),
                Arc::new(OpenRadargram {
                    service: Arc::new(Mutex::new(service)),
                    shape,
                }),
            );
        }

        let state = Self {
            roots,
            render_config: config.clone(),
            lifecycle: tokio::sync::Mutex::new(()),
            snapshot: RwLock::new(Arc::new(CatalogSnapshot {
                catalog,
                radargrams,
            })),
            access,
            project,
            key: ProjectKey::new(DEFAULT_PROJECT_KEY).expect("the default key is a valid slug"),
            site: None,
            // `.max(1)`: a zero-permit semaphore would deadlock every
            // render forever. The CLI rejects `--n-workers 0` with a
            // clear message, so this only guards programmatic callers.
            render_permits: Arc::new(Semaphore::new(config.n_workers.max(1))),
            processing: None,
            drafts: Default::default(),
            batches: Default::default(),
            ingest_reads: Default::default(),
            tracks,
            dem_links: Mutex::new(()),
            uploads: Default::default(),
            project_render_profiles: RwLock::new(project_render_profiles),
            previews: Default::default(),
            recently_opened: Default::default(),
            note_axes: Default::default(),
        };
        // At startup too, not only on rediscovery. Most projects never
        // add or remove anything through the GUI, and those are exactly
        // the ones whose history would otherwise stay empty forever.
        state.register_current_revisions(&state.catalog());
        state.keep_new_axes(&state.catalog());
        state.sweep_axes(&state.catalog(), None);
        Ok(state)
    }

    /// Resolves a catalog entry beneath the canonical catalog root.
    ///
    /// Rejects absolute paths, parent-directory components, and paths whose
    /// canonical form escapes the root, including through symlinks.
    ///
    /// `CatalogRoot::is_file` was decided once against a freshly
    /// canonicalized path rather than being re-stated here: this function
    /// then only ever touches the filesystem through the
    /// join-then-canonicalize sequence applied to `candidate`, which is the
    /// pattern CodeQL's path-injection analysis recognises as validated. A
    /// raw `is_file()` inside kept getting re-flagged even against a
    /// canonicalized root, because the canonicalization happened in a
    /// different function from the sink and CodeQL does not credit a
    /// barrier it cannot see next to the check it guards.
    fn resolve_absolute_path(
        root: &CatalogRoot,
        entry: &super::catalog::CatalogEntry,
    ) -> Result<PathBuf, String> {
        if root.is_file {
            return Ok(root.path.clone());
        }
        let root = root.path.as_path();

        let mut candidate = root.to_path_buf();
        for component in StdPath::new(&entry.relative_path).components() {
            match component {
                std::path::Component::Normal(part) => candidate.push(part),
                _ => {
                    return Err(format!(
                        "path contains a disallowed component: {}",
                        entry.relative_path
                    ));
                }
            }
        }

        let candidate = candidate
            .canonicalize()
            .map_err(|e| format!("could not resolve {}: {e}", candidate.display()))?;

        if !candidate.starts_with(root) {
            return Err(format!(
                "resolved path escapes catalog root: {}",
                candidate.display()
            ));
        }

        Ok(candidate)
    }

    /// The absolute filesystem path for a catalog entry. Never exposed to
    /// HTTP clients directly (#122: "keep filesystem paths internal") --
    /// only used server-side, e.g. to re-open a file for track reading.
    pub fn absolute_path(&self, entry: &super::catalog::CatalogEntry) -> Result<PathBuf, String> {
        let root = self
            .roots
            .get(entry.root)
            .ok_or_else(|| format!("entry names root {}, which is not served", entry.root))?;
        Self::resolve_absolute_path(root, entry)
    }

    /// Exclusive access for an operation that changes which radargrams
    /// exist. See [`AppState::lifecycle`].
    pub fn dem_links(&self) -> std::sync::MutexGuard<'_, ()> {
        // Nothing is left half-done under it that a panic could expose.
        self.dem_links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub async fn lifecycle_lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.lifecycle.lock().await
    }

    /// Drop the render service for one radargram, so its file can be
    /// deleted.
    ///
    /// Windows refuses to unlink a file that is still open, and a served
    /// radargram's `RenderService` may hold a NetCDF handle on it — so
    /// removing a perfectly ordinary radargram would fail there and
    /// nowhere else. Unix would have allowed the unlink and quietly kept
    /// the handle alive, which is not better, only quieter.
    ///
    /// Returns once no snapshot references the service. A render already in
    /// flight holds its own `Arc` and finishes against the file it started
    /// on, which is the same rule every other reader here follows; the
    /// delete can fail on Windows in that window, and reporting that is
    /// honest — the file really is in use.
    pub fn close_radargram(&self, radargram_id: &str) {
        let existing = self.catalog();
        let mut radargrams = existing.open_radargrams();
        radargrams.remove(radargram_id);
        self.replace_catalog(Catalog::clone(&existing), radargrams);
    }

    /// Re-read the roots and rebuild the catalog and its render services.
    ///
    /// What add and remove need, and what an override edit does *not*:
    /// re-resolution answers "what does the project say about these files",
    /// and this answers "which files are there". One re-reads a document,
    /// the other walks the disk.
    ///
    /// Render services are carried over for every radargram whose revision
    /// is unchanged. Reopening all of them because one was added would
    /// throw away every warm cache in the project, and the revision
    /// fingerprint is exactly the question "is this the same file" — a
    /// radargram that was replaced gets a new one and is reopened.
    pub fn rediscover(&self) -> Result<(), String> {
        let config = &self.render_config;
        let overrides = self
            .project
            .as_ref()
            .map(|p| crate::project::overrides::read_lenient(p.documents()))
            .unwrap_or_default();
        let catalog = Catalog::discover_roots(&self.roots, &overrides, &self.tracks);
        self.tracks.retain(&live_paths(&self.roots, &catalog));
        record_catalog_summary(self.project.as_ref(), &catalog);
        self.reload_render_profiles();
        let overview_disk =
            overview_disk_cache(self.project.as_ref(), &catalog, &self.render_profiles());

        let existing = self.catalog();
        let mut radargrams = HashMap::new();
        for entry in &catalog.entries {
            let key = entry.radargram_id.as_str().to_string();
            let unchanged = existing
                .find_entry(&key)
                .is_some_and(|old| old.revision_id == entry.revision_id);
            if unchanged {
                if let Some(open) = existing.radargram(&key) {
                    radargrams.insert(key, open);
                    continue;
                }
            }
            let Some(root) = self.roots.get(entry.root) else {
                continue;
            };
            let Ok(path) = Self::resolve_absolute_path(root, entry) else {
                continue;
            };
            let Ok((service, shape)) =
                RenderService::open_lazily(&path, entry.revision_id.clone(), config)
            else {
                // Skipped rather than fatal, exactly as at startup: one
                // unreadable file must not cost the whole catalog.
                eprintln!(
                    "Warning: could not open {} for rendering",
                    entry.relative_path
                );
                continue;
            };
            let service = with_overview_disk_cache(service, overview_disk.as_ref(), &path);
            radargrams.insert(
                key,
                Arc::new(OpenRadargram {
                    service: Arc::new(Mutex::new(service)),
                    shape,
                }),
            );
        }

        self.register_current_revisions(&catalog);
        let changed = self.keep_new_axes(&catalog);
        self.sweep_axes(&catalog, Some(&changed));
        self.replace_catalog(catalog, radargrams);
        Ok(())
    }

    /// Every render profile this project can render with (#183).
    pub fn render_profiles(&self) -> super::render_profile_routes::ProfileSet {
        let project = Arc::clone(
            &self
                .project_render_profiles
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        super::render_profile_routes::ProfileSet::of_project(self.project.as_ref(), project)
    }

    /// Every render profile `caller` can render with: the shared ones, and
    /// their own while the project allows personal profiles (#183).
    ///
    /// Reads every personal profile of theirs, so it is for pages and
    /// lists; a tile looks its one profile up with
    /// [`super::routes::lookup_profile`] instead.
    pub fn render_profiles_for(
        &self,
        caller: &super::auth::Caller,
    ) -> super::render_profile_routes::ProfileSet {
        let set = self.render_profiles();
        match (self.personal_project(), caller.user.as_ref()) {
            (Some(project), Some(user)) => set.with_personal(
                super::render_profile_routes::load_personal_profiles(project, user),
            ),
            _ => set,
        }
    }

    /// The project, when it lets people keep render profiles of their own.
    pub fn personal_project(&self) -> Option<&crate::project::Project> {
        self.project.as_ref().filter(|p| p.personal_profiles())
    }

    /// Read the project's render profiles again, so a profile file edited
    /// by hand is picked up by whatever rediscovers the catalog, not only
    /// by a restart.
    fn reload_render_profiles(&self) {
        self.edit_render_profiles(|| ());
    }

    /// Run `edit`, a change to the project's render profile store, and then
    /// re-read the store into memory, both under one lock: two edits at once
    /// must not each re-read before the other has written, or the later
    /// re-read to land would be missing the earlier edit.
    pub fn edit_render_profiles<T>(&self, edit: impl FnOnce() -> T) -> T {
        let mut profiles = self
            .project_render_profiles
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let result = edit();
        *profiles = Arc::new(super::render_profile_routes::load_project_profiles(
            self.project.as_ref(),
        ));
        result
    }

    /// Give every catalogued radargram a current revision in the ledger.
    ///
    /// Without this, `revisions.json` only ever learned about a radargram
    /// at the moment one was *removed*: a radargram that had never been
    /// removed was simply absent, so `/revisions` could not say what it is
    /// on now, and there was no record for a later supersession to compare
    /// against.
    ///
    /// The revision id alone, with no checksum. The id is already in the
    /// catalog entry and costs nothing; a checksum means reading the axes
    /// out of the file, and doing that for every radargram on every
    /// rediscovery would put a full pass over the catalog behind every add
    /// and every removal. The baseline is taken where one file is already
    /// open and the cost is one file's worth — when it is added, and when
    /// it is superseded.
    ///
    /// Best effort. A read-only project, or one with no project at all,
    /// still serves its catalog; failing discovery because the history
    /// could not be written would take the whole server down for a record
    /// nothing has asked for yet.
    fn register_current_revisions(&self, catalog: &Catalog) {
        let Some(project) = self.project.as_ref() else {
            return;
        };
        if catalog.entries.is_empty() {
            return;
        }
        let known: Vec<(String, String)> = catalog
            .entries
            .iter()
            .map(|entry| {
                (
                    entry.radargram_id.as_str().to_string(),
                    entry.revision_id.to_string(),
                )
            })
            .collect();
        let at = crate::datetime::now_rfc3339();
        let arrived = match crate::project::revisions::ledger::update(project.documents(), |l| {
            let mut arrived = Vec::new();
            for (id, revision) in &known {
                let seen = l
                    .radargrams
                    .get(id)
                    .is_some_and(|records| records.iter().any(|r| &r.revision_id == revision));
                // Only a revision that replaced one the ledger knew. A
                // radargram seen for the first time is not news: a project
                // started over a directory of files would otherwise open
                // with a line in every radargram's notes.
                let replaced = l.current(id).map(|record| record.revision_id.clone());
                if let (false, Some(from)) = (seen, replaced) {
                    arrived.push((id.clone(), from, revision.clone()));
                }
                crate::project::revisions::ledger::note_discovered(l, id, revision, &at);
            }
            arrived
        }) {
            Ok(arrived) => arrived,
            Err(e) => {
                eprintln!("Warning: could not record the catalog's current revisions: {e}");
                return;
            }
        };
        // A revision the ledger had never heard of was written outside the
        // server: everything the server installs is in the ledger before
        // it rediscovers. Its radargram's notes say so (#587), naming
        // nobody, since nobody is known.
        let at = crate::project::notes::now();
        for (id, from, revision) in arrived {
            let Ok(id) = crate::identity::RadargramId::new(id) else {
                continue;
            };
            if let Err(e) = crate::project::notes::record_revision(
                project.documents(),
                &id,
                Some(&from),
                &revision,
                crate::project::notes::Arrival::Discovered,
                "",
                &at,
            ) {
                eprintln!("Warning: could not record the new revision of '{id}' in its notes: {e}");
            }
        }
    }

    /// Keep the axes of every catalogued revision that has none kept yet
    /// (#434).
    ///
    /// Ridal keeps a revision's axes when it supersedes or removes it, but a
    /// radargram reprocessed and replaced on disk is never superseded: the
    /// next discovery simply finds a new revision. A document that carries
    /// no anchors of its own -- saved before the picker wrote them, or made
    /// by `misc/convert_legacy_interpretations.py` -- is then drawn on a
    /// revision whose mapping is gone, and can never be carried again.
    /// Taking the snapshot when a revision is first seen closes that, for
    /// every revision from now on.
    ///
    /// Once per revision: one file's axes read the first time it is
    /// discovered, and a file check every time after. Done here rather than
    /// in the background so that what discovery has seen is kept before a
    /// removal can race it to the same snapshot.
    ///
    /// Best effort, like [`Self::register_current_revisions`]: a file that
    /// cannot be read, or a store that cannot be written, is reported and
    /// skipped rather than failing discovery.
    ///
    /// Returns the radargrams whose axes were kept, which are the ones
    /// whose revision changed.
    fn keep_new_axes(&self, catalog: &Catalog) -> Vec<crate::identity::RadargramId> {
        let Some(project) = self.project.as_ref() else {
            return Vec::new();
        };
        let store = project.documents();
        let mut kept = Vec::new();
        for entry in &catalog.entries {
            let (id, revision) = (&entry.radargram_id, entry.revision_id.as_str());
            if crate::project::revisions::has(store, id, revision) {
                continue;
            }
            let Ok(path) = self.absolute_path(entry) else {
                continue;
            };
            // `None` is a file that declares no axes: nothing to keep, and
            // nothing worth a line on every discovery.
            let snapshot = match super::lifecycle_routes::read_axis_snapshot(id, &path, revision) {
                Ok(Some(snapshot)) => snapshot,
                Ok(None) => continue,
                Err(problem) => {
                    eprintln!("Warning: {problem}");
                    continue;
                }
            };
            let (snapshot, facts) = snapshot;
            let checksum = snapshot.checksum();
            if let Err(e) = crate::project::revisions::put(store, id, &snapshot) {
                eprintln!("Warning: the axes of '{id}' could not be kept: {e}");
                continue;
            }
            kept.push((
                id.as_str().to_string(),
                revision.to_string(),
                checksum,
                facts,
            ));
        }
        let changed = kept
            .iter()
            .filter_map(|(id, ..)| crate::identity::RadargramId::new(id.as_str()).ok())
            .collect();
        if kept.is_empty() {
            return changed;
        }
        use crate::project::revisions::ledger;
        if let Err(e) = ledger::update(store, |l| {
            for (id, revision, checksum, facts) in &kept {
                ledger::note_current(l, id, revision, Some(checksum.clone()));
                ledger::note_facts(l, id, revision, *facts);
            }
        }) {
            eprintln!("Warning: could not record the kept axes' checksums: {e}");
        }
        changed
    }

    /// Remove kept axes nothing can need any more (#434): see
    /// [`crate::project::revisions::sweep`] for what counts.
    ///
    /// `only` limits it to radargrams whose revision just changed, which is
    /// when a snapshot can newly become unneeded on a rediscovery. `None`
    /// sweeps every radargram with kept axes, catalogued or not, which is
    /// done at startup and also catches what a removal or a purge left.
    /// Best effort, as the rest of discovery's bookkeeping is.
    fn sweep_axes(&self, catalog: &Catalog, only: Option<&[crate::identity::RadargramId]>) {
        let Some(project) = self.project.as_ref() else {
            return;
        };
        let store = project.documents();
        let radargrams = match only {
            Some(only) => only.to_vec(),
            None => match crate::project::revisions::radargrams(store) {
                Ok(all) => all,
                Err(e) => {
                    eprintln!("Warning: could not list the kept axes: {e}");
                    return;
                }
            },
        };
        let now = crate::datetime::now();
        for radargram in &radargrams {
            let current = catalog
                .entries
                .iter()
                .find(|entry| &entry.radargram_id == radargram)
                .map(|entry| entry.revision_id.to_string());
            match crate::project::revisions::sweep(store, radargram, current.as_deref(), now) {
                Ok(removed) if !removed.is_empty() => tracing::info!(
                    radargram = radargram.as_str(),
                    revisions = removed.join(", "),
                    "removed kept axes that no interpretation names"
                ),
                Ok(_) => {}
                Err(e) => eprintln!("Warning: could not tidy the kept axes of '{radargram}': {e}"),
            }
        }
    }

    /// Whether Ridal may write to the root this entry came from.
    ///
    /// False for every external root, always. The project is the writable
    /// upper layer and an external archive is a read-only lower one -- not
    /// "unless an admin unlocks it", never -- so the same UI can be offered
    /// over both without a wrong click there meaning something different.
    pub fn is_writable(&self, entry: &super::catalog::CatalogEntry) -> bool {
        self.roots.get(entry.root).is_some_and(|root| root.writable)
    }

    /// Serve this project under `key` in a site (#214). A builder method
    /// rather than a `build_with_project` parameter, so the many callers and
    /// tests that serve a project on its own are untouched.
    pub fn with_site(mut self, key: ProjectKey, site: Arc<SiteContext>) -> Self {
        self.key = key;
        self.site = Some(site);
        self
    }

    /// Share one render-permit budget with the rest of a site (#214).
    ///
    /// A site builds a separate [`AppState`] per project but wants
    /// `--n-workers` to bound the whole server, not each project
    /// independently -- otherwise N projects allow N times the concurrent
    /// renders the operator asked for. `ridal gui` and the tests leave this
    /// alone and keep the budget `build_with_project` sized for one project.
    pub fn with_render_permits(mut self, permits: Arc<Semaphore>) -> Self {
        self.render_permits = permits;
        self
    }

    /// Process through the site's queue rather than not at all.
    pub fn with_processing(mut self, queue: Arc<super::processing::ProcessingQueue>) -> Self {
        self.processing = Some(queue);
        self
    }

    /// How this project's render services are configured.
    pub fn render_config(&self) -> RenderServiceConfig {
        self.render_config.clone()
    }

    /// How many requests are waiting for a render permit, server-wide.
    pub fn render_permit_waiters(&self) -> &std::sync::atomic::AtomicUsize {
        &self.render_config.permit_waiters
    }

    /// The catalog and its services as they are right now.
    ///
    /// Every read goes through here rather than through a field, so there
    /// is one place where "which state is this request working against" is
    /// decided -- and the answer is fixed for the rest of the request even
    /// if an edit lands meanwhile. Ask once and keep it; asking twice in
    /// one handler is how two halves of a page come to disagree, and how a
    /// render ends up using one generation's entry with the next
    /// generation's service.
    pub fn catalog(&self) -> Arc<CatalogSnapshot> {
        self.snapshot
            .read()
            .map(|guard| Arc::clone(&guard))
            // A poisoned lock means some other request panicked while
            // holding it. The snapshot it left is still a whole, valid
            // snapshot -- swaps replace the pointer, so there is no
            // half-written state to inherit -- and failing every later read
            // over it would turn one panic into an unusable server.
            .unwrap_or_else(|poisoned| Arc::clone(&poisoned.into_inner()))
    }

    /// Replace the catalog and the render services that go with it.
    ///
    /// Both together and in one write, because a catalog naming a radargram
    /// with no open service renders an error card, and a service with no
    /// catalog entry is unreachable.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "the callers arrive with catalog overrides (#145) and \
                      add/remove (#147); the lock lands first so those are \
                      about their features rather than about this"
        )
    )]
    pub fn replace_catalog(
        &self,
        catalog: Catalog,
        radargrams: HashMap<String, Arc<OpenRadargram>>,
    ) {
        let mut guard = match self.snapshot.write() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *guard = Arc::new(CatalogSnapshot {
            catalog,
            radargrams,
        });
    }
}

/// One generation of what the server is serving.
///
/// The catalog and the render services are one value rather than two
/// fields because they only make sense together: an entry describes a file
/// and the service is what reads it, so a reader holding one from each
/// generation could render at the wrong shape, or declare a freshly added
/// radargram unavailable.
///
/// `Deref` to the catalog so the many places that only want an entry read
/// as if they had a catalog, while the three that also need a render
/// service get a matching one out of the same value.
pub struct CatalogSnapshot {
    catalog: Catalog,
    radargrams: HashMap<String, Arc<OpenRadargram>>,
}

impl std::ops::Deref for CatalogSnapshot {
    type Target = Catalog;

    fn deref(&self) -> &Catalog {
        &self.catalog
    }
}

impl CatalogSnapshot {
    /// The open render service for one radargram of *this* generation.
    ///
    /// `Arc` so a handler holds its own reference for as long as the render
    /// takes. A swap landing meanwhile does not disturb it: the render
    /// finishes against the file it started on, which is the same rule the
    /// catalog entry beside it already follows.
    pub fn radargram(&self, radargram_id: &str) -> Option<Arc<OpenRadargram>> {
        self.radargrams.get(radargram_id).map(Arc::clone)
    }

    /// Every open render service, for carrying across a swap that does not
    /// change any file's contents.
    ///
    /// The caller is the catalog-overrides refresh (#145): an override
    /// changes labels and grouping, never a file's contents, so reopening
    /// every radargram would throw away every warm cache for nothing.
    pub fn open_radargrams(&self) -> HashMap<String, Arc<OpenRadargram>> {
        self.radargrams.clone()
    }
}

impl Catalog {
    pub fn find_entry(&self, radargram_id: &str) -> Option<&super::catalog::CatalogEntry> {
        self.entries
            .iter()
            .find(|e| e.radargram_id.as_str() == radargram_id)
    }

    /// All entries sharing `group`, ordered like the catalog itself.
    /// `group == NO_GROUP_ID` matches entries with no group at all,
    /// rather than a literal group id -- see [`NO_GROUP_ID`].
    pub fn entries_in_group(&self, group: &str) -> Vec<&super::catalog::CatalogEntry> {
        self.entries
            .iter()
            .filter(|e| {
                if group == NO_GROUP_ID {
                    e.group_id.is_none()
                } else {
                    e.group_id.as_ref().is_some_and(|g| g.as_str() == group)
                }
            })
            .collect()
    }
}

/// What a merged download covers: one group, or the whole catalog.
///
/// The two differ only in which entries they select and what the file is
/// called. Keeping that difference in one type means every merged product
/// -- level 2 points, tracks, and whatever is added next -- is implemented
/// once and offered at both scopes, instead of a catalog copy drifting from
/// the group original.
pub enum MergeScope {
    /// Every radargram the server knows about, groups and ungrouped alike.
    Catalog,
    /// One group id, or [`NO_GROUP_ID`] for the ungrouped pseudo-group.
    Group(String),
}

impl MergeScope {
    pub fn entries<'a>(&self, catalog: &'a Catalog) -> Vec<&'a super::catalog::CatalogEntry> {
        match self {
            Self::Catalog => catalog.entries.iter().collect(),
            Self::Group(id) => catalog.entries_in_group(id),
        }
    }

    /// What a merged download covers, and how many members it leaves out.
    ///
    /// "Everything in this project" quietly including a radargram somebody
    /// unlisted is a surprise, so they are left out -- and counted, because
    /// a merged file that silently omits members looks complete. The caller
    /// puts the count in the `Warning` header beside the other caveats.
    pub fn listed_entries<'a>(
        &self,
        catalog: &'a Catalog,
    ) -> (Vec<&'a super::catalog::CatalogEntry>, usize) {
        let all = self.entries(catalog);
        let total = all.len();
        let listed: Vec<_> = all.into_iter().filter(|e| !e.unlisted).collect();
        let omitted = total - listed.len();
        (listed, omitted)
    }

    /// Leading component of the download's filename. A slug in both cases:
    /// group ids are validated slugs, and `catalog` is a fixed literal, so
    /// neither can carry a quote into a `Content-Disposition` header.
    pub fn slug(&self) -> &str {
        match self {
            Self::Catalog => "catalog",
            Self::Group(id) => id,
        }
    }

    /// Names the scope inside a sentence, for error messages.
    pub fn describe(&self) -> String {
        match self {
            Self::Catalog => "this catalog".to_string(),
            Self::Group(id) => format!("group '{id}'"),
        }
    }

    /// Error code when the scope selects no radargram at all. Distinct per
    /// scope because the causes are different: a group id that matches
    /// nothing is a bad request in spirit, while an empty catalog is a
    /// server that was pointed at a directory with nothing in it.
    pub fn empty_code(&self) -> &'static str {
        match self {
            Self::Catalog => "catalog_empty",
            Self::Group(_) => "group_not_found",
        }
    }
}

/// Reserved id for the "Ungrouped" pseudo-group on the index page and its
/// `/api/v1/groups/{id}/tracks` map. Safe by construction: `GroupId`
/// validation (`identity.rs::validate_slug`) rejects any id starting with
/// `_`, so no explicit `--group-id` or directory-derived slug can ever
/// collide with it -- the same guarantee `routes.rs`'s synthetic
/// `__revision_id`/`__shape` metadata keys rely on.
///
/// This is a presentation concept only: `CatalogEntry::group_id` itself
/// stays `None` for a genuinely ungrouped radargram. Widening that to a
/// real `GroupId` would leak into the viewer, which correctly treats
/// `None` as "no group" (no banner suffix, no sibling-track fetch) --
/// every ungrouped radargram in the catalog is not one group.
pub const NO_GROUP_ID: &str = "_none";

/// The key `ridal gui` serves its one project under, at `/p/default/`.
pub const DEFAULT_PROJECT_KEY: &str = "default";

/// The static assets and favicon.
///
/// Stateless, so the project router and the site router share one definition
/// rather than each listing the same dozen `/static/*` routes (#214). Merged
/// after `.with_state`, so the two routers' state types line up.
pub fn static_router() -> Router {
    Router::new()
        .route("/static/leaflet.js", get(super::assets::leaflet_js))
        .route("/static/leaflet.css", get(super::assets::leaflet_css))
        .route("/static/app.css", get(super::assets::app_css))
        .route("/static/ui.css", get(super::assets::ui_css))
        .route(
            "/static/components.html",
            get(super::assets::components_html),
        )
        .route("/static/app.js", get(super::assets::app_js))
        .route("/static/components.js", get(super::assets::components_js))
        .route("/static/index.js", get(super::assets::index_js))
        .route("/static/viewer.js", get(super::assets::viewer_js))
        .route("/static/picker.js", get(super::assets::picker_js))
        .route("/static/panel.js", get(super::assets::panel_js))
        .route("/static/figure.js", get(super::assets::figure_js))
        .route("/static/notes.js", get(super::assets::notes_js))
        .route("/static/note_places.js", get(super::assets::note_places_js))
        .route(
            "/static/profile_editor.js",
            get(super::assets::profile_editor_js),
        )
        .route("/static/login.js", get(super::assets::login_js))
        .route("/static/settings.js", get(super::assets::settings_js))
        .route("/static/site.js", get(super::assets::site_js))
        .route("/static/layers.js", get(super::assets::layers_js))
        .route("/static/process.js", get(super::assets::process_js))
        .route(
            "/static/radargram_edit.js",
            get(super::assets::radargram_edit_js),
        )
        .route("/static/processing.js", get(super::assets::processing_js))
        .route("/static/ingest.js", get(super::assets::ingest_js))
        .route(
            "/static/interpolation.js",
            get(super::assets::interpolation_js),
        )
        .route(
            "/static/images/marker-icon.png",
            get(super::assets::marker_icon),
        )
        .route(
            "/static/images/marker-icon-2x.png",
            get(super::assets::marker_icon_2x),
        )
        .route(
            "/static/images/marker-shadow.png",
            get(super::assets::marker_shadow),
        )
        .route("/static/images/layers.png", get(super::assets::layers_png))
        .route(
            "/static/images/layers-2x.png",
            get(super::assets::layers_2x_png),
        )
        .route("/static/images/logo.svg", get(super::assets::logo_svg))
        .route("/favicon.ico", get(super::assets::favicon))
        .layer(axum::middleware::from_fn(super::assets::not_modified))
}

/// A project's `/api` routes that the OpenAPI description covers (#330).
///
/// Each is registered from its handler's `#[utoipa::path]`, so its path
/// and methods are the ones the spec describes. The paths are the
/// project's own shape, `/api/v1/…`; a site serves them at
/// `/api/v1/projects/{key}/…`, which is how the spec writes them.
pub(super) fn project_api() -> OpenApiRouter<std::sync::Arc<AppState>> {
    OpenApiRouter::new()
        .routes(routes!(super::routes::list_profiles))
        .routes(routes!(super::render_profile_routes::list_render_profiles))
        .routes(routes!(
            super::render_profile_routes::get_render_profile,
            super::render_profile_routes::put_render_profile,
            super::render_profile_routes::delete_render_profile
        ))
        .routes(routes!(
            super::render_profile_routes::list_personal_render_profiles
        ))
        .routes(routes!(
            super::render_profile_routes::get_personal_render_profile,
            super::render_profile_routes::put_personal_render_profile,
            super::render_profile_routes::delete_personal_render_profile
        ))
        .routes(routes!(
            super::preference_routes::get_preferences,
            super::preference_routes::put_preferences
        ))
        .routes(routes!(
            super::interp_routes::get_settings,
            super::interp_routes::put_settings
        ))
        // Notes (#587).
        .routes(routes!(super::notes_routes::notes_summary))
        .routes(routes!(super::notes_routes::recent_notes))
        .routes(routes!(
            super::notes_routes::get_thread,
            super::notes_routes::post_entry
        ))
        .routes(routes!(super::notes_routes::mark_seen))
        .routes(routes!(
            super::notes_routes::edit_entry,
            super::notes_routes::delete_entry
        ))
        .routes(routes!(super::notes_routes::convert_entry))
        .routes(routes!(super::notes_routes::resolve_entry))
        .routes(routes!(super::notes_routes::reopen_entry))
        .routes(routes!(super::notes_routes::notes_archive))
        .routes(routes!(super::notes_routes::archived_thread))
        .routes(routes!(super::notes_routes::restore_archived_thread))
        // Radargrams.
        .routes(routes!(
            super::routes::list_datasets,
            super::lifecycle_routes::upload_dataset
        ))
        .routes(routes!(
            super::routes::dataset_detail,
            super::lifecycle_routes::remove_dataset
        ))
        .routes(routes!(super::routes::dataset_attributes))
        .routes(routes!(super::routes::dataset_axes))
        .routes(routes!(super::routes::dataset_gprinterp_axes))
        .routes(routes!(super::routes::dataset_trace))
        .routes(routes!(super::routes::dataset_track))
        .routes(routes!(super::routes::dataset_topo_geometry))
        .routes(routes!(super::lifecycle_routes::list_revisions))
        .routes(routes!(
            super::overrides_routes::get_properties,
            super::overrides_routes::put_properties
        ))
        .routes(routes!(super::replace_routes::preflight_replacement))
        .routes(routes!(super::replace_routes::stage_replacement))
        .routes(routes!(
            super::replace_routes::commit_replacement,
            super::replace_routes::discard_replacement
        ))
        .routes(routes!(super::lifecycle_routes::restore_dataset))
        .routes(routes!(super::rename_routes::copy_dataset))
        .routes(routes!(super::rename_routes::transfer_interpretations))
        .routes(routes!(super::rename_routes::get_activity))
        .routes(routes!(super::lifecycle_routes::list_ignored))
        // Groups.
        .routes(routes!(super::routes::group_tracks))
        .routes(routes!(
            super::overrides_routes::get_group_properties,
            super::overrides_routes::put_group_properties
        ))
        // Images.
        .routes(routes!(super::routes::overview_image))
        .routes(routes!(super::routes::chunk_image))
        .routes(routes!(super::routes::dataset_image))
        .routes(routes!(super::figure_routes::render_figure))
        .routes(routes!(
            super::profile_preview_routes::preview_render_profile
        ))
        // Downloads.
        .routes(routes!(super::routes::dataset_download))
        .routes(routes!(super::routes::dataset_track_geojson))
        .routes(routes!(super::routes::group_track_geojson))
        .routes(routes!(super::routes::catalog_track_geojson))
        // Uploads in chunks (#396).
        .routes(routes!(super::upload_routes::create_upload))
        .routes(routes!(
            super::upload_routes::get_upload,
            super::upload_routes::put_chunk,
            super::upload_routes::delete_upload
        ))
        // Raw data.
        .routes(routes!(super::raw_routes::upload_raw_file))
        .routes(routes!(super::raw_routes::download_raw_file))
        .routes(routes!(super::raw_routes::list_sources))
        .routes(routes!(
            super::raw_routes::get_source,
            super::raw_routes::put_source,
            super::raw_routes::delete_source
        ))
        .routes(routes!(super::raw_routes::download_source))
        .routes(routes!(super::dem_routes::link_dem))
        .routes(routes!(super::ingest_routes::plan_ingest))
        // DEMs.
        .routes(routes!(super::dem_routes::list_dems))
        .routes(routes!(
            super::dem_routes::get_dem,
            super::dem_routes::put_dem,
            super::dem_routes::delete_dem
        ))
        .routes(routes!(super::dem_routes::download_dem))
        // Processing profiles.
        .routes(routes!(super::processing_routes::list_profiles))
        .routes(routes!(
            super::processing_routes::get_profile,
            super::processing_routes::put_profile,
            super::processing_routes::delete_profile
        ))
        .routes(routes!(super::processing_routes::list_assignments))
        .routes(routes!(
            super::processing_routes::put_assignment,
            super::processing_routes::delete_assignment
        ))
        .routes(routes!(super::processing_routes::processing_activity))
        .routes(routes!(super::processing_routes::processing_status))
        .routes(routes!(super::batch_routes::reprocess))
        .routes(routes!(super::batch_routes::list_batches))
        .routes(routes!(super::batch_routes::unseen_batches))
        .routes(routes!(super::batch_routes::get_batch))
        .routes(routes!(super::batch_routes::mark_batch_seen))
        // Drafts.
        .routes(routes!(super::draft_routes::create_draft))
        .routes(routes!(super::draft_routes::list_drafts))
        .routes(routes!(
            super::draft_routes::get_draft,
            super::draft_routes::delete_draft
        ))
        .routes(routes!(super::draft_routes::draft_overview))
        .routes(routes!(super::draft_routes::download_draft))
        .routes(routes!(super::draft_routes::commit_draft))
        // Interpretations.
        .routes(routes!(super::interp_routes::list_interpretations))
        .routes(routes!(super::pick_routes::list_summaries))
        .routes(routes!(super::pick_routes::archive_interpretation))
        .routes(routes!(
            super::pick_routes::download_archived,
            super::pick_routes::purge_one
        ))
        .routes(routes!(super::pick_routes::download_bulk))
        .routes(routes!(super::pick_routes::restore_archived))
        .routes(routes!(super::pick_routes::purge_removal))
        .routes(routes!(
            super::interp_routes::get_interpretation,
            super::interp_routes::put_interpretation,
            super::interp_routes::delete_interpretation
        ))
        .routes(routes!(super::interp_routes::get_interpretation_raw))
        .routes(routes!(super::interp_routes::get_interpretation_carried))
        .routes(routes!(super::interp_routes::promote_interpretation))
        // Layers.
        .routes(routes!(
            super::interp_routes::get_layers,
            super::interp_routes::put_layers
        ))
        .routes(routes!(super::interp_routes::layer_usage))
        // Derived items.
        .routes(routes!(
            super::derived_routes::get_derived,
            super::derived_routes::put_derived
        ))
        .routes(routes!(super::derived_routes::get_contributors))
        .routes(routes!(super::derived_routes::get_derived_item))
        .routes(routes!(super::derived_routes::preview_derived))
        .routes(routes!(super::derived_routes::download_derived))
        // Level 2 points.
        .routes(routes!(super::interp_routes::interpretation_level2))
        .routes(routes!(super::derived_routes::derived_level2))
        .routes(routes!(super::interp_routes::group_level2))
        .routes(routes!(super::interp_routes::catalog_level2))
        // Interpolation.
        .routes(routes!(super::outline_routes::list_outlines))
        .routes(routes!(
            super::outline_routes::get_outline,
            super::outline_routes::put_outline,
            super::outline_routes::delete_outline
        ))
        .routes(routes!(super::interpolation_routes::interpolate_item))
        .routes(routes!(super::interpolation_routes::interpolate_geotiff))
        .routes(routes!(
            super::map_routes::list_maps,
            super::map_routes::save_map
        ))
        .routes(routes!(
            super::map_routes::get_map,
            super::map_routes::change_map,
            super::map_routes::delete_map
        ))
        .routes(routes!(super::map_routes::map_geotiff))
}

/// Build the complete Axum application over `state`.
pub fn build_router(state: std::sync::Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(super::routes::index_page))
        .route("/view/{radargram_id}", get(super::routes::viewer_page))
        .route("/api/v1/health", get(super::routes::health))
        .route("/layers", get(super::routes::layers_page))
        .route("/processing", get(super::routes::processing_page))
        .route("/interpolation", get(super::routes::interpolation_page))
        .route("/ingest", get(super::routes::ingest_page))
        .route("/settings", get(super::routes::settings_page))
        .merge(Router::from(project_api()))
        // Every route above is reached through this, so identity is resolved
        // exactly once per request and a route added later cannot forget to
        // ask who is calling. It is also the only place that can enforce
        // "this project requires a login to read", which is a property of
        // the whole site rather than of any one handler.
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            super::auth::middleware,
        ))
        // Outside identity, so a refusal page gets the policy too.
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            super::request_guard::project_policy,
        ))
        .with_state(state)
        // Stateless assets, merged last so their paths are served without
        // the identity middleware. Nothing under `/static` or the favicon
        // was ever gated by it (`auth::is_public_path`), so this only saves
        // a `users.json` read per asset (#214).
        .merge(static_router())
        // Last, so it covers every route above: hands the matched route back
        // to the site's access log, which sees only the fallback (#282).
        .layer(axum::middleware::from_fn(super::telemetry::record_route))
}

/// A radargram ID from the URL is validated the same way an explicit
/// `--radargram-id` would be, so a malformed ID (never a real dataset)
/// fails fast with a clear reason rather than a generic "not found".
pub fn validate_radargram_id(raw: &str) -> Result<RadargramId, String> {
    RadargramId::new(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use serde_json::Value;
    use tower::ServiceExt;

    fn write_test_nc(path: &StdPath, radargram_id: &str) {
        let mut file = netcdf::create(path).unwrap();
        file.add_dimension("y", 20).unwrap();
        file.add_dimension("x", 300).unwrap();
        let mut var = file.add_variable::<f32>("data", &["y", "x"]).unwrap();
        let data: Vec<f32> = (0..(20 * 300)).map(|i| (i % 100) as f32).collect();
        var.put_values(&data, ..).unwrap();
        crate::server::test_support::mark_as_ridal(&mut file, radargram_id);
    }

    /// Like `write_test_nc`, but with `elevation`/`depth` axes (#168) so
    /// the topographically corrected view is available.
    fn write_test_nc_with_topo_axes(path: &StdPath, radargram_id: &str) {
        let (height, width) = (20, 300);
        let mut file = netcdf::create(path).unwrap();
        file.add_dimension("y", height).unwrap();
        file.add_dimension("x", width).unwrap();
        let mut var = file.add_variable::<f32>("data", &["y", "x"]).unwrap();
        let data: Vec<f32> = (0..(height * width)).map(|i| (i % 100) as f32).collect();
        var.put_values(&data, ..).unwrap();

        // A gentle undulation, well within what the diagnostics consider
        // healthy, so the geometry resolves without being flagged.
        let mut elevation_var = file.add_variable::<f64>("elevation", &["x"]).unwrap();
        let elevation: Vec<f64> = (0..width)
            .map(|i| 100.0 + (i as f64 * 0.1).sin() * 2.0)
            .collect();
        elevation_var.put_values(&elevation, ..).unwrap();

        let mut depth_var = file.add_variable::<f32>("depth", &["y"]).unwrap();
        let depth: Vec<f32> = (0..height).map(|i| i as f32 * 0.1).collect();
        depth_var.put_values(&depth, ..).unwrap();

        crate::server::test_support::mark_as_ridal(&mut file, radargram_id);
    }

    /// Like `write_test_nc`, but with real track variables (crs, easting,
    /// northing, time) so `dataset_track`/`group_tracks` have something to
    /// read, and an optional group.
    fn write_test_nc_with_track(path: &StdPath, radargram_id: &str, group: Option<&str>) {
        let n_traces = 50;
        let mut file = netcdf::create(path).unwrap();
        file.add_dimension("y", 5).unwrap();
        file.add_dimension("x", n_traces).unwrap();
        let mut data_var = file.add_variable::<f32>("data", &["y", "x"]).unwrap();
        data_var
            .put_values(&vec![1.0f32; 5 * n_traces], ..)
            .unwrap();

        let mut easting_var = file.add_variable::<f64>("easting", &["x"]).unwrap();
        let easting: Vec<f64> = (0..n_traces).map(|i| 500000.0 + i as f64).collect();
        easting_var.put_values(&easting, ..).unwrap();

        let mut northing_var = file.add_variable::<f64>("northing", &["x"]).unwrap();
        northing_var
            .put_values(&vec![8_000_000.0f64; n_traces], ..)
            .unwrap();

        let mut time_var = file.add_variable::<f64>("time", &["x"]).unwrap();
        let time: Vec<f64> = (0..n_traces).map(|i| i as f64 * 0.1).collect();
        time_var.put_values(&time, ..).unwrap();

        file.add_attribute("crs", "EPSG:32633").unwrap();
        crate::server::test_support::mark_as_ridal(&mut file, radargram_id);
        if let Some(group) = group {
            file.add_attribute("ridal_group_name", group).unwrap();
            file.add_attribute("ridal_group_id", group).unwrap();
        }
    }

    fn test_app(dir: &StdPath) -> Router {
        let config = RenderServiceConfig::default();
        let state = std::sync::Arc::new(
            AppState::build_with_project(dir, &config, None, AccessOptions::default()).unwrap(),
        );
        build_router(state)
    }

    /// `test_app`, but keeping the state so a test can inspect the render
    /// cache afterwards, and with a caller-chosen `n_workers`.
    fn test_app_with_state(dir: &StdPath, n_workers: usize) -> (Router, Arc<AppState>) {
        let config = RenderServiceConfig::default().with_n_workers(n_workers);
        let state = std::sync::Arc::new(
            AppState::build_with_project(dir, &config, None, AccessOptions::default()).unwrap(),
        );
        (build_router(state.clone()), state)
    }

    async fn get(app: &Router, uri: &str) -> (StatusCode, axum::body::Bytes) {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, bytes)
    }

    #[tokio::test]
    async fn health_route_returns_ok() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path());
        let (status, body) = get(&app, "/api/v1/health").await;
        assert_eq!(status, StatusCode::OK);
        let json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["status"], "ok");
        assert_eq!(json["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(
            json["commit"],
            serde_json::to_value(option_env!("RIDAL_GIT_COMMIT")).unwrap()
        );
    }

    #[test]
    #[serial_test::serial(netcdf)]
    fn full_route_suite_against_a_real_catalog() {
        // A single #[test] (not #[tokio::test]) driving a manually built
        // runtime, so every route in this suite shares one netcdf-serial
        // guard -- otherwise each #[tokio::test] would need its own,
        // fighting the file-per-test isolation this suite wants to test.
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            write_test_nc(&dir.path().join("a.nc"), "route-test-a");
            let app = test_app(dir.path());

            // Catalog listing.
            let (status, body) = get(&app, "/api/v1/datasets").await;
            assert_eq!(status, StatusCode::OK);
            let json: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["entries"].as_array().unwrap().len(), 1);
            assert_eq!(json["entries"][0]["radargram_id"], "route-test-a");

            // Dataset detail: known and unknown.
            let (status, _) = get(&app, "/api/v1/datasets/route-test-a").await;
            assert_eq!(status, StatusCode::OK);
            let (status, body) = get(&app, "/api/v1/datasets/does-not-exist").await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            let json: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["error"]["code"], "dataset_not_found");

            // An invalid radargram ID (uppercase) is a 400, not a 404 --
            // structurally invalid vs. legitimately absent (#118's
            // distinction, applied here to dataset lookup too).
            let (status, body) = get(&app, "/api/v1/datasets/Not-Valid").await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            let json: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["error"]["code"], "invalid_radargram_id");

            // Profiles.
            let (status, body) = get(&app, "/api/v1/profiles").await;
            assert_eq!(status, StatusCode::OK);
            let json: Value = serde_json::from_slice(&body).unwrap();
            assert!(json
                .as_array()
                .unwrap()
                .contains(&Value::String("default".into())));

            // Overview image.
            let (status, body) = get(
                &app,
                "/api/v1/datasets/route-test-a/views/standard/overview",
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert!(image::load_from_memory(&body).is_ok());

            // Unknown dataset view.
            let (status, body) =
                get(&app, "/api/v1/datasets/route-test-a/views/bogus/overview").await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            let json: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["error"]["code"], "unknown_dataset_view");

            // Unknown profile.
            let (status, _) = get(
                &app,
                "/api/v1/datasets/route-test-a/views/standard/overview?profile=nonexistent",
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST);

            // A valid chunk.
            let (status, body) = get(
                &app,
                "/api/v1/datasets/route-test-a/views/standard/chunks/default/0/0",
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let decoded = image::load_from_memory(&body).unwrap();
            assert_eq!(decoded.width(), crate::render::grid::CHUNK_SIZE as u32);

            // Structurally invalid chunk coordinate (not a number) -> 400.
            let (status, body) = get(
                &app,
                "/api/v1/datasets/route-test-a/views/standard/chunks/default/abc/0",
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            let json: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["error"]["code"], "invalid_chunk_coordinate");

            // Well-formed but out-of-grid chunk coordinate -> 404, not 400.
            let (status, body) = get(
                &app,
                "/api/v1/datasets/route-test-a/views/standard/chunks/default/999/999",
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            let json: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["error"]["code"], "image_chunk_not_found");

            // One amplitude trace (#181). The fixture's data is
            // `(row*300 + col) % 100`, so with 300 columns every column is
            // constant and trace 7 is a column of 7.0 across all 20 rows.
            let (status, body) = get(&app, "/api/v1/datasets/route-test-a/traces/7").await;
            assert_eq!(status, StatusCode::OK);
            let json: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["trace"], 7);
            assert_eq!(json["n_samples"], 20);
            let amplitude = json["amplitude"].as_array().unwrap();
            assert_eq!(amplitude.len(), 20);
            assert!(amplitude.iter().all(|v| v.as_f64() == Some(7.0)));

            // Structurally invalid trace index -> 400.
            let (status, body) = get(&app, "/api/v1/datasets/route-test-a/traces/abc").await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            let json: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["error"]["code"], "invalid_trace_index");

            // Well-formed but out-of-range trace index -> 404.
            let (status, body) = get(&app, "/api/v1/datasets/route-test-a/traces/300").await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            let json: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["error"]["code"], "trace_not_found");

            // Pages: index and viewer.
            let (status, body) = get(&app, "/").await;
            assert_eq!(status, StatusCode::OK);
            let html = String::from_utf8(body.to_vec()).unwrap();
            assert!(html.contains("route-test-a"));

            let (status, body) = get(&app, "/view/route-test-a").await;
            assert_eq!(status, StatusCode::OK);
            let html = String::from_utf8(body.to_vec()).unwrap();
            assert!(html.contains("route-test-a"));
            // The display adjustment switches itself off on exactly the
            // colormapped profiles, by this attribute.
            assert!(html.contains(r#"<option value="seismic" data-colormap "#));
            assert!(html.contains(r#"<option value="default" selected "#));
            assert_eq!(
                html.matches("data-colormap").count(),
                crate::render::profile::RenderProfile::built_in_profiles()
                    .iter()
                    .filter(|p| p.colormap.is_some())
                    .count()
            );

            let (status, _) = get(&app, "/view/does-not-exist").await;
            assert_eq!(status, StatusCode::NOT_FOUND);

            // Static assets are embedded, not proxied to a filesystem path.
            for asset in [
                "/static/leaflet.js",
                "/static/leaflet.css",
                "/static/app.css",
                "/static/ui.css",
                "/static/components.html",
                "/static/components.js",
                "/static/app.js",
                "/static/index.js",
                "/static/viewer.js",
                "/static/images/logo.svg",
                "/favicon.ico",
            ] {
                let (status, body) = get(&app, asset).await;
                assert_eq!(status, StatusCode::OK, "{asset}");
                assert!(!body.is_empty(), "{asset}");
            }
        });
    }

    #[test]
    #[serial_test::serial(netcdf)]
    fn topo_view_routes_render_and_expose_geometry() {
        // #168, end to end through HTTP: geometry, overview and chunk
        // routes for a radargram that has usable `elevation`/`depth`
        // axes, and the same routes refusing clearly (never falling back
        // to a standard render) for one that does not.
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            write_test_nc_with_topo_axes(&dir.path().join("a.nc"), "topo-a");
            write_test_nc(&dir.path().join("b.nc"), "topo-b"); // no elevation/depth
            let app = test_app(dir.path());

            // The geometry endpoint resolves and reports a taller raster
            // than the source, with one shift value per trace.
            let (status, body) = get(&app, "/api/v1/datasets/topo-a/views/topo/geometry").await;
            assert_eq!(status, StatusCode::OK);
            let json: Value = serde_json::from_slice(&body).unwrap();
            let source_height = json["source_height"].as_u64().unwrap();
            let raster_height = json["raster_height"].as_u64().unwrap();
            assert_eq!(source_height, 20);
            assert!(raster_height >= source_height, "{json}");
            let shift = json["shift"].as_array().unwrap();
            assert_eq!(shift.len(), 300, "one shift value per trace");
            assert!(json["fingerprint"].as_str().unwrap().len() > 0);
            assert_eq!(json["diagnostics"]["suspect"], false);

            // A second call returns the same (memoized) geometry.
            let (status2, body2) = get(&app, "/api/v1/datasets/topo-a/views/topo/geometry").await;
            assert_eq!(status2, StatusCode::OK);
            assert_eq!(body, body2);

            // The overview covers the corrected (taller) raster, not the
            // source shape: the source is narrower than the 512px overview
            // cap, so it is never upscaled and the overview comes back at
            // the corrected raster's exact height.
            let (status, body) = get(&app, "/api/v1/datasets/topo-a/views/topo/overview").await;
            assert_eq!(status, StatusCode::OK);
            let decoded = image::load_from_memory(&body).unwrap();
            assert_eq!(decoded.width(), 300);
            assert_eq!(decoded.height() as u64, raster_height);

            // A chunk at (0, 0) renders -- routing must have built its
            // grid from the corrected raster height, not the source one.
            let (status, body) = get(
                &app,
                "/api/v1/datasets/topo-a/views/topo/chunks/default/0/0",
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert!(image::load_from_memory(&body).is_ok());

            // The standard view is unaffected.
            let (status, _) = get(&app, "/api/v1/datasets/topo-a/views/standard/overview").await;
            assert_eq!(status, StatusCode::OK);

            // The cursor readout's elevation feedback: `/axes` carries the
            // file's own per-trace elevation alongside depth, in every
            // view, regardless of whether the topo checkbox is on.
            let (status, body) = get(&app, "/api/v1/datasets/topo-a/axes").await;
            assert_eq!(status, StatusCode::OK);
            let json: Value = serde_json::from_slice(&body).unwrap();
            let elevation = json["elevation"].as_array().unwrap();
            assert_eq!(elevation.len(), 300);
            let depth = json["depth"].as_array().unwrap();
            assert_eq!(depth.len(), 20);

            // A radargram with no elevation/depth axes refuses clearly,
            // on every topo route, rather than silently rendering
            // standard content under the topo URL.
            for path in [
                "/api/v1/datasets/topo-b/views/topo/geometry",
                "/api/v1/datasets/topo-b/views/topo/overview",
                "/api/v1/datasets/topo-b/views/topo/chunks/default/0/0",
            ] {
                let (status, body) = get(&app, path).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
                let json: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(json["error"]["code"], "topo_unavailable", "{path}");
            }

            // An unknown view name is still a 400, not confused with topo.
            let (status, _) = get(&app, "/api/v1/datasets/topo-a/views/bogus/overview").await;
            assert_eq!(status, StatusCode::BAD_REQUEST);

            // The window's two bounds do different things (#168), which the
            // resolved geometry has to show: the cap clamps the top, the
            // floor crops the bottom, and neither is the other. Resolved
            // directly here rather than through an override edit, so this
            // stays about the geometry rather than about the write path
            // (which `auth_routes_tests` covers).
            use crate::render::topo::{resolve_topo_geometry, ElevationRange};
            let elevation: Vec<f64> = (0..300)
                .map(|i| 100.0 + (i as f64 * 0.1).sin() * 2.0)
                .collect();
            let depth: Vec<f32> = (0..20).map(|i| i as f32 * 0.1).collect();

            let plain = resolve_topo_geometry(
                Some(&elevation),
                Some(&depth),
                300,
                20,
                ElevationRange::NONE,
            )
            .unwrap();

            // A cap below every surface flattens them all: one elevation,
            // so no shear at all and a raster exactly the source's height.
            let capped = resolve_topo_geometry(
                Some(&elevation),
                Some(&depth),
                300,
                20,
                ElevationRange {
                    min: None,
                    max: Some(97.0),
                },
            )
            .unwrap();
            assert_eq!(capped.elevation_top, 97.0);
            assert_eq!(capped.raster_height, 20);
            assert_eq!(capped.diagnostics.clamped_count, 300);

            // A floor just under the top crops the raster without moving
            // any trace off its position.
            let floored = resolve_topo_geometry(
                Some(&elevation),
                Some(&depth),
                300,
                20,
                ElevationRange {
                    min: Some(plain.elevation_top - 1.0),
                    max: None,
                },
            )
            .unwrap();
            assert!(floored.raster_height < plain.raster_height);
            assert_eq!(floored.shift, plain.shift, "a floor moves no trace");
            assert_eq!(floored.diagnostics.clamped_count, 0);
            assert!(floored.diagnostics.cropped_rows > 0);
        });
    }

    #[test]
    #[serial_test::serial(netcdf)]
    fn index_page_renders_lazy_overview_thumbnails() {
        // #121 requires an ~512px overview per catalog entry, and names
        // loading="lazy" as the mechanism bounding initial render work.
        // Both were missing when M7 was first reported complete, so they
        // are pinned here rather than left to visual inspection.
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            write_test_nc(&dir.path().join("a.nc"), "thumb-test-a");
            let app = test_app(dir.path());

            let (status, body) = get(&app, "/").await;
            assert_eq!(status, StatusCode::OK);
            let html = String::from_utf8(body.to_vec()).unwrap();

            assert!(
                html.contains(
                    "/api/v1/projects/default/datasets/thumb-test-a/views/standard/overview"
                ),
                "index must embed the overview image URL"
            );
            assert!(
                html.contains("loading=\"lazy\""),
                "overview images must be lazily loaded"
            );
            // The viewer's back-link targets /#card-{id}; the anchor has to
            // survive a restructuring of the list.
            assert!(
                html.contains("id=\"card-thumb-test-a\""),
                "per-entry anchor must be preserved"
            );
            assert!(
                html.contains("/static/app.css"),
                "first-party stylesheet must be linked"
            );
            assert!(
                html.contains("/static/images/logo.svg"),
                "logo must be shown beside the wordmark in the shared header"
            );
        });
    }

    #[test]
    #[serial_test::serial(netcdf)]
    fn index_page_render_profile_switcher_propagates_to_links() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            write_test_nc(&dir.path().join("a.nc"), "profile-test-a");
            let app = test_app(dir.path());

            let (status, body) = get(&app, "/?profile=positive").await;
            assert_eq!(status, StatusCode::OK);
            let html = String::from_utf8(body.to_vec()).unwrap();
            // The chosen profile propagates to both the thumbnail source
            // and the card's own link, so opening a radargram keeps the
            // profile the index was browsing in.
            assert!(html.contains(
                "/api/v1/projects/default/datasets/profile-test-a/views/standard/overview?profile=positive"
            ));
            assert!(html.contains("/p/default/view/profile-test-a?profile=positive"));
            assert!(
                html.contains("value=\"positive\" selected"),
                "the switcher must reflect the active profile"
            );
            // The file and when it was processed are among the facts shown
            // for the chosen radargram, not in the list.
            assert!(html.contains("<dt>File</dt>"));

            // A name nothing answers to -- a project profile deleted since
            // the link was made (#183) -- falls back, rather than leaving a
            // page with nothing on it to choose another.
            let (status, body) = get(&app, "/?profile=nonexistent").await;
            assert_eq!(status, StatusCode::OK);
            let html = String::from_utf8(body.to_vec()).unwrap();
            assert!(html.contains("value=\"default\" selected"));
            assert!(!html.contains("nonexistent"));
        });
    }

    #[test]
    #[serial_test::serial(netcdf)]
    fn track_attributes_and_group_routes() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            write_test_nc_with_track(&dir.path().join("a.nc"), "track-a", Some("shared-group"));
            write_test_nc_with_track(&dir.path().join("b.nc"), "track-b", Some("shared-group"));
            write_test_nc_with_track(&dir.path().join("c.nc"), "track-c", None);
            let app = test_app(dir.path());

            // This radargram's own track.
            let (status, body) = get(&app, "/api/v1/datasets/track-a/track").await;
            assert_eq!(status, StatusCode::OK);
            let json: Value = serde_json::from_slice(&body).unwrap();
            let segments = json["segments"].as_array().unwrap();
            assert!(!segments.is_empty());
            let first_vertex = &segments[0]["vertices"][0];
            assert!(first_vertex["lon"].as_f64().is_some());
            assert!(first_vertex["lat"].as_f64().is_some());

            // Full raw attribute set, for the metadata dialog, plus the
            // curated display entries built from it.
            let (status, body) = get(&app, "/api/v1/datasets/track-a/attributes").await;
            assert_eq!(status, StatusCode::OK);
            let json: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["raw"]["ridal_radargram_id"], "track-a");
            assert_eq!(json["raw"]["crs"], "EPSG:32633");
            let entries = json["entries"].as_array().unwrap();
            assert!(
                entries
                    .iter()
                    .any(|e| e["label"] == "CRS" && e["value"] == "EPSG:32633"),
                "{entries:?}"
            );
            // The revision checksum is server-computed, never a file
            // attribute, so it must still show up as a curated entry.
            assert!(
                entries.iter().any(|e| e["label"] == "Revision"),
                "{entries:?}"
            );
            // The fixture writes no original_filepaths attribute; the
            // dedicated field must still be present (as an empty array),
            // not missing or an error.
            assert_eq!(json["original_filepaths"].as_array().unwrap().len(), 0);

            // The `/axes` route degrades each axis to null independently
            // when the fixture never wrote distance/twtt/depth/elevation.
            let (status, body) = get(&app, "/api/v1/datasets/track-a/axes").await;
            assert_eq!(status, StatusCode::OK);
            let json: Value = serde_json::from_slice(&body).unwrap();
            assert!(json["distance"].is_null());
            assert!(json["twtt"].is_null());
            assert!(json["depth"].is_null());
            assert!(json["elevation"].is_null());

            // Group tracks: both group members present, the ungrouped one absent.
            let (status, body) = get(&app, "/api/v1/groups/shared-group/tracks").await;
            assert_eq!(status, StatusCode::OK);
            let json: Value = serde_json::from_slice(&body).unwrap();
            let obj = json.as_object().unwrap();
            assert!(obj.contains_key("track-a"));
            assert!(obj.contains_key("track-b"));
            assert!(!obj.contains_key("track-c"));
            assert!(obj["track-a"]["track"]["segments"].is_array());

            // An empty/unknown group is an empty object, not an error.
            let (status, body) = get(&app, "/api/v1/groups/no-such-group/tracks").await;
            assert_eq!(status, StatusCode::OK);
            let json: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json.as_object().unwrap().len(), 0);

            // The reserved "no group" sentinel matches ungrouped entries
            // specifically -- not a literal group id -- so track-c (the
            // only ungrouped member of this catalog) is the one that
            // shows up here.
            let (status, body) = get(&app, &format!("/api/v1/groups/{NO_GROUP_ID}/tracks")).await;
            assert_eq!(status, StatusCode::OK);
            let json: Value = serde_json::from_slice(&body).unwrap();
            let obj = json.as_object().unwrap();
            assert!(obj.contains_key("track-c"));
            assert!(!obj.contains_key("track-a"));
            assert!(!obj.contains_key("track-b"));
        });
    }

    #[test]
    #[serial_test::serial(netcdf)]
    fn a_card_shows_the_track_length_when_the_file_has_one() {
        // #319. The fixture's eastings step by 1 m over 50 traces, so the
        // one track segment is 49 m long.
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            write_test_nc_with_track(&dir.path().join("a.nc"), "with-track", None);
            write_test_nc(&dir.path().join("b.nc"), "no-track");
            let app = test_app(dir.path());

            let (status, body) = get(&app, "/api/v1/datasets").await;
            assert_eq!(status, StatusCode::OK);
            let json: Value = serde_json::from_slice(&body).unwrap();
            let entries = json["entries"].as_array().unwrap();
            let by_id = |id: &str| {
                entries
                    .iter()
                    .find(|e| e["radargram_id"] == id)
                    .unwrap_or_else(|| panic!("no entry {id}"))
            };
            assert_eq!(by_id("with-track")["track_length_m"], 49.0);
            // No coordinates, so no claim about length rather than a 0.
            assert!(by_id("no-track")["track_length_m"].is_null());

            // And its row says it, in metres below a kilometre.
            let (status, body) = get(&app, "/").await;
            assert_eq!(status, StatusCode::OK);
            let html = String::from_utf8(body.to_vec()).unwrap();
            assert!(html.contains("<dt>Track length</dt>"), "{html}");
            assert!(html.contains("49.0 m"), "{html}");
        });
    }

    #[test]
    #[serial_test::serial(netcdf)]
    fn index_page_gives_ungrouped_entries_a_map_like_any_group() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            write_test_nc_with_track(&dir.path().join("a.nc"), "grouped-a", Some("Some Group"));
            write_test_nc_with_track(&dir.path().join("b.nc"), "ungrouped-b", None);
            let app = test_app(dir.path());

            let (status, body) = get(&app, "/").await;
            assert_eq!(status, StatusCode::OK);
            let html = String::from_utf8(body.to_vec()).unwrap();

            assert!(html.contains(">Ungrouped<"), "{html}");
            // On the map like a named group, under the reserved sentinel
            // id, which entries_in_group and group_tracks both already
            // resolve to "no group".
            assert!(
                html.contains(&format!("data-group=\"{NO_GROUP_ID}\"")),
                "{html}"
            );

            let (status, body) = get(&app, &format!("/api/v1/groups/{NO_GROUP_ID}/tracks")).await;
            assert_eq!(status, StatusCode::OK);
            let json: Value = serde_json::from_slice(&body).unwrap();
            assert!(json.as_object().unwrap().contains_key("ungrouped-b"));
        });
    }

    #[test]
    #[serial_test::serial(netcdf)]
    fn index_page_drops_the_ungrouped_heading_when_nothing_is_grouped() {
        // #369: with no groups at all, "Ungrouped" is every radargram, so
        // the name says nothing and its Download repeats the catalog-wide
        // one. It can still be folded.
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            write_test_nc(&dir.path().join("a.nc"), "solo-ungrouped");
            let app = test_app(dir.path());

            let (status, body) = get(&app, "/").await;
            assert_eq!(status, StatusCode::OK);
            let html = String::from_utf8(body.to_vec()).unwrap();
            assert!(!html.contains(">Ungrouped<"), "{html}");
            assert!(!html.contains("download-menu-group-"), "{html}");
            assert!(html.contains("download-menu-catalog"), "{html}");
            assert!(html.contains(">All radargrams</button>"), "{html}");

            // One named group brings the heading and both menus back.
            write_test_nc_with_track(&dir.path().join("b.nc"), "grouped-b", Some("Some Group"));
            let app = test_app(dir.path());
            let (_, body) = get(&app, "/").await;
            let html = String::from_utf8(body.to_vec()).unwrap();
            assert!(html.contains(">Ungrouped<"), "{html}");
            assert!(html.contains("download-menu-group-"), "{html}");
        });
    }

    #[test]
    #[serial_test::serial(netcdf)]
    fn a_replaced_catalog_is_what_later_requests_see() {
        // The point of the whole change: the catalog a request works
        // against is read at request time, not fixed at startup.
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            write_test_nc(&dir.path().join("a.nc"), "first");
            let (app, state) = test_app_with_state(dir.path(), 1);

            let (status, body) = get(&app, "/api/v1/datasets").await;
            assert_eq!(status, StatusCode::OK);
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["entries"].as_array().unwrap().len(), 1);
            assert_eq!(body["entries"][0]["radargram_id"], "first");

            // A second radargram appears on disk after startup, which today
            // would need a restart to notice.
            write_test_nc(&dir.path().join("b.nc"), "second");
            let catalog = crate::server::catalog::Catalog::discover(&state.roots[0].path);
            assert_eq!(catalog.entries.len(), 2, "the rediscovery found both");
            let services = state.catalog().open_radargrams();
            state.replace_catalog(catalog, services);

            let (status, body) = get(&app, "/api/v1/datasets").await;
            assert_eq!(status, StatusCode::OK);
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let ids: Vec<&str> = body["entries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["radargram_id"].as_str().unwrap())
                .collect();
            assert_eq!(ids, vec!["first", "second"]);
        });
    }

    #[test]
    #[serial_test::serial(netcdf)]
    fn one_snapshot_answers_for_both_the_entry_and_its_render_service() {
        // Two locks taken in a fixed order prevent deadlock, not tearing.
        // With one each, a reader could take the catalog from one
        // generation and the render service from the next -- rendering a
        // radargram at the wrong shape, or being told a freshly added one
        // is unavailable. One snapshot answers both, so the pair is always
        // from one generation.
        let dir = tempfile::tempdir().unwrap();
        write_test_nc(&dir.path().join("a.nc"), "first");
        let (_app, state) = test_app_with_state(dir.path(), 1);

        let before = state.catalog();
        assert!(before.find_entry("first").is_some());
        assert!(before.radargram("first").is_some());

        // A swap to a catalog that has an entry but no service for it,
        // which is what a torn read would synthesise out of two good
        // generations.
        state.replace_catalog(
            crate::server::catalog::Catalog::default(),
            std::collections::HashMap::new(),
        );

        // The old snapshot still agrees with itself.
        assert!(before.find_entry("first").is_some());
        assert!(before.radargram("first").is_some());
        // And so does the new one.
        let after = state.catalog();
        assert!(after.find_entry("first").is_none());
        assert!(after.radargram("first").is_none());
    }

    #[test]
    #[serial_test::serial(netcdf)]
    fn a_snapshot_taken_before_a_swap_stays_usable_after_it() {
        // What `Arc<Catalog>` buys over cloning the entries out: a handler
        // that took a snapshot keeps working against it, so a page cannot
        // be built half from one catalog and half from the next.
        let dir = tempfile::tempdir().unwrap();
        write_test_nc(&dir.path().join("a.nc"), "first");
        let (_app, state) = test_app_with_state(dir.path(), 1);

        let before = state.catalog();
        state.replace_catalog(
            crate::server::catalog::Catalog::default(),
            std::collections::HashMap::new(),
        );

        assert_eq!(before.entries.len(), 1, "the old snapshot is intact");
        assert!(state.catalog().entries.is_empty(), "the new one is empty");
    }

    #[test]
    #[serial_test::serial(netcdf)]
    fn concurrent_requests_for_one_chunk_render_it_only_once() {
        // #119 requires that concurrent requests generate an item only
        // once. Nothing implements that explicitly -- it falls out of the
        // per-radargram Mutex plus the cache re-check at the top of
        // get_or_render_chunk: whichever request wins the lock renders and
        // inserts, and the ones queued behind it find the result already
        // cached. This pins that property so a future change to the
        // locking cannot quietly reintroduce duplicate rendering.
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            write_test_nc(&dir.path().join("a.nc"), "dup-test");
            let (app, state) = test_app_with_state(dir.path(), 8);

            let uri = "/api/v1/datasets/dup-test/views/standard/chunks/default/0/0";
            let mut handles = Vec::new();
            for _ in 0..8 {
                let app = app.clone();
                handles.push(tokio::spawn(async move { get(&app, uri).await }));
            }
            let mut responses = Vec::new();
            for handle in handles {
                responses.push(handle.await.unwrap());
            }

            let first = responses[0].1.clone();
            for (status, body) in &responses {
                assert_eq!(*status, StatusCode::OK);
                assert_eq!(body, &first, "concurrent renders disagreed");
            }

            let radargram = state.catalog().radargram("dup-test").unwrap();
            let service = radargram.service.lock().unwrap();
            assert_eq!(
                service.cache_len(),
                1,
                "the same chunk was rendered and cached more than once"
            );
        });
    }

    #[test]
    #[serial_test::serial(netcdf)]
    fn only_an_overview_build_waits_for_a_build_permit() {
        // #301: builds are bounded separately from renders, and a cached
        // overview must not queue behind them. With the one build permit
        // held elsewhere, a cached overview is still answered, and an
        // uncached one waits until the permit comes back.
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            write_test_nc(&dir.path().join("a.nc"), "builds");
            let (app, state) = test_app_with_state(dir.path(), 4);
            assert_eq!(crate::server::render_service::overview_build_permits(4), 1);
            let cached = "/api/v1/datasets/builds/views/standard/overview";
            let uncached = "/api/v1/datasets/builds/views/standard/overview?profile=seismic";
            assert_eq!(get(&app, cached).await.0, StatusCode::OK);

            let held = state
                .render_config()
                .overview_builds
                .acquire_owned()
                .await
                .unwrap();
            let hit = tokio::time::timeout(std::time::Duration::from_secs(10), get(&app, cached))
                .await
                .expect("a cached overview waited for a build permit");
            assert_eq!(hit.0, StatusCode::OK);

            let app2 = app.clone();
            let build = tokio::spawn(async move { get(&app2, uncached).await });
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            assert!(!build.is_finished(), "a build ran without a build permit");
            drop(held);
            assert_eq!(build.await.unwrap().0, StatusCode::OK);
        });
    }

    #[test]
    #[serial_test::serial(netcdf)]
    fn radargrams_open_their_files_on_demand_and_only_up_to_the_cap() {
        // #306: no file is held open from startup, and the reader pool
        // closes the least recently used beyond its cap. A closed one
        // reopens on its next render.
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            for id in ["r-a", "r-b", "r-c"] {
                write_test_nc(&dir.path().join(format!("{id}.nc")), id);
            }
            let config = RenderServiceConfig {
                open_readers: crate::server::render_service::ReaderPool::new(2),
                ..RenderServiceConfig::default().with_n_workers(1)
            };
            let state = Arc::new(
                AppState::build_with_project(dir.path(), &config, None, AccessOptions::default())
                    .unwrap(),
            );
            let app = build_router(state.clone());
            let open = |id: &str| {
                let radargram = state.catalog().radargram(id).unwrap();
                let service = radargram.service.lock().unwrap();
                service.has_open_reader()
            };
            for id in ["r-a", "r-b", "r-c"] {
                assert!(!open(id), "{id} was opened at startup");
            }

            for id in ["r-a", "r-b", "r-c"] {
                let uri = format!("/api/v1/datasets/{id}/views/standard/chunks/default/0/0");
                assert_eq!(get(&app, &uri).await.0, StatusCode::OK);
            }
            assert_eq!(state.render_config().open_readers.len(), 2);
            assert!(!open("r-a"), "the least recently used was not closed");
            assert!(open("r-b") && open("r-c"));

            let uri = "/api/v1/datasets/r-a/views/standard/chunks/default/1/0";
            assert_eq!(get(&app, uri).await.0, StatusCode::OK);
            assert!(open("r-a"), "a closed radargram did not reopen");
            assert!(!open("r-b"));
        });
    }

    #[test]
    #[serial_test::serial(netcdf)]
    fn a_single_render_worker_still_serves_every_request() {
        // The permit semaphore is sized from --n-workers; at 1 it fully
        // serialises rendering. Everything must still be served (just
        // slower) rather than deadlocking or timing out into a 503.
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            write_test_nc(&dir.path().join("a.nc"), "one-worker");
            let (app, _state) = test_app_with_state(dir.path(), 1);

            let uris = [
                "/api/v1/datasets/one-worker/views/standard/chunks/default/0/0",
                "/api/v1/datasets/one-worker/views/standard/chunks/default/1/0",
                "/api/v1/datasets/one-worker/views/standard/overview",
            ];
            let mut handles = Vec::new();
            for uri in uris {
                let app = app.clone();
                handles.push(tokio::spawn(async move { get(&app, uri).await }));
            }
            for handle in handles {
                let (status, body) = handle.await.unwrap();
                assert_eq!(status, StatusCode::OK);
                assert!(!body.is_empty());
            }
        });
    }

    #[test]
    #[serial_test::serial(netcdf)]
    fn one_unreadable_file_does_not_break_the_whole_catalog_at_startup() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("garbage.nc"), b"not a netcdf file").unwrap();
            write_test_nc(&dir.path().join("good.nc"), "still-works");

            let app = test_app(dir.path());
            let (status, body) = get(&app, "/api/v1/datasets").await;
            assert_eq!(status, StatusCode::OK);
            let json: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["entries"].as_array().unwrap().len(), 1);
            assert!(!json["warnings"].as_array().unwrap().is_empty());

            let (status, _) =
                get(&app, "/api/v1/datasets/still-works/views/standard/overview").await;
            assert_eq!(status, StatusCode::OK);
        });
    }
}

/// What stops `docs/reference/http-api.md` drifting from the routers. Its
/// tables are rendered from the OpenAPI description (#330), which every route
/// registered through `project_api` and `site::site_api` is in by
/// construction. These catch what that cannot: an `/api` route registered by
/// hand with `.route()`, a hand-written row, and a section with no table.
#[cfg(test)]
mod http_reference_tests {
    use std::collections::BTreeSet;

    type Endpoint = (String, String);

    /// `(METHOD, path)` for every `/api` route in the router a `marker`
    /// names, read from that module's source. The router offers no way to
    /// list its routes at runtime.
    fn routes_in(source: &str, marker: &str) -> BTreeSet<Endpoint> {
        let start = source.find(marker).unwrap();
        let end = start + source[start..].find("\n}\n").unwrap();
        let mut rest = &source[start..end];
        let mut endpoints = BTreeSet::new();
        while let Some(at) = rest.find(".route(") {
            rest = &rest[at + ".route(".len()..];
            let open = rest.find('"').unwrap();
            let close = open + 1 + rest[open + 1..].find('"').unwrap();
            let path = &rest[open + 1..close];
            // The handlers run to the parenthesis that closes `.route(`.
            let mut depth = 1;
            let mut stop = close;
            for (i, c) in rest[close..].char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    stop = close + i;
                    break;
                }
            }
            let handlers = &rest[close..stop];
            if path.starts_with("/api/") {
                for method in ["get", "post", "put", "delete", "patch"] {
                    let called = handlers.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
                    if called.clone().any(|word| word == method) {
                        endpoints.insert((method.to_uppercase(), path.to_string()));
                    }
                }
            }
            rest = &rest[stop..];
        }
        endpoints
    }

    /// Both routers: the single-project one in this file, and the site's
    /// `build_site_router`, whose `/api/v1/projects/{key}/…` routes a site
    /// adds. The project-relative routes it delegates to the fallback are
    /// the ones documented from `app.rs` above.
    fn routed() -> BTreeSet<Endpoint> {
        let mut endpoints = routes_in(include_str!("app.rs"), "pub fn build_router");
        endpoints.extend(routes_in(
            include_str!("site.rs"),
            "pub fn build_site_router",
        ));
        endpoints
    }

    fn page() -> String {
        let page = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("docs")
            .join("reference")
            .join("http-api.md");
        std::fs::read_to_string(page).unwrap()
    }

    /// `(METHOD, path)` for every hand-written table row in the reference
    /// page.
    fn documented() -> BTreeSet<Endpoint> {
        page()
            .lines()
            .filter(|line| line.starts_with("| `"))
            .map(|line| {
                let cells: Vec<&str> = line.split('|').map(|cell| cell.trim()).collect();
                (
                    cells[1].trim_matches('`').to_string(),
                    cells[2].trim_matches('`').to_string(),
                )
            })
            .collect()
    }

    /// `(METHOD, path)` for every operation in the OpenAPI description,
    /// both as the spec writes it and, for a project's, in the project's
    /// own shape (`/api/v1/datasets`) that `build_router` and the page use.
    fn described() -> BTreeSet<Endpoint> {
        let spec = serde_json::to_value(super::super::openapi::spec()).unwrap();
        let mut endpoints = BTreeSet::new();
        for (path, item) in spec["paths"].as_object().unwrap() {
            for method in item.as_object().unwrap().keys() {
                if method == "parameters" {
                    continue;
                }
                let method = method.to_uppercase();
                if let Some(rest) = path.strip_prefix(super::super::openapi::PROJECT_PREFIX) {
                    endpoints.insert((method.clone(), format!("/api/v1{rest}")));
                }
                endpoints.insert((method, path.clone()));
            }
        }
        endpoints
    }

    /// Every `/api` route is described, so the page renders it. Only one is
    /// registered by hand: `/api/v1/health`, which `build_router` answers
    /// for a project on its own, and the spec describes where a site
    /// answers it.
    #[test]
    fn every_api_route_is_described() {
        let routed = routed();
        assert!(
            routed.contains(&("GET".to_string(), "/api/v1/health".to_string())),
            "the route parser no longer finds build_router's health route: {routed:?}"
        );
        let described = described();
        let undescribed: Vec<_> = routed.difference(&described).collect();
        assert!(
            undescribed.is_empty(),
            "registered with .route() but in no #[utoipa::path]: {undescribed:?}. \
             Annotate the handler and register it through project_api or site_api."
        );
        let rows = documented();
        assert!(
            rows.is_empty(),
            "docs/reference/http-api.md has hand-written rows, which the generated \
             tables replace: {rows:?}"
        );
    }

    /// Each tag in the OpenAPI description is a section of the page, and
    /// is rendered there by an `http-endpoints` directive. The docs build
    /// fails on a directive naming a tag that does not exist.
    #[test]
    fn the_http_reference_renders_every_tag() {
        let spec = serde_json::to_value(super::super::openapi::spec()).unwrap();
        let page = page();
        let mut missing = BTreeSet::new();
        for item in spec["paths"].as_object().unwrap().values() {
            for operation in item.as_object().unwrap().values() {
                for tag in operation["tags"].as_array().into_iter().flatten() {
                    let tag = tag.as_str().unwrap();
                    if !page.contains(&format!(":::{{http-endpoints}} {tag}\n")) {
                        missing.insert(tag.to_string());
                    }
                }
            }
        }
        assert!(
            missing.is_empty(),
            "docs/reference/http-api.md has no `:::{{http-endpoints}} TAG` for {missing:?}"
        );
    }
}
