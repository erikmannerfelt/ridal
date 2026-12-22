//! HTTP-level tests for roles and download scopes in a project (#131), and
//! for signing in to the site that serves it (#214).
//!
//! Driven through the real site router with `ServiceExt::oneshot`, so the
//! status codes, cookies and error envelopes are the ones a browser will
//! actually see -- and so the site's identity resolution and the project's
//! middleware are both in the path, which is where every one of these
//! decisions is actually made.
//!
//! Each test serves one project, [`PROJECT`], from a site. Requests are
//! written in the project's own shape -- `/api/v1/datasets`,
//! `/view/line-01` -- and [`scoped`] puts them under the project's key, the
//! way the page's base URLs do; the site's own routes pass through.
//!
//! Every test builds an `AppState`, which creates and opens a NetCDF.
//! netcdf-c is not thread-safe, so they carry the same
//! `#[serial_test::serial(netcdf)]` guard as the tests in `app.rs`.

use std::path::Path as StdPath;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use tower::ServiceExt;

use super::app::{AccessOptions, AppState};
use super::site::{build_site_router, SiteState};
use super::test_support::{
    self, cookie_pair, password, password_hash, send, sign_in, write_test_nc, Response,
};
use crate::identity::{ProjectKey, UserId};
use crate::project::members;
use crate::project::roles::{DownloadScope, Role};
use crate::project::Project;
use crate::server::render_service::RenderServiceConfig;
use crate::site::accounts::{self, bulk, invite::Invite, Account};
use crate::site::Site;

const RADARGRAM: &str = "line-01";

/// The one project every test serves.
pub(super) const PROJECT: &str = "glac";

/// The project's directory, inside the site at `root`.
pub(super) fn project_root(root: &StdPath) -> std::path::PathBuf {
    root.join(crate::site::PROJECTS_DIR).join(PROJECT)
}

/// Where the project keeps everything Ridal owns, since #187 moved it out of
/// the project root. Tests reach past the API to assert on files on disk --
/// the layout is part of the contract -- so they need the same answer the
/// code has.
pub(super) fn data(root: &StdPath) -> std::path::PathBuf {
    project_root(root).join(crate::project::DEFAULT_DATA_DIR)
}

/// Where a freshly initialized project keeps its radargrams, and where an
/// upload from the browser lands.
pub(super) fn radargrams(root: &StdPath) -> std::path::PathBuf {
    data(root).join(crate::project::DEFAULT_RADARGRAM_DIR)
}

pub(super) fn id(name: &str) -> UserId {
    UserId::new(name).unwrap()
}

pub(super) fn project_key() -> ProjectKey {
    ProjectKey::new(PROJECT).unwrap()
}

/// Someone in these tests: a site account, and their membership in the
/// project. An `admin` is a server administrator as well, since managing
/// accounts belongs to one.
#[derive(Clone)]
pub(super) struct User {
    pub(super) name: UserId,
    pub(super) role: Role,
    pub(super) download: DownloadScope,
    pub(super) password_hash: Option<String>,
    pub(super) invite: Option<Invite>,
}

impl User {
    pub(super) fn new(name: UserId, role: Role, download: DownloadScope) -> Self {
        Self {
            name,
            role,
            download,
            password_hash: None,
            invite: None,
        }
    }

    fn account(&self) -> Account {
        let mut account = Account::new(self.name.clone(), self.role == Role::Admin);
        account.password_hash = self.password_hash.clone();
        account.invite = self.invite.clone();
        account
    }
}

/// The project's people and its access policy.
#[derive(Default)]
pub(super) struct UserSet {
    pub(super) require_auth_to_read: bool,
    pub(super) anonymous_download: DownloadScope,
    pub(super) users: Vec<User>,
}

/// An activated account. The hash is passed in so a test with several
/// accounts pays for Argon2id once rather than once per person.
pub(super) fn activated(name: &str, role: Role, download: DownloadScope, hash: &str) -> User {
    let mut user = User::new(id(name), role, download);
    user.password_hash = Some(hash.to_string());
    user
}

/// A site holding the one project, empty, for a test to fill before it
/// builds a server over it with [`site_router`].
pub(super) fn new_site() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let site = Site::init(dir.path(), Some("test")).unwrap();
    site.create_project(&project_key(), Some("test"), None)
        .unwrap();
    dir
}

/// The project, as the site opens it.
pub(super) fn open_project(root: &StdPath) -> Project {
    Site::open(root).unwrap().project(&project_key()).unwrap()
}

/// A boolean of the viewer's config (`window.RIDAL_VIEWER`).
fn viewer_flag(page: &str, key: &str) -> bool {
    super::interp_routes_tests::viewer_config(page)
        .and_then(|config| config[key].as_bool())
        .unwrap_or_else(|| panic!("the viewer config has no `{key}`: {page}"))
}

/// A site with one project, holding one radargram, and the given people.
fn app_with(users: Vec<User>) -> (tempfile::TempDir, Router) {
    app_with_set(UserSet {
        users,
        ..UserSet::default()
    })
}

fn app_with_set(set: UserSet) -> (tempfile::TempDir, Router) {
    app_with_set_and_access(set, AccessOptions::default())
}

fn app_with_set_and_access(set: UserSet, access: AccessOptions) -> (tempfile::TempDir, Router) {
    let dir = new_site();
    write_test_nc(&radargrams(dir.path()).join("line-01.nc"), RADARGRAM);
    write_people(dir.path(), &set);
    let router = site_router(dir.path(), access);
    (dir, router)
}

/// Write `set` as the site's accounts and the project's memberships.
pub(super) fn write_people(root: &StdPath, set: &UserSet) {
    let site = Site::open(root).unwrap();
    if !set.users.is_empty() {
        accounts::update(site.store(), |accounts| {
            accounts.users = set.users.iter().map(User::account).collect();
            Ok(())
        })
        .unwrap();
    }
    let project = site.project(&project_key()).unwrap();
    members::update(project.documents(), |members| {
        members.require_auth_to_read = set.require_auth_to_read;
        members.anonymous_download = set.anonymous_download;
        members.members = set
            .users
            .iter()
            .map(|user| members::Member::new(user.name.clone(), user.role, user.download))
            .collect();
        Ok(())
    })
    .unwrap();
}

/// A server over the site at `root`, as `ridal server start` builds one.
pub(super) fn site_router(root: &StdPath, access: AccessOptions) -> Router {
    site_router_processing(
        root,
        access,
        crate::server::processing::ProcessingConfig::default(),
    )
}

/// [`site_router`], processing with `processing`.
pub(super) fn site_router_processing(
    root: &StdPath,
    access: AccessOptions,
    processing: crate::server::processing::ProcessingConfig,
) -> Router {
    let site = Site::open(root).unwrap();
    build_site_router(SiteState::new(
        site,
        access,
        RenderServiceConfig::default(),
        processing,
    ))
}

/// A `ridal gui` over the project at `root`, served at `/p/default/`.
pub(super) fn gui_router(root: &StdPath, access: AccessOptions) -> Router {
    let project = Project::discover(root).unwrap();
    let state =
        AppState::build_with_project(root, &RenderServiceConfig::default(), project, access)
            .unwrap();
    build_site_router(SiteState::local(
        state,
        crate::server::processing::ProcessingConfig::default(),
    ))
}

/// Put a project-relative path under [`PROJECT`]'s key, as the page's base
/// URLs do. The site's own routes, and a path already under a key, are left
/// as they are.
pub(super) fn scoped(uri: &str) -> String {
    const SITE: [&str; 10] = [
        "/api/v1/auth/",
        "/api/v1/accounts",
        "/api/v1/site",
        "/api/v1/projects",
        "/api/v1/health",
        "/login",
        "/invite/",
        "/static/",
        "/favicon.ico",
        "/p/",
    ];
    if SITE.iter().any(|prefix| uri.starts_with(prefix)) {
        uri.to_string()
    } else if let Some(rest) = uri.strip_prefix("/api/v1/") {
        format!("/api/v1/projects/{PROJECT}/{rest}")
    } else {
        format!("/p/{PROJECT}{uri}")
    }
}

pub(super) fn request(
    method: &str,
    uri: &str,
    session: Option<&str>,
) -> axum::http::request::Builder {
    test_support::request(method, &scoped(uri), session)
}

pub(super) async fn get(app: &Router, uri: &str, session: Option<&str>) -> Response {
    send(
        app,
        request("GET", uri, session).body(Body::empty()).unwrap(),
    )
    .await
}

/// A POST carrying `If-Match`, for the routes that take a precondition.
async fn post_with_if_match(
    app: &Router,
    uri: &str,
    body: &Value,
    etag: &str,
    session: Option<&str>,
) -> Response {
    send(
        app,
        request("POST", uri, session)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::IF_MATCH, etag)
            .body(Body::from(body.to_string()))
            .unwrap(),
    )
    .await
}

pub(super) async fn post(app: &Router, uri: &str, body: &Value, session: Option<&str>) -> Response {
    send(
        app,
        request("POST", uri, session)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
    )
    .await
}

pub(super) async fn put(app: &Router, uri: &str, body: &Value, session: Option<&str>) -> Response {
    send(
        app,
        request("PUT", uri, session)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
    )
    .await
}

pub(super) async fn delete(app: &Router, uri: &str, session: Option<&str>) -> Response {
    send(
        app,
        request("DELETE", uri, session).body(Body::empty()).unwrap(),
    )
    .await
}

/// The caller's role in the project, as its settings report it.
async fn role_of(app: &Router, session: Option<&str>) -> Value {
    get(app, "/api/v1/settings", session).await.body["role"].clone()
}

fn document(key: &str) -> Value {
    json!({
        "key": key,
        "features": [{
            "type": "Feature",
            "geometry": {"type": "LineString", "coordinates": [[5.0, 2.0], [30.0, 3.0]]},
            "properties": {"id": "f-0001", "label": "bed"}
        }]
    })
}

fn interpretation_uri(user: &str) -> String {
    format!("/api/v1/datasets/{RADARGRAM}/interpretations/{user}")
}

// ---------------------------------------------------------------------------

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_invite_is_the_only_way_a_password_is_ever_set() {
    // The whole account lifecycle, end to end: an administrator exists
    // (created from the command line, simulated here by writing the file),
    // creates an account, hands over a link, and the link is what sets the
    // password. No password is ever known to two people.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![activated(
        "erik",
        Role::Admin,
        DownloadScope::All,
        &hash,
    )]);
    let admin = sign_in(&app, "erik").await;

    let created = post(
        &app,
        "/api/v1/accounts",
        &json!({"name": "student", "project": PROJECT, "role": "picker", "download": "derived"}),
        Some(&admin),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.text);
    assert_eq!(created.body["account"]["activated"], false);
    assert_eq!(created.body["account"]["invite_pending"], true);

    // The token exists exactly here and nowhere else: only its hash is
    // stored. A path rather than a URL, because Ridal sits behind a proxy
    // and must not build one from a header a client controls.
    let path = created.body["invite_path"].as_str().unwrap().to_string();
    assert!(path.starts_with("/invite/"), "{path}");
    let token = path.trim_start_matches("/invite/").to_string();

    // Until it is redeemed there is no password, and saying so is refused
    // the same way a wrong password is.
    let refused = post(
        &app,
        "/api/v1/auth/login",
        &json!({"name": "student", "password": ""}),
        None,
    )
    .await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);

    // The page is reachable by anyone holding the link.
    let page = get(&app, &path, None).await;
    assert_eq!(page.status, StatusCode::OK);

    let redeemed = post(
        &app,
        "/api/v1/auth/invite",
        &json!({"token": token, "password": format!("{}-new", password())}),
        None,
    )
    .await;
    assert_eq!(redeemed.status, StatusCode::OK, "{}", redeemed.text);
    // Signed in straight away: they just proved they hold the link and
    // chose a password, and asking for it again would be ceremony.
    let session = cookie_pair(&redeemed.cookie.expect("redeeming signs you in"));
    let me = get(&app, "/api/v1/auth/me", Some(&session)).await;
    assert_eq!(me.body["user"], "student");
    // And a member of the project the invite named, as what it said.
    assert_eq!(role_of(&app, Some(&session)).await, "picker");

    // And the token is consumed.
    let again = post(
        &app,
        "/api/v1/auth/invite",
        &json!({"token": token, "password": format!("{}-again", password())}),
        None,
    )
    .await;
    assert_eq!(again.status, StatusCode::BAD_REQUEST);
    assert!(
        again.text.contains("already have been used"),
        "{}",
        again.text
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn bulk_invites_are_atomic_and_store_only_token_hashes() {
    let hash = password_hash();
    let (_dir, app) = app_with(vec![activated(
        "erik",
        Role::Admin,
        DownloadScope::All,
        &hash,
    )]);
    let admin = sign_in(&app, "erik").await;
    let created = post(
        &app,
        "/api/v1/accounts/bulk/invites",
        &json!({"prefix":"student","count":3,"role":"picker","download":"all"}),
        Some(&admin),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.text);
    assert_eq!(created.body["users"].as_array().unwrap().len(), 3);

    let listed = get(&app, "/api/v1/accounts", Some(&admin)).await;
    assert_eq!(listed.status, StatusCode::OK);
    assert_eq!(listed.body["accounts"].as_array().unwrap().len(), 4);
    assert!(listed.text.contains("student-01"));
    assert!(!listed.text.contains("token_hash"));

    let continued = post(
        &app,
        "/api/v1/accounts/bulk/invites",
        &json!({"prefix":"student","count":2,"role":"picker"}),
        Some(&admin),
    )
    .await;
    assert_eq!(continued.status, StatusCode::CREATED, "{}", continued.text);
    assert_eq!(continued.body["users"][0]["name"], "student-04");
    assert_eq!(continued.body["users"][1]["name"], "student-05");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn bulk_invites_can_draw_random_usernames() {
    let hash = password_hash();
    let (_dir, app) = app_with(vec![activated(
        "erik",
        Role::Admin,
        DownloadScope::All,
        &hash,
    )]);
    let admin = sign_in(&app, "erik").await;

    // No prefix is sent at all: random mode must not require one.
    let created = post(
        &app,
        "/api/v1/accounts/bulk/invites",
        &json!({"random_names":true,"count":3,"role":"viewer"}),
        Some(&admin),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.text);
    let users = created.body["users"].as_array().unwrap();
    assert_eq!(users.len(), 3);
    let mut names: Vec<String> = users
        .iter()
        .map(|user| user["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), 3, "a batch must not repeat a name");
    for name in &names {
        assert!(bulk::RANDOM_USERNAMES.contains(&name.as_str()), "{name}");
    }

    // The pool is finite, and asking for more than remains says so and points
    // at prefixes instead of returning a short batch.
    let too_many = post(
        &app,
        "/api/v1/accounts/bulk/invites",
        &json!({"random_names":true,"count":bulk::RANDOM_USERNAMES.len(),"role":"viewer"}),
        Some(&admin),
    )
    .await;
    assert_eq!(
        too_many.status,
        StatusCode::BAD_REQUEST,
        "{}",
        too_many.text
    );
    assert!(too_many.text.contains("prefix"), "{}", too_many.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn bulk_passwords_require_acknowledgement_and_refuse_admins() {
    let hash = password_hash();
    let (_dir, app) = app_with(vec![activated(
        "erik",
        Role::Admin,
        DownloadScope::All,
        &hash,
    )]);
    let admin = sign_in(&app, "erik").await;
    let missing = post(
        &app,
        "/api/v1/accounts/bulk/passwords",
        &json!({"prefix":"student","count":2,"role":"viewer","acknowledge_risk":false}),
        Some(&admin),
    )
    .await;
    assert_eq!(missing.status, StatusCode::BAD_REQUEST);

    let forbidden = post(
        &app,
        "/api/v1/accounts/bulk/passwords",
        &json!({"prefix":"admin","count":1,"role":"admin","acknowledge_risk":true}),
        Some(&admin),
    )
    .await;
    assert_eq!(forbidden.status, StatusCode::BAD_REQUEST);

    let created = post(
        &app,
        "/api/v1/accounts/bulk/passwords",
        &json!({"prefix":"student","count":2,"role":"viewer","acknowledge_risk":true}),
        Some(&admin),
    )
    .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.text);
    let users = created.body["users"].as_array().unwrap();
    assert_eq!(users.len(), 2);
    assert!(users[0]["password"].as_str().unwrap().len() >= accounts::MIN_PASSWORD_LEN);

    let listed = get(&app, "/api/v1/accounts", Some(&admin)).await;
    for user in users {
        assert!(!listed.text.contains(user["password"].as_str().unwrap()));
    }
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn bulk_requests_validate_the_role_and_the_size() {
    let hash = password_hash();
    let (_dir, app) = app_with(vec![activated(
        "erik",
        Role::Admin,
        DownloadScope::All,
        &hash,
    )]);
    let admin = sign_in(&app, "erik").await;

    let bad_role = post(
        &app,
        "/api/v1/accounts/bulk/invites",
        &json!({"prefix":"student","count":1,"role":"wizard"}),
        Some(&admin),
    )
    .await;
    assert_eq!(
        bad_role.status,
        StatusCode::BAD_REQUEST,
        "{}",
        bad_role.text
    );

    let bad_download = post(
        &app,
        "/api/v1/accounts/bulk/invites",
        &json!({"prefix":"student","count":1,"role":"viewer","download":"everything"}),
        Some(&admin),
    )
    .await;
    assert_eq!(
        bad_download.status,
        StatusCode::BAD_REQUEST,
        "{}",
        bad_download.text
    );

    let too_many = post(
        &app,
        "/api/v1/accounts/bulk/invites",
        &json!({"prefix":"student","count":bulk::MAX_BULK_ACCOUNTS + 1,"role":"viewer"}),
        Some(&admin),
    )
    .await;
    assert_eq!(
        too_many.status,
        StatusCode::BAD_REQUEST,
        "{}",
        too_many.text
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_expired_invite_is_refused() {
    let hash = password_hash();
    let mut stale = activated("student", Role::Picker, DownloadScope::All, &hash);
    stale.password_hash = None;
    stale.invite = Some(Invite {
        token_hash: blake3::hash(b"stale-token").to_hex().to_string(),
        // Long past.
        expires: 1,
        project: None,
        role: None,
        download: None,
    });
    let (_dir, app) = app_with(vec![
        activated("erik", Role::Admin, DownloadScope::All, &hash),
        stale,
    ]);

    let response = post(
        &app,
        "/api/v1/auth/invite",
        &json!({"token": "stale-token", "password": format!("{}-new", password())}),
        None,
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert!(response.text.contains("expired"), "{}", response.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_wrong_password_and_an_unknown_name_are_refused_identically() {
    // Otherwise the login form is a way to enumerate who has an account and
    // who has not signed up yet.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![activated(
        "erik",
        Role::Admin,
        DownloadScope::All,
        &hash,
    )]);

    let wrong = post(
        &app,
        "/api/v1/auth/login",
        &json!({"name": "erik", "password": format!("{}x", password())}),
        None,
    )
    .await;
    let unknown = post(
        &app,
        "/api/v1/auth/login",
        &json!({"name": "nobody", "password": password()}),
        None,
    )
    .await;

    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    assert_eq!(unknown.status, StatusCode::UNAUTHORIZED);
    assert_eq!(wrong.body, unknown.body, "the two refusals must not differ");
    assert!(wrong.cookie.is_none(), "a refused login must set no cookie");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_unknown_name_costs_the_same_as_a_wrong_password() {
    // The identical response was only half of it. An unknown name used to
    // return before Argon2id ran at all while a real one paid for a
    // verification, and that gap is measurable from outside -- which turns
    // the login form back into the account enumerator the unified message
    // was meant to close.
    //
    // Argon2id dominates both paths by design, so "same order of
    // magnitude" is the assertion that means something; a tight bound
    // would flake on a shared CI runner.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![
        activated("erik", Role::Admin, DownloadScope::All, &hash),
        // Created but never activated: the third path, which must also not
        // stand out.
        User::new(id("invited"), Role::Picker, DownloadScope::All),
    ]);

    let time = |name: &'static str| {
        let app = app.clone();
        async move {
            let start = std::time::Instant::now();
            let response = post(
                &app,
                "/api/v1/auth/login",
                &json!({"name": name, "password": format!("{}x", password())}),
                None,
            )
            .await;
            assert_eq!(response.status, StatusCode::UNAUTHORIZED);
            start.elapsed()
        }
    };

    // Warm anything lazy -- the decoy hash is built once per process, and
    // paying for it inside a measurement would look like a difference. A
    // name of its own, since a failure delays the next try at that name.
    time("warm-up").await;

    let real = time("erik").await;
    let missing = time("nobody").await;
    let unactivated = time("invited").await;

    for (label, measured) in [("unknown name", missing), ("unactivated", unactivated)] {
        let ratio = measured.as_secs_f64() / real.as_secs_f64();
        assert!(
            (0.2..5.0).contains(&ratio),
            "{label} took {measured:?} against {real:?} for a real account \
             (ratio {ratio:.2}); one path is skipping the hash"
        );
    }
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_password_hash_never_leaves_the_process() {
    let hash = password_hash();
    let (_dir, app) = app_with(vec![activated(
        "erik",
        Role::Admin,
        DownloadScope::All,
        &hash,
    )]);
    let admin = sign_in(&app, "erik").await;

    for uri in [
        "/api/v1/accounts",
        "/api/v1/site/memberships",
        "/api/v1/auth/me",
        "/api/v1/members",
        "/api/v1/settings",
    ] {
        let response = get(&app, uri, Some(&admin)).await;
        assert!(
            !response.text.contains("argon2"),
            "{uri}: {}",
            response.text
        );
        assert!(
            !response.text.contains("password_hash"),
            "{uri}: {}",
            response.text
        );
        assert!(
            !response.text.contains("token_hash"),
            "{uri}: {}",
            response.text
        );
    }
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn picks_belong_to_the_person_who_drew_them_and_not_even_an_admin_may_edit_them() {
    // Per-user by design, and a property of the data rather than a
    // permission: there is deliberately no role that can overrule it.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![
        activated("erik", Role::Admin, DownloadScope::All, &hash),
        activated("student", Role::Picker, DownloadScope::All, &hash),
    ]);
    let student = sign_in(&app, "student").await;
    let admin = sign_in(&app, "erik").await;

    let own = put(
        &app,
        &interpretation_uri("student"),
        &document(RADARGRAM),
        Some(&student),
    )
    .await;
    assert_eq!(own.status, StatusCode::CREATED, "{}", own.text);

    // The administrator can read them...
    let read = get(&app, &interpretation_uri("student"), Some(&admin)).await;
    assert_eq!(read.status, StatusCode::OK);

    // ...and cannot write them, despite outranking everyone.
    let forged = put(
        &app,
        &interpretation_uri("student"),
        &document(RADARGRAM),
        Some(&admin),
    )
    .await;
    assert_eq!(forged.status, StatusCode::FORBIDDEN);
    assert_eq!(forged.body["error"]["code"], "not_your_interpretation");

    // Nor delete them.
    let removed = delete(&app, &interpretation_uri("student"), Some(&admin)).await;
    assert_eq!(removed.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn the_path_parameter_is_no_longer_the_authorisation() {
    // Without a session the path used to be all the authorisation there
    // was: `PUT .../interpretations/erik` would write Erik's document for
    // anyone who asked.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![activated(
        "erik",
        Role::Picker,
        DownloadScope::All,
        &hash,
    )]);

    let anonymous = put(
        &app,
        &interpretation_uri("erik"),
        &document(RADARGRAM),
        None,
    )
    .await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    assert_eq!(anonymous.body["error"]["code"], "authentication_required");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_forged_cookie_is_not_a_session() {
    let hash = password_hash();
    let (_dir, app) = app_with(vec![activated(
        "erik",
        Role::Admin,
        DownloadScope::All,
        &hash,
    )]);

    // Everything a real cookie has except a signature made with the key.
    let forged = format!("ridal_session=erik.1.9999999999.{}", "a".repeat(64));
    let me = get(&app, "/api/v1/auth/me", Some(&forged)).await;
    assert_eq!(me.body["authenticated"], false);
    assert_eq!(role_of(&app, Some(&forged)).await, "viewer");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_viewer_reads_a_picker_writes_and_an_operator_curates() {
    // The ladder, at the three places it actually bites.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![
        activated("watcher", Role::Viewer, DownloadScope::All, &hash),
        activated("student", Role::Picker, DownloadScope::All, &hash),
        activated("erik", Role::Operator, DownloadScope::All, &hash),
    ]);
    let viewer = sign_in(&app, "watcher").await;
    let picker = sign_in(&app, "student").await;
    let operator = sign_in(&app, "erik").await;

    // Reading the catalog: everyone.
    for session in [&viewer, &picker, &operator] {
        let response = get(&app, "/api/v1/datasets", Some(session)).await;
        assert_eq!(response.status, StatusCode::OK);
    }

    // Writing an interpretation: picker and above.
    let refused = put(
        &app,
        &interpretation_uri("watcher"),
        &document(RADARGRAM),
        Some(&viewer),
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(refused.body["error"]["code"], "insufficient_role");
    assert!(refused.text.contains("picker"), "{}", refused.text);

    let allowed = put(
        &app,
        &interpretation_uri("student"),
        &document(RADARGRAM),
        Some(&picker),
    )
    .await;
    assert_eq!(allowed.status, StatusCode::CREATED, "{}", allowed.text);

    // The layer vocabulary: readable by a viewer, changed by an operator.
    // A picker *uses* layers but does not get to invent them.
    let layers = json!([{"id": "bed", "name": "Bed", "color": "#e6194b"}]);
    let read = get(&app, "/api/v1/layers", Some(&viewer)).await;
    assert_eq!(read.status, StatusCode::OK);
    assert_eq!(read.body["writable"], false);

    let refused = put(&app, "/api/v1/layers", &layers, Some(&picker)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert!(refused.text.contains("operator"), "{}", refused.text);

    let allowed = put(&app, "/api/v1/layers", &layers, Some(&operator)).await;
    assert_eq!(allowed.status, StatusCode::OK, "{}", allowed.text);
    let read = get(&app, "/api/v1/layers", Some(&operator)).await;
    assert_eq!(read.body["writable"], true);

    // The project defaults: operator, not picker.
    let refused = put(
        &app,
        "/api/v1/settings",
        &json!({"default_profile": "abslog"}),
        Some(&picker),
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    let allowed = put(
        &app,
        "/api/v1/settings",
        &json!({"default_profile": "abslog"}),
        Some(&operator),
    )
    .await;
    assert_eq!(allowed.status, StatusCode::OK, "{}", allowed.text);

    // Members: admin only, and an operator is not one.
    let refused = get(&app, "/api/v1/members", Some(&operator)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert!(refused.text.contains("administrator"), "{}", refused.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_demotion_takes_effect_on_the_next_request_not_when_the_cookie_expires() {
    // User management that actually manages, rather than taking effect at
    // some point in the next fortnight. A membership is read per request, so
    // a demotion in the project reaches a live session at once; a server
    // administrator losing the flag has their cookie's credential version
    // go stale, so their session ends.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![
        activated("erik", Role::Admin, DownloadScope::All, &hash),
        activated("anna", Role::Admin, DownloadScope::All, &hash),
        activated("student", Role::Picker, DownloadScope::All, &hash),
    ]);
    let admin = sign_in(&app, "erik").await;
    let student = sign_in(&app, "student").await;
    assert_eq!(role_of(&app, Some(&student)).await, "picker");

    let demoted = put(
        &app,
        "/api/v1/members/student",
        &json!({"role": "viewer"}),
        Some(&admin),
    )
    .await;
    assert_eq!(demoted.status, StatusCode::OK, "{}", demoted.text);

    // The same cookie, one request later.
    assert_eq!(role_of(&app, Some(&student)).await, "viewer");
    let refused = put(
        &app,
        &interpretation_uri("student"),
        &document(RADARGRAM),
        Some(&student),
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);

    // Server administration is a property of the account, so revoking it
    // signs that account out.
    let anna = sign_in(&app, "anna").await;
    let revoked = put(
        &app,
        "/api/v1/accounts/anna",
        &json!({"server_admin": false}),
        Some(&admin),
    )
    .await;
    assert_eq!(revoked.status, StatusCode::OK, "{}", revoked.text);
    let after = get(&app, "/api/v1/auth/me", Some(&anna)).await;
    assert_eq!(
        after.body["authenticated"], false,
        "the old cookie names a credential version the account no longer has"
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_departed_users_picks_survive_the_account() {
    // Attributed scientific data. Removing the person must not destroy it.
    let hash = password_hash();
    let (dir, app) = app_with(vec![
        activated("erik", Role::Admin, DownloadScope::All, &hash),
        activated("student", Role::Picker, DownloadScope::All, &hash),
    ]);
    let admin = sign_in(&app, "erik").await;
    let student = sign_in(&app, "student").await;

    put(
        &app,
        &interpretation_uri("student"),
        &document(RADARGRAM),
        Some(&student),
    )
    .await;
    // A preference, which is about the person rather than the survey.
    put(
        &app,
        "/api/v1/preferences",
        &json!({"render_profile": "abslog"}),
        Some(&student),
    )
    .await;
    // A personal render profile (#183), which is a setting too.
    let mut personal = serde_json::to_value(crate::render::profile::RenderProfile {
        name: "personal-mine".to_string(),
        ..crate::render::profile::RenderProfile::default_profile()
    })
    .unwrap();
    personal["thumbnail_profile"] = json!(null);
    let saved = put(
        &app,
        "/api/v1/preferences/render-profiles/personal-mine",
        &personal,
        Some(&student),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    let profile_file = data(dir.path()).join("render/personal/student/personal-mine.json");
    assert!(profile_file.exists());

    let removed = delete(&app, "/api/v1/accounts/student", Some(&admin)).await;
    assert_eq!(removed.status, StatusCode::NO_CONTENT, "{}", removed.text);

    // The account is gone and its session with it.
    let after = get(&app, "/api/v1/auth/me", Some(&student)).await;
    assert_eq!(after.body["authenticated"], false);

    // The picks are not.
    let stored = get(&app, &interpretation_uri("student"), Some(&admin)).await;
    assert_eq!(stored.status, StatusCode::OK, "{}", stored.text);
    let listed = get(
        &app,
        &format!("/api/v1/datasets/{RADARGRAM}/interpretations"),
        Some(&admin),
    )
    .await;
    assert_eq!(listed.body["users"], json!(["student"]));

    // Their preferences are, because a preference is about a person.
    assert!(
        !data(dir.path()).join("preferences/student.json").exists(),
        "a departed account's preferences should not linger"
    );
    assert!(!profile_file.exists(), "nor its personal render profiles");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn the_last_administrator_cannot_be_demoted_or_removed() {
    // Either would leave the project with nobody to manage its members but
    // a server administrator.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![
        activated("erik", Role::Admin, DownloadScope::All, &hash),
        activated("student", Role::Picker, DownloadScope::All, &hash),
    ]);
    let admin = sign_in(&app, "erik").await;

    let demote = put(
        &app,
        "/api/v1/members/erik",
        &json!({"role": "operator"}),
        Some(&admin),
    )
    .await;
    assert_eq!(demote.status, StatusCode::BAD_REQUEST);
    assert!(
        demote.text.contains("only administrator"),
        "{}",
        demote.text
    );

    let remove = delete(&app, "/api/v1/members/erik", Some(&admin)).await;
    assert_eq!(remove.status, StatusCode::BAD_REQUEST);

    // With a second administrator, both become possible.
    put(
        &app,
        "/api/v1/members/student",
        &json!({"role": "admin"}),
        Some(&admin),
    )
    .await;
    let demote = put(
        &app,
        "/api/v1/members/erik",
        &json!({"role": "operator"}),
        Some(&admin),
    )
    .await;
    assert_eq!(demote.status, StatusCode::OK, "{}", demote.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn download_scope_gates_the_downloads_and_not_the_viewer() {
    // The distinction the issue insists on: this stops casual bulk export
    // and states an intent. It cannot stop someone who can open the page,
    // and gating what the viewer draws with would break the viewer for
    // everyone below "all".
    let hash = password_hash();
    let (_dir, app) = app_with(vec![
        activated("nothing", Role::Picker, DownloadScope::None, &hash),
        activated("picks", Role::Picker, DownloadScope::Picks, &hash),
        activated("derived", Role::Picker, DownloadScope::Derived, &hash),
        activated("everything", Role::Picker, DownloadScope::All, &hash),
    ]);

    let sessions = [
        ("nothing", sign_in(&app, "nothing").await),
        ("picks", sign_in(&app, "picks").await),
        ("derived", sign_in(&app, "derived").await),
        ("everything", sign_in(&app, "everything").await),
    ];

    // Something to download.
    put(
        &app,
        &interpretation_uri("picks"),
        &document(RADARGRAM),
        Some(&sessions[1].1),
    )
    .await;

    let raw = format!("/api/v1/datasets/{RADARGRAM}/interpretations/picks/raw");
    let image = format!("/api/v1/datasets/{RADARGRAM}/views/standard/image?width=20");
    let track = format!("/api/v1/datasets/{RADARGRAM}/track.geojson");
    let netcdf = format!("/api/v1/datasets/{RADARGRAM}/download");

    // What each level may take. The rows are the ladder.
    //
    // Asserted as "was this refused on permission grounds", not as "did it
    // return 200": the fixture radargram carries no coordinate variables,
    // so its track cannot be built and answers 500 even to someone allowed
    // it. Whether the scope let the request through is the question here,
    // and `track.rs` has its own tests for the rest.
    let expected = [
        // (session, raw, image, track+netcdf)
        (0usize, false, false, false),
        (1, true, false, false),
        (2, true, true, false),
        (3, true, true, true),
    ];
    for (index, picks_ok, derived_ok, all_ok) in expected {
        let (name, session) = &sessions[index];
        let permitted = |response: &Response| {
            !matches!(
                response.status,
                StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED
            )
        };

        let response = get(&app, &raw, Some(session)).await;
        assert_eq!(permitted(&response), picks_ok, "{name}: raw picks");
        if picks_ok {
            assert_eq!(response.status, StatusCode::OK, "{name}: raw picks");
        }

        let response = get(&app, &image, Some(session)).await;
        assert_eq!(permitted(&response), derived_ok, "{name}: rendered image");
        if derived_ok {
            assert_eq!(response.status, StatusCode::OK, "{name}: rendered image");
        }

        for uri in [&track, &netcdf] {
            assert_eq!(
                permitted(&get(&app, uri, Some(session)).await),
                all_ok,
                "{name}: {uri}"
            );
        }
        if all_ok {
            assert_eq!(
                get(&app, &netcdf, Some(session)).await.status,
                StatusCode::OK,
                "{name}: the radargram itself"
            );
        }

        // The viewer keeps working at every level, including "none": the
        // chunks it draws from are not a download, and gating them would
        // make the scope setting break the thing it is meant to protect.
        let chunk = format!("/api/v1/datasets/{RADARGRAM}/views/standard/chunks/default/0/0");
        assert_eq!(
            get(&app, &chunk, Some(session)).await.status,
            StatusCode::OK,
            "{name}: the viewer must keep working"
        );
        assert_eq!(
            get(&app, &format!("/view/{RADARGRAM}"), Some(session))
                .await
                .status,
            StatusCode::OK,
            "{name}: the viewer page must keep opening"
        );
    }
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn own_picks_are_readable_without_a_download_scope_but_not_as_a_file() {
    // The viewer draws someone's own picks through the plain `GET`, so that
    // route cannot ask for a download scope: with `none` it would stop
    // working. The documentation says so, because it means `none` does not
    // keep a person's own picks on the server -- only the file download is
    // gated.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![
        activated("nothing", Role::Picker, DownloadScope::None, &hash),
        activated("other", Role::Picker, DownloadScope::None, &hash),
    ]);
    let mine = sign_in(&app, "nothing").await;
    let saved = put(
        &app,
        &interpretation_uri("nothing"),
        &document(RADARGRAM),
        Some(&mine),
    )
    .await;
    assert!(saved.status.is_success(), "{}", saved.text);

    let read = get(&app, &interpretation_uri("nothing"), Some(&mine)).await;
    assert_eq!(read.status, StatusCode::OK, "{}", read.text);
    assert_eq!(read.body["features"][0]["properties"]["label"], "bed");

    let raw = format!("{}/raw", interpretation_uri("nothing"));
    let file = get(&app, &raw, Some(&mine)).await;
    assert_eq!(file.status, StatusCode::FORBIDDEN, "{}", file.text);
    assert_eq!(file.body["error"]["code"], "download_not_permitted");

    // Someone else's picks are not readable at all with `none`.
    let theirs = sign_in(&app, "other").await;
    let refused = get(&app, &interpretation_uri("nothing"), Some(&theirs)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_download_the_caller_may_not_have_is_not_offered() {
    // The API refusing is necessary and not sufficient. A menu entry is a
    // promise; one that answers with an error dialog teaches someone about
    // a permission in the worst possible way, and looks like a bug rather
    // than a policy.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![
        activated("everything", Role::Picker, DownloadScope::All, &hash),
        activated("derived", Role::Picker, DownloadScope::Derived, &hash),
        activated("nothing", Role::Picker, DownloadScope::None, &hash),
    ]);

    let viewer_uri = format!("/view/{RADARGRAM}");

    let full = sign_in(&app, "everything").await;
    let page = get(&app, &viewer_uri, Some(&full)).await;
    for control in [
        "dl-points",
        "dl-raw",
        "dl-track",
        "dl-image",
        "dl-radargram",
    ] {
        assert!(page.text.contains(control), "{control} should be offered");
    }

    // `derived` keeps the level 2 points and the rendered image, and loses
    // the two that are the underlying data.
    let partial = sign_in(&app, "derived").await;
    let page = get(&app, &viewer_uri, Some(&partial)).await;
    for control in ["dl-points", "dl-raw", "dl-image"] {
        assert!(page.text.contains(control), "{control} should be offered");
    }
    for control in ["dl-track", "dl-radargram"] {
        assert!(!page.text.contains(control), "{control} should be hidden");
    }

    // `none` loses the menu itself rather than being shown an empty one.
    let barred = sign_in(&app, "nothing").await;
    let page = get(&app, &viewer_uri, Some(&barred)).await;
    assert!(!page.text.contains("id=\"download-menu\""), "{}", page.text);
    // And the page still works -- the viewer is not a download.
    assert_eq!(page.status, StatusCode::OK);
    assert!(
        page.text.contains("id=\"viewer-config\""),
        "the viewer still loads"
    );

    // The catalog's merged downloads follow the same rule.
    let index = get(&app, "/", Some(&barred)).await;
    assert!(!index.text.contains("data-download="), "{}", index.text);
    let index = get(&app, "/", Some(&full)).await;
    assert!(index.text.contains(r#"data-download="level2""#));
    assert!(index.text.contains(r#"data-download="track.geojson""#));
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_anonymous_reader_is_not_offered_a_download_of_their_own_picks() {
    // A merged download covers one person's picks, and an anonymous reader
    // has no "mine" to resolve -- the route can only answer 400. Rather
    // than let the catalog offer a button that always fails, the control
    // is absent, which is what Erik saw and reported.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![activated(
        "erik",
        Role::Admin,
        DownloadScope::All,
        &hash,
    )]);

    let index = get(&app, "/", None).await;
    assert!(
        !index.text.contains(r#"data-download="level2""#),
        "a reader with no account cannot download 'their' picks: {}",
        index.text
    );
    // The track is theirs to take under the default anonymous scope, so
    // that one stays.
    assert!(index.text.contains(r#"data-download="track.geojson""#));

    // Signing in brings it back.
    let session = sign_in(&app, "erik").await;
    let index = get(&app, "/", Some(&session)).await;
    assert!(index.text.contains(r#"data-download="level2""#));

    // The viewer's own pick downloads follow the same rule.
    let page = get(&app, &format!("/view/{RADARGRAM}"), None).await;
    assert!(!page.text.contains("dl-points"), "{}", page.text);
    assert!(!page.text.contains("dl-raw"), "{}", page.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_anonymous_reader_downloads_what_the_project_allows_them() {
    let hash = password_hash();
    let (_dir, app) = app_with_set(UserSet {
        anonymous_download: DownloadScope::Derived,
        users: vec![activated("erik", Role::Admin, DownloadScope::All, &hash)],
        ..UserSet::default()
    });

    // Public read is the default, so the catalog is open...
    assert_eq!(
        get(&app, "/api/v1/datasets", None).await.status,
        StatusCode::OK
    );
    // ...the rendered image is within "derived"...
    assert_eq!(
        get(
            &app,
            &format!("/api/v1/datasets/{RADARGRAM}/views/standard/image?width=20"),
            None
        )
        .await
        .status,
        StatusCode::OK
    );
    // ...and the radargram itself is not. Anonymous gets a 401 rather than
    // a 403, because for them signing in is a thing that might help.
    let refused = get(
        &app,
        &format!("/api/v1/datasets/{RADARGRAM}/download"),
        None,
    )
    .await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);

    let admin = sign_in(&app, "erik").await;
    assert_eq!(
        get(
            &app,
            &format!("/api/v1/datasets/{RADARGRAM}/download"),
            Some(&admin)
        )
        .await
        .status,
        StatusCode::OK
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn interpretation_documents_are_not_readable_below_the_picks_scope() {
    // #212: the plain and carried routes returned the same document as
    // `/raw` to anyone who could reach the server, so a caller below the
    // `Picks` download scope could read every contributor's picks around the
    // download-scope ladder. Own picks stay readable regardless -- otherwise
    // a picker with a restricted download scope could not open their own
    // document to work.
    let hash = password_hash();
    let (_dir, app) = app_with_set(UserSet {
        anonymous_download: DownloadScope::Results,
        users: vec![
            activated("alice", Role::Picker, DownloadScope::Results, &hash),
            activated("bob", Role::Picker, DownloadScope::All, &hash),
        ],
        ..UserSet::default()
    });

    let bob = sign_in(&app, "bob").await;
    assert_eq!(
        put(
            &app,
            &interpretation_uri("bob"),
            &document(RADARGRAM),
            Some(&bob)
        )
        .await
        .status,
        StatusCode::CREATED
    );

    // A `Results`-scope caller cannot read Bob's picks through either
    // wrapping; `/raw` refuses her for the same reason, so the three agree.
    let alice = sign_in(&app, "alice").await;
    let bob_uri = interpretation_uri("bob");
    for uri in [
        bob_uri.clone(),
        format!("{bob_uri}/carried"),
        format!("{bob_uri}/raw"),
    ] {
        let refused = get(&app, &uri, Some(&alice)).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{uri}");
        assert_eq!(
            refused.body["error"]["code"], "download_not_permitted",
            "{uri}"
        );
    }

    // Alice's own document is her own data, so the same scope neither gates
    // reading it nor writing it.
    assert_eq!(
        put(
            &app,
            &interpretation_uri("alice"),
            &document(RADARGRAM),
            Some(&alice)
        )
        .await
        .status,
        StatusCode::CREATED
    );
    assert_eq!(
        get(&app, &interpretation_uri("alice"), Some(&alice))
            .await
            .status,
        StatusCode::OK
    );

    // Anonymous is below `Picks` here and gets 401 rather than 403, because
    // signing in is a thing that might help. This is also the route-level
    // guard: a handler that forgot its `Caller` extractor would never reach
    // the scope check and would answer 200 instead.
    for uri in [bob_uri.clone(), format!("{bob_uri}/carried")] {
        let refused = get(&app, &uri, None).await;
        assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "{uri}");
    }
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn requiring_a_login_to_read_hides_everything_but_the_way_in() {
    let hash = password_hash();
    let (_dir, app) = app_with_set(UserSet {
        require_auth_to_read: true,
        users: vec![activated("erik", Role::Admin, DownloadScope::All, &hash)],
        ..UserSet::default()
    });

    // A page redirects, because someone who followed a link wants the page
    // rather than a status code.
    let redirected = get(&app, "/", None).await;
    assert_eq!(redirected.status, StatusCode::SEE_OTHER);

    // The API says so in the envelope every other failure uses.
    let refused = get(&app, "/api/v1/datasets", None).await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert_eq!(refused.body["error"]["code"], "authentication_required");

    // The way in stays open, including the login page's own assets -- a
    // login screen that 401s its stylesheet is not a login screen.
    for uri in [
        "/login",
        "/static/app.css",
        "/static/login.js",
        "/favicon.ico",
        "/api/v1/health",
    ] {
        assert_eq!(get(&app, uri, None).await.status, StatusCode::OK, "{uri}");
    }

    let session = sign_in(&app, "erik").await;
    assert_eq!(get(&app, "/", Some(&session)).await.status, StatusCode::OK);
    assert_eq!(
        get(&app, "/api/v1/datasets", Some(&session)).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn preferences_sit_between_the_request_and_the_project_default() {
    // The cascade, all four layers, against the value a page actually
    // renders with.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![
        activated("erik", Role::Operator, DownloadScope::All, &hash),
        activated("student", Role::Picker, DownloadScope::All, &hash),
    ]);
    let erik = sign_in(&app, "erik").await;
    let student = sign_in(&app, "student").await;

    let viewer_uri = format!("/view/{RADARGRAM}");
    let renders_with =
        |text: &str, profile: &str| text.contains(&format!("value=\"{profile}\" selected"));

    // Built-in, with nothing set anywhere.
    let page = get(&app, &viewer_uri, Some(&student)).await;
    assert!(renders_with(&page.text, "default"), "{}", page.text);

    // The project default reaches everyone who has not chosen.
    put(
        &app,
        "/api/v1/settings",
        &json!({"default_profile": "abslog"}),
        Some(&erik),
    )
    .await;
    let page = get(&app, &viewer_uri, Some(&student)).await;
    assert!(renders_with(&page.text, "abslog"), "{}", page.text);

    // One person's own preference wins over it...
    let saved = put(
        &app,
        "/api/v1/preferences",
        &json!({"render_profile": "positive", "x_scale": 2.0}),
        Some(&student),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    let page = get(&app, &viewer_uri, Some(&student)).await;
    assert!(renders_with(&page.text, "positive"), "{}", page.text);

    // ...for them alone.
    let page = get(&app, &viewer_uri, Some(&erik)).await;
    assert!(renders_with(&page.text, "abslog"), "{}", page.text);

    // And the request parameter wins over everything, for one page.
    let page = get(&app, &format!("{viewer_uri}?profile=positive"), Some(&erik)).await;
    assert!(renders_with(&page.text, "positive"), "{}", page.text);

    // `?xscale=` too, which fell out of naming the cascade.
    let page = get(&app, &format!("{viewer_uri}?xscale=4"), Some(&student)).await;
    assert!(page.text.contains("value=\"4\" selected"), "{}", page.text);

    // Clearing a preference falls back rather than storing the default,
    // which is what lets a later project change reach this person again.
    put(
        &app,
        "/api/v1/preferences",
        &json!({"render_profile": null, "x_scale": null}),
        Some(&student),
    )
    .await;
    let page = get(&app, &viewer_uri, Some(&student)).await;
    assert!(renders_with(&page.text, "abslog"), "{}", page.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn wanting_the_neutral_value_is_a_choice_rather_than_an_absence() {
    // #176: every dropdown in "My settings" offers "Project default", so
    // absence means *deferring*. 1x used to be collapsed to absence on the
    // grounds that it is the neutral value, which made "I want 1x"
    // unsayable in a project whose default is 2x.
    let hash = password_hash();
    let (dir, app) = app_with(vec![
        activated("erik", Role::Operator, DownloadScope::All, &hash),
        activated("student", Role::Picker, DownloadScope::All, &hash),
    ]);
    let erik = sign_in(&app, "erik").await;
    let student = sign_in(&app, "student").await;
    let viewer_uri = format!("/view/{RADARGRAM}");

    put(
        &app,
        "/api/v1/settings",
        &json!({"default_xscale": 2.0}),
        Some(&erik),
    )
    .await;
    // Without a preference, the project's 2x applies.
    let page = get(&app, &viewer_uri, Some(&student)).await;
    assert!(page.text.contains("value=\"2\" selected"), "{}", page.text);

    let saved = put(
        &app,
        "/api/v1/preferences",
        &json!({"x_scale": 1.0}),
        Some(&student),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    assert_eq!(saved.body["x_scale"], 1.0, "an explicit 1x is a preference");
    let stored =
        std::fs::read_to_string(data(dir.path()).join("preferences/student.json")).unwrap();
    assert!(stored.contains("x_scale"), "{stored}");

    let page = get(&app, &viewer_uri, Some(&student)).await;
    assert!(page.text.contains("value=\"1\" selected"), "{}", page.text);
    // And the project's default still applies to everyone else.
    let page = get(&app, &viewer_uri, Some(&erik)).await;
    assert!(page.text.contains("value=\"2\" selected"), "{}", page.text);

    // Choosing "Project default" -- an empty value -- defers again.
    put(
        &app,
        "/api/v1/preferences",
        &json!({"x_scale": null}),
        Some(&student),
    )
    .await;
    let page = get(&app, &viewer_uri, Some(&student)).await;
    assert!(page.text.contains("value=\"2\" selected"), "{}", page.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_radargrams_own_scale_sits_between_the_request_and_the_user() {
    // #411: request -> radargram -> user -> project -> built-in.
    let hash = password_hash();
    let (_dir, app) = app_with_an_unlisted_radargram(UserSet {
        users: vec![
            activated("erik", Role::Operator, DownloadScope::All, &hash),
            activated("student", Role::Picker, DownloadScope::All, &hash),
        ],
        ..UserSet::default()
    });
    let erik = sign_in(&app, "erik").await;
    let student = sign_in(&app, "student").await;
    let viewer_uri = "/view/line-01";
    let opens_at = |text: &str, scale: &str| text.contains(&format!("value=\"{scale}\" selected"));

    put(
        &app,
        "/api/v1/settings",
        &json!({"default_xscale": 2.0}),
        Some(&erik),
    )
    .await;
    put(
        &app,
        "/api/v1/preferences",
        &json!({"x_scale": 4.0}),
        Some(&student),
    )
    .await;
    let page = get(&app, viewer_uri, Some(&student)).await;
    assert!(opens_at(&page.text, "4"), "{}", page.text);

    let before = get(&app, "/api/v1/datasets/line-01/properties", Some(&erik)).await;
    assert!(
        before.body["effective"]["x_scale"].is_null(),
        "{}",
        before.text
    );
    assert_eq!(before.body["overridden"]["x_scale"], false);

    // A scale the viewer does not offer is refused, as it is for a
    // preference, rather than stored and then silently skipped.
    let invalid = put(
        &app,
        "/api/v1/datasets/line-01/properties",
        &json!({"x_scale": 7.25}),
        Some(&erik),
    )
    .await;
    assert_eq!(invalid.status, StatusCode::BAD_REQUEST, "{}", invalid.text);
    assert_eq!(invalid.body["error"]["code"], "unknown_xscale");

    let saved = put(
        &app,
        "/api/v1/datasets/line-01/properties",
        &json!({"x_scale": 0.5}),
        Some(&erik),
    )
    .await;
    assert_eq!(saved.status, StatusCode::NO_CONTENT, "{}", saved.text);
    let after = get(&app, "/api/v1/datasets/line-01/properties", Some(&erik)).await;
    assert_eq!(after.body["effective"]["x_scale"], 0.5);
    assert_eq!(after.body["overridden"]["x_scale"], true);

    // Over the user's own default and the project's, for everyone...
    let page = get(&app, viewer_uri, Some(&student)).await;
    assert!(opens_at(&page.text, "0.5"), "{}", page.text);
    let page = get(&app, viewer_uri, Some(&erik)).await;
    assert!(opens_at(&page.text, "0.5"), "{}", page.text);
    // ...for this radargram alone...
    let page = get(&app, "/view/line-02", Some(&student)).await;
    assert!(opens_at(&page.text, "4"), "{}", page.text);
    // ...and under the request parameter.
    let page = get(&app, &format!("{viewer_uri}?xscale=8"), Some(&student)).await;
    assert!(opens_at(&page.text, "8"), "{}", page.text);

    // The body replaces the whole override, so leaving it out reverts it.
    let reverted = put(
        &app,
        "/api/v1/datasets/line-01/properties",
        &json!({"unlisted": false}),
        Some(&erik),
    )
    .await;
    assert_eq!(reverted.status, StatusCode::NO_CONTENT, "{}", reverted.text);
    let page = get(&app, viewer_uri, Some(&student)).await;
    assert!(opens_at(&page.text, "4"), "{}", page.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_retired_scale_on_a_radargram_falls_through_to_the_user() {
    // Written straight into the document, as an older build that offered
    // the scale would have left it: skipped, like a stale preference.
    use crate::project::overrides::{self, RadargramOverride};

    let hash = password_hash();
    let dir = new_site();
    write_test_nc(&radargrams(dir.path()).join("line-01.nc"), RADARGRAM);
    write_people(
        dir.path(),
        &UserSet {
            users: vec![activated(
                "student",
                Role::Picker,
                DownloadScope::All,
                &hash,
            )],
            ..UserSet::default()
        },
    );
    overrides::update(open_project(dir.path()).documents(), |o| {
        o.radargrams.insert(
            crate::identity::RadargramId::new(RADARGRAM).unwrap(),
            RadargramOverride {
                x_scale: Some(3.0),
                ..Default::default()
            },
        );
        Ok(())
    })
    .unwrap();
    let app = site_router(dir.path(), AccessOptions::default());
    let student = sign_in(&app, "student").await;

    put(
        &app,
        "/api/v1/preferences",
        &json!({"x_scale": 4.0}),
        Some(&student),
    )
    .await;
    let page = get(&app, &format!("/view/{RADARGRAM}"), Some(&student)).await;
    assert!(page.text.contains("value=\"4\" selected"), "{}", page.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_preference_save_leaves_the_settings_it_does_not_mention_alone() {
    // Absent used to mean "clear it", which made the endpoint a trap for
    // anything but the one page that sends every field: `PUT
    // {"theme":"dark"}` silently wiped the profile and the scale with it.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    put(
        &app,
        "/api/v1/preferences",
        &json!({"render_profile": "abslog", "x_scale": 2.0, "level2_spacing": "10"}),
        Some(&erik),
    )
    .await;

    // A request about one setting changes that setting.
    let saved = put(
        &app,
        "/api/v1/preferences",
        &json!({"theme": "dark"}),
        Some(&erik),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    assert_eq!(saved.body["theme"], "dark");
    assert_eq!(saved.body["render_profile"], "abslog", "{}", saved.text);
    assert_eq!(saved.body["x_scale"], 2.0, "{}", saved.text);
    assert_eq!(saved.body["level2_spacing"], "10", "{}", saved.text);

    // And `null` still clears the one it names, which is what "Project
    // default" in the dropdown sends.
    let saved = put(
        &app,
        "/api/v1/preferences",
        &json!({"render_profile": null}),
        Some(&erik),
    )
    .await;
    assert!(saved.body["render_profile"].is_null(), "{}", saved.text);
    assert_eq!(saved.body["theme"], "dark", "{}", saved.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn the_signed_in_theme_reaches_the_login_page_too() {
    // It is the way *out* as much as the way in, so a person who chose dark
    // should not get one light screen on the way past it (#141).
    let hash = password_hash();
    let (_dir, app) = app_with(vec![activated(
        "erik",
        Role::Admin,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;
    put(
        &app,
        "/api/v1/site/preferences",
        &json!({"theme": "dark"}),
        Some(&erik),
    )
    .await;

    let page = get(&app, "/login", Some(&erik)).await;
    assert!(
        page.text.contains("<html lang=\"en\" data-theme=\"dark\">"),
        "{}",
        page.text
    );
    // And an anonymous visitor has no preference to apply, so the page
    // follows their device as it always did.
    let page = get(&app, "/login", None).await;
    assert!(!page.text.contains("data-theme"), "{}", page.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_chosen_theme_reaches_every_page_and_only_that_person() {
    // #141. Written by the server onto the root element rather than applied
    // by a script, so the page arrives in the right colours instead of
    // flashing the wrong ones -- which is the thing worth pinning.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![
        activated("erik", Role::Operator, DownloadScope::All, &hash),
        activated("student", Role::Picker, DownloadScope::All, &hash),
    ]);
    let erik = sign_in(&app, "erik").await;
    let student = sign_in(&app, "student").await;

    let saved = put(
        &app,
        "/api/v1/site/preferences",
        &json!({"theme": "dark"}),
        Some(&student),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);

    for uri in ["/", &format!("/view/{RADARGRAM}"), "/settings", "/layers"] {
        let page = get(&app, uri, Some(&student)).await;
        assert!(
            page.text.contains("<html lang=\"en\" data-theme=\"dark\">"),
            "{uri} did not carry the chosen theme"
        );
    }
    // For them alone: a theme is about a person, not about the project. It
    // is a site setting (#214), so the one choice reaches every page.
    let page = get(&app, "/", Some(&erik)).await;
    assert!(!page.text.contains("data-theme"), "{}", page.text);

    // Clearing it goes back to following the device, which is the absence
    // of the attribute rather than a third value.
    put(
        &app,
        "/api/v1/site/preferences",
        &json!({"theme": null}),
        Some(&student),
    )
    .await;
    let page = get(&app, "/", Some(&student)).await;
    assert!(!page.text.contains("data-theme"), "{}", page.text);

    // And a theme nothing renders is refused rather than stored.
    let refused = put(
        &app,
        "/api/v1/site/preferences",
        &json!({"theme": "sepia"}),
        Some(&student),
    )
    .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(refused.body["error"]["code"], "unknown_theme");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn hiding_the_interpretations_is_remembered_per_person() {
    // #143. Only "hidden" is stored: shown is what the viewer did before
    // the toggle existed, so it stays the answer for anyone who has not
    // chosen.
    let hash = password_hash();
    let (dir, app) = app_with(vec![
        activated("erik", Role::Picker, DownloadScope::All, &hash),
        activated("student", Role::Picker, DownloadScope::All, &hash),
    ]);
    let erik = sign_in(&app, "erik").await;
    let student = sign_in(&app, "student").await;
    let viewer_uri = format!("/view/{RADARGRAM}");

    let saved = put(
        &app,
        "/api/v1/preferences",
        &json!({"show_picks": false}),
        Some(&student),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    assert_eq!(saved.body["show_picks"], false);

    let page = get(&app, &viewer_uri, Some(&student)).await;
    assert!(!viewer_flag(&page.text, "showPicks"), "{}", page.text);
    // The button arrives as it is, rather than announcing the opposite until
    // the script catches up.
    let button = |pressed: bool| format!(r#"id="pick-visibility" aria-pressed="{pressed}""#);
    assert!(page.text.contains(&button(false)), "{}", page.text);
    let page = get(&app, &viewer_uri, Some(&erik)).await;
    assert!(viewer_flag(&page.text, "showPicks"), "{}", page.text);
    assert!(page.text.contains(&button(true)), "{}", page.text);

    // Ticking it again stores nothing, so the shown default keeps applying
    // rather than being frozen in.
    put(
        &app,
        "/api/v1/preferences",
        &json!({"show_picks": true}),
        Some(&student),
    )
    .await;
    let stored =
        std::fs::read_to_string(data(dir.path()).join("preferences/student.json")).unwrap();
    assert!(!stored.contains("show_picks"), "{stored}");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn opening_zoomed_out_is_a_personal_choice() {
    // #315. Zoomed in stays the answer for everyone who has not chosen,
    // since that is what bounds the render load of a busy class.
    let hash = password_hash();
    let (dir, app) = app_with(vec![
        activated("erik", Role::Picker, DownloadScope::All, &hash),
        activated("student", Role::Picker, DownloadScope::All, &hash),
    ]);
    let erik = sign_in(&app, "erik").await;
    let student = sign_in(&app, "student").await;
    let viewer_uri = format!("/view/{RADARGRAM}");

    let page = get(&app, &viewer_uri, Some(&erik)).await;
    assert!(!viewer_flag(&page.text, "openZoomedOut"), "{}", page.text);

    let saved = put(
        &app,
        "/api/v1/preferences",
        &json!({"open_zoomed_out": true}),
        Some(&erik),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    assert_eq!(saved.body["open_zoomed_out"], true);
    let page = get(&app, &viewer_uri, Some(&erik)).await;
    assert!(viewer_flag(&page.text, "openZoomedOut"), "{}", page.text);
    let page = get(&app, &viewer_uri, Some(&student)).await;
    assert!(!viewer_flag(&page.text, "openZoomedOut"), "{}", page.text);

    // Unticking it stores nothing, like the picks checkbox.
    put(
        &app,
        "/api/v1/preferences",
        &json!({"open_zoomed_out": false}),
        Some(&erik),
    )
    .await;
    let stored = std::fs::read_to_string(data(dir.path()).join("preferences/erik.json")).unwrap();
    assert!(!stored.contains("open_zoomed_out"), "{stored}");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn hiding_vertex_tooltips_is_remembered_per_person() {
    // #363. Shown by default; hiding them from the editing panel is meant
    // to last, so it is stored, and showing them again stores nothing.
    let hash = password_hash();
    let (dir, app) = app_with(vec![
        activated("erik", Role::Picker, DownloadScope::All, &hash),
        activated("student", Role::Picker, DownloadScope::All, &hash),
    ]);
    let erik = sign_in(&app, "erik").await;
    let student = sign_in(&app, "student").await;
    let viewer_uri = format!("/view/{RADARGRAM}");
    let checked = r#"id="pick-vertex-tooltips"
                 checked>"#;

    let page = get(&app, &viewer_uri, Some(&student)).await;
    assert!(
        viewer_flag(&page.text, "showVertexTooltips"),
        "{}",
        page.text
    );
    assert!(page.text.contains(checked), "{}", page.text);

    let saved = put(
        &app,
        "/api/v1/preferences",
        &json!({"show_vertex_tooltips": false}),
        Some(&student),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    assert_eq!(saved.body["show_vertex_tooltips"], false);

    // The checkbox arrives unticked, rather than ticked until the script
    // catches up.
    let page = get(&app, &viewer_uri, Some(&student)).await;
    assert!(
        !viewer_flag(&page.text, "showVertexTooltips"),
        "{}",
        page.text
    );
    assert!(!page.text.contains(checked), "{}", page.text);
    let settings = get(&app, "/api/v1/settings", Some(&student)).await;
    assert_eq!(
        settings.body["my_show_vertex_tooltips"], false,
        "{}",
        settings.text
    );
    let page = get(&app, &viewer_uri, Some(&erik)).await;
    assert!(
        viewer_flag(&page.text, "showVertexTooltips"),
        "{}",
        page.text
    );

    // Saving another setting leaves it alone: the panel and the settings
    // page each send only what they show.
    put(
        &app,
        "/api/v1/preferences",
        &json!({"show_picks": false}),
        Some(&student),
    )
    .await;
    let page = get(&app, &viewer_uri, Some(&student)).await;
    assert!(
        !viewer_flag(&page.text, "showVertexTooltips"),
        "{}",
        page.text
    );

    put(
        &app,
        "/api/v1/preferences",
        &json!({"show_vertex_tooltips": true}),
        Some(&student),
    )
    .await;
    let stored =
        std::fs::read_to_string(data(dir.path()).join("preferences/student.json")).unwrap();
    assert!(!stored.contains("show_vertex_tooltips"), "{stored}");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn hiding_group_radargrams_cascades_from_the_project_to_the_person() {
    // #314. Shown by default; a project may open on the headings instead,
    // and a person may disagree with it either way.
    let hash = password_hash();
    let (dir, app) = app_with(vec![
        activated("erik", Role::Operator, DownloadScope::All, &hash),
        activated("student", Role::Picker, DownloadScope::All, &hash),
    ]);
    let erik = sign_in(&app, "erik").await;
    let student = sign_in(&app, "student").await;
    // The page arrives with the group folded or not, and its button says so.
    let folded = |text: &str| {
        let group = text.split(r#"<tbody class="group""#).nth(1).unwrap();
        let folded = group[..group.find('>').unwrap()].contains("data-folded");
        let toggle = group.split(r#"class="group-toggle""#).nth(1).unwrap();
        let expanded = toggle[..toggle.find('>').unwrap()].contains(r#"aria-expanded="true""#);
        assert_eq!(folded, !expanded, "{text}");
        folded
    };
    let shown = |text: &str| !folded(text);
    let hidden = folded;

    let page = get(&app, "/", Some(&student)).await;
    assert!(shown(&page.text), "{}", page.text);

    let saved = put(
        &app,
        "/api/v1/settings",
        &json!({"default_show_group_radargrams": false}),
        Some(&erik),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    assert_eq!(saved.body["default_show_group_radargrams"], false);
    let page = get(&app, "/", Some(&student)).await;
    assert!(hidden(&page.text), "{}", page.text);

    // One person's own wins over it, for them alone -- and "shown" is kept
    // as sent, since in this project it is not the same as deferring.
    let saved = put(
        &app,
        "/api/v1/preferences",
        &json!({"show_group_radargrams": true}),
        Some(&student),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    assert_eq!(saved.body["show_group_radargrams"], true);
    let page = get(&app, "/", Some(&student)).await;
    assert!(shown(&page.text), "{}", page.text);
    let page = get(&app, "/", Some(&erik)).await;
    assert!(hidden(&page.text), "{}", page.text);

    // Back to the project default by sending null.
    put(
        &app,
        "/api/v1/preferences",
        &json!({"show_group_radargrams": null}),
        Some(&student),
    )
    .await;
    let page = get(&app, "/", Some(&student)).await;
    assert!(hidden(&page.text), "{}", page.text);

    // At the project layer, shown is the neutral answer and stores nothing.
    put(
        &app,
        "/api/v1/settings",
        &json!({"default_show_group_radargrams": true}),
        Some(&erik),
    )
    .await;
    let marker = std::fs::read_to_string(project_root(dir.path()).join("ridal.toml")).unwrap();
    let live = marker
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .any(|l| l.contains("show_group_radargrams"));
    assert!(!live, "{marker}");
    let page = get(&app, "/", Some(&student)).await;
    assert!(shown(&page.text), "{}", page.text);
}

#[tokio::test]
async fn hiding_group_maps_cascades_from_the_project_to_the_person() {
    // The map's counterpart of #314, on the same terms. A group that is not
    // on the map is marked in the page itself, so its tracks are never
    // asked for.
    let hash = password_hash();
    let (dir, app) = app_with(vec![
        activated("erik", Role::Operator, DownloadScope::All, &hash),
        activated("student", Role::Picker, DownloadScope::All, &hash),
    ]);
    let erik = sign_in(&app, "erik").await;
    let student = sign_in(&app, "student").await;
    let shown = |text: &str| !text.contains("data-map-hidden");
    let hidden = |text: &str| text.contains("data-map-hidden");

    let page = get(&app, "/", Some(&student)).await;
    assert!(shown(&page.text), "{}", page.text);

    let saved = put(
        &app,
        "/api/v1/settings",
        &json!({"default_show_group_maps": false}),
        Some(&erik),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    assert_eq!(saved.body["default_show_group_maps"], false);
    let page = get(&app, "/", Some(&student)).await;
    assert!(hidden(&page.text), "{}", page.text);
    // The radargrams' setting is its own: hiding maps leaves them listed.
    assert!(!page.text.contains("data-folded"), "{}", page.text);

    // One person's own wins over it, for them alone.
    let saved = put(
        &app,
        "/api/v1/preferences",
        &json!({"show_group_maps": true}),
        Some(&student),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    assert_eq!(saved.body["show_group_maps"], true);
    let page = get(&app, "/", Some(&student)).await;
    assert!(shown(&page.text), "{}", page.text);
    let page = get(&app, "/", Some(&erik)).await;
    assert!(hidden(&page.text), "{}", page.text);
    let settings = get(&app, "/api/v1/settings", Some(&student)).await;
    assert_eq!(settings.body["default_show_group_maps"], false);
    assert_eq!(settings.body["my_show_group_maps"], true);

    // At the project layer, shown is the neutral answer and stores nothing.
    put(
        &app,
        "/api/v1/settings",
        &json!({"default_show_group_maps": true}),
        Some(&erik),
    )
    .await;
    let marker = std::fs::read_to_string(project_root(dir.path()).join("ridal.toml")).unwrap();
    let live = marker
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .any(|l| l.contains("show_group_maps"));
    assert!(!live, "{marker}");
    let page = get(&app, "/", Some(&erik)).await;
    assert!(shown(&page.text), "{}", page.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn the_download_defaults_cascade_from_the_project_to_the_person() {
    // #166, through the same cascade as every other setting: the project
    // says what a survey exports, a person may disagree, and the dialog
    // still wins for one download.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![
        activated("erik", Role::Operator, DownloadScope::All, &hash),
        activated("student", Role::Picker, DownloadScope::All, &hash),
    ]);
    let erik = sign_in(&app, "erik").await;
    let student = sign_in(&app, "student").await;
    let viewer_uri = format!("/view/{RADARGRAM}");
    let opens_on = |text: &str, value: &str| text.contains(&format!("value=\"{value}\" selected"));

    // Ridal's own answer, with nothing set anywhere.
    let page = get(&app, &viewer_uri, Some(&student)).await;
    assert!(opens_on(&page.text, "auto"), "{}", page.text);
    assert!(opens_on(&page.text, "geojson"), "{}", page.text);

    put(
        &app,
        "/api/v1/settings",
        &json!({"default_spacing": "25", "default_format": "csv"}),
        Some(&erik),
    )
    .await;
    let page = get(&app, &viewer_uri, Some(&student)).await;
    assert!(opens_on(&page.text, "25"), "{}", page.text);
    assert!(opens_on(&page.text, "csv"), "{}", page.text);

    // One person's own wins over it, for them alone.
    let saved = put(
        &app,
        "/api/v1/preferences",
        &json!({"level2_spacing": "5", "level2_format": "geojson-native"}),
        Some(&student),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    let page = get(&app, &viewer_uri, Some(&student)).await;
    assert!(opens_on(&page.text, "5"), "{}", page.text);
    assert!(opens_on(&page.text, "geojson-native"), "{}", page.text);
    let page = get(&app, &viewer_uri, Some(&erik)).await;
    assert!(opens_on(&page.text, "25"), "{}", page.text);

    // A spacing the dialogs do not offer is refused rather than stored.
    let refused = put(
        &app,
        "/api/v1/preferences",
        &json!({"level2_spacing": "17"}),
        Some(&student),
    )
    .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(refused.body["error"]["code"], "unknown_spacing");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn the_basemap_resolves_through_the_same_cascade() {
    // #177 added a third preference, and the point of naming the cascade was
    // that adding one is a call rather than a fourth chance to get the order
    // wrong. This is that claim, checked against what a page carries.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![
        activated("erik", Role::Operator, DownloadScope::All, &hash),
        activated("student", Role::Picker, DownloadScope::All, &hash),
    ]);
    let erik = sign_in(&app, "erik").await;
    let student = sign_in(&app, "student").await;
    let viewer_uri = format!("/view/{RADARGRAM}");
    let opens_with = |text: &str, id: &str| text.contains(&format!("data-basemap=\"{id}\""));

    // Nothing defined anywhere: the built-in, as before #177.
    let page = get(&app, &viewer_uri, Some(&student)).await;
    assert!(
        opens_with(&page.text, "esri-world-imagery"),
        "{}",
        page.text
    );

    let two = json!([
        {"id": "osm", "name": "OpenStreetMap",
         "url": "https://tile.example.org/osm/{z}/{x}/{y}.png"},
        {"id": "topo", "name": "Topographic",
         "url": "https://tile.example.org/topo/{z}/{x}/{y}.png"},
    ]);
    let saved = put(
        &app,
        "/api/v1/settings",
        &json!({"basemaps": two, "default_basemap": "topo"}),
        Some(&erik),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);

    // The project default reaches whoever has not chosen...
    let page = get(&app, &viewer_uri, Some(&student)).await;
    assert!(opens_with(&page.text, "topo"), "{}", page.text);
    // ...and all three are offered, so the layer control can switch.
    assert!(page.text.contains("OpenStreetMap"), "{}", page.text);
    assert!(page.text.contains("ESRI World Imagery"), "{}", page.text);
    // The add raw data page's map is one of them, not a map of its own.
    let page = get(&app, "/ingest", Some(&erik)).await;
    assert!(opens_with(&page.text, "topo"), "{}", page.text);
    assert!(page.text.contains("OpenStreetMap"), "{}", page.text);

    // One person's own wins, for them alone.
    let saved = put(
        &app,
        "/api/v1/preferences",
        &json!({"basemap": "osm"}),
        Some(&student),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    assert!(opens_with(
        &get(&app, &viewer_uri, Some(&student)).await.text,
        "osm"
    ));
    assert!(opens_with(
        &get(&app, &viewer_uri, Some(&erik)).await.text,
        "topo"
    ));

    // The catalog page carries them too -- it has one map per group.
    assert!(opens_with(
        &get(&app, "/", Some(&student)).await.text,
        "osm"
    ));

    // A preference for a basemap the project no longer offers falls back
    // rather than leaving that person's maps blank.
    put(
        &app,
        "/api/v1/settings",
        &json!({"basemaps": [], "default_basemap": null}),
        Some(&erik),
    )
    .await;
    let page = get(&app, &viewer_uri, Some(&student)).await;
    assert!(
        opens_with(&page.text, "esri-world-imagery"),
        "{}",
        page.text
    );
    // The stored preference is untouched: the project may well offer it
    // again, and forgetting it here would be a second, silent loss.
    let mine = get(&app, "/api/v1/preferences", Some(&student)).await;
    assert_eq!(mine.body["basemap"], "osm");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_basemap_preference_nothing_offers_is_refused() {
    // The same rule as an unknown profile: the layer control only lists what
    // is offered, so a stored id nothing matches would be unfixable from the
    // page that set it.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let refused = put(
        &app,
        "/api/v1/preferences",
        &json!({"basemap": "nope"}),
        Some(&erik),
    )
    .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.text);
    assert_eq!(refused.body["error"]["code"], "unknown_basemap");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_admin_setting_the_project_default_does_not_overwrite_anyone() {
    // The alternative -- a project default that stamps over personal
    // choices -- would make the operator's save button destructive in a way
    // nothing in the UI could warn about convincingly.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![
        activated("erik", Role::Operator, DownloadScope::All, &hash),
        activated("student", Role::Picker, DownloadScope::All, &hash),
    ]);
    let erik = sign_in(&app, "erik").await;
    let student = sign_in(&app, "student").await;

    put(
        &app,
        "/api/v1/preferences",
        &json!({"render_profile": "positive"}),
        Some(&student),
    )
    .await;
    put(
        &app,
        "/api/v1/settings",
        &json!({"default_profile": "abslog"}),
        Some(&erik),
    )
    .await;

    let mine = get(&app, "/api/v1/preferences", Some(&student)).await;
    assert_eq!(mine.body["render_profile"], "positive");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_anonymous_reader_has_nowhere_to_keep_a_preference() {
    let hash = password_hash();
    let (_dir, app) = app_with(vec![activated(
        "erik",
        Role::Admin,
        DownloadScope::All,
        &hash,
    )]);

    // A 401 rather than a silent no-op: the page would otherwise show a
    // saved setting that was never saved.
    let refused = put(
        &app,
        "/api/v1/preferences",
        &json!({"render_profile": "abslog"}),
        None,
    )
    .await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert!(refused.text.contains("?profile="), "{}", refused.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_merged_download_asks_whose_picks_when_nobody_is_signed_in() {
    // "Mine" has no meaning for an anonymous reader, and guessing would
    // hand back an empty file that looks complete.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![activated(
        "erik",
        Role::Admin,
        DownloadScope::All,
        &hash,
    )]);

    let refused = get(&app, "/api/v1/catalog/level2", None).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(refused.body["error"]["code"], "user_required");
    assert!(refused.text.contains("?user="), "{}", refused.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn signing_out_clears_the_cookie_and_the_session_with_it() {
    let hash = password_hash();
    let (_dir, app) = app_with(vec![activated(
        "erik",
        Role::Admin,
        DownloadScope::All,
        &hash,
    )]);
    let session = sign_in(&app, "erik").await;
    assert_eq!(
        get(&app, "/api/v1/auth/me", Some(&session)).await.body["user"],
        "erik"
    );

    let out = post(&app, "/api/v1/auth/logout", &json!({}), Some(&session)).await;
    assert_eq!(out.status, StatusCode::OK);
    let cleared = out.cookie.expect("signing out must clear the cookie");
    assert!(cleared.contains("Max-Age=0"), "{cleared}");
    assert!(cleared.starts_with("ridal_session=;"), "{cleared}");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_session_survives_a_restart() {
    // The reason a signed cookie is the smaller option: the key is on disk,
    // so nothing about sessions has to be.
    let hash = password_hash();
    let (dir, first) = app_with(vec![activated(
        "erik",
        Role::Admin,
        DownloadScope::All,
        &hash,
    )]);
    let session = sign_in(&first, "erik").await;

    // A second server over the same site, as a restart would be.
    let second = site_router(dir.path(), AccessOptions::default());
    let me = get(&second, "/api/v1/auth/me", Some(&session)).await;
    assert_eq!(me.body["user"], "erik", "a restart signed everyone out");

    // The key lives at the site root, readable by its owner only, and never
    // in a project, whose directory is meant to be portable.
    let key = dir.path().join(crate::server::auth::SESSION_KEY_FILE);
    assert!(key.exists());
    assert!(!data(dir.path()).join("session.key").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&key).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "{mode:o}");
    }
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn ridal_gui_serves_its_project_to_the_local_person_with_no_login() {
    // `ridal gui` has no accounts: the person at the machine is the local
    // default user, the project lives at `/p/default/`, and nothing asks
    // anyone to sign in.
    let dir = tempfile::tempdir().unwrap();
    Project::init(dir.path(), Some("test")).unwrap();
    let data_dir = dir.path().join(crate::project::DEFAULT_DATA_DIR);
    write_test_nc(
        &data_dir
            .join(crate::project::DEFAULT_RADARGRAM_DIR)
            .join("line-01.nc"),
        RADARGRAM,
    );
    let app = gui_router(dir.path(), AccessOptions::default());

    // `/` itself, not the project page `scoped` would make of it.
    let home = send(
        &app,
        Request::builder().uri("/").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(home.status, StatusCode::SEE_OTHER);
    let catalog = get(&app, "/p/default/", None).await;
    assert_eq!(catalog.status, StatusCode::OK, "{}", catalog.text);
    // The page builds its links from its own key.
    assert!(
        catalog.text.contains(r#"data-page-base="/p/default""#),
        "{}",
        catalog.text
    );
    // No sign-in link, and no way back to a site there is not.
    assert!(!catalog.text.contains(">Sign in<"), "{}", catalog.text);
    assert!(!catalog.text.contains(">All projects<"), "{}", catalog.text);
    assert!(
        !catalog.text.contains(">Site settings<"),
        "{}",
        catalog.text
    );

    let settings = get(&app, "/api/v1/projects/default/settings", None).await;
    assert_eq!(settings.body["user"], "default");
    assert_eq!(settings.body["role"], "operator");
    assert_eq!(settings.body["authentication_configured"], false);
    assert_eq!(settings.body["can_edit_access"], false);

    let saved = put(
        &app,
        "/api/v1/projects/default/datasets/line-01/interpretations/default",
        &document(RADARGRAM),
        None,
    )
    .await;
    assert_eq!(saved.status, StatusCode::CREATED, "{}", saved.text);

    // The site's own management is not there to be reached.
    for uri in ["/api/v1/accounts", "/api/v1/projects"] {
        assert_eq!(
            get(&app, uri, None).await.status,
            StatusCode::NOT_FOUND,
            "{uri}"
        );
    }
    let login = get(&app, "/login", None).await;
    assert!(login.text.contains("no accounts"), "{}", login.text);

    // Serving wrote no secret and no membership file into the project.
    assert!(!data_dir.join("users.json").exists());
    assert!(!data_dir.join("session.key").exists());
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn ridal_gui_ignores_memberships_and_leaves_them_alone() {
    // A project taken out of a site keeps its memberships, and `ridal gui`
    // neither applies them -- there is no one to sign in as -- nor rewrites
    // them, so the project can go back into its site unchanged.
    let dir = tempfile::tempdir().unwrap();
    let project = Project::init(dir.path(), Some("test")).unwrap();
    members::update(project.documents(), |set| {
        set.require_auth_to_read = true;
        set.upsert(&id("anna"), Role::Admin, DownloadScope::All);
        Ok(())
    })
    .unwrap();
    let before = std::fs::read_to_string(
        dir.path()
            .join(crate::project::DEFAULT_DATA_DIR)
            .join("users.json"),
    )
    .unwrap();

    let app = gui_router(dir.path(), AccessOptions::default());
    let settings = get(&app, "/api/v1/projects/default/settings", None).await;
    assert_eq!(settings.status, StatusCode::OK, "{}", settings.text);
    assert_eq!(settings.body["role"], "operator");
    let saved = put(
        &app,
        "/api/v1/site/preferences",
        &json!({"theme": "dark"}),
        None,
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);

    let after = std::fs::read_to_string(
        dir.path()
            .join(crate::project::DEFAULT_DATA_DIR)
            .join("users.json"),
    )
    .unwrap();
    assert_eq!(before, after);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn ridal_gui_keeps_the_theme_with_the_project() {
    // "My site settings" under `ridal gui` belong to its one project: the
    // theme saved there is the one every page of it renders with.
    let dir = tempfile::tempdir().unwrap();
    Project::init(dir.path(), Some("test")).unwrap();
    let app = gui_router(dir.path(), AccessOptions::default());

    let saved = put(
        &app,
        "/api/v1/site/preferences",
        &json!({"theme": "dark"}),
        None,
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    let page = get(&app, "/p/default/settings", None).await;
    assert!(
        page.text.contains("<html lang=\"en\" data-theme=\"dark\">"),
        "{}",
        page.text
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn the_first_account_takes_effect_without_a_restart() {
    // What lets `ridal site account add` say there is nothing to restart.
    // The account file is read per request, so a server already serving a
    // read-only site becomes one people can sign in to the moment the file
    // appears beneath it.
    let hash = password_hash();
    let (dir, app) = app_with(Vec::new());

    let before = get(&app, "/api/v1/auth/me", None).await;
    assert_eq!(before.body["authentication_configured"], false);

    // An administrator appears, as the command line would create one --
    // without this server being told.
    write_people(
        dir.path(),
        &UserSet {
            users: vec![activated("erik", Role::Admin, DownloadScope::All, &hash)],
            ..UserSet::default()
        },
    );

    let after = get(&app, "/api/v1/auth/me", None).await;
    assert_eq!(after.body["authentication_configured"], true);
    let session = sign_in(&app, "erik").await;
    assert_eq!(
        get(&app, "/api/v1/auth/me", Some(&session)).await.body["user"],
        "erik"
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_damaged_membership_file_denies_everything_rather_than_opening_it() {
    // The failure mode worth naming: an empty policy looks like a safe
    // fallback and is the permissive one -- public read, anonymous
    // downloads of everything. A project that had required a login would
    // have started serving its catalog to anyone the moment its policy
    // file was damaged.
    let hash = password_hash();
    let (dir, app) = app_with(vec![activated(
        "erik",
        Role::Admin,
        DownloadScope::All,
        &hash,
    )]);

    // Readable while the file is intact.
    assert_eq!(
        get(&app, "/api/v1/datasets", None).await.status,
        StatusCode::OK
    );

    std::fs::write(data(dir.path()).join("users.json"), "{ not json at all").unwrap();

    // And closed once it is not: no public read, and no downloads.
    assert_eq!(
        get(&app, "/api/v1/datasets", None).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get(
            &app,
            &format!("/api/v1/datasets/{RADARGRAM}/views/standard/image?width=20"),
            None
        )
        .await
        .status,
        StatusCode::UNAUTHORIZED
    );
    // The way in still renders, so the server is visibly refusing rather
    // than simply broken.
    assert_eq!(get(&app, "/login", None).await.status, StatusCode::OK);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_bind_that_cannot_carry_a_password_refuses_one_per_request() {
    // Sampling this at startup was not enough: a public --read-only server
    // with no accounts starts legitimately, and the first administrator
    // can be created while it runs. The guard has to be asked on the
    // request, not remembered from boot.
    let hash = password_hash();
    let (_dir, app) = app_with_set_and_access(
        UserSet {
            users: vec![activated("erik", Role::Admin, DownloadScope::All, &hash)],
            ..UserSet::default()
        },
        AccessOptions {
            allow_password_login: false,
            ..AccessOptions::default()
        },
    );

    let refused = post(
        &app,
        "/api/v1/auth/login",
        &json!({"name": "erik", "password": password()}),
        None,
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(refused.body["error"]["code"], "insecure_transport");
    assert!(refused.text.contains("reverse proxy"), "{}", refused.text);
    assert!(refused.cookie.is_none(), "no session may be issued");

    // Redeeming an invite sends a password too, so it is guarded the same.
    let redeem = post(
        &app,
        "/api/v1/auth/invite",
        &json!({"token": "whatever", "password": format!("{}-new", password())}),
        None,
    )
    .await;
    assert_eq!(redeem.status, StatusCode::FORBIDDEN);
    assert_eq!(redeem.body["error"]["code"], "insecure_transport");

    // Reading is unaffected -- the guard is about passwords on the wire,
    // not about who may look.
    assert_eq!(
        get(&app, "/api/v1/datasets", None).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_invalid_invite_is_refused_without_hashing_the_password() {
    // Argon2id is deliberately expensive, so hashing before checking the
    // token let an unauthenticated caller spend a hash of the server's CPU
    // per request. Counted rather than timed (#430): a timed request also
    // pays for routing, the store and first use, which under coverage
    // instrumentation cost more than a hash with the token checked first.
    let hash = password_hash();
    let mut invited = activated("student", Role::Picker, DownloadScope::All, &hash);
    invited.password_hash = None;
    invited.invite = Some(Invite {
        token_hash: blake3::hash(b"good-token").to_hex().to_string(),
        expires: super::auth::now() + 3600,
        project: None,
        role: None,
        download: None,
    });
    let (_dir, app) = app_with(vec![
        activated("erik", Role::Admin, DownloadScope::All, &hash),
        invited,
    ]);
    let hashes = || accounts::HASHES.with(|n| n.get());

    let before = hashes();
    let refused = post(
        &app,
        "/api/v1/auth/invite",
        &json!({"token": "not-a-real-token", "password": format!("{}-new", password())}),
        None,
    )
    .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        hashes() - before,
        0,
        "rejecting a bad token hashed the password -- the token is being \
         checked after the hash again"
    );

    // The control: a valid token is hashed, and counted, on this thread. If
    // the hash moved off it (to `spawn_blocking`, say), the count above
    // would be zero whatever the order, and this says so.
    let before = hashes();
    let redeemed = post(
        &app,
        "/api/v1/auth/invite",
        &json!({"token": "good-token", "password": format!("{}-new", password())}),
        None,
    )
    .await;
    assert_eq!(redeemed.status, StatusCode::OK, "{}", redeemed.text);
    assert_eq!(
        hashes() - before,
        1,
        "redeeming a valid invite was not counted as one hash on the test's \
         thread, so the count of zero above proves nothing"
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_read_only_server_tells_an_anonymous_caller_the_truth() {
    // Signing in cannot make a write succeed on a read-only server, so
    // answering "sign in and try again" sends someone down a road with no
    // end. The refusal has to name the flag even for a caller who has no
    // account at all.
    let hash = password_hash();
    let (_dir, app) = app_with_set_and_access(
        UserSet {
            users: vec![activated("erik", Role::Picker, DownloadScope::All, &hash)],
            ..UserSet::default()
        },
        AccessOptions {
            read_only: true,
            ..AccessOptions::default()
        },
    );

    let refused = put(
        &app,
        &interpretation_uri("erik"),
        &document(RADARGRAM),
        None,
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(refused.body["error"]["code"], "read_only");

    // Reading is untouched: `require` checks the effective role before it
    // looks at why that role is what it is.
    assert_eq!(
        get(&app, "/api/v1/datasets", None).await.status,
        StatusCode::OK
    );
    assert_eq!(
        get(&app, &format!("/view/{RADARGRAM}"), None).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_read_only_server_caps_even_an_administrator() {
    let hash = password_hash();
    let (_dir, app) = app_with_set_and_access(
        UserSet {
            users: vec![activated("erik", Role::Admin, DownloadScope::All, &hash)],
            ..UserSet::default()
        },
        AccessOptions {
            read_only: true,
            ..AccessOptions::default()
        },
    );

    let session = sign_in(&app, "erik").await;
    assert_eq!(role_of(&app, Some(&session)).await, "viewer");

    let refused = put(
        &app,
        &interpretation_uri("erik"),
        &document(RADARGRAM),
        Some(&session),
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    // Names the flag, because the operator of the server is the one who can
    // change it -- "you are a viewer" would be true and useless.
    assert_eq!(refused.body["error"]["code"], "read_only");

    // Reading is unaffected.
    assert_eq!(
        get(&app, "/api/v1/datasets", Some(&session)).await.status,
        StatusCode::OK
    );
}

/// Builds an app with two radargrams, one of them unlisted, and the given
/// users.
fn app_with_an_unlisted_radargram(set: UserSet) -> (tempfile::TempDir, Router) {
    use crate::project::overrides::{self, RadargramOverride};

    let dir = new_site();
    // With coordinate axes, so the group map has tracks to draw: whether an
    // unlisted radargram reaches that map is one of the things this fixture
    // is for.
    for id in ["line-01", "line-02"] {
        super::interp_routes_tests::write_test_nc_with_axes(
            &radargrams(dir.path()).join(format!("{id}.nc")),
            id,
            None,
        );
    }
    write_people(dir.path(), &set);
    let project = open_project(dir.path());
    overrides::update(project.documents(), |o| {
        o.radargrams.insert(
            crate::identity::RadargramId::new("line-02").unwrap(),
            RadargramOverride {
                unlisted: true,
                ..Default::default()
            },
        );
        Ok(())
    })
    .unwrap();

    let router = site_router(dir.path(), AccessOptions::default());
    (dir, router)
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_unlisted_radargram_is_absent_from_a_pickers_listing_and_present_for_an_operator() {
    let hash = password_hash();
    let (_dir, app) = app_with_an_unlisted_radargram(UserSet {
        users: vec![
            activated("student", Role::Picker, DownloadScope::All, &hash),
            activated("erik", Role::Operator, DownloadScope::All, &hash),
        ],
        ..UserSet::default()
    });

    let ids = |body: &Value| -> Vec<String> {
        body["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["radargram_id"].as_str().unwrap().to_string())
            .collect()
    };

    let student = sign_in(&app, "student").await;
    let seen = ids(&get(&app, "/api/v1/datasets", Some(&student)).await.body);
    assert_eq!(seen, vec!["line-01"], "a picker sees only the listed one");

    // The operator is the person who can change it, so hiding it from them
    // would leave no way to find it again.
    let erik = sign_in(&app, "erik").await;
    let seen = ids(&get(&app, "/api/v1/datasets", Some(&erik)).await.body);
    assert_eq!(seen, vec!["line-01", "line-02"]);

    // Curation, not access control: the picker can still open it by id,
    // which is exactly what "unlisted" claims and all it claims.
    let response = get(&app, "/api/v1/datasets/line-02", Some(&student)).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text);

    // The viewer lists what is beside the open radargram, by the same rule.
    for (user, uri, other, told) in [
        (&student, "/view/line-01", "line-02", false),
        (&erik, "/view/line-01", "line-02", true),
        (&student, "/view/line-02", "line-01", true),
    ] {
        let page = get(&app, uri, Some(user)).await;
        assert_eq!(page.status, StatusCode::OK, "{}", page.text);
        assert_eq!(page.text.contains(other), told, "{uri}: {}", page.text);
    }
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn the_group_jump_list_counts_unlisted_members_only_for_an_admin() {
    // #309 + #285. The unlisted count is a badge only whoever can already
    // see those entries gets; for anyone else the jump list simply omits
    // them, so it cannot announce that an unlisted radargram exists.
    use crate::project::overrides::{self, RadargramOverride};

    let hash = password_hash();
    let dir = new_site();
    // Two groups, so the jump list is rendered at all, one member each.
    for (id, group) in [("line-01", "Drønbreen"), ("line-02", "Kroppbreen")] {
        super::interp_routes_tests::write_test_nc_with_axes(
            &radargrams(dir.path()).join(format!("{id}.nc")),
            id,
            Some(group),
        );
    }
    write_people(
        dir.path(),
        &UserSet {
            users: vec![
                activated("student", Role::Picker, DownloadScope::All, &hash),
                activated("erik", Role::Admin, DownloadScope::All, &hash),
            ],
            ..UserSet::default()
        },
    );
    let project = open_project(dir.path());
    overrides::update(project.documents(), |o| {
        o.radargrams.insert(
            crate::identity::RadargramId::new("line-02").unwrap(),
            RadargramOverride {
                unlisted: true,
                ..Default::default()
            },
        );
        Ok(())
    })
    .unwrap();
    let app = site_router(dir.path(), AccessOptions::default());

    let student = sign_in(&app, "student").await;
    let page = get(&app, "/", Some(&student)).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    // The picker sees one group (the other's only member is unlisted), so
    // there is no jump list and certainly no unlisted badge.
    assert!(
        !page.text.contains(r#"class="group-list""#),
        "{}",
        page.text
    );
    assert!(!page.text.contains("group-list-unlisted"), "{}", page.text);

    let erik = sign_in(&app, "erik").await;
    let page = get(&app, "/", Some(&erik)).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    // Both groups, and the unlisted one counted only for the admin who can
    // already see it: Drønbreen's one listed member, Kroppbreen's none.
    assert_eq!(
        page.text.matches(r#"class="group-list-count">"#).count(),
        2,
        "{}",
        page.text
    );
    assert!(
        page.text
            .contains(r#"class="group-list-unlisted">(1 unlisted)"#),
        "{}",
        page.text
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn listed_group_maps_hides_only_the_maps_of_groups_with_nothing_listed() {
    // #447. A third answer to the maps setting: shown, except where every
    // radargram in the group is unlisted.
    use crate::project::overrides::{self, RadargramOverride};

    let hash = password_hash();
    let dir = new_site();
    for (id, group) in [("line-01", "Drønbreen"), ("line-02", "Kroppbreen")] {
        super::interp_routes_tests::write_test_nc_with_axes(
            &radargrams(dir.path()).join(format!("{id}.nc")),
            id,
            Some(group),
        );
    }
    write_people(
        dir.path(),
        &UserSet {
            users: vec![
                activated("erik", Role::Operator, DownloadScope::All, &hash),
                activated("student", Role::Picker, DownloadScope::All, &hash),
            ],
            ..UserSet::default()
        },
    );
    let project = open_project(dir.path());
    overrides::update(project.documents(), |o| {
        o.radargrams.insert(
            crate::identity::RadargramId::new("line-02").unwrap(),
            RadargramOverride {
                unlisted: true,
                ..Default::default()
            },
        );
        Ok(())
    })
    .unwrap();
    let app = site_router(dir.path(), AccessOptions::default());
    let erik = sign_in(&app, "erik").await;

    // Whether each group's tracks are left off the map, in page order.
    let maps_hidden = |text: &str| -> Vec<bool> {
        text.split(r#"<tbody class="group""#)
            .skip(1)
            .map(|rest| rest[..rest.find('>').unwrap()].contains("data-map-hidden"))
            .collect()
    };
    let page = get(&app, "/", Some(&erik)).await;
    assert_eq!(maps_hidden(&page.text), vec![false, false], "{}", page.text);

    let saved = put(
        &app,
        "/api/v1/settings",
        &json!({"default_show_group_maps": "listed"}),
        Some(&erik),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    assert_eq!(saved.body["default_show_group_maps"], "listed");
    let marker = std::fs::read_to_string(project_root(dir.path()).join("ridal.toml")).unwrap();
    assert!(marker.contains(r#"show_group_maps = "listed""#), "{marker}");

    // Drønbreen has a listed radargram and stays on the map; Kroppbreen's
    // only one is unlisted, so its box beside the map is not ticked.
    let page = get(&app, "/", Some(&erik)).await;
    assert_eq!(maps_hidden(&page.text), vec![false, true], "{}", page.text);
    let boxes: Vec<bool> = page
        .text
        .split("data-map-group=")
        .skip(1)
        .map(|rest| rest[..rest.find('>').unwrap()].ends_with(" checked"))
        .collect();
    assert_eq!(boxes, vec![true, false], "{}", page.text);

    // A picker never sees Kroppbreen, and Drønbreen's map is shown.
    let student = sign_in(&app, "student").await;
    let page = get(&app, "/", Some(&student)).await;
    assert_eq!(maps_hidden(&page.text), vec![false], "{}", page.text);

    // The same answer as a personal preference, read back as sent.
    let saved = put(
        &app,
        "/api/v1/preferences",
        &json!({"show_group_maps": "listed"}),
        Some(&student),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    assert_eq!(saved.body["show_group_maps"], "listed");
    let settings = get(&app, "/api/v1/settings", Some(&student)).await;
    assert_eq!(settings.body["my_show_group_maps"], "listed");

    // Anything else is refused rather than read as one of the three.
    let refused = put(
        &app,
        "/api/v1/settings",
        &json!({"default_show_group_maps": "sometimes"}),
        Some(&erik),
    )
    .await;
    assert!(refused.status.is_client_error(), "{}", refused.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_operator_can_rename_a_radargram_without_restarting_the_server() {
    let hash = password_hash();
    let (_dir, app) = app_with_an_unlisted_radargram(UserSet {
        users: vec![
            activated("student", Role::Picker, DownloadScope::All, &hash),
            activated("erik", Role::Operator, DownloadScope::All, &hash),
        ],
        ..UserSet::default()
    });
    let erik = sign_in(&app, "erik").await;

    // The dialog asks what the field would be without an override, which
    // is the whole reason "revert" can be offered honestly.
    let before = get(&app, "/api/v1/datasets/line-01/properties", Some(&erik)).await;
    assert_eq!(before.status, StatusCode::OK, "{}", before.text);
    assert!(before.body["effective"]["display_name"].is_null());
    assert_eq!(before.body["overridden"]["display_name"], false);

    let saved = put(
        &app,
        "/api/v1/datasets/line-01/properties",
        &json!({"display_name": "A better name", "unlisted": false}),
        Some(&erik),
    )
    .await;
    assert_eq!(saved.status, StatusCode::NO_CONTENT, "{}", saved.text);

    // Visible immediately: the catalog is re-resolved, not read once at
    // startup.
    let listing = get(&app, "/api/v1/datasets", Some(&erik)).await;
    let entry = listing.body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["radargram_id"] == "line-01")
        .unwrap()
        .clone();
    assert_eq!(entry["effective_label"], "A better name");

    let after = get(&app, "/api/v1/datasets/line-01/properties", Some(&erik)).await;
    assert_eq!(after.body["overridden"]["display_name"], true);
    // And what it would go back to, which here is "nothing, so the id".
    assert!(after.body["from_file"]["display_name"].is_null());

    // Reverting leaves no trace, rather than an empty entry that reads as
    // "somebody configured this".
    let reverted = put(
        &app,
        "/api/v1/datasets/line-01/properties",
        &json!({"display_name": null, "unlisted": false}),
        Some(&erik),
    )
    .await;
    assert_eq!(reverted.status, StatusCode::NO_CONTENT, "{}", reverted.text);
    let listing = get(&app, "/api/v1/datasets", Some(&erik)).await;
    let entry = listing.body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["radargram_id"] == "line-01")
        .unwrap()
        .clone();
    assert_eq!(entry["effective_label"], "line-01");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_operator_can_set_and_revert_an_elevation_range() {
    // #168: the elevation range lives on the same properties document as
    // display_name/group, edited and reverted the same way.
    let hash = password_hash();
    let (_dir, app) = app_with_an_unlisted_radargram(UserSet {
        users: vec![activated("erik", Role::Operator, DownloadScope::All, &hash)],
        ..UserSet::default()
    });
    let erik = sign_in(&app, "erik").await;

    let before = get(&app, "/api/v1/datasets/line-01/properties", Some(&erik)).await;
    assert_eq!(before.status, StatusCode::OK, "{}", before.text);
    assert!(before.body["effective"]["elevation_min"].is_null());
    assert_eq!(before.body["overridden"]["elevation"], false);

    // min >= max is refused rather than silently accepted and then
    // excluding every trace once the corrected view tries to use it.
    let invalid = put(
        &app,
        "/api/v1/datasets/line-01/properties",
        &json!({"unlisted": false, "elevation_min": 100.0, "elevation_max": 100.0}),
        Some(&erik),
    )
    .await;
    assert_eq!(invalid.status, StatusCode::BAD_REQUEST, "{}", invalid.text);
    assert_eq!(invalid.body["error"]["code"], "invalid_elevation_range");

    let saved = put(
        &app,
        "/api/v1/datasets/line-01/properties",
        &json!({"unlisted": false, "elevation_min": 50.0, "elevation_max": 150.0}),
        Some(&erik),
    )
    .await;
    assert_eq!(saved.status, StatusCode::NO_CONTENT, "{}", saved.text);

    let after = get(&app, "/api/v1/datasets/line-01/properties", Some(&erik)).await;
    assert_eq!(after.body["effective"]["elevation_min"], 50.0);
    assert_eq!(after.body["effective"]["elevation_max"], 150.0);
    assert_eq!(after.body["overridden"]["elevation"], true);

    // Reverting (both bounds null) leaves no trace, exactly like
    // display_name.
    let reverted = put(
        &app,
        "/api/v1/datasets/line-01/properties",
        &json!({"unlisted": false, "elevation_min": null, "elevation_max": null}),
        Some(&erik),
    )
    .await;
    assert_eq!(reverted.status, StatusCode::NO_CONTENT, "{}", reverted.text);
    let after_revert = get(&app, "/api/v1/datasets/line-01/properties", Some(&erik)).await;
    assert!(after_revert.body["effective"]["elevation_min"].is_null());
    assert_eq!(after_revert.body["overridden"]["elevation"], false);

    // This fixture has no `elevation` axis, so its refusal is the *file*
    // cause however the window is set -- which is worth pinning on its
    // own: a saved floor and cap must not turn an unsupported file into a
    // reported bad window. The `topo_window_invalid` counterpart needs a
    // fixture with real axes, and lives in `app.rs`.
    let geometry = get(
        &app,
        "/api/v1/datasets/line-01/views/topo/geometry",
        Some(&erik),
    )
    .await;
    assert_eq!(
        geometry.status,
        StatusCode::BAD_REQUEST,
        "{}",
        geometry.text
    );
    assert_eq!(geometry.body["error"]["code"], "topo_unavailable");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_bad_elevation_window_is_reported_as_a_window_problem_not_an_unsupported_file() {
    // The other half of the cause split (#168), on a fixture that *can*
    // support the corrected view. Without real `elevation`/`depth` axes a
    // radargram refuses for the file cause before the window is ever
    // examined, so only a fixture like this can pin the HTTP mapping for
    // `topo_window_invalid` -- which is the code the viewer keys its
    // visible warning off.
    let dir = new_site();

    let path = radargrams(dir.path()).join("topo-line.nc");
    let (n_samples, n_traces) = (16usize, 32usize);
    {
        let mut file = netcdf::create(&path).unwrap();
        file.add_dimension("y", n_samples).unwrap();
        file.add_dimension("x", n_traces).unwrap();
        let mut data = file.add_variable::<f32>("data", &["y", "x"]).unwrap();
        // Varying, not constant: a flat array makes the percentile
        // estimate degenerate (low == high) and every render fails for a
        // reason that has nothing to do with what this test is about.
        let values: Vec<f32> = (0..(n_samples * n_traces))
            .map(|i| (i % 97) as f32)
            .collect();
        data.put_values(&values, ..).unwrap();
        let mut elevation = file.add_variable::<f64>("elevation", &["x"]).unwrap();
        elevation
            .put_values(
                &(0..n_traces)
                    .map(|i| 100.0 + i as f64 * 0.1)
                    .collect::<Vec<f64>>(),
                ..,
            )
            .unwrap();
        let mut depth = file.add_variable::<f64>("depth", &["y"]).unwrap();
        depth
            .put_values(
                &(0..n_samples)
                    .map(|i| i as f64 * 0.05)
                    .collect::<Vec<f64>>(),
                ..,
            )
            .unwrap();
        test_support::mark_as_ridal(&mut file, "topo-line");
    }

    let hash = password_hash();
    write_people(
        dir.path(),
        &UserSet {
            users: vec![activated("erik", Role::Operator, DownloadScope::All, &hash)],
            ..UserSet::default()
        },
    );

    let app = site_router(dir.path(), AccessOptions::default());
    let erik = sign_in(&app, "erik").await;

    // With no window configured the view resolves fine.
    let ok = get(
        &app,
        "/api/v1/datasets/topo-line/views/topo/geometry",
        Some(&erik),
    )
    .await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.text);

    // A floor above the highest surface leaves no rows to draw.
    let saved = put(
        &app,
        "/api/v1/datasets/topo-line/properties",
        &json!({"unlisted": false, "elevation_min": 9000.0}),
        Some(&erik),
    )
    .await;
    assert_eq!(saved.status, StatusCode::NO_CONTENT, "{}", saved.text);

    for path in [
        "/api/v1/datasets/topo-line/views/topo/geometry",
        "/api/v1/datasets/topo-line/views/topo/overview",
        "/api/v1/datasets/topo-line/views/topo/chunks/default/0/0",
    ] {
        let refused = get(&app, path, Some(&erik)).await;
        assert_eq!(
            refused.status,
            StatusCode::BAD_REQUEST,
            "{path}: {}",
            refused.text
        );
        assert_eq!(
            refused.body["error"]["code"], "topo_window_invalid",
            "{path} must blame the window, not the file"
        );
    }

    // And the standard view is unaffected by a window it does not use.
    let standard = get(
        &app,
        "/api/v1/datasets/topo-line/views/standard/overview",
        Some(&erik),
    )
    .await;
    assert_eq!(standard.status, StatusCode::OK, "{}", standard.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_picker_cannot_edit_properties() {
    let hash = password_hash();
    let (_dir, app) = app_with_an_unlisted_radargram(UserSet {
        users: vec![
            activated("student", Role::Picker, DownloadScope::All, &hash),
            activated("erik", Role::Operator, DownloadScope::All, &hash),
        ],
        ..UserSet::default()
    });
    let student = sign_in(&app, "student").await;

    let response = put(
        &app,
        "/api/v1/datasets/line-01/properties",
        &json!({"display_name": "Mine now", "unlisted": false}),
        Some(&student),
    )
    .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN, "{}", response.text);
    // Reading is gated too: what a project says over its files is an
    // operator's working notes, not something a picker needs.
    assert_eq!(
        get(&app, "/api/v1/datasets/line-01/properties", Some(&student))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn moving_a_radargram_into_a_named_group_takes_effect_at_once() {
    let hash = password_hash();
    let (_dir, app) = app_with_an_unlisted_radargram(UserSet {
        users: vec![activated("erik", Role::Operator, DownloadScope::All, &hash)],
        ..UserSet::default()
    });
    let erik = sign_in(&app, "erik").await;

    // Named without being spelled: the slug is derived exactly as
    // processing derives it, so an operator never has to know about slugs.
    let saved = put(
        &app,
        "/api/v1/datasets/line-01/properties",
        &json!({"grouping": "group", "group_name": "Drønbreen 2022", "unlisted": false}),
        Some(&erik),
    )
    .await;
    assert_eq!(saved.status, StatusCode::NO_CONTENT, "{}", saved.text);

    let properties = get(&app, "/api/v1/datasets/line-01/properties", Some(&erik)).await;
    assert_eq!(properties.body["effective"]["group_name"], "Drønbreen 2022");
    assert_eq!(properties.body["effective"]["group_id"], "dronbreen-2022");
    // The dialog still reports what the field would be without the
    // override, which is what makes the revert offer meaningful rather
    // than a leap of faith. Here that is *ungrouped*: the file declares no
    // group, and the only directory above it is the project's own
    // `radargrams/`, which is where a project keeps its files rather than
    // a group anyone chose. This assertion used to read "radargrams" and
    // was writing the fallback bug down as though it were the design.
    assert!(properties.body["from_file"]["group_id"].is_null());
    assert_eq!(properties.body["overridden"]["group"], true);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_unlisted_radargram_is_off_the_group_map_too() {
    // A track on the group map is a listing by another means. A group with
    // one listed member and one unlisted one still renders for a `picker`,
    // so without filtering the map endpoint their track would be drawn --
    // the one thing unlisting does claim to prevent.
    let hash = password_hash();
    let (dir, app) = app_with_an_unlisted_radargram(UserSet {
        users: vec![
            activated("student", Role::Picker, DownloadScope::All, &hash),
            activated("erik", Role::Operator, DownloadScope::All, &hash),
        ],
        ..UserSet::default()
    });
    let _ = dir;
    let erik = sign_in(&app, "erik").await;

    // Put both in one group, so the group survives the filter.
    for id in ["line-01", "line-02"] {
        let response = put(
            &app,
            &format!("/api/v1/datasets/{id}/properties"),
            &json!({
                "grouping": "group",
                "group_name": "Shared",
                "unlisted": id == "line-02",
            }),
            Some(&erik),
        )
        .await;
        assert_eq!(response.status, StatusCode::NO_CONTENT, "{}", response.text);
    }

    let named = |body: &Value| -> Vec<String> {
        body.as_object()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default()
    };

    let student = sign_in(&app, "student").await;
    let seen = get(&app, "/api/v1/groups/shared/tracks", Some(&student)).await;
    assert_eq!(
        named(&seen.body),
        vec!["line-01"],
        "the unlisted member must not be drawn: {}",
        seen.text
    );
    assert_eq!(seen.body["line-01"]["unlisted"], json!(false));

    // The operator, who can change it, still sees it -- and the payload
    // carries the flag the maps style by (#192).
    let seen = get(&app, "/api/v1/groups/shared/tracks", Some(&erik)).await;
    let mut ids = named(&seen.body);
    ids.sort();
    assert_eq!(ids, vec!["line-01", "line-02"]);
    assert_eq!(seen.body["line-01"]["unlisted"], json!(false));
    assert_eq!(seen.body["line-02"]["unlisted"], json!(true));
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn unlisting_takes_a_radargram_out_of_a_pickers_listing_at_once() {
    let hash = password_hash();
    let (_dir, app) = app_with_an_unlisted_radargram(UserSet {
        users: vec![
            activated("student", Role::Picker, DownloadScope::All, &hash),
            activated("erik", Role::Operator, DownloadScope::All, &hash),
        ],
        ..UserSet::default()
    });
    let student = sign_in(&app, "student").await;
    let erik = sign_in(&app, "erik").await;

    let count = |body: &Value| body["entries"].as_array().unwrap().len();
    assert_eq!(
        count(&get(&app, "/api/v1/datasets", Some(&student)).await.body),
        1
    );

    put(
        &app,
        "/api/v1/datasets/line-01/properties",
        &json!({"unlisted": true}),
        Some(&erik),
    )
    .await;

    assert_eq!(
        count(&get(&app, "/api/v1/datasets", Some(&student)).await.body),
        0,
        "the picker's listing empties"
    );
    assert_eq!(
        count(&get(&app, "/api/v1/datasets", Some(&erik)).await.body),
        2,
        "the operator still sees both"
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_operator_can_rename_a_group_in_one_place() {
    // The point of keeping a group's name with the group: one save, and
    // every member reports the new name. Renaming it through a member would
    // work too, but it reads as though the name belonged to that radargram.
    let hash = password_hash();
    let (_dir, app) = app_with_an_unlisted_radargram(UserSet {
        users: vec![
            activated("student", Role::Picker, DownloadScope::All, &hash),
            activated("erik", Role::Operator, DownloadScope::All, &hash),
        ],
        ..UserSet::default()
    });
    let erik = sign_in(&app, "erik").await;

    for id in ["line-01", "line-02"] {
        put(
            &app,
            &format!("/api/v1/datasets/{id}/properties"),
            &json!({"grouping": "group", "group_name": "Kroppbreen", "unlisted": false}),
            Some(&erik),
        )
        .await;
    }

    let before = get(&app, "/api/v1/groups/kroppbreen/properties", Some(&erik)).await;
    assert_eq!(before.status, StatusCode::OK, "{}", before.text);
    assert_eq!(before.body["name"], "Kroppbreen");
    assert_eq!(before.body["member_count"], 2);
    assert_eq!(before.body["overridden"], true);

    let saved = put(
        &app,
        "/api/v1/groups/kroppbreen/properties",
        &json!({"display_name": "Kroppbreen, spring 2022"}),
        Some(&erik),
    )
    .await;
    assert_eq!(saved.status, StatusCode::NO_CONTENT, "{}", saved.text);

    // Both members, from one save, without a restart.
    let listing = get(&app, "/api/v1/datasets", Some(&erik)).await;
    for entry in listing.body["entries"].as_array().unwrap() {
        assert_eq!(
            entry["group_name"], "Kroppbreen, spring 2022",
            "{}",
            entry["radargram_id"]
        );
    }

    // And reverting puts back what the member files say -- which here is
    // the directory they sit in, since neither carries a group name.
    let reverted = put(
        &app,
        "/api/v1/groups/kroppbreen/properties",
        &json!({"display_name": null}),
        Some(&erik),
    )
    .await;
    assert_eq!(reverted.status, StatusCode::NO_CONTENT, "{}", reverted.text);
    let after = get(&app, "/api/v1/groups/kroppbreen/properties", Some(&erik)).await;
    assert_eq!(after.body["overridden"], false);
    assert_ne!(after.body["name"], "Kroppbreen, spring 2022");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn ungrouped_is_not_a_group_to_rename() {
    // `_none` is the absence of a group, not one that lost its name, and
    // saying so is more use than "not found".
    let hash = password_hash();
    let (_dir, app) = app_with_an_unlisted_radargram(UserSet {
        users: vec![activated("erik", Role::Operator, DownloadScope::All, &hash)],
        ..UserSet::default()
    });
    let erik = sign_in(&app, "erik").await;

    let response = put(
        &app,
        "/api/v1/groups/_none/properties",
        &json!({"display_name": "Everything else"}),
        Some(&erik),
    )
    .await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.text
    );
    assert_eq!(response.body["error"]["code"], "not_a_group");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_picker_cannot_rename_a_group() {
    let hash = password_hash();
    let (_dir, app) = app_with_an_unlisted_radargram(UserSet {
        users: vec![
            activated("student", Role::Picker, DownloadScope::All, &hash),
            activated("erik", Role::Operator, DownloadScope::All, &hash),
        ],
        ..UserSet::default()
    });
    let erik = sign_in(&app, "erik").await;
    put(
        &app,
        "/api/v1/datasets/line-01/properties",
        &json!({"grouping": "group", "group_name": "Kroppbreen", "unlisted": false}),
        Some(&erik),
    )
    .await;

    let student = sign_in(&app, "student").await;
    let response = put(
        &app,
        "/api/v1/groups/kroppbreen/properties",
        &json!({"display_name": "Mine now"}),
        Some(&student),
    )
    .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN, "{}", response.text);
    assert_eq!(
        get(&app, "/api/v1/groups/kroppbreen/properties", Some(&student))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn merged_downloads_leave_unlisted_members_out_and_say_how_many() {
    // "Everything in this project" quietly including a radargram somebody
    // unlisted is a surprise, and a merged file that silently omits members
    // looks complete. Counted rather than named in the header: the omission
    // is the point, and listing the ids would undo it for whoever
    // downloaded the file.
    let hash = password_hash();
    let (dir, app) = app_with_an_unlisted_radargram(UserSet {
        users: vec![activated("erik", Role::Operator, DownloadScope::All, &hash)],
        ..UserSet::default()
    });
    let erik = sign_in(&app, "erik").await;

    let tracks = get(&app, "/api/v1/catalog/track.geojson", Some(&erik)).await;
    assert_eq!(tracks.status, StatusCode::OK, "{}", tracks.text);
    assert!(
        tracks.text.contains("line-01") && !tracks.text.contains("line-02"),
        "the unlisted member must not be in the file"
    );

    // Interpret the listed one so the level 2 download has something to
    // produce, then check the same rule holds there.
    let doc = serde_json::json!({
        "key": "line-01",
        "features": [{
            "type": "Feature",
            "geometry": {"type": "LineString", "coordinates": [[2.0, 2.0], [30.0, 3.0]]},
            "properties": {"id": "f-1", "label": "bed"}
        }]
    });
    let stored = data(dir.path()).join("interpretations/line-01");
    std::fs::create_dir_all(&stored).unwrap();
    std::fs::write(
        stored.join("erik.gprinterp.json"),
        serde_json::to_string(&doc).unwrap(),
    )
    .unwrap();

    let points = get(
        &app,
        "/api/v1/catalog/level2?format=csv&spacing=10&user=erik",
        Some(&erik),
    )
    .await;
    assert_eq!(points.status, StatusCode::OK, "{}", points.text);
    assert!(!points.text.contains("line-02"), "unlisted member omitted");
    assert!(
        points.text.contains("line-01"),
        "the listed one is still there"
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_warning_naming_an_unlisted_radargram_is_not_shown_to_a_picker() {
    // The warnings quote ids and paths, so showing one about a radargram
    // the listing just dropped would put it straight back.
    use crate::project::overrides::{self, RadargramOverride};

    let hash = password_hash();
    let dir = new_site();
    // Two radargrams, plus a third carrying the same id as the second --
    // which is what makes the catalog warn about that id by name. Written
    // before the state is built, since discovery happens once.
    for (file, id) in [
        ("line-01.nc", "line-01"),
        ("line-02.nc", "line-02"),
        ("duplicate.nc", "line-02"),
    ] {
        super::interp_routes_tests::write_test_nc_with_axes(
            &radargrams(dir.path()).join(file),
            id,
            None,
        );
    }
    write_people(
        dir.path(),
        &UserSet {
            users: vec![
                activated("student", Role::Picker, DownloadScope::All, &hash),
                activated("erik", Role::Operator, DownloadScope::All, &hash),
            ],
            ..UserSet::default()
        },
    );
    let project = open_project(dir.path());
    overrides::update(project.documents(), |o| {
        o.radargrams.insert(
            crate::identity::RadargramId::new("line-02").unwrap(),
            RadargramOverride {
                unlisted: true,
                ..Default::default()
            },
        );
        Ok(())
    })
    .unwrap();
    let app = site_router(dir.path(), AccessOptions::default());

    let erik = sign_in(&app, "erik").await;
    let seen = get(&app, "/api/v1/datasets", Some(&erik)).await;
    let warnings = seen.body["warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().unwrap().contains("line-02")),
        "the operator is told: {warnings:?}"
    );

    let student = sign_in(&app, "student").await;
    let seen = get(&app, "/api/v1/datasets", Some(&student)).await;
    let warnings = seen.body["warnings"].as_array().unwrap();
    assert!(
        !warnings
            .iter()
            .any(|w| w.as_str().unwrap().contains("line-02")),
        "the picker must not learn it exists: {warnings:?}"
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_radargram_from_an_external_root_says_it_is_not_in_the_project() {
    // What the difference means to a user: one in the project can be
    // removed, one in an archive can only be ignored, because Ridal never
    // writes outside the project. The UI has to offer different words for
    // those, and this is what it asks.
    let hash = password_hash();
    let dir = new_site();
    let archive = tempfile::tempdir().unwrap();
    super::interp_routes_tests::write_test_nc_with_axes(
        &radargrams(dir.path()).join("ours.nc"),
        "ours",
        None,
    );
    super::interp_routes_tests::write_test_nc_with_axes(
        &archive.path().join("theirs.nc"),
        "theirs",
        None,
    );
    std::fs::write(
        project_root(dir.path()).join("ridal.toml"),
        format!(
            "[project]\nname = \"test\"\n\n[radargrams]\nroots = [\"radargrams\", \"{}\"]\n",
            archive.path().display()
        ),
    )
    .unwrap();

    write_people(
        dir.path(),
        &UserSet {
            users: vec![activated("erik", Role::Operator, DownloadScope::All, &hash)],
            ..UserSet::default()
        },
    );
    let app = site_router(dir.path(), AccessOptions::default());
    let erik = sign_in(&app, "erik").await;

    let listing = get(&app, "/api/v1/datasets", Some(&erik)).await;
    let entries = listing.body["entries"].as_array().unwrap();
    let by_id = |id: &str| {
        entries
            .iter()
            .find(|e| e["radargram_id"] == id)
            .unwrap_or_else(|| panic!("{id} missing from {entries:?}"))
            .clone()
    };
    assert_eq!(
        by_id("ours")["in_project"],
        true,
        "the project's own is writable"
    );
    assert_eq!(
        by_id("theirs")["in_project"],
        false,
        "the archive's is served and never written to"
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn the_viewer_offers_a_radargrams_edits_to_an_operator() {
    // #431: the catalog's Edit menu, in the viewer, without removal.
    // Replacing and processing write the file, so as on the card they are
    // only for a radargram the project owns.
    let hash = password_hash();
    let (_dir, _archive, app) = lifecycle_app(vec![
        activated("erik", Role::Operator, DownloadScope::All, &hash),
        activated("vera", Role::Viewer, DownloadScope::All, &hash),
    ]);
    let erik = sign_in(&app, "erik").await;
    let vera = sign_in(&app, "vera").await;

    let ours = get(&app, "/view/ours", Some(&erik)).await;
    assert_eq!(ours.status, StatusCode::OK, "{}", ours.text);
    for needle in [
        r#"data-edit-properties="ours""#,
        r#"id="properties-dialog""#,
        r#"data-replace-radargram="ours""#,
        r#"id="replace-dialog""#,
        r#"id="process-open""#,
        "/static/radargram_edit.js",
        // The step help's catalog (#423), escaped into an attribute.
        r#"id="step-catalog" data-steps="[{&quot;name&quot;:&quot;subset&quot;"#,
    ] {
        assert!(ours.text.contains(needle), "{needle}: {}", ours.text);
    }
    assert!(
        !ours.text.contains("data-remove-radargram"),
        "{}",
        ours.text
    );

    let theirs = get(&app, "/view/theirs", Some(&erik)).await;
    assert_eq!(theirs.status, StatusCode::OK, "{}", theirs.text);
    assert!(theirs.text.contains(r#"data-edit-properties="theirs""#));
    for needle in ["data-replace-radargram", r#"id="process-open""#] {
        assert!(!theirs.text.contains(needle), "{needle}: {}", theirs.text);
    }

    // The processing page has steps boxes of its own (#423), and renders the
    // dialog that carries their help.
    let processing = get(&app, "/processing", Some(&erik)).await;
    assert_eq!(processing.status, StatusCode::OK, "{}", processing.text);
    for needle in [r#"id="processing-new-form""#, r#"id="step-catalog""#] {
        assert!(
            processing.text.contains(needle),
            "{needle}: {}",
            processing.text
        );
    }

    let read_only = get(&app, "/view/ours", Some(&vera)).await;
    assert_eq!(read_only.status, StatusCode::OK, "{}", read_only.text);
    for needle in ["data-edit-properties", r#"id="properties-dialog""#] {
        assert!(
            !read_only.text.contains(needle),
            "{needle}: {}",
            read_only.text
        );
    }
}

/// A writable project with one radargram in it and one in an external
/// archive, plus the given accounts. Returns both directories so a test can
/// check what actually happened on disk.
fn lifecycle_app(users: Vec<User>) -> (tempfile::TempDir, tempfile::TempDir, Router) {
    lifecycle_app_with_cap(users, None)
}

/// `max_bytes` has to be in `ridal.toml` before the project is opened: the
/// config is read once and cached, so a test that edits the file afterwards
/// is testing the default.
pub(super) fn lifecycle_app_with_cap(
    users: Vec<User>,
    max_bytes: Option<u64>,
) -> (tempfile::TempDir, tempfile::TempDir, Router) {
    let dir = new_site();
    let archive = tempfile::tempdir().unwrap();
    super::interp_routes_tests::write_test_nc_with_axes(
        &radargrams(dir.path()).join("ours.nc"),
        "ours",
        None,
    );
    super::interp_routes_tests::write_test_nc_with_axes(
        &archive.path().join("theirs.nc"),
        "theirs",
        None,
    );
    std::fs::write(
        project_root(dir.path()).join("ridal.toml"),
        format!(
            "[project]\nname = \"test\"\nformat_version = 1\n\n[radargrams]\n\
             roots = [\"{}/{}\", \"{}\"]\n{}",
            crate::project::DEFAULT_DATA_DIR,
            crate::project::DEFAULT_RADARGRAM_DIR,
            archive.path().display(),
            max_bytes
                .map(|n| format!("max_bytes = {n}\n"))
                .unwrap_or_default(),
        ),
    )
    .unwrap();

    write_people(
        dir.path(),
        &UserSet {
            users,
            ..UserSet::default()
        },
    );
    let app = site_router(dir.path(), AccessOptions::default());
    (dir, archive, app)
}

pub(super) async fn post_bytes(
    app: &Router,
    uri: &str,
    body: Vec<u8>,
    session: Option<&str>,
) -> Response {
    send(
        app,
        request("POST", uri, session)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .body(Body::from(body))
            .unwrap(),
    )
    .await
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn only_an_admin_may_change_the_project_size_limit() {
    // #173: the cap is operator-visible but admin-editable. An operator who
    // submits it anyway is refused -- the server, not the hidden control, is
    // the gate.
    let hash = password_hash();
    let (_dir, _archive, app) = lifecycle_app(vec![
        activated("op", Role::Operator, DownloadScope::All, &hash),
        activated("admin", Role::Admin, DownloadScope::All, &hash),
    ]);

    let op = sign_in(&app, "op").await;
    let settings = get(&app, "/api/v1/settings", Some(&op)).await;
    assert_eq!(settings.status, StatusCode::OK);
    assert_eq!(settings.body["can_edit_project"], true);
    assert_eq!(settings.body["can_edit_access"], false);
    // An operator sees the current size and the effective cap.
    assert!(settings.body["size_bytes"].is_u64(), "{}", settings.text);
    assert_eq!(
        settings.body["max_bytes"],
        json!(crate::project::DEFAULT_MAX_PROJECT_BYTES)
    );

    // The page shows the size to the operator but hides the admin control.
    let page = get(&app, "/settings", Some(&op)).await;
    assert!(
        page.text.contains(r#"id="storage-section""#),
        "{}",
        page.text
    );
    assert!(page.text.contains(r#"id="storage-used""#));
    assert!(!page.text.contains(r#"id="storage-max""#), "{}", page.text);

    let refused = put(
        &app,
        "/api/v1/settings",
        &json!({"max_bytes": 1024u64}),
        Some(&op),
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(refused.body["error"]["code"], "insufficient_role");

    let admin = sign_in(&app, "admin").await;
    let page = get(&app, "/settings", Some(&admin)).await;
    assert!(page.text.contains(r#"id="storage-max""#), "{}", page.text);
    // The theme is a site setting (#214), offered here as one, and the
    // menu leads back to the site.
    assert!(page.text.contains(r#"id="site-theme""#), "{}", page.text);
    assert!(!page.text.contains(r#"id="my-theme""#), "{}", page.text);
    assert!(page.text.contains(">All projects<"), "{}", page.text);
    assert!(
        page.text.contains(">Project settings</h1>"),
        "{}",
        page.text
    );

    let saved = put(
        &app,
        "/api/v1/settings",
        &json!({"max_bytes": 2048u64}),
        Some(&admin),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    assert_eq!(saved.body["max_bytes"], json!(2048));

    // `null` clears it, restoring the built-in default.
    let cleared = put(
        &app,
        "/api/v1/settings",
        &json!({"max_bytes": null}),
        Some(&admin),
    )
    .await;
    assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.text);
    assert_eq!(
        cleared.body["max_bytes"],
        json!(crate::project::DEFAULT_MAX_PROJECT_BYTES)
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn only_an_admin_may_change_the_project_description() {
    // #285: the descriptions are read by every member -- the short one on a
    // site's project list and the long one at the top of the catalog -- so
    // an operator sees them but may not change them.
    let hash = password_hash();
    let (_dir, _archive, app) = lifecycle_app(vec![
        activated("op", Role::Operator, DownloadScope::All, &hash),
        activated("admin", Role::Admin, DownloadScope::All, &hash),
    ]);

    let op = sign_in(&app, "op").await;
    let settings = get(&app, "/api/v1/settings", Some(&op)).await;
    assert_eq!(settings.status, StatusCode::OK);
    assert_eq!(settings.body["can_administer"], false);
    assert!(settings.body["description"].is_null(), "{}", settings.text);

    // The page shows the section to the operator but hides the form.
    let page = get(&app, "/settings", Some(&op)).await;
    assert!(
        page.text.contains(r#"id="description-section""#),
        "{}",
        page.text
    );
    assert!(
        !page.text.contains(r#"id="description-form""#),
        "{}",
        page.text
    );

    let refused = put(
        &app,
        "/api/v1/settings",
        &json!({"description": "nope"}),
        Some(&op),
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(refused.body["error"]["code"], "insufficient_role");

    let admin = sign_in(&app, "admin").await;
    let page = get(&app, "/settings", Some(&admin)).await;
    assert!(
        page.text.contains(r#"id="description-form""#),
        "{}",
        page.text
    );

    let saved = put(
        &app,
        "/api/v1/settings",
        &json!({
            "description": "2025 season",
            "description_long": "Read the [guide](https://example.org).",
        }),
        Some(&admin),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    assert_eq!(saved.body["description"], "2025 season");
    // Returned as stored: rendering to HTML happens where it is shown.
    assert_eq!(
        saved.body["description_long"],
        "Read the [guide](https://example.org)."
    );

    // And on disk, so it survives a restart.
    let marker = std::fs::read_to_string(project_root(_dir.path()).join("ridal.toml")).unwrap();
    assert!(
        marker.contains(r#"description = "2025 season""#),
        "{marker}"
    );

    // Clearing one leaves the other alone, the same per-field rule the rest
    // of the settings API follows.
    let cleared = put(
        &app,
        "/api/v1/settings",
        &json!({"description": null}),
        Some(&admin),
    )
    .await;
    assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.text);
    assert!(cleared.body["description"].is_null(), "{}", cleared.text);
    assert_eq!(
        cleared.body["description_long"],
        "Read the [guide](https://example.org)."
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_uploaded_radargram_appears_without_a_restart() {
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    // A real processed radargram, built the way every other fixture is.
    let staging = tempfile::tempdir().unwrap();
    let source = staging.path().join("new.nc");
    super::interp_routes_tests::write_test_nc_with_axes(&source, "arrived", None);
    let bytes = std::fs::read(&source).unwrap();

    let response = post_bytes(&app, "/api/v1/datasets?filename=new.nc", bytes, Some(&erik)).await;
    assert_eq!(response.status, StatusCode::CREATED, "{}", response.text);
    assert_eq!(response.body["radargram_id"], "arrived");

    // In the catalog immediately, and on disk under its id rather than the
    // name the client happened to use.
    let listing = get(&app, "/api/v1/datasets", Some(&erik)).await;
    let ids: Vec<&str> = listing.body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["radargram_id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"arrived"), "{ids:?}");
    assert!(radargrams(dir.path()).join("arrived.nc").exists());
    assert!(!radargrams(dir.path()).join("new.nc").exists());

    // And it is recorded.
    let entries = crate::project::audit::read(open_project(dir.path()).documents()).unwrap();
    assert_eq!(
        entries.last().unwrap().action,
        crate::project::audit::Action::Added
    );
    assert_eq!(entries.last().unwrap().user, "erik");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_upload_that_is_not_a_ridal_radargram_leaves_nothing_behind() {
    // Every refusal happens after the file exists, so the one thing that
    // must always hold is that nothing is left in the radargram directory.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let response = post_bytes(
        &app,
        "/api/v1/datasets?filename=notes.txt",
        b"this is not a NetCDF file".to_vec(),
        Some(&erik),
    )
    .await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.text
    );
    assert_eq!(response.body["error"]["code"], "not_a_radargram");

    let left: Vec<String> = std::fs::read_dir(radargrams(dir.path()))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(left, vec!["ours.nc"], "no temporary file survived");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_upload_of_a_legacy_ridal_file_is_refused_with_a_reprocess_message() {
    // Distinct from the generic "not a ridal radargram" case (#167): an old
    // ridal file is recognizable as ridal output, so the refusal should say
    // so and point at reprocessing, not just "no radargram id".
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let staging = tempfile::tempdir().unwrap();
    let source = staging.path().join("old.nc");
    super::interp_routes_tests::write_legacy_test_nc(&source, "ridal version 0.5.1 by test");
    let bytes = std::fs::read(&source).unwrap();

    let response = post_bytes(&app, "/api/v1/datasets?filename=old.nc", bytes, Some(&erik)).await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.text
    );
    assert_eq!(response.body["error"]["code"], "ridal_file_too_old");
    let message = response.body["error"]["message"].as_str().unwrap();
    assert!(message.contains("old.nc"), "{message}");
    assert!(message.contains("0.5.1"), "{message}");
    assert!(message.contains("ridal process"), "{message}");

    let left: Vec<String> = std::fs::read_dir(radargrams(dir.path()))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(left, vec!["ours.nc"], "no temporary file survived");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_upload_of_a_valid_but_unrelated_netcdf_is_refused_as_not_ridal() {
    // Distinct from `an_upload_that_is_not_a_ridal_radargram_leaves_nothing_behind`
    // (unparsable bytes, refused before inspection even succeeds) and from
    // the legacy case above: this file parses fine as NetCDF and still has
    // none of ridal's attributes at all, so it should land on the plain
    // "not one Ridal processed" answer (#167).
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let staging = tempfile::tempdir().unwrap();
    let source = staging.path().join("unrelated.nc");
    super::interp_routes_tests::write_unrelated_test_nc(&source);
    let bytes = std::fs::read(&source).unwrap();

    let response = post_bytes(
        &app,
        "/api/v1/datasets?filename=unrelated.nc",
        bytes,
        Some(&erik),
    )
    .await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.text
    );
    assert_eq!(response.body["error"]["code"], "not_a_ridal_radargram");

    let left: Vec<String> = std::fs::read_dir(radargrams(dir.path()))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(left, vec!["ours.nc"], "no temporary file survived");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_upload_colliding_with_an_existing_id_is_refused() {
    // Refused while the operator is standing there and can rename it,
    // rather than left to become a duplicate-id warning later.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let staging = tempfile::tempdir().unwrap();
    let source = staging.path().join("again.nc");
    super::interp_routes_tests::write_test_nc_with_axes(&source, "ours", None);
    let bytes = std::fs::read(&source).unwrap();

    let response = post_bytes(&app, "/api/v1/datasets", bytes, Some(&erik)).await;
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.text);
    assert_eq!(response.body["error"]["code"], "radargram_exists");

    let left: Vec<String> = std::fs::read_dir(radargrams(dir.path()))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(left, vec!["ours.nc"], "the existing one is untouched");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn removing_a_project_radargram_deletes_the_file_and_keeps_the_picks() {
    // The hazard is not wasted space: it is a different file arriving later
    // under the same id and orphaned picks reattaching to data they were
    // never drawn on.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let picks = data(dir.path()).join("interpretations/ours");
    std::fs::create_dir_all(&picks).unwrap();
    std::fs::write(
        picks.join("erik.gprinterp.json"),
        r#"{"schema":"gprinterp","key":"ours","features":[]}"#,
    )
    .unwrap();

    let response = delete(&app, "/api/v1/datasets/ours", Some(&erik)).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text);
    assert_eq!(response.body["outcome"], "removed");
    assert_eq!(response.body["archived"], 1);

    assert!(!radargrams(dir.path()).join("ours.nc").exists());
    assert!(
        !picks.join("erik.gprinterp.json").exists(),
        "nothing is left to reattach"
    );
    let archived = data(dir.path()).join("interpretations/_archived/ours");
    assert!(archived.exists(), "and nothing authored was destroyed");

    // Gone from the catalog without a restart.
    let listing = get(&app, "/api/v1/datasets", Some(&erik)).await;
    let ids: Vec<&str> = listing.body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["radargram_id"].as_str().unwrap())
        .collect();
    assert!(!ids.contains(&"ours"), "{ids:?}");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn removing_an_external_radargram_ignores_it_and_leaves_the_file_alone() {
    // Ridal never writes outside the project. The most "remove" can mean
    // there is "stop serving it", and the response says so rather than
    // implying the file is gone.
    let hash = password_hash();
    let (dir, archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let response = delete(&app, "/api/v1/datasets/theirs", Some(&erik)).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text);
    assert_eq!(response.body["outcome"], "ignored");
    assert!(
        archive.path().join("theirs.nc").exists(),
        "the archive is not Ridal's to change"
    );

    let listing = get(&app, "/api/v1/datasets", Some(&erik)).await;
    let ids: Vec<&str> = listing.body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["radargram_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["ours"]);

    // Listed as ignored rather than simply absent, and restorable.
    let ignored = get(&app, "/api/v1/catalog/ignored", Some(&erik)).await;
    assert_eq!(ignored.body["ignored"][0]["radargram_id"], "theirs");
    assert!(ignored.body["vestigial"].as_array().unwrap().is_empty());

    let restored = post(
        &app,
        "/api/v1/datasets/theirs/restore",
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(restored.status, StatusCode::NO_CONTENT, "{}", restored.text);
    let listing = get(&app, "/api/v1/datasets", Some(&erik)).await;
    assert_eq!(listing.body["entries"].as_array().unwrap().len(), 2);

    let _ = dir;
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_upload_past_the_project_cap_is_refused_before_it_is_written() {
    let hash = password_hash();
    // A cap the project has already passed, so there is no room at all.
    let (dir, _archive, app) = lifecycle_app_with_cap(
        vec![activated("erik", Role::Operator, DownloadScope::All, &hash)],
        Some(1024),
    );
    let erik = sign_in(&app, "erik").await;

    let staging = tempfile::tempdir().unwrap();
    let source = staging.path().join("big.nc");
    super::interp_routes_tests::write_test_nc_with_axes(&source, "big", None);
    let bytes = std::fs::read(&source).unwrap();

    let response = post_bytes(&app, "/api/v1/datasets", bytes, Some(&erik)).await;
    assert_eq!(
        response.status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "{}",
        response.text
    );
    assert_eq!(response.body["error"]["code"], "project_full");
    assert!(
        response.body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("max_bytes"),
        "the message says how to fix it: {}",
        response.body["error"]["message"]
    );
    assert!(!radargrams(dir.path()).join("big.nc").exists());
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_picker_can_neither_add_nor_remove() {
    let hash = password_hash();
    let (_dir, _archive, app) = lifecycle_app(vec![activated(
        "student",
        Role::Picker,
        DownloadScope::All,
        &hash,
    )]);
    let student = sign_in(&app, "student").await;

    assert_eq!(
        post_bytes(
            &app,
            "/api/v1/datasets",
            b"anything".to_vec(),
            Some(&student)
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        delete(&app, "/api/v1/datasets/ours", Some(&student))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(
            &app,
            "/api/v1/datasets/ours/restore",
            &json!({}),
            Some(&student)
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn serving_one_file_inside_a_project_still_knows_it_is_the_project() {
    // `Project::discover` searches upwards, so `ridal gui project/radargrams`
    // is a supported way to start. Deciding writability from the path the
    // CLI was given then marked the project's *own* directory read-only,
    // and every radargram in it reported `in_project: false` -- which is
    // the flag the UI uses to choose between deleting a file and merely
    // not serving it.
    let dir = tempfile::tempdir().unwrap();
    Project::init(dir.path(), Some("test")).unwrap();
    let radargrams = dir
        .path()
        .join(crate::project::DEFAULT_DATA_DIR)
        .join(crate::project::DEFAULT_RADARGRAM_DIR);
    for id in ["ours", "theirs"] {
        super::interp_routes_tests::write_test_nc_with_axes(
            &radargrams.join(format!("{id}.nc")),
            id,
            None,
        );
    }

    // The server pointed at the *first file* rather than a directory --
    // which `Project::discover` supports, since it searches upwards for the
    // marker.
    let app = gui_router(&radargrams.join("ours.nc"), AccessOptions::default());

    let listing = get(&app, "/api/v1/projects/default/datasets", None).await;
    let entries = listing.body["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "both are found: {entries:?}");
    for entry in entries {
        assert_eq!(
            entry["in_project"], true,
            "{} is in the project: {entry:?}",
            entry["radargram_id"]
        );
    }
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_upload_of_an_ignored_id_is_refused_rather_than_installed_and_hidden() {
    // `find_entry` only sees what is served, so an ignored id looked free.
    // The upload was accepted, installed, and then hidden again by the very
    // ignore that made the id look available: 201 Created for a radargram
    // that never appeared.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    // Ignore the external one, then try to add a project file under its id.
    let removed = delete(&app, "/api/v1/datasets/theirs", Some(&erik)).await;
    assert_eq!(removed.body["outcome"], "ignored");

    let staging = tempfile::tempdir().unwrap();
    let source = staging.path().join("again.nc");
    super::interp_routes_tests::write_test_nc_with_axes(&source, "theirs", None);
    let bytes = std::fs::read(&source).unwrap();

    let response = post_bytes(&app, "/api/v1/datasets", bytes, Some(&erik)).await;
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.text);
    assert_eq!(response.body["error"]["code"], "radargram_ignored");
    assert!(
        !radargrams(dir.path()).join("theirs.nc").exists(),
        "nothing was installed"
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_interrupted_upload_leaves_no_temporary_file_behind() {
    // Every refusal happens once the file exists, and so does a failure
    // *during* the transfer. The guard used to be built from the stream's
    // result, so an oversized body returned through `?` while the temporary
    // was still on disk -- and with a `.nc` suffix it would then have been
    // discovered as a radargram.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app_with_cap(
        vec![activated("erik", Role::Operator, DownloadScope::All, &hash)],
        Some(1024),
    );
    let erik = sign_in(&app, "erik").await;

    let response = post_bytes(&app, "/api/v1/datasets", vec![0u8; 64 * 1024], Some(&erik)).await;
    assert_eq!(
        response.status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "{}",
        response.text
    );

    let left: Vec<String> = std::fs::read_dir(radargrams(dir.path()))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(left, vec!["ours.nc"], "no .tmp.nc survived: {left:?}");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_upload_will_not_follow_a_symlinked_radargram_directory_out_of_the_project() {
    // Ridal does not write outside the project. Without a containment
    // check, `create_dir_all` and `rename` follow a replaced `radargrams`
    // and the upload lands in someone else's archive.
    #[cfg(unix)]
    {
        let hash = password_hash();
        let (dir, _archive, app) = lifecycle_app(vec![activated(
            "erik",
            Role::Operator,
            DownloadScope::All,
            &hash,
        )]);
        let erik = sign_in(&app, "erik").await;

        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::remove_dir_all(radargrams(dir.path())).unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), radargrams(dir.path())).unwrap();

        let staging = tempfile::tempdir().unwrap();
        let source = staging.path().join("new.nc");
        super::interp_routes_tests::write_test_nc_with_axes(&source, "arrived", None);
        let bytes = std::fs::read(&source).unwrap();

        let response = post_bytes(&app, "/api/v1/datasets", bytes, Some(&erik)).await;
        assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.text);
        assert_eq!(
            response.body["error"]["code"],
            "destination_outside_project"
        );
        assert_eq!(
            std::fs::read_dir(elsewhere.path()).unwrap().count(),
            0,
            "nothing was written outside the project"
        );
    }
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn removing_a_radargram_keeps_its_axes_so_the_picks_stay_carryable() {
    // The file goes and the mapping stays. That is what lets a document
    // drawn on it be carried onto a later revision of the same id -- and
    // the reason the snapshot is taken unconditionally rather than only
    // when something references the revision: someone with the viewer open
    // has not saved yet, and their PUT arrives after the file is gone.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let before = get(&app, "/api/v1/datasets/ours/revisions", Some(&erik)).await;
    assert_eq!(before.status, StatusCode::OK, "{}", before.text);
    let revisions = before.body["revisions"].as_array().unwrap();
    // Discovery registers the current revision and keeps its axes (#434),
    // but nothing has superseded anything.
    assert_eq!(revisions.len(), 1, "{revisions:?}");
    assert_eq!(revisions[0]["current"], true);
    assert!(revisions[0]["superseded_at"].is_null());
    assert_eq!(revisions[0]["has_axes"], true);

    let removed = delete(&app, "/api/v1/datasets/ours", Some(&erik)).await;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.text);
    assert!(!radargrams(dir.path()).join("ours.nc").exists());

    let after = get(&app, "/api/v1/datasets/ours/revisions", Some(&erik)).await;
    let revisions = after.body["revisions"].as_array().unwrap();
    assert_eq!(revisions.len(), 1, "{revisions:?}");
    let record = &revisions[0];
    assert_eq!(record["has_axes"], true, "the mapping outlived the file");
    assert_eq!(record["current"], false, "nothing is current now");
    assert!(record["superseded_at"].is_string());
    assert!(
        record["superseded_by"].is_null(),
        "a removal is a supersession with nothing on the other side"
    );
    assert_eq!(record["y_anchor"], "twtt");
    assert_eq!(record["n_traces"], 40);
    assert_eq!(record["n_samples"], 8);

    // And the snapshot is on disk, tiny, next to the ledger.
    let axes = data(dir.path()).join("revisions/ours");
    let kept: Vec<_> = std::fs::read_dir(&axes)
        .unwrap()
        .map(|e| e.unwrap())
        .collect();
    assert_eq!(kept.len(), 1);
    assert!(
        kept[0].metadata().unwrap().len() < 2048,
        "a few hundred bytes standing in for the file"
    );
    assert!(data(dir.path()).join("revisions.json").exists());
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_viewer_can_read_the_history_but_not_change_it() {
    // Which revisions a radargram has had is provenance about data people
    // are already being shown, not an operator's working notes.
    let hash = password_hash();
    let (_dir, _archive, app) = lifecycle_app(vec![
        activated("reader", Role::Viewer, DownloadScope::None, &hash),
        activated("erik", Role::Operator, DownloadScope::All, &hash),
    ]);
    let reader = sign_in(&app, "reader").await;

    assert_eq!(
        get(&app, "/api/v1/datasets/ours/revisions", Some(&reader))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        delete(&app, "/api/v1/datasets/ours", Some(&reader))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_radargram_that_has_never_been_removed_still_has_a_current_revision() {
    // The ledger used to learn about a radargram only when one was
    // removed, so `/revisions` had nothing to say about a radargram that
    // had simply always been there -- and a later supersession had no
    // earlier record to compare its checksum against.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let listed = get(&app, "/api/v1/datasets/ours/revisions", Some(&erik)).await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.text);
    let revisions = listed.body["revisions"].as_array().unwrap();
    assert_eq!(
        revisions.len(),
        1,
        "discovery registered it: {}",
        listed.text
    );
    assert_eq!(revisions[0]["current"], true);
    assert!(revisions[0]["superseded_at"].is_null());
    // Kept at discovery, not first at supersession (#434): a file replaced
    // on disk is never superseded, and its axes would otherwise be lost.
    assert_eq!(
        revisions[0]["has_axes"], true,
        "discovery kept the axes: {}",
        listed.text
    );
    assert!(data(dir.path()).join("revisions.json").exists());
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn restoring_an_ignored_radargram_stops_its_history_saying_it_is_gone() {
    // An ignore supersedes the revision. Lifting it makes that revision
    // current again, and a record still marked superseded would have the
    // history contradict the catalog that is serving it.
    let hash = password_hash();
    let (_dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let removed = delete(&app, "/api/v1/datasets/theirs", Some(&erik)).await;
    assert_eq!(removed.body["outcome"], "ignored");

    let gone = get(&app, "/api/v1/datasets/theirs/revisions", Some(&erik)).await;
    let while_ignored = gone.body["revisions"].as_array().unwrap();
    assert_eq!(while_ignored.len(), 1, "{}", gone.text);
    assert_eq!(while_ignored[0]["current"], false, "{}", gone.text);
    assert!(while_ignored[0]["superseded_at"].is_string());

    let restored = post(
        &app,
        "/api/v1/datasets/theirs/restore",
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(restored.status, StatusCode::NO_CONTENT, "{}", restored.text);

    let back = get(&app, "/api/v1/datasets/theirs/revisions", Some(&erik)).await;
    let after = back.body["revisions"].as_array().unwrap();
    assert_eq!(after.len(), 1, "{}", back.text);
    assert_eq!(after[0]["current"], true, "current again: {}", back.text);
    assert!(
        after[0]["superseded_at"].is_null(),
        "and no longer says it is gone: {}",
        back.text
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_removal_is_refused_when_the_axes_it_declares_cannot_be_kept() {
    // The snapshot is not a *record* of the removal, the way the audit log
    // is. It is the only copy of the mapping once the file is gone, and
    // without it no document drawn on this revision can be carried onto a
    // later one. A full disk or an unwritable `revisions/` therefore has to
    // stop the deletion rather than warn past it.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    // Standing in for the write failing. A file where the radargram's
    // snapshot directory belongs makes creating it fail with `ENOTDIR`,
    // which -- unlike a permission bit -- also holds when the tests run as
    // root, as they do in the container.
    let revisions = data(dir.path()).join("revisions");
    std::fs::create_dir_all(&revisions).unwrap();
    std::fs::write(revisions.join("ours"), b"not a directory").unwrap();

    let refused = delete(&app, "/api/v1/datasets/ours", Some(&erik)).await;
    assert_eq!(
        refused.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "{}",
        refused.text
    );
    assert_eq!(refused.body["error"]["code"], "snapshot_failed");
    assert!(
        radargrams(dir.path()).join("ours.nc").exists(),
        "the file is still there, which is the whole point"
    );

    // And once it can be written, the same removal goes through.
    std::fs::remove_file(revisions.join("ours")).unwrap();
    let removed = delete(&app, "/api/v1/datasets/ours", Some(&erik)).await;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.text);
    assert!(!radargrams(dir.path()).join("ours.nc").exists());
}

/// The bytes of a radargram processed with the given id, for an upload.
///
/// A later processing datetime than the fixtures `lifecycle_app` installs,
/// so this really is a *new revision* of that radargram: the revision id is
/// `hash(radargram_id + processing_datetime)`, and reusing the datetime
/// would make it the same revision wearing different bytes.
fn staged_bytes(id: &str) -> Vec<u8> {
    let staging = tempfile::tempdir().unwrap();
    let source = staging.path().join("new.nc");
    super::interp_routes_tests::write_test_nc_with_axes_at(
        &source,
        id,
        None,
        "2026-06-01T00:00:00Z",
    );
    std::fs::read(&source).unwrap()
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_staged_replacement_is_not_served_as_a_radargram() {
    // A staged file is a `.nc` carrying the *same* radargram id as the one
    // it would replace, sitting inside the project. Discovery walks the
    // whole project tree, so without the dot-prefixed staging directory it
    // would be catalogued immediately as a duplicate of its own target --
    // and the operator would be told their id already exists, by the file
    // they just uploaded.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let response = post_bytes(
        &app,
        "/api/v1/datasets/ours/replace",
        staged_bytes("ours"),
        Some(&erik),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text);
    assert!(response.body["token"].as_str().is_some());

    // On disk, under the project's data directory rather than loose in the
    // project root (#187), and invisible to the catalog.
    assert!(data(dir.path()).join(".staging").is_dir());
    assert!(!dir.path().join(".staging").exists());
    assert_eq!(staged_count(dir.path()), 1, "the upload is staged");
    let listed = get(&app, "/api/v1/datasets", Some(&erik)).await;
    let ids: Vec<&str> = listed.body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["radargram_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["ours", "theirs"], "no duplicate: {}", listed.text);
    assert!(
        listed.body["warnings"].as_array().unwrap().is_empty(),
        "and no duplicate-id warning either: {}",
        listed.text
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn replacing_a_radargram_leaves_every_pick_exactly_as_drawn() {
    // #148's central rule. Re-anchoring is approximate, so writing it back
    // would launder an approximation into ground truth; it compounds on the
    // next replace; and it cannot be undone. The file changes and the
    // documents do not.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let before = get(&app, "/api/v1/datasets/ours", Some(&erik)).await;
    let from_revision = before.body["revision_id"].as_str().unwrap().to_string();

    let document = json!({
        "key": "ours",
        "source": {"radargram_id": "ours", "revision_id": from_revision},
        "features": [{
            "type": "Feature",
            "geometry": {"type": "LineString", "coordinates": [[5.0, 2.0], [30.0, 3.0]]},
            "properties": {"id": "f-0001", "label": "bed"}
        }]
    });
    let saved = put(
        &app,
        "/api/v1/datasets/ours/interpretations/erik",
        &document,
        Some(&erik),
    )
    .await;
    assert_eq!(saved.status, StatusCode::CREATED, "{}", saved.text);

    let staged = post_bytes(
        &app,
        "/api/v1/datasets/ours/replace",
        staged_bytes("ours"),
        Some(&erik),
    )
    .await;
    assert_eq!(staged.status, StatusCode::OK, "{}", staged.text);
    let token = staged.body["token"].as_str().unwrap().to_string();

    let done = post(
        &app,
        &format!("/api/v1/datasets/ours/replace/{token}"),
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.text);

    // The document on disk is untouched, down to the coordinates and the
    // revision it declares.
    let stored: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(data(dir.path()).join("interpretations/ours/erik.gprinterp.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(stored["source"]["revision_id"], done.body["from_revision"]);
    assert_eq!(
        stored["features"][0]["geometry"]["coordinates"],
        json!([[5.0, 2.0], [30.0, 3.0]]),
        "not rewritten"
    );

    // And the history says what happened, with the old mapping kept so the
    // picks can still be placed.
    let history = get(&app, "/api/v1/datasets/ours/revisions", Some(&erik)).await;
    let revisions = history.body["revisions"].as_array().unwrap();
    assert_eq!(revisions.len(), 2, "{}", history.text);
    let old = revisions
        .iter()
        .find(|r| r["revision_id"] == done.body["from_revision"])
        .unwrap();
    assert_eq!(old["superseded_by"], done.body["to_revision"]);
    assert_eq!(old["has_axes"], true, "the mapping outlived the file");
    assert_eq!(old["current"], false);

    // Nothing is left staged.
    assert_eq!(staged_count(dir.path()), 0);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_replacement_for_a_different_radargram_is_refused() {
    // Without this, replacing `ours` with a file whose id is something else
    // installs it at `ours.nc`, and the catalog then disagrees with the
    // file about what it is.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let response = post_bytes(
        &app,
        "/api/v1/datasets/ours/replace",
        staged_bytes("somewhere-else"),
        Some(&erik),
    )
    .await;
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.text);
    assert_eq!(response.body["error"]["code"], "wrong_radargram");
    assert_eq!(
        staged_count(dir.path()),
        0,
        "a refused upload leaves nothing behind"
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_replacement_that_is_a_legacy_ridal_file_is_refused_with_a_reprocess_message() {
    // Same distinction as the upload route (#167): an old ridal file gets a
    // specific "reprocess it" answer, not the generic not-ridal message.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let staging = tempfile::tempdir().unwrap();
    let source = staging.path().join("old.nc");
    super::interp_routes_tests::write_legacy_test_nc(&source, "ridal version 0.5.1 by test");
    let bytes = std::fs::read(&source).unwrap();

    let response = post_bytes(&app, "/api/v1/datasets/ours/replace", bytes, Some(&erik)).await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.text
    );
    assert_eq!(response.body["error"]["code"], "ridal_file_too_old");
    let message = response.body["error"]["message"].as_str().unwrap();
    assert!(message.contains("0.5.1"), "{message}");
    assert!(message.contains("ridal process"), "{message}");
    assert_eq!(
        staged_count(dir.path()),
        0,
        "a refused upload leaves nothing behind"
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_replacement_that_is_a_valid_but_unrelated_netcdf_is_refused_as_not_ridal() {
    // Same distinction as the upload route's equivalent test (#167): a file
    // that parses fine as NetCDF but has none of ridal's attributes at all
    // should land on the plain "not one Ridal processed" answer.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let staging = tempfile::tempdir().unwrap();
    let source = staging.path().join("unrelated.nc");
    super::interp_routes_tests::write_unrelated_test_nc(&source);
    let bytes = std::fs::read(&source).unwrap();

    let response = post_bytes(&app, "/api/v1/datasets/ours/replace", bytes, Some(&erik)).await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.text
    );
    assert_eq!(response.body["error"]["code"], "not_a_ridal_radargram");
    assert_eq!(
        staged_count(dir.path()),
        0,
        "a refused upload leaves nothing behind"
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_radargram_outside_the_project_cannot_be_replaced() {
    // Ridal never writes outside the project, so the honest answer is a
    // refusal rather than a replace that lands somewhere else.
    let hash = password_hash();
    let (_dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let response = post_bytes(
        &app,
        "/api/v1/datasets/theirs/replace",
        staged_bytes("theirs"),
        Some(&erik),
    )
    .await;
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.text);
    assert_eq!(response.body["error"]["code"], "not_in_project");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_discarded_replacement_is_given_back() {
    // An abandoned dialog should not leave a radargram-sized file in the
    // project. The sweep catches it eventually; this is the immediate path.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let staged = post_bytes(
        &app,
        "/api/v1/datasets/ours/replace",
        staged_bytes("ours"),
        Some(&erik),
    )
    .await;
    let token = staged.body["token"].as_str().unwrap().to_string();
    assert_eq!(staged_count(dir.path()), 1);

    let discarded = delete(
        &app,
        &format!("/api/v1/datasets/ours/replace/{token}"),
        Some(&erik),
    )
    .await;
    assert_eq!(discarded.status, StatusCode::NO_CONTENT);
    assert_eq!(staged_count(dir.path()), 0);

    // And the radargram is still the one it was.
    let listed = get(&app, "/api/v1/datasets/ours", Some(&erik)).await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn only_an_operator_may_replace_a_radargram() {
    let hash = password_hash();
    let (_dir, _archive, app) = lifecycle_app(vec![
        activated("student", Role::Picker, DownloadScope::All, &hash),
        activated("erik", Role::Operator, DownloadScope::All, &hash),
    ]);
    let student = sign_in(&app, "student").await;

    let response = post_bytes(
        &app,
        "/api/v1/datasets/ours/replace",
        staged_bytes("ours"),
        Some(&student),
    )
    .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN, "{}", response.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_replacement_that_cannot_be_told_apart_is_refused_by_the_server() {
    // A file without a recipe is named by hash(radargram_id +
    // processing_datetime), which says nothing about contents, so a file
    // edited in another tool can carry the same datetime and land on the
    // same id. Every cache and staleness check would then believe nothing
    // changed.
    //
    // The dialog disables its button for this, but a disabled button is a
    // courtesy and committing deletes the old file. Refused here too.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    // The same processing datetime as the installed fixture.
    let staging = tempfile::tempdir().unwrap();
    let source = staging.path().join("same-date.nc");
    super::interp_routes_tests::write_test_nc_with_axes_at(
        &source,
        "ours",
        None,
        "2020-01-01T00:00:00Z",
    );
    let bytes = std::fs::read(&source).unwrap();

    // Staging says so rather than refusing: the operator is entitled to see
    // the report, and this is the row that explains the refusal.
    let staged = post_bytes(&app, "/api/v1/datasets/ours/replace", bytes, Some(&erik)).await;
    assert_eq!(staged.status, StatusCode::OK, "{}", staged.text);
    assert_eq!(staged.body["report"]["revision_id_collision"], true);
    let token = staged.body["token"].as_str().unwrap().to_string();

    // Committing does not.
    let refused = post(
        &app,
        &format!("/api/v1/datasets/ours/replace/{token}"),
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.text);
    assert_eq!(refused.body["error"]["code"], "revision_id_collision");

    // And the radargram is untouched: same revision, same file.
    let still = get(&app, "/api/v1/datasets/ours", Some(&erik)).await;
    assert_eq!(still.status, StatusCode::OK);
    assert!(radargrams(dir.path()).join("ours.nc").exists());
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_replacement_with_the_same_recipe_is_refused_as_nothing_to_replace() {
    // #382: a file with a recipe is named by what it was made from, so the
    // same recipe processed again, on another day, is the same revision.
    // That is refused as well, but for what it is: nothing would change,
    // not a date that cannot tell two files apart.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let with_recipe = |path: &StdPath| {
        let mut file = netcdf::append(path).unwrap();
        file.add_attribute("ridal_recipe_hash", "same-recipe")
            .unwrap();
    };
    // Before the project is first opened, so the catalog reads it this way.
    with_recipe(&radargrams(dir.path()).join("ours.nc"));
    let erik = sign_in(&app, "erik").await;

    let staging = tempfile::tempdir().unwrap();
    let source = staging.path().join("again.nc");
    super::interp_routes_tests::write_test_nc_with_axes_at(
        &source,
        "ours",
        None,
        "2026-10-10T12:00:00Z",
    );
    with_recipe(&source);
    let bytes = std::fs::read(&source).unwrap();

    let staged = post_bytes(&app, "/api/v1/datasets/ours/replace", bytes, Some(&erik)).await;
    assert_eq!(staged.status, StatusCode::OK, "{}", staged.text);
    let report = &staged.body["report"];
    assert_eq!(report["revision_id_collision"], true);
    assert_eq!(report["from_revision"], report["to_revision"]);
    let headline = report["headline"].as_str().unwrap();
    assert!(headline.contains("same revision"), "{headline}");
    assert!(!headline.contains("processing date"), "{headline}");

    let token = staged.body["token"].as_str().unwrap().to_string();
    let refused = post(
        &app,
        &format!("/api/v1/datasets/ours/replace/{token}"),
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.text);
    assert_eq!(refused.body["error"]["code"], "revision_id_collision");
    assert!(
        refused.text.contains("nothing to replace"),
        "{}",
        refused.text
    );
}

/// A new revision of `id` on disk, and the preflight body for it, read by
/// the same function `ridal._ridal._preflight_body` calls for the Python
/// client.
fn preflight_fixture(dir: &StdPath, id: &str) -> (std::path::PathBuf, Value) {
    let source = dir.join("new.nc");
    super::interp_routes_tests::write_test_nc_with_axes_at(
        &source,
        id,
        None,
        "2026-06-01T00:00:00Z",
    );
    let body =
        serde_json::to_value(crate::interp::source::RevisionDeclarations::read(&source).unwrap())
            .unwrap();
    (source, body)
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_preflight_reports_what_staging_the_same_file_would() {
    // The point of #331: a bulk replace learns which files are safe without
    // uploading them. That is only worth having if the answer is the one
    // staging would give, so the two are compared whole.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    // Picks, so the report has a carry to measure and not just a headline.
    let current = get(&app, "/api/v1/datasets/ours", Some(&erik)).await;
    let revision = current.body["revision_id"].as_str().unwrap().to_string();
    let saved = put(
        &app,
        "/api/v1/datasets/ours/interpretations/erik",
        &json!({
            "key": "ours",
            "source": {"radargram_id": "ours", "revision_id": revision},
            "features": [{
                "type": "Feature",
                "geometry": {"type": "LineString", "coordinates": [[5.0, 2.0], [30.0, 3.0]]},
                "properties": {"id": "f-0001", "label": "bed"}
            }]
        }),
        Some(&erik),
    )
    .await;
    assert!(saved.status.is_success(), "{}", saved.text);

    let local = tempfile::tempdir().unwrap();
    let (source, body) = preflight_fixture(local.path(), "ours");
    let preflight = post(
        &app,
        "/api/v1/datasets/ours/replace/preflight",
        &body,
        Some(&erik),
    )
    .await;
    assert_eq!(preflight.status, StatusCode::OK, "{}", preflight.text);
    assert_eq!(staged_count(dir.path()), 0, "a preflight stages nothing");
    assert_eq!(preflight.body["documents"][0]["user"], "erik");

    let staged = post_bytes(
        &app,
        "/api/v1/datasets/ours/replace",
        std::fs::read(&source).unwrap(),
        Some(&erik),
    )
    .await;
    assert_eq!(staged.status, StatusCode::OK, "{}", staged.text);
    assert_eq!(staged.body["report"], preflight.body);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_preflight_is_refused_as_staging_would_be() {
    let hash = password_hash();
    let (_dir, _archive, app) = lifecycle_app(vec![
        activated("student", Role::Picker, DownloadScope::All, &hash),
        activated("erik", Role::Operator, DownloadScope::All, &hash),
    ]);
    let student = sign_in(&app, "student").await;
    let erik = sign_in(&app, "erik").await;
    let local = tempfile::tempdir().unwrap();
    let (_source, body) = preflight_fixture(local.path(), "ours");

    // Replacing is for an operator, and so is asking what it would do.
    let refused = post(
        &app,
        "/api/v1/datasets/ours/replace/preflight",
        &body,
        Some(&student),
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);

    // A file for another radargram is not a revision of this one.
    let mut other = body.clone();
    other["radargram_id"] = json!("theirs");
    let refused = post(
        &app,
        "/api/v1/datasets/ours/replace/preflight",
        &other,
        Some(&erik),
    )
    .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.text);
    assert_eq!(refused.body["error"]["code"], "wrong_radargram");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_replace_cannot_be_previewed_when_the_current_file_cannot_be_read() {
    // The preview is where the operator learns whether the replace is safe.
    // It cannot say, so it says that instead of reporting a radargram
    // without axes.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;
    // Catalogued while readable, as it would have been when the server
    // started; it stops being readable afterwards.
    let listed = get(&app, "/api/v1/datasets/ours", Some(&erik)).await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.text);
    std::fs::write(radargrams(dir.path()).join("ours.nc"), b"not a netcdf file").unwrap();

    let refused = post_bytes(
        &app,
        "/api/v1/datasets/ours/replace",
        staged_bytes("ours"),
        Some(&erik),
    )
    .await;
    assert_eq!(
        refused.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "{}",
        refused.text
    );
    assert_eq!(refused.body["error"]["code"], "axes_unreadable");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_removal_is_refused_when_the_file_cannot_be_read() {
    // Refused before too, but as a file that had "changed since it was
    // discovered". Whether it declares axes is unknown, and it says so.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;
    let listed = get(&app, "/api/v1/datasets/ours", Some(&erik)).await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.text);
    let current = radargrams(dir.path()).join("ours.nc");
    std::fs::write(&current, b"not a netcdf file").unwrap();

    let refused = delete(&app, "/api/v1/datasets/ours", Some(&erik)).await;
    assert_eq!(
        refused.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "{}",
        refused.text
    );
    assert_eq!(refused.body["error"]["code"], "snapshot_failed");
    assert!(
        refused.body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("could not be read"),
        "{}",
        refused.text
    );
    assert!(current.exists());
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_replace_stops_when_the_current_file_cannot_be_read() {
    // Unreadable used to read as "declares no axes", so with nobody's
    // picks on it the replace went ahead with a note that the radargram
    // did not describe its axes -- a claim about a file nobody had read.
    // Whether it declares axes is unknown, and the replace stops instead.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let staged = post_bytes(
        &app,
        "/api/v1/datasets/ours/replace",
        staged_bytes("ours"),
        Some(&erik),
    )
    .await;
    assert_eq!(staged.status, StatusCode::OK, "{}", staged.text);
    let token = staged.body["token"].as_str().unwrap().to_string();

    // Between staging and committing, the current file stops being
    // readable.
    let current = radargrams(dir.path()).join("ours.nc");
    std::fs::write(&current, b"not a netcdf file").unwrap();

    let refused = post(
        &app,
        &format!("/api/v1/datasets/ours/replace/{token}"),
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(
        refused.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "{}",
        refused.text
    );
    assert_eq!(refused.body["error"]["code"], "axes_unreadable");
    // Nothing was installed over it.
    assert_eq!(std::fs::read(&current).unwrap(), b"not a netcdf file");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_uncorrected_revision_can_be_replaced() {
    // Reported: going from a zero-corrected revision to an uncorrected one
    // worked, and going back did not. Replacing the uncorrected one was
    // refused outright -- "its mapping cannot be kept, every pick drawn on
    // it would be impossible to place on anything ever again" -- because
    // the snapshot only ever looked for a travel-time axis, and an
    // uncorrected revision has none.
    //
    // It has a mapping: the original recording's clock. The snapshot keeps
    // whichever anchor the revision offers, and names it, because a
    // corrected and an uncorrected revision can carry numerically similar
    // values meaning entirely different things.
    let hash = password_hash();
    let dir = new_site();
    // The radargram being replaced has never had a zero correction.
    super::interp_routes_tests::write_test_nc_uncorrected(
        &radargrams(dir.path()).join("ours.nc"),
        "ours",
        "2026-01-01T00:00:00Z",
    );
    write_people(
        dir.path(),
        &UserSet {
            users: vec![activated("erik", Role::Operator, DownloadScope::All, &hash)],
            ..UserSet::default()
        },
    );
    let app = site_router(dir.path(), AccessOptions::default());
    let erik = sign_in(&app, "erik").await;

    // A corrected revision replacing it: the two share no travel-time
    // axis, and relate through the recording clock.
    let staging = tempfile::tempdir().unwrap();
    let source = staging.path().join("corrected.nc");
    super::interp_routes_tests::write_test_nc_with_axes_at(
        &source,
        "ours",
        None,
        "2026-06-01T00:00:00Z",
    );

    let staged = post_bytes(
        &app,
        "/api/v1/datasets/ours/replace",
        std::fs::read(&source).unwrap(),
        Some(&erik),
    )
    .await;
    assert_eq!(staged.status, StatusCode::OK, "{}", staged.text);
    assert_eq!(
        staged.body["report"]["outgoing_axes_kept"], true,
        "the recording clock is a mapping: {}",
        staged.text
    );

    let token = staged.body["token"].as_str().unwrap().to_string();
    let done = post(
        &app,
        &format!("/api/v1/datasets/ours/replace/{token}"),
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.text);

    // And the outgoing revision's mapping really was kept, under the name
    // that says what it is.
    let history = get(&app, "/api/v1/datasets/ours/revisions", Some(&erik)).await;
    let old = history.body["revisions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["revision_id"] == done.body["from_revision"])
        .expect("the superseded revision");
    assert_eq!(old["has_axes"], true, "{}", history.text);
    assert_eq!(
        old["y_anchor"], "recording_time",
        "named, so it cannot be mistaken for a travel time: {}",
        history.text
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn carried_picks_can_be_adopted_onto_the_current_revision() {
    // "I have looked at these on the current version, they are in the right
    // place, and they are now my picks on it." #148 argues against
    // *migrating* interpretations and every word holds -- but that argument
    // is about something happening automatically to everybody's picks. This
    // is one person, one document, having looked.
    //
    // The three objections are answered rather than ignored: the document
    // records that it was carried, records what from, and the version as
    // drawn is archived first.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let before = get(&app, "/api/v1/datasets/ours", Some(&erik)).await;
    let from_revision = before.body["revision_id"].as_str().unwrap().to_string();

    // The axes the viewer hands the picker, taken from the page rather
    // than rebuilt here: without them a document cannot be carried at all,
    // which is the whole subject of this test.
    let page = get(&app, "/view/ours", Some(&erik)).await;
    let axes = super::interp_routes_tests::viewer_axes(&page.text).expect("the page offers axes");

    let document = json!({
        "key": "ours",
        "source": {"radargram_id": "ours", "revision_id": from_revision},
        "coordinates": {"space": "index", "axes": axes},
        "features": [{
            "type": "Feature",
            "geometry": {"type": "LineString", "coordinates": [[5.0, 2.0], [30.0, 3.0]]},
            "properties": {"id": "f-0001", "label": "bed"}
        }]
    });
    let saved = put(
        &app,
        "/api/v1/datasets/ours/interpretations/erik",
        &document,
        Some(&erik),
    )
    .await;
    assert_eq!(saved.status, StatusCode::CREATED, "{}", saved.text);

    // Replace it, so the picks are now on a superseded revision.
    let staged = post_bytes(
        &app,
        "/api/v1/datasets/ours/replace",
        staged_bytes("ours"),
        Some(&erik),
    )
    .await;
    let token = staged.body["token"].as_str().unwrap().to_string();
    let replaced = post(
        &app,
        &format!("/api/v1/datasets/ours/replace/{token}"),
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(replaced.status, StatusCode::OK, "{}", replaced.text);
    let to_revision = replaced.body["to_revision"].as_str().unwrap().to_string();

    // What the page is showing: the carry, unedited.
    let carried = get(
        &app,
        "/api/v1/datasets/ours/interpretations/erik/carried",
        Some(&erik),
    )
    .await;
    let shown = carried.body["document"].clone();
    let adopted = post(
        &app,
        &format!("/api/v1/datasets/ours/interpretations/erik/promote?onto={to_revision}"),
        &shown,
        Some(&erik),
    )
    .await;
    assert_eq!(adopted.status, StatusCode::OK, "{}", adopted.text);

    // The stored document now belongs to this revision, and says how.
    let stored: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(data(dir.path()).join("interpretations/ours/erik.gprinterp.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(stored["source"]["revision_id"], to_revision);
    let carried = &stored["meta"]["ridal_carried_from"];
    assert_eq!(
        carried["from_revision"], replaced.body["from_revision"],
        "the artefact says what it was carried from, so a chain is visible: {stored}"
    );
    assert!(
        carried["note"].as_str().unwrap().contains("never exact"),
        "and that the coordinates were derived rather than drawn"
    );

    // And the version as drawn is archived, which is what makes this
    // reversible and therefore defensible at all.
    let archived = data(dir.path()).join("interpretations/_archived/ours");
    let mut found = Vec::new();
    for removal in std::fs::read_dir(&archived).unwrap() {
        for file in std::fs::read_dir(removal.unwrap().path()).unwrap() {
            found.push(file.unwrap().path());
        }
    }
    assert_eq!(found.len(), 1, "{found:?}");
    let original: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&found[0]).unwrap()).unwrap();
    assert_eq!(
        original["source"]["revision_id"], replaced.body["from_revision"],
        "the archived copy is the one as drawn"
    );
    assert_eq!(
        original["features"][0]["geometry"]["coordinates"],
        json!([[5.0, 2.0], [30.0, 3.0]])
    );

    assert_eq!(
        carried_meta_edited(&stored),
        false,
        "nothing was adjusted on top: {stored}"
    );

    // Adopting twice is refused: there is nothing left to adopt.
    let again = post(
        &app,
        &format!("/api/v1/datasets/ours/interpretations/erik/promote?onto={to_revision}"),
        &shown,
        Some(&erik),
    )
    .await;
    assert_eq!(again.status, StatusCode::CONFLICT, "{}", again.text);
    assert_eq!(again.body["error"]["code"], "already_current");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn nobody_may_adopt_someone_elses_picks() {
    // Interpretations belong to whoever drew them, and adopting writes to
    // one. Not even an admin, which is the same rule `writing_as` enforces
    // for saving -- a property of the data model rather than a permission.
    let hash = password_hash();
    let (_dir, _archive, app) = lifecycle_app(vec![
        activated("erik", Role::Admin, DownloadScope::All, &hash),
        activated("student", Role::Picker, DownloadScope::All, &hash),
    ]);
    let erik = sign_in(&app, "erik").await;

    let response = post(
        &app,
        "/api/v1/datasets/ours/interpretations/student/promote?onto=whatever",
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN, "{}", response.text);
    assert_eq!(response.body["error"]["code"], "not_your_interpretation");
}

/// Whether an adopted document records that it was adjusted after carrying.
fn carried_meta_edited(stored: &serde_json::Value) -> bool {
    stored["meta"]["ridal_carried_from"]["edited_after_carry"]
        .as_bool()
        .unwrap_or(false)
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_edit_made_over_a_carried_view_survives_adopting() {
    // Reported: carry the picks, drag a vertex, press Adopt, and the edit
    // is gone. Adopting used to recompute the carry server-side and ignore
    // what the page sent, which threw away exactly the adjustment somebody
    // had just made.
    //
    // An edit made over a carried view is made by dragging a vertex across
    // *this* revision, so it is already in this revision's index space and
    // there is nothing to carry about it.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let before = get(&app, "/api/v1/datasets/ours", Some(&erik)).await;
    let from_revision = before.body["revision_id"].as_str().unwrap().to_string();
    let page = get(&app, "/view/ours", Some(&erik)).await;
    let axes = super::interp_routes_tests::viewer_axes(&page.text).expect("the page offers axes");

    let document = json!({
        "key": "ours",
        "source": {"radargram_id": "ours", "revision_id": from_revision},
        "coordinates": {"space": "index", "axes": axes},
        "features": [{
            "type": "Feature",
            "geometry": {"type": "LineString", "coordinates": [[5.0, 2.0], [30.0, 3.0]]},
            "properties": {"id": "f-0001", "label": "bed"}
        }]
    });
    let saved = put(
        &app,
        "/api/v1/datasets/ours/interpretations/erik",
        &document,
        Some(&erik),
    )
    .await;
    assert_eq!(saved.status, StatusCode::CREATED, "{}", saved.text);

    let staged = post_bytes(
        &app,
        "/api/v1/datasets/ours/replace",
        staged_bytes("ours"),
        Some(&erik),
    )
    .await;
    let token = staged.body["token"].as_str().unwrap().to_string();
    let replaced = post(
        &app,
        &format!("/api/v1/datasets/ours/replace/{token}"),
        &json!({}),
        Some(&erik),
    )
    .await;
    let to_revision = replaced.body["to_revision"].as_str().unwrap().to_string();

    // What the page shows, then a vertex dragged: the second point moves.
    let carried = get(
        &app,
        "/api/v1/datasets/ours/interpretations/erik/carried",
        Some(&erik),
    )
    .await;
    let mut edited = carried.body["document"].clone();
    edited["features"][0]["geometry"]["coordinates"][1] = json!([31.0, 6.0]);

    let adopted = post(
        &app,
        &format!("/api/v1/datasets/ours/interpretations/erik/promote?onto={to_revision}"),
        &edited,
        Some(&erik),
    )
    .await;
    assert_eq!(adopted.status, StatusCode::OK, "{}", adopted.text);

    let stored: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(data(dir.path()).join("interpretations/ours/erik.gprinterp.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        stored["features"][0]["geometry"]["coordinates"][1],
        json!([31.0, 6.0]),
        "the edit survived: {stored}"
    );
    assert_eq!(stored["source"]["revision_id"], to_revision);
    assert!(
        carried_meta_edited(&stored),
        "and the provenance says it was adjusted rather than carried straight: {stored}"
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn adopting_from_a_page_left_open_across_a_replace_is_refused() {
    // The one thing the page cannot be trusted about is which revision it
    // was looking at. A tab open across a replace would otherwise adopt
    // coordinates validated against a file that is no longer there, and
    // the provenance would record it as deliberate.
    let hash = password_hash();
    let (_dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let before = get(&app, "/api/v1/datasets/ours", Some(&erik)).await;
    let stale = before.body["revision_id"].as_str().unwrap().to_string();

    let document = json!({
        "key": "ours",
        "source": {"radargram_id": "ours", "revision_id": stale},
        "features": [{
            "type": "Feature",
            "geometry": {"type": "LineString", "coordinates": [[5.0, 2.0], [30.0, 3.0]]},
            "properties": {"id": "f-0001", "label": "bed"}
        }]
    });
    put(
        &app,
        "/api/v1/datasets/ours/interpretations/erik",
        &document,
        Some(&erik),
    )
    .await;

    let staged = post_bytes(
        &app,
        "/api/v1/datasets/ours/replace",
        staged_bytes("ours"),
        Some(&erik),
    )
    .await;
    let token = staged.body["token"].as_str().unwrap().to_string();
    post(
        &app,
        &format!("/api/v1/datasets/ours/replace/{token}"),
        &json!({}),
        Some(&erik),
    )
    .await;

    // The page still believes it is looking at the revision it loaded.
    let refused = post(
        &app,
        &format!("/api/v1/datasets/ours/interpretations/erik/promote?onto={stale}"),
        &document,
        Some(&erik),
    )
    .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.text);
    assert_eq!(refused.body["error"]["code"], "stale_revision");
}

/// How many replacements are staged, ignoring the note beside each one.
fn staged_count(dir: &StdPath) -> usize {
    std::fs::read_dir(data(dir).join(".staging"))
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "nc"))
                .count()
        })
        .unwrap_or(0)
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_report_measured_against_a_superseded_revision_is_not_committed() {
    // A consequence report describes a transition: from the revision on
    // disk when it was made, to the one in the staged file. Committing
    // without checking the first half lets another replace landing in
    // between turn an approved A -> C into an unapproved B -> C, and the
    // operator read what would happen to picks drawn on A.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    // Stage one replacement and read its report, but do not commit.
    let first = post_bytes(
        &app,
        "/api/v1/datasets/ours/replace",
        staged_bytes("ours"),
        Some(&erik),
    )
    .await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.text);
    let stale_token = first.body["token"].as_str().unwrap().to_string();

    // Somebody else replaces the radargram in the meantime.
    let staging = tempfile::tempdir().unwrap();
    let source = staging.path().join("other.nc");
    super::interp_routes_tests::write_test_nc_with_axes_at(
        &source,
        "ours",
        None,
        "2026-07-01T00:00:00Z",
    );
    let second = post_bytes(
        &app,
        "/api/v1/datasets/ours/replace",
        std::fs::read(&source).unwrap(),
        Some(&erik),
    )
    .await;
    let token = second.body["token"].as_str().unwrap().to_string();
    let landed = post(
        &app,
        &format!("/api/v1/datasets/ours/replace/{token}"),
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(landed.status, StatusCode::OK, "{}", landed.text);

    // The first report now describes a change that is no longer the one
    // that would happen.
    let refused = post(
        &app,
        &format!("/api/v1/datasets/ours/replace/{stale_token}"),
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.text);
    assert_eq!(refused.body["error"]["code"], "report_is_stale");

    // And what is served is still what the second replace installed.
    let now = get(&app, "/api/v1/datasets/ours", Some(&erik)).await;
    assert_eq!(now.body["revision_id"], landed.body["to_revision"]);
    assert!(radargrams(dir.path()).join("ours.nc").exists());
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn adopting_from_a_page_that_missed_a_save_is_refused() {
    // Adopting writes over a document. From a page that loaded before
    // another tab saved, it used to overwrite the newer version --
    // archived, but replaced without anybody being told, where an ordinary
    // save in the same position is refused with 412.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    let before = get(&app, "/api/v1/datasets/ours", Some(&erik)).await;
    let from_revision = before.body["revision_id"].as_str().unwrap().to_string();
    let page = get(&app, "/view/ours", Some(&erik)).await;
    let axes = super::interp_routes_tests::viewer_axes(&page.text).expect("the page offers axes");
    let document = |points: serde_json::Value| {
        json!({
            "key": "ours",
            "source": {"radargram_id": "ours", "revision_id": from_revision},
            "coordinates": {"space": "index", "axes": axes},
            "features": [{
                "type": "Feature",
                "geometry": {"type": "LineString", "coordinates": points},
                "properties": {"id": "f-0001", "label": "bed"}
            }]
        })
    };

    let saved = put(
        &app,
        "/api/v1/datasets/ours/interpretations/erik",
        &document(json!([[5.0, 2.0], [30.0, 3.0]])),
        Some(&erik),
    )
    .await;
    // The ETag this page would have been holding.
    let stale_etag = saved.etag.expect("an etag");

    // Another tab saves in the meantime.
    put(
        &app,
        "/api/v1/datasets/ours/interpretations/erik",
        &document(json!([[6.0, 2.0], [31.0, 3.0]])),
        Some(&erik),
    )
    .await;

    let staged = post_bytes(
        &app,
        "/api/v1/datasets/ours/replace",
        staged_bytes("ours"),
        Some(&erik),
    )
    .await;
    let token = staged.body["token"].as_str().unwrap().to_string();
    let replaced = post(
        &app,
        &format!("/api/v1/datasets/ours/replace/{token}"),
        &json!({}),
        Some(&erik),
    )
    .await;
    let to_revision = replaced.body["to_revision"].as_str().unwrap().to_string();

    let refused = post_with_if_match(
        &app,
        &format!("/api/v1/datasets/ours/interpretations/erik/promote?onto={to_revision}"),
        &document(json!([[5.0, 2.0], [30.0, 3.0]])),
        &stale_etag,
        Some(&erik),
    )
    .await;
    assert_eq!(
        refused.status,
        StatusCode::PRECONDITION_FAILED,
        "{}",
        refused.text
    );

    // And nothing was archived, because nothing was replaced.
    assert!(
        !data(dir.path())
            .join("interpretations/_archived/ours")
            .exists(),
        "a refused adoption leaves no stray archived copy"
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_preference_nothing_offers_is_refused_rather_than_stored() {
    let hash = password_hash();
    let (_dir, app) = app_with(vec![activated(
        "erik",
        Role::Picker,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;
    for (body, code) in [
        (
            json!({"render_profile": "no-such-profile"}),
            "unknown_profile",
        ),
        (json!({"x_scale": 7.25}), "unknown_xscale"),
        (json!({"theme": "sepia"}), "unknown_theme"),
        (json!({"level2_format": "xlsx"}), "unknown_format"),
    ] {
        let refused = put(&app, "/api/v1/preferences", &body, Some(&erik)).await;
        assert_eq!(
            refused.status,
            StatusCode::BAD_REQUEST,
            "{body}: {}",
            refused.text
        );
        assert_eq!(refused.body["error"]["code"], code, "{body}");
    }
    // Someone who is not signed in has nowhere to keep one.
    let anonymous = put(
        &app,
        "/api/v1/preferences",
        &json!({"render_profile": null}),
        None,
    )
    .await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
}

/// Upload the three files of a fixture recording as raw data, and the
/// recording as `PUT /sources` takes it.
async fn upload_recording(app: &Router, stem: &str, session: &str) -> Value {
    let mut files = Vec::new();
    for ext in ["rad", "rd3", "cor"] {
        let name = format!("{stem}.{ext}");
        let bytes = std::fs::read(format!("assets/mala/{name}")).unwrap();
        let stored = post_bytes(
            app,
            &format!("/api/v1/raw?filename={name}"),
            bytes,
            Some(session),
        )
        .await;
        assert_eq!(stored.status, StatusCode::CREATED, "{}", stored.text);
        assert_eq!(stored.body["name"], name);
        files.push(json!({"name": name, "blake3": stored.body["blake3"]}));
    }
    Value::Array(files)
}

/// `n` bytes no other call with another `seed` makes, so the raw store
/// cannot take two of them for one file.
pub(super) fn distinct_bytes(n: u64, seed: u8) -> Vec<u8> {
    (0..n)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed) ^ ((i >> 8) as u8))
        .collect()
}

/// The `.part` files of raw uploads still in `ridal_data/raw/incoming/`.
fn incoming_parts(site: &StdPath) -> usize {
    std::fs::read_dir(
        data(site)
            .join(crate::project::raw::RAW_DIR)
            .join("incoming"),
    )
    .map(|entries| entries.filter_map(Result::ok).count())
    .unwrap_or(0)
}

/// A raw upload whose body is sent by the test, chunk by chunk, until the
/// sender is dropped.
fn held_raw_upload(
    app: &Router,
    name: &str,
    session: &str,
) -> (
    tokio::sync::mpsc::Sender<Vec<u8>>,
    tokio::task::JoinHandle<Response>,
) {
    held_upload(app, &format!("/api/v1/raw?filename={name}"), session)
}

/// A `POST` to `uri` whose body is sent by the test, chunk by chunk, until
/// the sender is dropped: an upload over a slow link.
fn held_upload(
    app: &Router,
    uri: &str,
    session: &str,
) -> (
    tokio::sync::mpsc::Sender<Vec<u8>>,
    tokio::task::JoinHandle<Response>,
) {
    let (sender, receiver) = tokio::sync::mpsc::channel::<Vec<u8>>(4);
    let stream = futures_util::stream::unfold(receiver, |mut receiver| async move {
        receiver
            .recv()
            .await
            .map(|chunk| (Ok::<_, std::io::Error>(chunk), receiver))
    });
    let request = request("POST", uri, Some(session))
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .body(Body::from_stream(stream))
        .unwrap();
    let app = app.clone();
    let handle = tokio::spawn(async move { send(&app, request).await });
    (sender, handle)
}

/// A processed radargram called `id`, as an upload's bytes.
pub(super) fn radargram_bytes(id: &str) -> Vec<u8> {
    let staging = tempfile::tempdir().unwrap();
    let source = staging.path().join("upload.nc");
    super::interp_routes_tests::write_test_nc_with_axes(&source, id, None);
    std::fs::read(&source).unwrap()
}

/// Radargram uploads still arriving in the radargram directory.
fn upload_temporaries(site: &StdPath) -> usize {
    std::fs::read_dir(radargrams(site))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with("upload-") && name.ends_with(".tmp.nc")
        })
        .count()
}

/// Wait at most ten seconds for a request that must not queue behind an
/// upload that is still streaming.
async fn promptly(request: impl std::future::Future<Output = Response>) -> Response {
    tokio::time::timeout(std::time::Duration::from_secs(10), request)
        .await
        .expect("a request waited for an upload to finish streaming")
}

/// #414: a radargram upload holds the lifecycle lock to check for room and
/// to check its id and install, not while its body arrives. Of two with one
/// id, the first to finish is added and the other refused.
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_radargram_upload_in_progress_blocks_nothing_and_one_id_is_added_once() {
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;
    let bytes = radargram_bytes("arrived");

    let (held, slow) = held_upload(&app, "/api/v1/datasets?filename=slow.nc", &erik);
    held.send(bytes[..512].to_vec()).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(upload_temporaries(dir.path()), 1);
    // Not served while it arrives.
    let listed = get(&app, "/api/v1/datasets", Some(&erik)).await;
    assert_eq!(listed.body["entries"].as_array().unwrap().len(), 2);

    let removed = promptly(delete(&app, "/api/v1/datasets/ours", Some(&erik))).await;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.text);
    let quick = promptly(post_bytes(
        &app,
        "/api/v1/datasets?filename=quick.nc",
        bytes.clone(),
        Some(&erik),
    ))
    .await;
    assert_eq!(quick.status, StatusCode::CREATED, "{}", quick.text);

    held.send(bytes[512..].to_vec()).await.unwrap();
    drop(held);
    let slow = slow.await.unwrap();
    assert_eq!(slow.status, StatusCode::CONFLICT, "{}", slow.text);
    assert_eq!(slow.body["error"]["code"], "radargram_exists");
    assert_eq!(upload_temporaries(dir.path()), 0);
}

/// Two radargram uploads that each fit alone but not together: the first to
/// finish is added, the other refused as a project that is full.
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn of_two_radargram_uploads_that_fit_only_alone_the_first_to_finish_is_added() {
    let hash = password_hash();
    let size = radargram_bytes("first").len() as u64;
    let used = {
        // What the project holds before any upload, measured on a copy of
        // the fixture so the cap can be set from it.
        let (dir, _archive, app) = lifecycle_app(vec![activated(
            "erik",
            Role::Operator,
            DownloadScope::All,
            &hash,
        )]);
        let erik = sign_in(&app, "erik").await;
        get(&app, "/api/v1/datasets", Some(&erik)).await;
        open_project(dir.path()).size_bytes()
    };
    let (dir, _archive, app) = lifecycle_app_with_cap(
        vec![activated("erik", Role::Operator, DownloadScope::All, &hash)],
        Some(used + size * 3 / 2),
    );
    let erik = sign_in(&app, "erik").await;

    let first = radargram_bytes("first");
    let (held, slow) = held_upload(&app, "/api/v1/datasets?filename=first.nc", &erik);
    held.send(first[..512].to_vec()).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let quick = promptly(post_bytes(
        &app,
        "/api/v1/datasets?filename=second.nc",
        radargram_bytes("second"),
        Some(&erik),
    ))
    .await;
    assert_eq!(quick.status, StatusCode::CREATED, "{}", quick.text);

    held.send(first[512..].to_vec()).await.unwrap();
    drop(held);
    let slow = slow.await.unwrap();
    assert_eq!(slow.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", slow.text);
    assert_eq!(slow.body["error"]["code"], "project_full");
    assert_eq!(upload_temporaries(dir.path()), 0);
}

/// The room is measured with the upload's own temporary file in the
/// project, so it must not be counted against itself.
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_radargram_that_fits_exactly_is_added() {
    let hash = password_hash();
    let bytes = radargram_bytes("exact");
    // Measured with a cap of as many digits as the real one will have:
    // `ridal.toml` is in the project too, and its `max_bytes` line counts.
    let used = {
        let (dir, _archive, app) = lifecycle_app_with_cap(
            vec![activated("erik", Role::Operator, DownloadScope::All, &hash)],
            Some(99_999),
        );
        let erik = sign_in(&app, "erik").await;
        get(&app, "/api/v1/datasets", Some(&erik)).await;
        open_project(dir.path()).size_bytes()
    };
    assert_eq!((used + bytes.len() as u64).to_string().len(), 5);
    let (_dir, _archive, app) = lifecycle_app_with_cap(
        vec![activated("erik", Role::Operator, DownloadScope::All, &hash)],
        Some(used + bytes.len() as u64),
    );
    let erik = sign_in(&app, "erik").await;
    get(&app, "/api/v1/datasets", Some(&erik)).await;
    let added = post_bytes(
        &app,
        "/api/v1/datasets?filename=exact.nc",
        bytes,
        Some(&erik),
    )
    .await;
    assert_eq!(added.status, StatusCode::CREATED, "{}", added.text);
}

/// Two replacements staged at once count against the project's size, as
/// uploads do: of two that fit only alone, the first to arrive is staged and
/// the other refused as a project that is full.
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn of_two_replacements_that_fit_only_alone_the_first_to_arrive_is_staged() {
    let hash = password_hash();
    let bytes = staged_bytes("ours");
    let size = bytes.len() as u64;
    let used = {
        let (dir, _archive, app) = lifecycle_app_with_cap(
            vec![activated("erik", Role::Operator, DownloadScope::All, &hash)],
            Some(99_999),
        );
        let erik = sign_in(&app, "erik").await;
        get(&app, "/api/v1/datasets", Some(&erik)).await;
        open_project(dir.path()).size_bytes()
    };
    let cap = used + size * 3 / 2;
    assert_eq!(cap.to_string().len(), 5, "measured with a cap as long");
    let (dir, _archive, app) = lifecycle_app_with_cap(
        vec![activated("erik", Role::Operator, DownloadScope::All, &hash)],
        Some(cap),
    );
    let erik = sign_in(&app, "erik").await;
    get(&app, "/api/v1/datasets", Some(&erik)).await;

    let (held, slow) = held_upload(&app, "/api/v1/datasets/ours/replace", &erik);
    held.send(bytes[..512].to_vec()).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let quick = promptly(post_bytes(
        &app,
        "/api/v1/datasets/ours/replace",
        bytes.clone(),
        Some(&erik),
    ))
    .await;
    assert_eq!(quick.status, StatusCode::OK, "{}", quick.text);

    held.send(bytes[512..].to_vec()).await.unwrap();
    drop(held);
    let slow = slow.await.unwrap();
    assert_eq!(slow.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", slow.text);
    assert_eq!(slow.body["error"]["code"], "project_full");
    assert_eq!(staged_count(dir.path()), 1, "only the first is staged");
}

/// #414: staging a replacement does not hold the lifecycle lock while the
/// file arrives, and a radargram replaced or removed meanwhile is refused
/// rather than measured against a revision that has gone.
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_replacement_in_progress_blocks_nothing_and_notices_what_changed_meanwhile() {
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;
    let bytes = staged_bytes("ours");

    // Replaced by somebody else while it arrives.
    let (held, slow) = held_upload(&app, "/api/v1/datasets/ours/replace", &erik);
    held.send(bytes[..512].to_vec()).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let staged = promptly(post_bytes(
        &app,
        "/api/v1/datasets/ours/replace",
        bytes.clone(),
        Some(&erik),
    ))
    .await;
    assert_eq!(staged.status, StatusCode::OK, "{}", staged.text);
    let token = staged.body["token"].as_str().unwrap().to_string();
    let committed = promptly(post(
        &app,
        &format!("/api/v1/datasets/ours/replace/{token}"),
        &json!({}),
        Some(&erik),
    ))
    .await;
    assert_eq!(committed.status, StatusCode::OK, "{}", committed.text);
    held.send(bytes[512..].to_vec()).await.unwrap();
    drop(held);
    let slow = slow.await.unwrap();
    assert_eq!(slow.status, StatusCode::CONFLICT, "{}", slow.text);
    assert_eq!(slow.body["error"]["code"], "radargram_changed");

    // Removed while it arrives: the same 404 as before it began.
    let (held, slow) = held_upload(&app, "/api/v1/datasets/ours/replace", &erik);
    held.send(bytes[..512].to_vec()).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let removed = promptly(delete(&app, "/api/v1/datasets/ours", Some(&erik))).await;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.text);
    held.send(bytes[512..].to_vec()).await.unwrap();
    drop(held);
    let slow = slow.await.unwrap();
    assert_eq!(slow.status, StatusCode::NOT_FOUND, "{}", slow.text);

    // Neither left a staged file behind.
    assert_eq!(staged_count(dir.path()), 0);
}

/// #396 interim: a raw upload holds the lifecycle lock only to check for
/// room and to install, not while its body arrives.
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_raw_upload_in_progress_blocks_nothing_and_the_first_to_finish_gets_the_room() {
    let hash = password_hash();
    let cap = 4 * 1024 * 1024;
    let (dir, _archive, app) = lifecycle_app_with_cap(
        vec![activated("erik", Role::Operator, DownloadScope::All, &hash)],
        Some(cap),
    );
    let erik = sign_in(&app, "erik").await;
    let room = cap - open_project(dir.path()).size_bytes();
    // Each fits alone; the two together do not.
    let size = room * 6 / 10;

    let (held, slow) = held_raw_upload(&app, "slow.rd3", &erik);
    held.send(distinct_bytes(1024, 1)).await.unwrap();
    // Long enough for it to be past its check and streaming.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(incoming_parts(dir.path()), 1);

    let quick = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        post_bytes(
            &app,
            "/api/v1/raw?filename=quick.rd3",
            distinct_bytes(size, 2),
            Some(&erik),
        ),
    )
    .await
    .expect("an upload waited for another one to finish streaming");
    assert_eq!(quick.status, StatusCode::CREATED, "{}", quick.text);
    let removed = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        delete(&app, "/api/v1/datasets/ours", Some(&erik)),
    )
    .await
    .expect("a removal waited for an upload to finish streaming");
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.text);

    // The rest of the slow one: it fitted when it began, and no longer does.
    held.send(distinct_bytes(size - 1024, 3)).await.unwrap();
    drop(held);
    let slow = slow.await.unwrap();
    assert_eq!(slow.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", slow.text);
    assert_eq!(slow.body["error"]["code"], "project_full");
    assert_eq!(incoming_parts(dir.path()), 0);
}

/// The room left is measured with the upload's own `.part` file in the
/// project, so it must not be counted against itself.
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_raw_file_that_fits_exactly_is_stored() {
    let hash = password_hash();
    let cap = 1024 * 1024;
    let (dir, _archive, app) = lifecycle_app_with_cap(
        vec![activated("erik", Role::Operator, DownloadScope::All, &hash)],
        Some(cap),
    );
    let erik = sign_in(&app, "erik").await;
    // A first upload, so that whatever the first one writes besides the
    // file is already there when the room is measured.
    let first = post_bytes(
        &app,
        "/api/v1/raw?filename=first.rd3",
        distinct_bytes(10, 6),
        Some(&erik),
    )
    .await;
    assert_eq!(first.status, StatusCode::CREATED, "{}", first.text);
    let room = cap - open_project(dir.path()).size_bytes();
    let stored = post_bytes(
        &app,
        "/api/v1/raw?filename=exact.rd3",
        distinct_bytes(room, 4),
        Some(&erik),
    )
    .await;
    assert_eq!(stored.status, StatusCode::CREATED, "{}", stored.text);
    assert_eq!(stored.body["bytes"], room);
    // One byte more is refused, both up front and once it has arrived.
    let over = post_bytes(
        &app,
        "/api/v1/raw?filename=over.rd3",
        distinct_bytes(1, 5),
        Some(&erik),
    )
    .await;
    assert_eq!(over.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", over.text);
    assert_eq!(incoming_parts(dir.path()), 0);
}

/// Upload a file as raw data, as `PUT /dems` takes it.
async fn upload_file(app: &Router, path: &str, session: &str) -> Value {
    let name = StdPath::new(path).file_name().unwrap().to_string_lossy();
    let stored = post_bytes(
        app,
        &format!("/api/v1/raw?filename={name}"),
        std::fs::read(path).unwrap(),
        Some(session),
    )
    .await;
    assert_eq!(stored.status, StatusCode::CREATED, "{}", stored.text);
    json!({"name": name, "blake3": stored.body["blake3"]})
}

/// A DEM over Drønbreen, made from the Mettebreen fixture's values: the
/// fixtures have no DEM that covers a recording. `size` pixels a side, so
/// two of them are two files.
fn dronbreen_dem(dir: &StdPath, size: u32) -> std::path::PathBuf {
    let path = dir.join(format!("dronbreen-{size}.tif"));
    let status = std::process::Command::new("gdal_translate")
        .args([
            "-q",
            "-a_srs",
            "EPSG:4326",
            "-a_ullr",
            "16",
            "79",
            "17.5",
            "77.5",
        ])
        .args(["-outsize", &size.to_string(), &size.to_string()])
        .arg("assets/test_dem_dtm20_mettebreen.tif")
        .arg(&path)
        .status()
        .unwrap();
    assert!(status.success());
    path
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_dem_is_added_once_linked_per_radargram_and_kept_while_linked() {
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![
        activated("erik", Role::Operator, DownloadScope::All, &hash),
        activated("pia", Role::Picker, DownloadScope::All, &hash),
    ]);
    let erik = sign_in(&app, "erik").await;
    let pia = sign_in(&app, "pia").await;
    let dem_file = upload_file(&app, dronbreen_dem(dir.path(), 10).to_str().unwrap(), &erik).await;
    let other_dem = upload_file(&app, dronbreen_dem(dir.path(), 12).to_str().unwrap(), &erik).await;
    let elsewhere = upload_file(&app, "assets/test_dem_dtm20_mettebreen.tif", &erik).await;
    let not_a_raster = upload_file(&app, "assets/mala/README.md", &erik).await;
    let named = |name: &str, file: &Value| json!({"name": name, "file": file});

    // Only an operator adds one, and only a raster.
    let refused = put(
        &app,
        "/api/v1/dems/dronbreen",
        &named("Drønbreen", &dem_file),
        Some(&pia),
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    let unreadable = put(
        &app,
        "/api/v1/dems/notes",
        &named("Notes", &not_a_raster),
        Some(&erik),
    )
    .await;
    assert_eq!(
        unreadable.status,
        StatusCode::BAD_REQUEST,
        "{}",
        unreadable.text
    );
    assert_eq!(unreadable.body["error"]["code"], "dem_unreadable");
    let no_file = put(
        &app,
        "/api/v1/dems/dronbreen",
        &json!({"name": "Drønbreen"}),
        Some(&erik),
    )
    .await;
    assert_eq!(
        no_file.body["error"]["code"], "file_required",
        "{}",
        no_file.text
    );

    let created = put(
        &app,
        "/api/v1/dems/dronbreen",
        &named("Drønbreen", &dem_file),
        Some(&erik),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.text);
    assert_eq!(created.body["by"], "erik");
    assert!(created.body["bytes"].as_u64().unwrap() > 0);
    let mettebreen = put(
        &app,
        "/api/v1/dems/mettebreen",
        &named("Mettebreen", &elsewhere),
        Some(&erik),
    )
    .await;
    assert_eq!(
        mettebreen.status,
        StatusCode::CREATED,
        "{}",
        mettebreen.text
    );
    let listed = get(&app, "/api/v1/dems", Some(&pia)).await;
    assert_eq!(listed.body["dems"][0]["id"], "dronbreen", "{}", listed.text);
    assert_eq!(listed.body["dems"][0]["radargram_ids"], json!([]));

    // A source names one by id, when it is set or afterwards; one that
    // does not cover the recordings is refused either way.
    let recording = upload_recording(&app, "dronbreen-20250327-DAT_0066_A1", &erik).await;
    let with_dem = |dem: &str| json!({"recordings": [recording], "dem": dem});
    let missing = put(
        &app,
        "/api/v1/sources/line-01",
        &with_dem("nowhere"),
        Some(&erik),
    )
    .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND, "{}", missing.text);
    assert_eq!(missing.body["error"]["code"], "no_such_dem");
    let off = put(
        &app,
        "/api/v1/sources/line-01",
        &with_dem("mettebreen"),
        Some(&erik),
    )
    .await;
    assert_eq!(off.status, StatusCode::BAD_REQUEST, "{}", off.text);
    assert!(
        off.body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("with the DEM 'mettebreen'"),
        "{}",
        off.text
    );
    let set = put(
        &app,
        "/api/v1/sources/line-01",
        &with_dem("dronbreen"),
        Some(&erik),
    )
    .await;
    assert_eq!(set.status, StatusCode::OK, "{}", set.text);
    assert_eq!(set.body["source"]["dem"]["id"], "dronbreen");
    assert_eq!(set.body["source"]["dem"]["blake3"], dem_file["blake3"]);
    let set = put(
        &app,
        "/api/v1/sources/line-02",
        &json!({"recordings": [recording]}),
        Some(&erik),
    )
    .await;
    assert_eq!(set.status, StatusCode::OK, "{}", set.text);
    let off = put(
        &app,
        "/api/v1/sources/line-02/dem",
        &json!({"dem": "mettebreen"}),
        Some(&erik),
    )
    .await;
    assert_eq!(off.status, StatusCode::BAD_REQUEST, "{}", off.text);
    let linked = put(
        &app,
        "/api/v1/sources/line-02/dem",
        &json!({"dem": "dronbreen"}),
        Some(&erik),
    )
    .await;
    assert_eq!(linked.status, StatusCode::OK, "{}", linked.text);
    assert_eq!(linked.body["source"]["dem"]["id"], "dronbreen");
    assert_eq!(
        linked.body["source"]["bundles"], set.body["source"]["bundles"],
        "the recordings are left alone"
    );
    assert_eq!(linked.body["recordings"].as_array().unwrap().len(), 1);
    // Against an older version of the source, refused.
    let stale = send(
        &app,
        request("PUT", "/api/v1/sources/line-02/dem", Some(&erik))
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::IF_MATCH, set.etag.clone().unwrap())
            .body(Body::from(json!({"dem": null}).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(
        stale.status,
        StatusCode::PRECONDITION_FAILED,
        "{}",
        stale.text
    );
    let one = get(&app, "/api/v1/dems/dronbreen", Some(&pia)).await;
    assert_eq!(one.body["radargram_ids"], json!(["line-01", "line-02"]));

    // While linked: renamed, yes; given another file or deleted, no.
    let renamed = put(
        &app,
        "/api/v1/dems/dronbreen",
        &json!({"name": "Drønbreen 2008"}),
        Some(&erik),
    )
    .await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.text);
    assert_eq!(renamed.body["name"], "Drønbreen 2008");
    assert_eq!(renamed.body["file"]["blake3"], dem_file["blake3"]);
    let same = put(
        &app,
        "/api/v1/dems/dronbreen",
        &named("Drønbreen 2008", &dem_file),
        Some(&erik),
    )
    .await;
    assert_eq!(
        same.status,
        StatusCode::OK,
        "the same file again is no change: {}",
        same.text
    );
    let replaced = put(
        &app,
        "/api/v1/dems/dronbreen",
        &named("Drønbreen 2008", &other_dem),
        Some(&erik),
    )
    .await;
    assert_eq!(replaced.status, StatusCode::CONFLICT, "{}", replaced.text);
    assert_eq!(replaced.body["error"]["code"], "dem_in_use");
    let gone = delete(&app, "/api/v1/dems/dronbreen", Some(&erik)).await;
    assert_eq!(gone.status, StatusCode::CONFLICT);
    let message = gone.body["error"]["message"].as_str().unwrap();
    assert!(message.contains("line-01, line-02"), "{message}");

    // Nothing linked to it, a DEM's file is replaced, and it can go.
    let replaced = put(
        &app,
        "/api/v1/dems/mettebreen",
        &named("Mettebreen", &other_dem),
        Some(&erik),
    )
    .await;
    assert_eq!(replaced.status, StatusCode::OK, "{}", replaced.text);
    assert_eq!(replaced.body["file"]["blake3"], other_dem["blake3"]);
    let deleted = delete(&app, "/api/v1/dems/mettebreen", Some(&erik)).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.text);
    assert_eq!(
        get(&app, "/api/v1/dems/mettebreen", Some(&erik))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    for line in ["line-01", "line-02"] {
        let unlinked = put(
            &app,
            &format!("/api/v1/sources/{line}/dem"),
            &json!({"dem": null}),
            Some(&erik),
        )
        .await;
        assert_eq!(
            unlinked.body["source"]["dem"],
            Value::Null,
            "{}",
            unlinked.text
        );
    }
    let deleted = delete(&app, "/api/v1/dems/dronbreen", Some(&erik)).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.text);
    assert_eq!(
        get(&app, "/api/v1/dems", Some(&erik)).await.body["dems"],
        json!([])
    );
}

/// A VRT names other files and URLs in its content, so opening an uploaded
/// one would let an operator read arbitrary files off the server or make it
/// fetch arbitrary URLs. The upload gate opens a DEM only as GeoTIFF, so a
/// VRT is refused however it is named on disk.
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_vrt_dem_is_refused_because_the_upload_gate_is_geotiff_only() {
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;

    // A real VRT wrapping the test DEM, uploaded under a name that is not
    // `.vrt`: GDAL identifies it by content, not extension, exactly as the
    // content-addressed store holds it.
    let vrt = dir.path().join("dem.vrt");
    let status = std::process::Command::new("gdal_translate")
        .args(["-q", "-of", "VRT"])
        .arg("assets/test_dem_dtm20_mettebreen.tif")
        .arg(&vrt)
        .status()
        .unwrap();
    assert!(status.success());
    let blob = dir.path().join("looks-like-a-dem.bin");
    std::fs::copy(&vrt, &blob).unwrap();

    let vrt_file = upload_file(&app, blob.to_str().unwrap(), &erik).await;
    let refused = put(
        &app,
        "/api/v1/dems/sneaky",
        &json!({"name": "Sneaky", "file": vrt_file}),
        Some(&erik),
    )
    .await;
    assert_eq!(
        refused.status,
        StatusCode::BAD_REQUEST,
        "a VRT must not be accepted as a DEM: {}",
        refused.text
    );
    assert_eq!(refused.body["error"]["code"], "dem_unreadable");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn recordings_that_cannot_be_merged_are_refused_as_a_source() {
    // Refused when the source is set, not when the first draft fails.
    let hash = password_hash();
    let (_dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;
    let old = upload_recording(&app, "dronbreen-20220329-DAT_0237_A1", &erik).await;
    let new = upload_recording(&app, "dronbreen-20250327-DAT_0066_A1", &erik).await;
    let refused = put(
        &app,
        "/api/v1/sources/line-mixed",
        &json!({"recordings": [old, new]}),
        Some(&erik),
    )
    .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.text);
    assert_eq!(refused.body["error"]["code"], "recordings_not_mergeable");
    let message = refused.body["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("dronbreen-20220329-DAT_0237_A1.rad")
            && message.contains("antenna frequencies differ"),
        "{message}"
    );
    assert_eq!(
        get(&app, "/api/v1/sources/line-mixed", Some(&erik))
            .await
            .status,
        StatusCode::NOT_FOUND,
        "nothing was set"
    );
}

#[tokio::test]
async fn the_add_raw_data_page_is_an_operators_and_says_so_to_anyone_else() {
    // #382 phase 7: shown and explained rather than hidden, as the
    // processing page is, and linked from the catalog only for whoever can
    // use it.
    let hash = password_hash();
    let (_dir, _archive, app) = lifecycle_app(vec![
        activated("erik", Role::Operator, DownloadScope::All, &hash),
        activated("pia", Role::Picker, DownloadScope::All, &hash),
    ]);
    let erik = sign_in(&app, "erik").await;
    let pia = sign_in(&app, "pia").await;

    let page = get(&app, "/ingest", Some(&erik)).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.text.contains(r#"id="ingest-drop""#), "{}", page.text);
    assert!(page.text.contains("/static/ingest.js"));
    let catalog = get(&app, "/", Some(&erik)).await;
    assert!(catalog.text.contains("/ingest"), "the catalog links to it");

    let page = get(&app, "/ingest", Some(&pia)).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.text.contains("needs the <code>operator</code> role"));
    assert!(!page.text.contains(r#"id="ingest-drop""#));
    assert!(!page.text.contains("/static/ingest.js"));
    let catalog = get(&app, "/", Some(&pia)).await;
    assert!(!catalog.text.contains("/ingest"));

    let script = get(&app, "/static/ingest.js", None).await;
    assert_eq!(script.status, StatusCode::OK);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_ingest_plan_groups_and_names_uploaded_recordings() {
    // #382 phase 7: the plan route, and the source that a plan's output
    // becomes.
    let hash = password_hash();
    let (_dir, _archive, app) = lifecycle_app(vec![
        activated("erik", Role::Operator, DownloadScope::All, &hash),
        activated("pia", Role::Picker, DownloadScope::All, &hash),
    ]);
    let erik = sign_in(&app, "erik").await;
    let pia = sign_in(&app, "pia").await;
    let old = upload_recording(&app, "dronbreen-20220329-DAT_0237_A1", &erik).await;
    let new = upload_recording(&app, "dronbreen-20250327-DAT_0066_A1", &erik).await;
    let mut body = json!({
        "recordings": [{"files": new}, {"files": old}],
        "merge_threshold_seconds": 600,
        "id_pattern": "dronbreen-{freq}mhz",
        "display_name_pattern": "{group_name}, {freq} MHz",
        "group_name": "Drønbreen",
    });

    let refused = post(&app, "/api/v1/ingest/plan", &body, Some(&pia)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);

    let plan = post(&app, "/api/v1/ingest/plan", &body, Some(&erik)).await;
    assert_eq!(plan.status, StatusCode::OK, "{}", plan.text);
    assert_eq!(plan.body["problems"], json!([]), "{}", plan.text);
    // In time order, and the antennas differ, so no join could make one.
    let recordings = plan.body["recordings"].as_array().unwrap();
    assert_eq!(recordings[0]["name"], "dronbreen-20220329-DAT_0237_A1.rad");
    assert_eq!(
        recordings[0]["files"][0],
        "dronbreen-20220329-DAT_0237_A1.rad"
    );
    assert!(recordings[0]["track"].as_array().unwrap().len() >= 2);
    let outputs = plan.body["outputs"].as_array().unwrap();
    assert_eq!(outputs.len(), 2);
    let split = &outputs[1]["split"];
    assert_eq!(split["over_threshold"], true);
    assert!(split["incompatible"].is_string(), "{split}");
    let id = outputs[1]["radargram_id"].as_str().unwrap().to_string();
    assert!(id.starts_with("dronbreen-") && id.ends_with("mhz"), "{id}");
    assert!(outputs[1]["display_name"]
        .as_str()
        .unwrap()
        .starts_with("Drønbreen, "));

    let twice = post(
        &app,
        "/api/v1/ingest/plan",
        &json!({"recordings": [{"files": new}, {"files": new}]}),
        Some(&erik),
    )
    .await;
    assert_eq!(twice.body["error"]["code"], "duplicate_recording");
    let bad_antenna = post(
        &app,
        "/api/v1/ingest/plan",
        &json!({"recordings": [{"files": new}], "antennas": {"25 MHz RTA=11": {"mhz": -1.0}}}),
        Some(&erik),
    )
    .await;
    assert_eq!(bad_antenna.status, StatusCode::BAD_REQUEST);
    assert_eq!(bad_antenna.body["error"]["code"], "invalid_antenna_mhz");

    body["joins"] = json!([recordings[1]["key"]]);
    body["include_tracks"] = json!(false);
    let joined = post(&app, "/api/v1/ingest/plan", &body, Some(&erik)).await;
    assert_eq!(joined.body["problems"][0]["kind"], "join_refused");
    assert_eq!(joined.body["recordings"][0]["track"], Value::Null);
    body["joins"] = json!([]);

    // Created as the page creates it: a source with its names, which may
    // not replace one that appeared since the plan.
    let source = json!({"recordings": [new], "names": {
        "display_name": outputs[1]["display_name"], "group_name": "Drønbreen"
    }});
    let create = |session: String| {
        let app = app.clone();
        let uri = format!("/api/v1/sources/{id}");
        let source = source.clone();
        async move {
            send(
                &app,
                request("PUT", &uri, Some(&session))
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::IF_NONE_MATCH, "*")
                    .body(Body::from(source.to_string()))
                    .unwrap(),
            )
            .await
        }
    };
    let created = create(erik.clone()).await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.text);
    assert_eq!(created.body["source"]["names"]["group_id"], "dronbreen");
    let again = create(erik.clone()).await;
    assert_eq!(again.status, StatusCode::PRECONDITION_FAILED);
    // Listed with them, for the Processing page's raw data not processed.
    let listed = get(&app, "/api/v1/sources", Some(&pia)).await;
    assert_eq!(listed.body["names"][&id]["group_name"], "Drønbreen");

    // Planned again, the id is taken by raw data alone.
    let plan = post(&app, "/api/v1/ingest/plan", &body, Some(&erik)).await;
    let problem = &plan.body["problems"][0];
    assert_eq!(problem["kind"], "id_taken", "{}", plan.text);
    assert_eq!(problem["output"], 1);
    assert_eq!(problem["served"], false);
    assert_eq!(problem["has_source"], true);

    // Switching the recordings keeps the names; `null` removes them.
    let uri = format!("/api/v1/sources/{id}");
    let switched = put(&app, &uri, &json!({"recordings": [new]}), Some(&erik)).await;
    assert_eq!(
        switched.body["source"]["names"]["display_name"],
        outputs[1]["display_name"]
    );
    let cleared = put(
        &app,
        &uri,
        &json!({"recordings": [new], "names": null}),
        Some(&erik),
    )
    .await;
    assert_eq!(cleared.body["source"]["names"], Value::Null);
    let refused = put(
        &app,
        &uri,
        &json!({"recordings": [new], "names": {"group_id": "dronbreen"}}),
        Some(&erik),
    )
    .await;
    assert_eq!(refused.body["error"]["code"], "group_id_without_name");
}

/// A download's status, `Content-Disposition` and bytes, which the
/// text-decoding helpers cannot show.
async fn download_bytes(app: &Router, uri: &str, session: &str) -> (StatusCode, String, Vec<u8>) {
    let response = app
        .clone()
        .oneshot(
            request("GET", uri, Some(session))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let disposition = response
        .headers()
        .get(header::CONTENT_DISPOSITION)
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, disposition, bytes.to_vec())
}

/// Each file in a zip by its path, with its bytes.
fn unzip(bytes: &[u8]) -> std::collections::BTreeMap<String, Vec<u8>> {
    use std::io::Read;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    (0..archive.len())
        .map(|i| {
            let mut file = archive.by_index(i).unwrap();
            let mut contents = Vec::new();
            file.read_to_end(&mut contents).unwrap();
            (file.name().unwrap().to_string(), contents)
        })
        .collect()
}

/// #537: a source names the channel of a GSSI file of several it is made
/// from, and is read as that channel.
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_source_is_made_of_one_channel_of_a_file_of_several() {
    let hash = password_hash();
    let (_dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;
    let scratch = tempfile::tempdir().unwrap();
    let dzt = crate::io::test_dzt::write_two_channel_recording(scratch.path(), "two");
    let mut files = Vec::new();
    for path in [dzt.clone(), dzt.with_extension("DZG")] {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let stored = post_bytes(
            &app,
            &format!("/api/v1/raw?filename={name}"),
            std::fs::read(&path).unwrap(),
            Some(&erik),
        )
        .await;
        assert_eq!(stored.status, StatusCode::CREATED, "{}", stored.text);
        files.push(json!({"name": name, "blake3": stored.body["blake3"]}));
    }
    let set = |body: Value| {
        let app = app.clone();
        let erik = erik.clone();
        async move { put(&app, "/api/v1/sources/ours", &body, Some(&erik)).await }
    };

    // As a whole file, it is refused, naming its channels.
    let whole = set(json!({"recordings": [files]})).await;
    assert_eq!(whole.status, StatusCode::BAD_REQUEST, "{}", whole.text);
    assert!(whole.text.contains("holds 2 channels"), "{}", whole.text);
    let missing =
        set(json!({"recordings": [files], "parts": [{"line": null, "channel": 3}]})).await;
    assert_eq!(missing.status, StatusCode::BAD_REQUEST, "{}", missing.text);
    assert!(
        missing.text.contains("has no channel 3"),
        "{}",
        missing.text
    );

    let second = set(json!({"recordings": [files], "parts": [{"line": null, "channel": 2}]})).await;
    assert_eq!(second.status, StatusCode::OK, "{}", second.text);
    assert_eq!(second.body["source"]["bundles"][0]["part"]["channel"], 2);
    let window = &second.body["recordings"][0]["metadata"];
    let first = set(json!({"recordings": [files], "parts": [{"channel": 1}]})).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.text);
    assert_ne!(&first.body["recordings"][0]["metadata"], window);

    // Kept: what the source says is what a draft reads.
    let read = get(&app, "/api/v1/sources/ours", Some(&erik)).await;
    assert_eq!(read.body["source"]["bundles"][0]["part"]["channel"], 1);
}

/// A VIRL file records neither its sampling frequency nor a date: a source
/// gives both, and is refused with a code naming each until it does.
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_source_gives_the_sampling_frequency_and_date_its_files_do_not() {
    let hash = password_hash();
    let (_dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;
    let stored = post_bytes(
        &app,
        "/api/v1/raw?filename=030_0001.DSR",
        crate::io::test_dsr::simple(),
        Some(&erik),
    )
    .await;
    assert_eq!(stored.status, StatusCode::CREATED, "{}", stored.text);
    let files = json!([{"name": "030_0001.DSR", "blake3": stored.body["blake3"]}]);
    let set = |extra: Value| {
        let app = app.clone();
        let erik = erik.clone();
        let mut body = json!({"recordings": [files.clone()], "antenna_mhz": 25});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        async move { put(&app, "/api/v1/sources/virl", &body, Some(&erik)).await }
    };

    let refused = set(json!({})).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.text);
    assert_eq!(refused.body["error"]["code"], "sampling_frequency_unknown");
    assert!(refused.text.contains("sampling_mhz"), "{}", refused.text);
    let undated = set(json!({"sampling_mhz": 200})).await;
    assert_eq!(
        undated.body["error"]["code"], "date_unknown",
        "{}",
        undated.text
    );
    let bad = set(json!({"sampling_mhz": 200, "date": "5.4.2014"})).await;
    assert_eq!(bad.body["error"]["code"], "invalid_date", "{}", bad.text);
    let zero = set(json!({"sampling_mhz": 0, "date": "2014-04-05"})).await;
    assert_eq!(
        zero.body["error"]["code"], "invalid_sampling_mhz",
        "{}",
        zero.text
    );

    let saved = set(json!({"sampling_mhz": 200, "date": "2014-04-05"})).await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    assert_eq!(saved.body["source"]["sampling_mhz"], 200.);
    assert_eq!(saved.body["source"]["date"], "2014-04-05");
    let read = &saved.body["recordings"][0];
    assert_eq!(read["metadata"]["sampling_frequency_mhz"], 200.);
    assert!(
        read["location"]["start_time"]
            .as_str()
            .unwrap()
            .starts_with("2014-04-05T12:00"),
        "{read}"
    );
    // Kept as the source's, not written into the recording's own values.
    assert_eq!(saved.body["source"]["bundles"][0]["overrides"], Value::Null);
    // And the zip holds the recording as it is read.
    let (status, _, bytes) = download_bytes(&app, "/api/v1/sources/virl/raw.zip", &erik).await;
    assert_eq!(status, StatusCode::OK);
    let zipped = unzip(&bytes);
    let sidecar = String::from_utf8(zipped["virl/030_0001.ridal.toml"].clone()).unwrap();
    assert!(sidecar.contains("sampling_mhz = 200"), "{sidecar}");
    assert!(sidecar.contains("2014-04-05"), "{sidecar}");

    // An altitude offset (#558) is the source's too, and added to every
    // recorded altitude.
    let offset = set(json!({
        "sampling_mhz": 200, "date": "2014-04-05", "altitude_offset_m": 100
    }))
    .await;
    assert_eq!(offset.status, StatusCode::OK, "{}", offset.text);
    assert_eq!(offset.body["source"]["altitude_offset_m"], 100.);
    let altitude = |answer: &Value| {
        answer["recordings"][0]["location"]["centroid"]["altitude"]
            .as_f64()
            .unwrap()
    };
    assert!(
        (altitude(&offset.body) - altitude(&saved.body) - 100.).abs() < 1e-6,
        "{} {}",
        offset.body["recordings"][0]["location"],
        saved.body["recordings"][0]["location"]
    );
    assert_eq!(
        offset.body["recordings"][0]["location"]["correction"]["kind"],
        "altitude_offset"
    );

    // The same as one `overrides` object, which the answer has too, and a
    // key given both ways is refused.
    let object = set(json!({"overrides": {
        "sampling_mhz": 200, "date": "2014-04-05", "altitude_offset_m": 100
    }}))
    .await;
    assert_eq!(object.status, StatusCode::OK, "{}", object.text);
    assert_eq!(
        object.body["source"]["overrides"]["altitude_offset_m"],
        100.
    );
    assert_eq!(object.body["source"]["overrides"]["antenna_mhz"], 25.);
    assert_eq!(object.body["source"]["altitude_offset_m"], 100.);
    assert_eq!(altitude(&object.body), altitude(&offset.body));
    let twice = set(json!({"sampling_mhz": 200, "overrides": {"sampling_mhz": 200}})).await;
    assert_eq!(
        twice.body["error"]["code"], "override_given_twice",
        "{}",
        twice.text
    );
    let zero = set(json!({"overrides": {"sampling_mhz": 0, "date": "2014-04-05"}})).await;
    assert_eq!(
        zero.body["error"]["code"], "invalid_sampling_mhz",
        "{}",
        zero.text
    );

    // A date is refused for recordings that give their own.
    let recording = upload_recording(&app, "dronbreen-20250327-DAT_0066_A1", &erik).await;
    let ramac = put(
        &app,
        "/api/v1/sources/ramac",
        &json!({"recordings": [recording], "date": "2025-03-27"}),
        Some(&erik),
    )
    .await;
    assert_eq!(
        ramac.body["error"]["code"], "invalid_date",
        "{}",
        ramac.text
    );
}

/// #527: a sidecar uploaded with a recording is kept as its values, read
/// with the recording, kept when the source is saved again without it, and
/// written back beside the recording in the raw data's zip.
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_recordings_sidecar_is_kept_as_its_values() {
    let hash = password_hash();
    let (_dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;
    let stem = "dronbreen-20250327-DAT_0066_A1";
    let recording = upload_recording(&app, stem, &erik).await;
    let upload_sidecar = |text: &'static str| {
        let app = app.clone();
        let erik = erik.clone();
        async move {
            let name = format!("{stem}.ridal.toml");
            let stored = post_bytes(
                &app,
                &format!("/api/v1/raw?filename={name}"),
                text.as_bytes().to_vec(),
                Some(&erik),
            )
            .await;
            assert_eq!(stored.status, StatusCode::CREATED, "{}", stored.text);
            json!({"name": name, "blake3": stored.body["blake3"]})
        }
    };
    let set = |files: Value| {
        let app = app.clone();
        let erik = erik.clone();
        async move {
            put(
                &app,
                "/api/v1/sources/ours",
                &json!({"recordings": [files]}),
                Some(&erik),
            )
            .await
        }
    };
    let with = |extra: Value| {
        let mut files = recording.as_array().unwrap().clone();
        files.push(extra);
        Value::Array(files)
    };

    let sidecar = upload_sidecar("[overrides]\nantenna_separation_m = 4.5\n").await;
    let saved = set(with(sidecar)).await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    let bundle = &saved.body["source"]["bundles"][0];
    assert_eq!(bundle["overrides"]["antenna_separation_m"], 4.5);
    assert_eq!(bundle["files"].as_array().unwrap().len(), 3, "{bundle}");
    let read = &saved.body["recordings"][0];
    assert_eq!(read["metadata"]["antenna_separation_m"], 4.5);
    assert_eq!(read["sidecar"]["header"]["antenna_separation_m"], 6.2);

    // Saved again with the recording's own files, as the GUI does when
    // the antenna settings change: the values stay.
    let again = set(recording.clone()).await;
    assert_eq!(again.status, StatusCode::OK, "{}", again.text);
    assert_eq!(
        again.body["source"]["bundles"][0]["overrides"]["antenna_separation_m"],
        4.5
    );

    // The zip holds the recording as it is read.
    let (status, _, bytes) = download_bytes(&app, "/api/v1/sources/ours/raw.zip", &erik).await;
    assert_eq!(status, StatusCode::OK);
    let files = unzip(&bytes);
    let written = String::from_utf8(files[&format!("ours/{stem}.ridal.toml")].clone()).unwrap();
    assert!(written.contains("antenna_separation_m = 4.5"), "{written}");
    assert_eq!(files.len(), 4, "{:?}", files.keys());

    // A mistake in a sidecar is refused before anything is saved, and an
    // empty one removes the values.
    let refused = set(with(upload_sidecar("[overrides]\nseparation = 4\n").await)).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.text);
    assert!(
        refused.text.contains("not a valid sidecar"),
        "{}",
        refused.text
    );
    let cleared = set(with(upload_sidecar("").await)).await;
    assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.text);
    assert_eq!(
        cleared.body["source"]["bundles"][0]["overrides"],
        Value::Null
    );
    assert_eq!(
        cleared.body["recordings"][0]["metadata"]["antenna_separation_m"],
        6.2
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_sources_raw_data_and_a_dem_download_under_their_own_names() {
    // #460.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![
        activated("erik", Role::Operator, DownloadScope::All, &hash),
        activated("dora", Role::Viewer, DownloadScope::Derived, &hash),
    ]);
    let erik = sign_in(&app, "erik").await;
    let dora = sign_in(&app, "dora").await;
    let stem = "dronbreen-20250327-DAT_0066_A1";
    let recording = upload_recording(&app, stem, &erik).await;
    let set = put(
        &app,
        "/api/v1/sources/line-new",
        &json!({"recordings": [recording]}),
        Some(&erik),
    )
    .await;
    assert_eq!(set.status, StatusCode::OK, "{}", set.text);

    // The files as they were uploaded, under the radargram's name.
    let (status, disposition, bytes) =
        download_bytes(&app, "/api/v1/sources/line-new/raw.zip", &erik).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(disposition, "attachment; filename=\"line-new-raw.zip\"");
    let files = unzip(&bytes);
    let expected: std::collections::BTreeMap<String, Vec<u8>> = ["rad", "rd3", "cor"]
        .iter()
        .map(|ext| {
            (
                format!("line-new/{stem}.{ext}"),
                std::fs::read(format!("assets/mala/{stem}.{ext}")).unwrap(),
            )
        })
        .collect();
    assert_eq!(files, expected);
    // Dated when they were stored, not at the format's zero, 1980.
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
    let dated = archive.by_index(0).unwrap().last_modified().unwrap();
    assert!(dated.year() > 1980, "{dated:?}");

    // The viewer offers it to whoever may take it, for a radargram the
    // project has raw data for.
    assert!(!get(&app, "/view/ours", Some(&erik))
        .await
        .text
        .contains("dl-raw-data"));
    let ours = put(
        &app,
        "/api/v1/sources/ours",
        &json!({"recordings": [recording]}),
        Some(&erik),
    )
    .await;
    assert_eq!(ours.status, StatusCode::OK, "{}", ours.text);
    let page = get(&app, "/view/ours", Some(&erik)).await;
    assert!(page.text.contains("id=\"dl-raw-data\""), "{}", page.text);
    let page = get(&app, "/view/ours", Some(&dora)).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(!page.text.contains("dl-raw-data"), "{}", page.text);

    // Merged recordings may share names, so each has its own directory,
    // numbered in merge order.
    let merged = put(
        &app,
        "/api/v1/sources/line-merged",
        &json!({"recordings": [recording, recording]}),
        Some(&erik),
    )
    .await;
    assert_eq!(merged.status, StatusCode::OK, "{}", merged.text);
    let (_, _, bytes) = download_bytes(&app, "/api/v1/sources/line-merged/raw.zip", &erik).await;
    let names: Vec<String> = unzip(&bytes).into_keys().collect();
    assert_eq!(
        names,
        [
            format!("line-merged/1/{stem}.cor"),
            format!("line-merged/1/{stem}.rad"),
            format!("line-merged/1/{stem}.rd3"),
            format!("line-merged/2/{stem}.cor"),
            format!("line-merged/2/{stem}.rad"),
            format!("line-merged/2/{stem}.rd3"),
        ]
    );

    // A DEM under its own name rather than its hash.
    let dem_path = dronbreen_dem(dir.path(), 10);
    let dem_file = upload_file(&app, dem_path.to_str().unwrap(), &erik).await;
    let added = put(
        &app,
        "/api/v1/dems/dronbreen",
        &json!({"name": "Drønbreen", "file": dem_file}),
        Some(&erik),
    )
    .await;
    assert!(added.status.is_success(), "{}", added.text);
    let (status, disposition, bytes) =
        download_bytes(&app, "/api/v1/dems/dronbreen/file", &erik).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(disposition, "attachment; filename=\"dronbreen-10.tif\"");
    assert_eq!(bytes, std::fs::read(&dem_path).unwrap());

    // Both are raw data: the `all` download scope, as for the radargram.
    for uri in [
        "/api/v1/sources/line-new/raw.zip",
        "/api/v1/dems/dronbreen/file",
    ] {
        let refused = get(&app, uri, Some(&dora)).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{uri}");
        assert_eq!(refused.body["error"]["code"], "download_not_permitted");
    }
    assert_eq!(
        get(&app, "/api/v1/sources/line-none/raw.zip", Some(&erik))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&app, "/api/v1/dems/nothing/file", Some(&erik))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn raw_data_is_uploaded_once_and_a_source_names_it() {
    // #382 phase 4.
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![
        activated("erik", Role::Operator, DownloadScope::All, &hash),
        activated("vera", Role::Viewer, DownloadScope::None, &hash),
    ]);
    let erik = sign_in(&app, "erik").await;
    let vera = sign_in(&app, "vera").await;
    let stem = "dronbreen-20250327-DAT_0066_A1";
    let recording = upload_recording(&app, stem, &erik).await;

    // Uploading the same file again stores nothing new.
    let again = post_bytes(
        &app,
        &format!("/api/v1/raw?filename={stem}.cor"),
        std::fs::read(format!("assets/mala/{stem}.cor")).unwrap(),
        Some(&erik),
    )
    .await;
    assert_eq!(again.body["blake3"], recording[2]["blake3"]);

    // A source for an id that has no processed file yet.
    let set = put(
        &app,
        "/api/v1/sources/line-new",
        &json!({"recordings": [recording]}),
        Some(&erik),
    )
    .await;
    assert_eq!(set.status, StatusCode::OK, "{}", set.text);
    let bundle = &set.body["source"]["bundles"][0];
    assert_eq!(bundle["format"], "ramac");
    assert_eq!(bundle["files"][1]["role"], "data");
    assert_eq!(set.body["recordings"][0]["format"]["name"], "ramac");
    assert!(
        set.body["recordings"][0]["metadata"]["last_trace"]
            .as_u64()
            .unwrap()
            > 0
    );
    let etag = set.etag.clone().unwrap();

    // Anyone in the project may see it; only an operator may set it, and
    // only someone who may download the radargram may download its raw data.
    let seen = get(&app, "/api/v1/sources/line-new", Some(&vera)).await;
    assert_eq!(seen.status, StatusCode::OK, "{}", seen.text);
    assert_eq!(seen.body["source"], set.body["source"]);
    assert_eq!(seen.etag.as_deref(), Some(etag.as_str()));
    let refused = put(
        &app,
        "/api/v1/sources/line-new",
        &json!({"recordings": [recording]}),
        Some(&vera),
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    let file = format!("/api/v1/raw/{}", recording[1]["blake3"].as_str().unwrap());
    assert_eq!(
        get(&app, &file, Some(&vera)).await.status,
        StatusCode::FORBIDDEN
    );
    // Byte for byte, which the text-decoding helpers cannot show.
    let downloaded = app
        .clone()
        .oneshot(
            request("GET", &file, Some(&erik))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(downloaded.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(downloaded.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        bytes.as_ref(),
        std::fs::read(format!("assets/mala/{stem}.rd3")).unwrap()
    );

    // A CRS is an EPSG code, which is all that reaches the PROJ tools.
    let crs = put(
        &app,
        "/api/v1/sources/line-new",
        &json!({"recordings": [recording], "crs": "epsg:32633"}),
        Some(&erik),
    )
    .await;
    assert_eq!(crs.status, StatusCode::OK, "{}", crs.text);
    assert_eq!(crs.body["source"]["crs"], "EPSG:32633");
    for refused in ["--version", "WGS84 UTM Zone 33N", "EPSG:", "EPSG:-1"] {
        let response = put(
            &app,
            "/api/v1/sources/line-new",
            &json!({"recordings": [recording], "crs": refused}),
            Some(&erik),
        )
        .await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{refused}");
        assert_eq!(response.body["error"]["code"], "invalid_crs", "{refused}");
    }
    // A file that was never uploaded is named, and nothing is written.
    let missing = put(
        &app,
        "/api/v1/sources/line-other",
        &json!({"recordings": [[{"name": "DAT_0001_A1.rad", "blake3": "a".repeat(64)}]]}),
        Some(&erik),
    )
    .await;
    assert_eq!(missing.status, StatusCode::BAD_REQUEST, "{}", missing.text);
    assert!(
        missing.text.contains("has not been uploaded"),
        "{}",
        missing.text
    );
    assert_eq!(
        get(&app, "/api/v1/sources/line-other", Some(&erik))
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    // Forgotten: the source goes, and its files once a sweep is due.
    assert_eq!(
        delete(&app, "/api/v1/sources/line-new", Some(&erik))
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        get(&app, "/api/v1/sources/line-new", Some(&erik))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    let data_dir = project_root(dir.path()).join(crate::project::DEFAULT_DATA_DIR);
    let swept = crate::project::raw::sweep(
        &crate::project::store::DocumentStore::new(data_dir.clone()),
        &data_dir,
        &Default::default(),
        std::time::Duration::ZERO,
    )
    .unwrap();
    assert_eq!(swept.files, 3);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn removing_a_radargram_removes_its_raw_data_too() {
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;
    let recording = upload_recording(&app, "dronbreen-20250327-DAT_0066_A1", &erik).await;
    for id in ["ours", "theirs"] {
        let set = put(
            &app,
            &format!("/api/v1/sources/{id}"),
            &json!({"recordings": [recording]}),
            Some(&erik),
        )
        .await;
        assert_eq!(set.status, StatusCode::OK, "{}", set.text);
    }

    // `ours` is in the project and is deleted; `theirs` is outside it, so
    // it is only ignored and could be restored, and keeps its raw data.
    for id in ["ours", "theirs"] {
        let removed = delete(&app, &format!("/api/v1/datasets/{id}"), Some(&erik)).await;
        assert!(removed.status.is_success(), "{id}: {}", removed.text);
    }
    assert_eq!(
        get(&app, "/api/v1/sources/ours", Some(&erik)).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&app, "/api/v1/sources/theirs", Some(&erik))
            .await
            .status,
        StatusCode::OK
    );
    let data_dir = project_root(dir.path()).join(crate::project::DEFAULT_DATA_DIR);
    assert!(recording
        .as_array()
        .unwrap()
        .iter()
        .all(|f| crate::project::raw::contains(&data_dir, f["blake3"].as_str().unwrap())));
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_processing_profile_is_versioned_and_shared_by_its_radargrams() {
    // #382 phase 6.
    let hash = password_hash();
    let (_dir, _archive, app) = lifecycle_app(vec![
        activated("erik", Role::Operator, DownloadScope::All, &hash),
        activated("vera", Role::Viewer, DownloadScope::None, &hash),
    ]);
    let erik = sign_in(&app, "erik").await;
    let vera = sign_in(&app, "vera").await;
    let profile = |steps: &[&str]| json!({"name": "Svalbard 100 MHz", "steps": steps, "medium_velocity": 0.168});

    let created = put(
        &app,
        "/api/v1/processing/profiles/svalbard-100mhz",
        &profile(&["dewow", "gain(0.002)"]),
        Some(&erik),
    )
    .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.text);
    assert_eq!(created.body["current_version"], 1);
    assert!(created.body["versions"][0]["steps"][0]
        .as_str()
        .unwrap()
        .starts_with("dewow("));
    assert_eq!(created.body["versions"][0]["by"], "erik");

    // A viewer reads, and may not change.
    let seen = get(
        &app,
        "/api/v1/processing/profiles/svalbard-100mhz",
        Some(&vera),
    )
    .await;
    assert_eq!(seen.status, StatusCode::OK, "{}", seen.text);
    let refused = put(
        &app,
        "/api/v1/processing/profiles/svalbard-100mhz",
        &profile(&["dewow"]),
        Some(&vera),
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);

    // `correct_topography` anywhere but last is refused (#513).
    let misordered = put(
        &app,
        "/api/v1/processing/profiles/svalbard-100mhz",
        &profile(&["correct_topography", "dewow"]),
        Some(&erik),
    )
    .await;
    assert_eq!(misordered.status, StatusCode::BAD_REQUEST);
    assert!(
        misordered.text.contains("must be the last step"),
        "{}",
        misordered.text
    );

    // Changing the steps is version 2; against a stale ETag it is refused.
    let changed = send(
        &app,
        request(
            "PUT",
            "/api/v1/processing/profiles/svalbard-100mhz",
            Some(&erik),
        )
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::IF_MATCH, created.etag.clone().unwrap())
        .body(Body::from(profile(&["dewow", "gain(0.003)"]).to_string()))
        .unwrap(),
    )
    .await;
    assert_eq!(changed.body["current_version"], 2, "{}", changed.text);
    let stale = send(
        &app,
        request(
            "PUT",
            "/api/v1/processing/profiles/svalbard-100mhz",
            Some(&erik),
        )
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::IF_MATCH, created.etag.clone().unwrap())
        .body(Body::from(profile(&["dewow"]).to_string()))
        .unwrap(),
    )
    .await;
    assert_eq!(
        stale.status,
        StatusCode::PRECONDITION_FAILED,
        "{}",
        stale.text
    );

    // Bad steps name what is wrong.
    let bad = put(
        &app,
        "/api/v1/processing/profiles/other",
        &profile(&["dewoww"]),
        Some(&erik),
    )
    .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    assert_eq!(bad.body["error"]["code"], "invalid_steps");

    // Only a radargram with raw data can be in a profile: without it there
    // is nothing to process.
    let no_raw = put(
        &app,
        "/api/v1/processing/assignments/ours",
        &json!({"profile": "svalbard-100mhz"}),
        Some(&erik),
    )
    .await;
    assert_eq!(no_raw.status, StatusCode::CONFLICT, "{}", no_raw.text);
    assert_eq!(no_raw.body["error"]["code"], "no_source");
    let recording = upload_recording(&app, "dronbreen-20250327-DAT_0066_A1", &erik).await;
    for id in ["ours", "theirs"] {
        let set = put(
            &app,
            &format!("/api/v1/sources/{id}"),
            &json!({"recordings": [recording]}),
            Some(&erik),
        )
        .await;
        assert_eq!(set.status, StatusCode::OK, "{}", set.text);
    }
    let sourced = get(&app, "/api/v1/sources", Some(&vera)).await;
    assert_eq!(sourced.body["radargram_ids"], json!(["ours", "theirs"]));

    // Two radargrams use it, one cropping first; a pre-step that processes
    // is refused.
    for (id, pre) in [("ours", json!(["subset(0 2000)"])), ("theirs", json!([]))] {
        let assigned = put(
            &app,
            &format!("/api/v1/processing/assignments/{id}"),
            &json!({"profile": "svalbard-100mhz", "pre_steps": pre}),
            Some(&erik),
        )
        .await;
        assert_eq!(assigned.status, StatusCode::OK, "{}", assigned.text);
    }
    let custom = put(
        &app,
        "/api/v1/processing/assignments/ours",
        &json!({"profile": "svalbard-100mhz", "pre_steps": ["dewow"]}),
        Some(&erik),
    )
    .await;
    assert_eq!(custom.status, StatusCode::BAD_REQUEST);
    assert!(
        custom.text.contains("only choose traces and samples"),
        "{}",
        custom.text
    );
    let unknown = put(
        &app,
        "/api/v1/processing/assignments/ours",
        &json!({"profile": "nope"}),
        Some(&erik),
    )
    .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);

    let listed = get(&app, "/api/v1/processing/profiles", Some(&vera)).await;
    assert_eq!(
        listed.body["profiles"][0]["members"],
        json!(["ours", "theirs"])
    );
    let assignments = get(&app, "/api/v1/processing/assignments", Some(&vera)).await;
    assert!(assignments.body["radargrams"]["ours"]["pre_steps"][0]
        .as_str()
        .unwrap()
        .starts_with("subset("));

    // In use, it cannot be deleted; unused, it can.
    let in_use = delete(
        &app,
        "/api/v1/processing/profiles/svalbard-100mhz",
        Some(&erik),
    )
    .await;
    assert_eq!(in_use.status, StatusCode::CONFLICT, "{}", in_use.text);
    for id in ["ours", "theirs"] {
        let removed = delete(
            &app,
            &format!("/api/v1/processing/assignments/{id}"),
            Some(&erik),
        )
        .await;
        assert_eq!(removed.status, StatusCode::NO_CONTENT);
    }
    let deleted = delete(
        &app,
        "/api/v1/processing/profiles/svalbard-100mhz",
        Some(&erik),
    )
    .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.text);
    assert_eq!(
        get(
            &app,
            "/api/v1/processing/profiles/svalbard-100mhz",
            Some(&erik)
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
}

/// A server whose processing jobs are `script`, standing in for `ridal
/// process-job`: the test binary cannot be one. Each job installs the file
/// prepared for its radargram id in `prepared/`, as a real job would write
/// it, and says so.
#[cfg(unix)]
fn drafting_app(
    users: Vec<User>,
    prepared: &StdPath,
) -> (tempfile::TempDir, tempfile::TempDir, Router) {
    drafting_app_processing(users, prepared, Default::default())
}

/// [`drafting_app`], with the rest of `processing` as given.
#[cfg(unix)]
fn drafting_app_processing(
    users: Vec<User>,
    prepared: &StdPath,
    processing: crate::server::processing::ProcessingConfig,
) -> (tempfile::TempDir, tempfile::TempDir, Router) {
    use std::os::unix::fs::PermissionsExt;
    let (dir, archive, _) = lifecycle_app(users);
    let script = dir.path().join("job.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n\
             out=$(sed -n 's/.*\"output\":\"\\([^\"]*\\)\".*/\\1/p' \"$2\")\n\
             id=$(sed -n 's/.*\"radargram_id\":\"\\([^\"]*\\)\".*/\\1/p' \"$2\")\n\
             cp {0}/\"$id\".nc \"$out\"\n\
             cp \"$2\" {0}/\"$id\".spec.json\n\
             echo '{{\"event\":\"step\",\"index\":0,\"of\":1,\"step\":\"subset\"}}'\n\
             echo \"{{\\\"event\\\":\\\"done\\\",\\\"output\\\":\\\"$out\\\",\\\"revision_id\\\":\\\"r\\\"}}\"\n",
            prepared.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let app = site_router_processing(
        dir.path(),
        AccessOptions::default(),
        crate::server::processing::ProcessingConfig {
            program: script,
            work_dir: dir.path().join("jobs"),
            ..processing
        },
    );
    (dir, archive, app)
}

/// What a draft of `id` from the fixture recording processes to.
#[cfg(unix)]
fn prepare_draft(prepared: &StdPath, id: &str) {
    let spec = crate::job::JobSpec {
        inputs: vec!["assets/mala/dronbreen-20250327-DAT_0066_A1.rad".into()],
        parts: None,
        output: prepared.join(format!("{id}.nc")),
        steps: vec!["subset(0 100 0 200)".to_string()],
        medium_velocity: 0.168,
        crs: None,
        dem: None,
        cor: None,
        antenna_mhz_override: None,
        antenna_separation_override: None,
        radargram_id: id.to_string(),
        display_name: None,
        group_name: None,
        group_id: None,
    };
    crate::job::run(&spec, &mut |_| {}).unwrap();
}

#[cfg(unix)]
async fn draft_finished(app: &Router, job: &Value, session: &str) -> Value {
    for _ in 0..200 {
        let status = get(app, &format!("/api/v1/drafts/{job}"), Some(session)).await;
        if status.body["state"] != "queued" && status.body["state"] != "running" {
            return status.body;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("draft {job} did not finish");
}

#[cfg(unix)]
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn drafts_past_the_disk_cap_are_forgotten_least_recently_used_first() {
    let prepared = tempfile::tempdir().unwrap();
    for id in ["line-a", "line-b"] {
        prepare_draft(prepared.path(), id);
    }
    let hash = password_hash();
    let (dir, _archive, app) = drafting_app_processing(
        vec![activated("erik", Role::Operator, DownloadScope::All, &hash)],
        prepared.path(),
        crate::server::processing::ProcessingConfig {
            // Less than any one draft: only the most recently used stays.
            draft_cache_bytes: 1,
            ..Default::default()
        },
    );
    let erik = sign_in(&app, "erik").await;
    let recording = upload_recording(&app, "dronbreen-20250327-DAT_0066_A1", &erik).await;
    let steps = json!({"steps": ["subset(0 100 0 200)"]});
    let mut jobs = Vec::new();
    for id in ["line-a", "line-b"] {
        let set = put(
            &app,
            &format!("/api/v1/sources/{id}"),
            &json!({"recordings": [recording]}),
            Some(&erik),
        )
        .await;
        assert_eq!(set.status, StatusCode::OK, "{}", set.text);
        let made = post(
            &app,
            &format!("/api/v1/sources/{id}/drafts"),
            &steps,
            Some(&erik),
        )
        .await;
        assert_eq!(made.status, StatusCode::ACCEPTED, "{}", made.text);
        let job = made.body["job"].clone();
        assert_eq!(draft_finished(&app, &job, &erik).await["state"], "done");
        jobs.push(job);
    }
    let drafts_on_disk = || {
        walkdir::WalkDir::new(dir.path())
            .into_iter()
            .filter_map(Result::ok)
            .filter(|e| {
                e.path().extension().is_some_and(|x| x == "nc")
                    && e.path()
                        .parent()
                        .is_some_and(|p| p.ends_with("cache/drafts"))
            })
            .count()
    };
    assert_eq!(drafts_on_disk(), 2);

    // Looking at the first makes it the one kept when the list tidies.
    let first = get(&app, &format!("/api/v1/drafts/{}", jobs[0]), Some(&erik)).await;
    assert_eq!(first.status, StatusCode::OK);
    let listed = get(&app, "/api/v1/drafts", Some(&erik)).await;
    assert_eq!(listed.body["drafts"].as_array().unwrap().len(), 1);
    assert_eq!(listed.body["drafts"][0]["job"], jobs[0]);
    let second = get(&app, &format!("/api/v1/drafts/{}", jobs[1]), Some(&erik)).await;
    assert_eq!(second.status, StatusCode::NOT_FOUND);
    assert_eq!(drafts_on_disk(), 1);
}

#[cfg(unix)]
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_draft_is_processed_looked_at_and_committed() {
    // #382 phase 5, end to end through the API: raw data, a draft, a look
    // at it, and a commit -- as a new radargram, and as a replacement that
    // answers the consequence report first.
    let prepared = tempfile::tempdir().unwrap();
    for id in ["line-new", "ours"] {
        prepare_draft(prepared.path(), id);
    }
    let hash = password_hash();
    let (_dir, _archive, app) = drafting_app(
        vec![
            activated("erik", Role::Operator, DownloadScope::All, &hash),
            activated("olga", Role::Operator, DownloadScope::All, &hash),
            activated("pia", Role::Picker, DownloadScope::All, &hash),
        ],
        prepared.path(),
    );
    let erik = sign_in(&app, "erik").await;
    let olga = sign_in(&app, "olga").await;
    let pia = sign_in(&app, "pia").await;
    let recording = upload_recording(&app, "dronbreen-20250327-DAT_0066_A1", &erik).await;
    for id in ["line-new", "ours"] {
        // What to call the new one comes with its raw data (#382 phase 7);
        // the served one keeps the catalog's names whatever its source says.
        let set = put(
            &app,
            &format!("/api/v1/sources/{id}"),
            &json!({"recordings": [recording], "names": {
                "display_name": "Line, new", "group_name": "Drønbreen", "group_id": null
            }}),
            Some(&erik),
        )
        .await;
        assert_eq!(set.status, StatusCode::OK, "{}", set.text);
        assert_eq!(set.body["source"]["names"]["group_id"], "dronbreen");
    }
    let steps = json!({"steps": ["subset(0 100 0 200)"]});

    // Only an operator drafts, and only from raw data the project has.
    let refused = post(&app, "/api/v1/sources/line-new/drafts", &steps, Some(&pia)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    let none = post(&app, "/api/v1/sources/nowhere/drafts", &steps, Some(&erik)).await;
    assert_eq!(none.status, StatusCode::NOT_FOUND);
    let bad = post(
        &app,
        "/api/v1/sources/line-new/drafts",
        &json!({"steps": ["dewoww"]}),
        Some(&erik),
    )
    .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);

    let made = post(&app, "/api/v1/sources/line-new/drafts", &steps, Some(&erik)).await;
    assert_eq!(made.status, StatusCode::ACCEPTED, "{}", made.text);
    assert_eq!(
        made.body["base_revision"],
        Value::Null,
        "nothing is served yet"
    );
    let job = made.body["job"].clone();
    // Asked for again, it is the same draft.
    let again = post(&app, "/api/v1/sources/line-new/drafts", &steps, Some(&erik)).await;
    assert_eq!(again.body["job"], job);

    let done = draft_finished(&app, &job, &erik).await;
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(done["step"]["of"], 1);

    // Private to whoever made it.
    let hidden = get(&app, &format!("/api/v1/drafts/{job}"), Some(&olga)).await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);
    let listed = get(&app, "/api/v1/drafts", Some(&olga)).await;
    assert_eq!(listed.body["drafts"], json!([]));
    let listed = get(&app, "/api/v1/drafts", Some(&erik)).await;
    assert_eq!(listed.body["drafts"][0]["job"], job);

    let overview = app
        .clone()
        .oneshot(
            request(
                "GET",
                &format!("/api/v1/drafts/{job}/views/standard/overview"),
                Some(&erik),
            )
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(overview.status(), StatusCode::OK);
    assert!(overview.headers()[header::CONTENT_TYPE]
        .to_str()
        .unwrap()
        .starts_with("image/"));
    let downloaded = get(&app, &format!("/api/v1/drafts/{job}/download"), Some(&erik)).await;
    assert_eq!(downloaded.status, StatusCode::OK);

    // A new id: committing installs it.
    let committed = post(
        &app,
        &format!("/api/v1/drafts/{job}/commit"),
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(committed.status, StatusCode::CREATED, "{}", committed.text);
    assert_eq!(
        get(&app, "/api/v1/datasets/line-new", Some(&erik))
            .await
            .status,
        StatusCode::OK
    );
    // The job was asked to write the source's names (the stand-in job
    // here copies a file processed beforehand, so it keeps the spec).
    let spec: Value = serde_json::from_str(
        &std::fs::read_to_string(prepared.path().join("line-new.spec.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(spec["display_name"], "Line, new");
    assert_eq!(spec["group_name"], "Drønbreen");
    assert_eq!(spec["group_id"], "dronbreen");

    // A served id: two drafts against the same revision. The first commit
    // is staged with its report, and committed as a replacement is.
    let first = post(&app, "/api/v1/sources/ours/drafts", &steps, Some(&erik)).await;
    assert!(first.body["base_revision"].is_string(), "{}", first.text);
    let second = post(
        &app,
        "/api/v1/sources/ours/drafts",
        &json!({"steps": ["subset(0 100 0 200)"], "medium_velocity": 0.17}),
        Some(&erik),
    )
    .await;
    assert_ne!(second.body["job"], first.body["job"]);
    draft_finished(&app, &first.body["job"], &erik).await;
    draft_finished(&app, &second.body["job"], &erik).await;

    let staged = post(
        &app,
        &format!("/api/v1/drafts/{}/commit", first.body["job"]),
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(staged.status, StatusCode::OK, "{}", staged.text);
    assert!(
        staged.body["report"]["headline"].is_string(),
        "{}",
        staged.text
    );
    let token = staged.body["token"].as_str().unwrap().to_string();
    let replaced = post(
        &app,
        &format!("/api/v1/datasets/ours/replace/{token}"),
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(replaced.status, StatusCode::OK, "{}", replaced.text);

    // The second was made against the revision just replaced: refused,
    // and it says why.
    let moved = post(
        &app,
        &format!("/api/v1/drafts/{}/commit", second.body["job"]),
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(moved.status, StatusCode::CONFLICT, "{}", moved.text);
    assert_eq!(moved.body["error"]["code"], "radargram_moved");

    // Thrown away, it is gone.
    let deleted = delete(
        &app,
        &format!("/api/v1/drafts/{}", second.body["job"]),
        Some(&erik),
    )
    .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    assert_eq!(
        get(
            &app,
            &format!("/api/v1/drafts/{}", second.body["job"]),
            Some(&erik)
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn the_status_of_a_profile_s_radargrams_says_which_are_stale() {
    let hash = password_hash();
    let (dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;
    let made = put(
        &app,
        "/api/v1/processing/profiles/p",
        &json!({"name": "P", "steps": ["dewow"], "medium_velocity": 0.168}),
        Some(&erik),
    )
    .await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.text);
    // Both get raw data and join the profile; `theirs` then loses its raw
    // data again, by a hand that left the assignment (#409: the route
    // takes it out of its profile too).
    let recording = upload_recording(&app, "dronbreen-20250327-DAT_0066_A1", &erik).await;
    for id in ["ours", "theirs"] {
        let set = put(
            &app,
            &format!("/api/v1/sources/{id}"),
            &json!({"recordings": [recording]}),
            Some(&erik),
        )
        .await;
        assert_eq!(set.status, StatusCode::OK, "{}", set.text);
        let assigned = put(
            &app,
            &format!("/api/v1/processing/assignments/{id}"),
            &json!({"profile": "p"}),
            Some(&erik),
        )
        .await;
        assert_eq!(assigned.status, StatusCode::OK, "{}", assigned.text);
    }
    remove_source_leaving_assignment(dir.path(), "theirs");

    let status = get(&app, "/api/v1/processing/status", Some(&erik)).await;
    assert_eq!(status.status, StatusCode::OK, "{}", status.text);
    let by_id: std::collections::HashMap<String, Value> = status.body["radargrams"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["radargram_id"].as_str().unwrap().to_string(), r.clone()))
        .collect();
    assert_eq!(by_id["theirs"]["state"], "no_raw_data");
    // Served from a file made before recipes: it cannot be compared, so it
    // is stale, and says why.
    assert_eq!(by_id["ours"]["state"], "stale");
    assert!(by_id["ours"]["reasons"][0]
        .as_str()
        .unwrap()
        .contains("before Ridal recorded"));

    // One radargram only, as the process dialog asks.
    let one = get(
        &app,
        "/api/v1/processing/status?radargram_id=ours",
        Some(&erik),
    )
    .await;
    assert_eq!(
        one.body["radargrams"].as_array().unwrap().len(),
        1,
        "{}",
        one.text
    );
    assert_eq!(one.body["radargrams"][0]["radargram_id"], "ours");
}

/// A project with profile `p` (`subset(0 100 0 200)`, the steps
/// [`prepare_draft`] runs), `members` assigned to it with the fixture
/// recording as their raw data, and `theirs` assigned and then left with none.
#[cfg(unix)]
async fn batch_app(
    members: &[&str],
) -> (
    tempfile::TempDir,
    tempfile::TempDir,
    tempfile::TempDir,
    Router,
    String,
) {
    batch_app_processing(members, Default::default()).await
}

/// [`batch_app`], with the rest of `processing` as given.
#[cfg(unix)]
async fn batch_app_processing(
    members: &[&str],
    processing: crate::server::processing::ProcessingConfig,
) -> (
    tempfile::TempDir,
    tempfile::TempDir,
    tempfile::TempDir,
    Router,
    String,
) {
    let prepared = tempfile::tempdir().unwrap();
    for id in members {
        prepare_draft(prepared.path(), id);
    }
    let hash = password_hash();
    let (dir, archive, app) = drafting_app_processing(
        vec![
            activated("erik", Role::Operator, DownloadScope::All, &hash),
            activated("pia", Role::Picker, DownloadScope::All, &hash),
        ],
        prepared.path(),
        processing,
    );
    let erik = sign_in(&app, "erik").await;
    let made = put(
        &app,
        "/api/v1/processing/profiles/p",
        &json!({"name": "P", "steps": ["subset(0 100 0 200)"], "medium_velocity": 0.168}),
        Some(&erik),
    )
    .await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.text);
    let recording = upload_recording(&app, "dronbreen-20250327-DAT_0066_A1", &erik).await;
    for id in members.iter().chain(&["theirs"]) {
        let set = put(
            &app,
            &format!("/api/v1/sources/{id}"),
            &json!({"recordings": [recording]}),
            Some(&erik),
        )
        .await;
        assert_eq!(set.status, StatusCode::OK, "{}", set.text);
        let assigned = put(
            &app,
            &format!("/api/v1/processing/assignments/{id}"),
            &json!({"profile": "p"}),
            Some(&erik),
        )
        .await;
        assert_eq!(assigned.status, StatusCode::OK, "{}", assigned.text);
    }
    // Raw data taken away after it joined: still in the profile, with none.
    remove_source_leaving_assignment(dir.path(), "theirs");
    (prepared, dir, archive, app, erik)
}

/// Remove `id`'s source document and nothing else, as a hand editing
/// `ridal_data/` would: `DELETE /api/v1/sources/{id}` also takes it out of
/// its profile, so it cannot leave a radargram in one with no raw data.
fn remove_source_leaving_assignment(site: &StdPath, id: &str) {
    let removed = crate::project::raw::remove_source(
        open_project(site).documents(),
        &crate::identity::RadargramId::new(id).unwrap(),
        &crate::project::store::Expectation::Present,
    )
    .unwrap();
    assert!(removed);
}

/// #409 item 4: the antenna overrides are the source's, so a draft and a
/// batch both process with them, and changing them makes what was
/// processed without them stale.
#[cfg(unix)]
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn antenna_overrides_belong_to_the_source_and_every_job_uses_them() {
    let (prepared, _dir, _archive, app, erik) = batch_app(&["ours"]).await;
    let recording = upload_recording(&app, "dronbreen-20250327-DAT_0066_A1", &erik).await;
    let spec = |id: &str| -> Value {
        serde_json::from_str(
            &std::fs::read_to_string(prepared.path().join(format!("{id}.spec.json"))).unwrap(),
        )
        .unwrap()
    };
    let state_of_ours = || async {
        get(
            &app,
            "/api/v1/processing/status?radargram_id=ours",
            Some(&erik),
        )
        .await
        .body["radargrams"][0]
            .clone()
    };
    let reprocess = || async {
        let started = post(
            &app,
            "/api/v1/processing/profiles/p/reprocess",
            &json!({"radargram_ids": ["ours"]}),
            Some(&erik),
        )
        .await;
        assert_eq!(started.status, StatusCode::ACCEPTED, "{}", started.text);
        let done = batch_finished(&app, &started.body["id"], &erik).await;
        // The stand-in job writes the same file whatever it is asked, so a
        // second run finds it already served; what it was asked is in its
        // spec.
        let outcome = &outcomes(&done)["ours"]["outcome"];
        assert!(
            outcome == "committed" || outcome == "already_current",
            "{done}"
        );
    };

    // Processed as the profile says, with no overrides: current.
    reprocess().await;
    assert_eq!(spec("ours")["antenna_mhz_override"], Value::Null);
    assert_eq!(state_of_ours().await["state"], "current");

    // An override on the source makes that stale, and says why.
    let set = put(
        &app,
        "/api/v1/sources/ours",
        &json!({"recordings": [recording], "antenna_mhz": 50.0, "antenna_separation": 4.0}),
        Some(&erik),
    )
    .await;
    assert_eq!(set.status, StatusCode::OK, "{}", set.text);
    assert_eq!(set.body["source"]["antenna_mhz"], 50.0);
    assert_eq!(set.body["source"]["antenna_separation"], 4.0);
    // What the recordings say is read with them.
    assert_eq!(set.body["recordings"][0]["metadata"]["antenna_mhz"], 50.0);
    let stale = state_of_ours().await;
    assert_eq!(stale["state"], "stale", "{stale}");
    let reasons = stale["reasons"].to_string();
    assert!(
        reasons.contains("the antenna frequency override is now 50 MHz (processed with none)"),
        "{reasons}"
    );
    assert!(
        reasons.contains("the antenna separation override is now 4 m (processed with none)"),
        "{reasons}"
    );

    // A batch and a draft both process with them.
    reprocess().await;
    assert_eq!(spec("ours")["antenna_mhz_override"], 50.0);
    assert_eq!(spec("ours")["antenna_separation_override"], 4.0);
    let made = post(
        &app,
        "/api/v1/sources/theirs/drafts",
        &json!({"steps": ["subset(0 100 0 200)"]}),
        Some(&erik),
    )
    .await;
    assert_eq!(
        made.status,
        StatusCode::NOT_FOUND,
        "no source: {}",
        made.text
    );
    std::fs::remove_file(prepared.path().join("ours.spec.json")).unwrap();
    let made = post(
        &app,
        "/api/v1/sources/ours/drafts",
        &json!({"steps": ["subset(0 100 0 200)"]}),
        Some(&erik),
    )
    .await;
    assert_eq!(made.status, StatusCode::ACCEPTED, "{}", made.text);
    assert_eq!(
        draft_finished(&app, &made.body["job"], &erik).await["state"],
        "done"
    );
    assert_eq!(spec("ours")["antenna_mhz_override"], 50.0);
    assert_eq!(spec("ours")["antenna_separation_override"], 4.0);
}

/// A source's antenna overrides are checked, and a frequency on the source
/// lets the recordings be read where the files cannot give one.
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_source_s_antenna_frequency_reads_a_recording_whose_header_cannot_say() {
    let hash = password_hash();
    let (_dir, _archive, app) = lifecycle_app(vec![activated(
        "erik",
        Role::Operator,
        DownloadScope::All,
        &hash,
    )]);
    let erik = sign_in(&app, "erik").await;
    let stem = "dronbreen-20250327-DAT_0066_A1";
    let mut files = Vec::new();
    for ext in ["rad", "rd3", "cor"] {
        let name = format!("{stem}.{ext}");
        let mut bytes = std::fs::read(format!("assets/mala/{name}")).unwrap();
        if ext == "rad" {
            bytes = String::from_utf8(bytes)
                .unwrap()
                .replace("ANTENNAS:25 MHz RTA=11", "ANTENNAS:RTA unshielded")
                .into_bytes();
        }
        let stored = post_bytes(
            &app,
            &format!("/api/v1/raw?filename={name}"),
            bytes,
            Some(&erik),
        )
        .await;
        assert_eq!(stored.status, StatusCode::CREATED, "{}", stored.text);
        files.push(json!({"name": name, "blake3": stored.body["blake3"]}));
    }
    let recording = Value::Array(files);

    let unread = put(
        &app,
        "/api/v1/sources/line",
        &json!({"recordings": [recording]}),
        Some(&erik),
    )
    .await;
    assert_eq!(unread.status, StatusCode::BAD_REQUEST, "{}", unread.text);
    assert_eq!(unread.body["error"]["code"], "antenna_frequency_unknown");
    assert!(unread.text.contains("antenna_mhz"), "{}", unread.text);

    for (body, code) in [
        (json!({"antenna_mhz": 0.0}), "invalid_antenna_mhz"),
        (json!({"antenna_mhz": -25.0}), "invalid_antenna_mhz"),
        (
            json!({"antenna_separation": 0.0}),
            "invalid_antenna_separation",
        ),
    ] {
        let mut body = body;
        body["recordings"] = json!([recording]);
        let refused = put(&app, "/api/v1/sources/line", &body, Some(&erik)).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.text);
        assert_eq!(refused.body["error"]["code"], code, "{}", refused.text);
    }

    let read = put(
        &app,
        "/api/v1/sources/line",
        &json!({"recordings": [recording], "antenna_mhz": 25.0}),
        Some(&erik),
    )
    .await;
    assert_eq!(read.status, StatusCode::OK, "{}", read.text);
    assert_eq!(read.body["recordings"][0]["metadata"]["antenna_mhz"], 25.0);
    let kept = get(&app, "/api/v1/sources/line", Some(&erik)).await;
    assert_eq!(kept.body["source"]["antenna_mhz"], 25.0);
    assert_eq!(kept.body["source"]["antenna_separation"], Value::Null);
}

/// #409: a radargram whose file or raw data is deleted leaves its profile;
/// one that is only ignored stays, as `hidden`, and no batch takes it.
#[cfg(unix)]
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn deleting_a_radargram_takes_it_out_of_its_profile_and_ignoring_it_does_not() {
    // `ours` is in the project's own store, so removing it deletes the
    // file; `theirs` is served from outside it, so removing it ignores it.
    let (_prepared, _dir, _archive, app, erik) = batch_app(&["ours"]).await;
    let recording = upload_recording(&app, "dronbreen-20250327-DAT_0066_A1", &erik).await;
    for id in ["theirs", "spare"] {
        let set = put(
            &app,
            &format!("/api/v1/sources/{id}"),
            &json!({"recordings": [recording]}),
            Some(&erik),
        )
        .await;
        assert_eq!(set.status, StatusCode::OK, "{}", set.text);
    }
    let assigned = put(
        &app,
        "/api/v1/processing/assignments/spare",
        &json!({"profile": "p"}),
        Some(&erik),
    )
    .await;
    assert_eq!(assigned.status, StatusCode::OK, "{}", assigned.text);
    let assignments = || async {
        get(&app, "/api/v1/processing/assignments", Some(&erik))
            .await
            .body["radargrams"]
            .clone()
    };

    let ignored = delete(&app, "/api/v1/datasets/theirs", Some(&erik)).await;
    assert_eq!(ignored.status, StatusCode::OK, "{}", ignored.text);
    assert_eq!(ignored.body["outcome"], "ignored", "{}", ignored.text);
    assert!(assignments().await.get("theirs").is_some());
    let status = get(
        &app,
        "/api/v1/processing/status?radargram_id=theirs",
        Some(&erik),
    )
    .await;
    assert_eq!(
        status.body["radargrams"][0]["state"], "hidden",
        "{}",
        status.text
    );
    let started = post(
        &app,
        "/api/v1/processing/profiles/p/reprocess",
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(started.status, StatusCode::ACCEPTED, "{}", started.text);
    let items = outcomes(&started.body);
    assert!(items.contains_key("ours"), "{}", started.text);
    assert!(!items.contains_key("theirs"), "{}", started.text);
    batch_finished(&app, &started.body["id"], &erik).await;

    let removed = delete(&app, "/api/v1/datasets/ours", Some(&erik)).await;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.text);
    assert_eq!(removed.body["outcome"], "removed", "{}", removed.text);
    assert!(assignments().await.get("ours").is_none());

    let unsourced = delete(&app, "/api/v1/sources/spare", Some(&erik)).await;
    assert_eq!(
        unsourced.status,
        StatusCode::NO_CONTENT,
        "{}",
        unsourced.text
    );
    assert!(assignments().await.get("spare").is_none());
    assert!(assignments().await.get("theirs").is_some());
}

#[cfg(unix)]
async fn batch_finished(app: &Router, batch: &Value, session: &str) -> Value {
    for _ in 0..400 {
        let got = get(
            app,
            &format!("/api/v1/processing/batches/{}", batch.as_str().unwrap()),
            Some(session),
        )
        .await;
        assert_eq!(got.status, StatusCode::OK, "{}", got.text);
        if !got.body["finished_at"].is_null() {
            return got.body;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("batch {batch} did not finish");
}

#[cfg(unix)]
fn outcomes(batch: &Value) -> std::collections::HashMap<String, Value> {
    batch["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["radargram_id"].as_str().unwrap().to_string(), i.clone()))
        .collect()
}

#[cfg(unix)]
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_batch_reprocesses_and_commits_a_profile_s_stale_radargrams() {
    // #382 phase 6: `ours` is served but stale, `line-new` has raw data and
    // was never processed, and `theirs` has no raw data.
    let (_prepared, dir, _archive, app, erik) = batch_app(&["ours", "line-new"]).await;
    let pia = sign_in(&app, "pia").await;

    let refused = post(
        &app,
        "/api/v1/processing/profiles/p/reprocess",
        &json!({}),
        Some(&pia),
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    let missing = post(
        &app,
        "/api/v1/processing/profiles/nope/reprocess",
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND, "{}", missing.text);

    let started = post(
        &app,
        "/api/v1/processing/profiles/p/reprocess",
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(started.status, StatusCode::ACCEPTED, "{}", started.text);
    assert_eq!(started.body["version"], 1);
    let theirs = &outcomes(&started.body)["theirs"];
    assert_eq!(theirs["outcome"], "skipped");
    assert_eq!(theirs["reason"], "no raw data in the project");

    let done = batch_finished(&app, &started.body["id"], &erik).await;
    let by_id = outcomes(&done);
    for id in ["ours", "line-new"] {
        assert_eq!(by_id[id]["outcome"], "committed", "{done}");
        assert!(
            by_id[id]["revision_id"]
                .as_str()
                .is_some_and(|r| !r.is_empty()),
            "{done}"
        );
    }
    assert_eq!(
        get(&app, "/api/v1/datasets/line-new", Some(&erik))
            .await
            .status,
        StatusCode::OK
    );
    // Its report is announced to whoever started it until they dismiss it.
    let unseen = get(&app, "/api/v1/processing/batches/unseen", Some(&erik)).await;
    assert_eq!(unseen.status, StatusCode::OK, "{}", unseen.text);
    assert_eq!(unseen.body["batches"][0]["id"], started.body["id"]);
    let refused = get(&app, "/api/v1/processing/batches/unseen", Some(&pia)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    let seen_uri = format!(
        "/api/v1/processing/batches/{}/seen",
        started.body["id"].as_str().unwrap()
    );
    let seen = post(&app, &seen_uri, &json!({}), Some(&erik)).await;
    assert_eq!(seen.status, StatusCode::NO_CONTENT, "{}", seen.text);
    let again = post(&app, &seen_uri, &json!({}), Some(&erik)).await;
    assert_eq!(again.status, StatusCode::NO_CONTENT, "{}", again.text);
    let unseen = get(&app, "/api/v1/processing/batches/unseen", Some(&erik)).await;
    assert_eq!(unseen.body["batches"], json!([]));
    let one = get(
        &app,
        &format!(
            "/api/v1/processing/batches/{}",
            started.body["id"].as_str().unwrap()
        ),
        Some(&erik),
    )
    .await;
    assert!(one.body["seen_at"].is_string(), "{}", one.text);
    let missing = post(
        &app,
        "/api/v1/processing/batches/nope/seen",
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);

    let status = get(&app, "/api/v1/processing/status", Some(&erik)).await;
    for radargram in status.body["radargrams"].as_array().unwrap() {
        let expected = if radargram["radargram_id"] == "theirs" {
            "no_raw_data"
        } else {
            "current"
        };
        assert_eq!(radargram["state"], expected, "{radargram}");
    }
    // Nothing left to do.
    let again = post(
        &app,
        "/api/v1/processing/profiles/p/reprocess",
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(again.status, StatusCode::CONFLICT, "{}", again.text);
    assert_eq!(again.body["error"]["code"], "nothing_to_reprocess");

    // The history is on disk. A batch the server never finished reads as
    // interrupted, item by item, once nothing is running it.
    let ledger = project_root(dir.path())
        .join(crate::project::DEFAULT_DATA_DIR)
        .join("processing/batches")
        .join(crate::project::jsonl::FILE);
    let mut lines = std::fs::read_to_string(&ledger).unwrap();
    lines.push_str(
        &json!({"event": "started", "batch": {
            "id": "gone", "profile": "p", "version": 1, "started_by": "erik",
            "started_at": "2026-10-11T00:00:00Z", "finished_at": null,
            "items": [
                {"radargram_id": "ours", "outcome": "processing", "job": 99},
                {"radargram_id": "line-new", "outcome": "committed", "revision_id": "x"}
            ]
        }})
        .to_string(),
    );
    lines.push('\n');
    std::fs::write(&ledger, lines).unwrap();
    let listed = get(&app, "/api/v1/processing/batches", Some(&erik)).await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.text);
    let batches = listed.body["batches"].as_array().unwrap();
    assert_eq!(batches.len(), 2);
    assert_eq!(batches[0]["id"], "gone", "newest first");
    let gone = outcomes(&batches[0]);
    assert_eq!(gone["ours"]["outcome"], "interrupted");
    assert_eq!(gone["line-new"]["outcome"], "committed");
    assert_eq!(batches[1]["id"], started.body["id"]);
    assert_eq!(outcomes(&batches[1])["ours"]["outcome"], "committed");
}

#[cfg(unix)]
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_batch_of_some_of_a_profile_leaves_the_rest_and_two_batches_never_share_one() {
    // No job ever starts, so the first batch's items stay unfinished for as
    // long as the test needs them to.
    let (_prepared, _dir, _archive, app, erik) = batch_app_processing(
        &["line-a", "line-b"],
        crate::server::processing::ProcessingConfig {
            jobs: 0,
            ..Default::default()
        },
    )
    .await;
    let reprocess = |body: Value| {
        let app = app.clone();
        let erik = erik.clone();
        async move {
            post(
                &app,
                "/api/v1/processing/profiles/p/reprocess",
                &body,
                Some(&erik),
            )
            .await
        }
    };
    // One catalog group's radargrams, say.
    let some = reprocess(json!({"radargram_ids": ["line-a"]})).await;
    assert_eq!(some.status, StatusCode::ACCEPTED, "{}", some.text);
    let items: Vec<&str> = some.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["radargram_id"].as_str().unwrap())
        .collect();
    assert_eq!(items, ["line-a"]);

    // The whole profile, while that runs: line-a is the other batch's.
    let all = reprocess(json!({})).await;
    assert_eq!(all.status, StatusCode::ACCEPTED, "{}", all.text);
    let by_id = outcomes(&all.body);
    assert_eq!(by_id["line-a"]["outcome"], "skipped");
    assert_eq!(
        by_id["line-a"]["reason"],
        "already being processed by another batch"
    );
    assert_eq!(by_id["line-b"]["outcome"], "waiting");

    // And nothing is left for a third.
    let none = reprocess(json!({"radargram_ids": ["line-a", "line-b"]})).await;
    assert_eq!(none.status, StatusCode::CONFLICT, "{}", none.text);
    assert_eq!(none.body["error"]["code"], "nothing_to_reprocess");
}

#[cfg(unix)]
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn who_is_processing_what_is_shown_to_everyone_without_the_draft_itself() {
    // No job ever starts, so the draft and the batch item stay unfinished.
    let (_prepared, _dir, _archive, app, erik) = batch_app_processing(
        &["line-a", "line-b"],
        crate::server::processing::ProcessingConfig {
            jobs: 0,
            ..Default::default()
        },
    )
    .await;
    let pia = sign_in(&app, "pia").await;
    let empty = get(&app, "/api/v1/processing/activity", Some(&pia)).await;
    assert_eq!(empty.status, StatusCode::OK, "{}", empty.text);
    assert_eq!(empty.body["activity"], json!([]));

    let draft = post(
        &app,
        "/api/v1/sources/line-a/drafts",
        &json!({"steps": ["subset(0 100 0 200)", "dewow"]}),
        Some(&erik),
    )
    .await;
    assert_eq!(draft.status, StatusCode::ACCEPTED, "{}", draft.text);
    let batch = post(
        &app,
        "/api/v1/processing/profiles/p/reprocess",
        &json!({"radargram_ids": ["line-b"]}),
        Some(&erik),
    )
    .await;
    assert_eq!(batch.status, StatusCode::ACCEPTED, "{}", batch.text);

    // A picker sees who, and which kind; never the draft's steps or number.
    // Whether the batch item is still waiting for its turn depends on how
    // far the batch has got, so that is left out of the comparison.
    let seen = get(&app, "/api/v1/processing/activity", Some(&pia)).await;
    let mut activity = seen.body["activity"].clone();
    for entry in activity.as_array_mut().unwrap() {
        entry.as_object_mut().unwrap().remove("waiting");
    }
    assert_eq!(
        activity,
        json!([
            {"radargram_id": "line-a", "kind": "draft", "by": "erik", "mine": false},
            {"radargram_id": "line-b", "kind": "batch", "by": "erik", "mine": false},
        ]),
        "{}",
        seen.text
    );
    let own = get(
        &app,
        "/api/v1/processing/activity?radargram_id=line-a",
        Some(&erik),
    )
    .await;
    assert_eq!(own.body["activity"].as_array().unwrap().len(), 1);
    assert_eq!(own.body["activity"][0]["mine"], true);

    // Thrown away, a draft is no longer anyone's activity.
    let gone = delete(
        &app,
        &format!("/api/v1/drafts/{}", draft.body["job"]),
        Some(&erik),
    )
    .await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT);
    let left = get(
        &app,
        "/api/v1/processing/activity?radargram_id=line-a",
        Some(&pia),
    )
    .await;
    assert_eq!(left.body["activity"], json!([]));
}

#[cfg(unix)]
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_newer_profile_version_supersedes_a_batch_s_unstarted_items() {
    // Three items, two in flight at a time: the third waits, and a change to
    // the profile before it starts skips it.
    let (_prepared, _dir, _archive, app, erik) = batch_app(&["line-a", "line-b", "line-c"]).await;
    let started = post(
        &app,
        "/api/v1/processing/profiles/p/reprocess",
        &json!({}),
        Some(&erik),
    )
    .await;
    assert_eq!(started.status, StatusCode::ACCEPTED, "{}", started.text);
    let changed = put(
        &app,
        "/api/v1/processing/profiles/p",
        &json!({"name": "P", "steps": ["subset(0 100 0 200)"], "medium_velocity": 0.17}),
        Some(&erik),
    )
    .await;
    assert_eq!(changed.status, StatusCode::OK, "{}", changed.text);

    let done = batch_finished(&app, &started.body["id"], &erik).await;
    let superseded: Vec<&Value> = done["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["reason"] == "superseded by version 2 of the profile")
        .collect();
    assert!(!superseded.is_empty(), "{done}");
    for item in done["items"].as_array().unwrap() {
        if item["radargram_id"] != "theirs" {
            assert!(
                item["outcome"] == "committed"
                    || item["reason"] == "superseded by version 2 of the profile",
                "{done}"
            );
        }
    }
}

/// The heartbeat's numbers are the site's own (#282): requests answered,
/// render permits, the render cache and the processing queue, each interval
/// counted once.
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn the_heartbeat_reports_what_the_site_holds() {
    use crate::server::telemetry::{spawn_heartbeat, Heartbeat};

    let hash = password_hash();
    let dir = new_site();
    write_test_nc(&radargrams(dir.path()).join("line-01.nc"), RADARGRAM);
    write_people(
        dir.path(),
        &UserSet {
            users: vec![activated("erik", Role::Operator, DownloadScope::All, &hash)],
            ..UserSet::default()
        },
    );
    let state = SiteState::new(
        Site::open(dir.path()).unwrap(),
        AccessOptions::default(),
        RenderServiceConfig::default().with_n_workers(3),
        crate::server::processing::ProcessingConfig::default(),
    );
    let app = build_site_router(std::sync::Arc::clone(&state));
    let erik = sign_in(&app, "erik").await;
    // What signing in did is not this test's business.
    Heartbeat::take(&state);

    let overview = format!("/api/v1/datasets/{RADARGRAM}/views/standard/overview");
    for _ in 0..2 {
        let response = get(&app, &overview, Some(&erik)).await;
        assert_eq!(response.status, StatusCode::OK, "{}", response.text);
    }
    let unmatched = get(&app, "/no/such/page", None).await;
    assert_eq!(unmatched.status, StatusCode::NOT_FOUND);

    let beat = Heartbeat::take(&state);
    assert_eq!(beat.requests, 3, "{beat:?}");
    assert_eq!(beat.render_permits, 3);
    assert_eq!(beat.render_in_use, 0);
    assert_eq!(beat.render_waiting, 0);
    // The first overview was built and cached, the second found there.
    assert_eq!(beat.cache_entries, 1, "{beat:?}");
    assert!(beat.cache_mb >= 0.0);
    assert_eq!(
        beat.cache_budget_mb,
        crate::server::render_service::DEFAULT_CACHE_MEMORY_MB as f64
    );
    assert_eq!(beat.cache_hit_ratio, Some(0.5), "{beat:?}");
    assert_eq!((beat.jobs_queued, beat.jobs_running), (0, 0));
    assert_eq!(
        beat.processing_budget_mb,
        crate::server::processing::DEFAULT_PROCESSING_MEMORY_MB
    );
    if cfg!(target_os = "linux") {
        assert!(beat.rss_mb.is_some_and(|mb| mb > 0.0), "{beat:?}");
    }

    // The interval counts start again; what is held now is still reported.
    let _held = state.render_permits.clone().try_acquire_owned().unwrap();
    let beat = Heartbeat::take(&state);
    assert_eq!(beat.requests, 0);
    assert_eq!(beat.cache_hit_ratio, None);
    assert_eq!(beat.cache_entries, 1);
    assert_eq!(beat.render_in_use, 1);

    // Off at zero; on otherwise.
    assert!(spawn_heartbeat(std::sync::Arc::clone(&state), std::time::Duration::ZERO).is_none());
    let running = spawn_heartbeat(state, std::time::Duration::from_secs(3600)).unwrap();
    running.abort();
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn the_pick_summary_shows_a_picker_their_own_and_an_operator_everyones() {
    // #178: the summary is statistics, so who sees everyone's rows is a
    // curation question (operator), and nothing here returns a coordinate.
    // Opening someone else's picks stays behind the `Picks` scope.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![
        activated("alice", Role::Picker, DownloadScope::None, &hash),
        activated("bob", Role::Picker, DownloadScope::Picks, &hash),
        activated("olga", Role::Operator, DownloadScope::None, &hash),
    ]);
    for name in ["alice", "bob"] {
        let session = sign_in(&app, name).await;
        let saved = put(
            &app,
            &interpretation_uri(name),
            &document(RADARGRAM),
            Some(&session),
        )
        .await;
        assert!(saved.status.is_success(), "{}", saved.text);
    }
    let users_of = |body: &Value| -> Vec<String> {
        body["interpretations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["user"].as_str().unwrap().to_string())
            .collect()
    };

    let alice = sign_in(&app, "alice").await;
    let mine = get(&app, "/api/v1/interpretations", Some(&alice)).await;
    assert_eq!(mine.status, StatusCode::OK, "{}", mine.text);
    assert_eq!(users_of(&mine.body), vec!["alice"]);
    assert_eq!(mine.body["everyone"], false);
    assert_eq!(mine.body["may_download"], false);
    assert!(!mine.text.contains("coordinates"), "{}", mine.text);

    let bob = sign_in(&app, "bob").await;
    let his = get(&app, "/api/v1/interpretations", Some(&bob)).await;
    assert_eq!(users_of(&his.body), vec!["bob"]);
    assert_eq!(his.body["may_download"], true);

    let olga = sign_in(&app, "olga").await;
    let all = get(&app, "/api/v1/interpretations", Some(&olga)).await;
    assert_eq!(all.status, StatusCode::OK, "{}", all.text);
    assert_eq!(users_of(&all.body), vec!["alice", "bob"]);
    assert_eq!(all.body["everyone"], true);
    assert!(!all.text.contains("coordinates"), "{}", all.text);
    // Seeing the row is not reading the picks.
    let refused = get(&app, &interpretation_uri("alice"), Some(&olga)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);

    // An anonymous reader owns nothing, so sees nothing.
    let anonymous = get(&app, "/api/v1/interpretations", None).await;
    assert_eq!(anonymous.status, StatusCode::OK, "{}", anonymous.text);
    assert_eq!(users_of(&anonymous.body), Vec::<String>::new());
    assert_eq!(anonymous.body["everyone"], false);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn the_pick_manager_is_on_the_layers_page_for_anyone_who_can_pick() {
    // A viewer has nothing of their own to manage and may not see anyone
    // else's statistics, so the section is not drawn for them at all.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![
        activated("vera", Role::Viewer, DownloadScope::All, &hash),
        activated("pia", Role::Picker, DownloadScope::None, &hash),
    ]);
    let vera = sign_in(&app, "vera").await;
    let page = get(&app, "/layers", Some(&vera)).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(!page.text.contains("picks-section"), "{}", page.text);

    let pia = sign_in(&app, "pia").await;
    let page = get(&app, "/layers", Some(&pia)).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.text.contains("id=\"picks-section\""));
    assert_eq!(
        super::interp_routes_tests::page_config(&page.text, "layers-config").unwrap()
            ["currentUser"],
        "pia"
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn only_an_admin_archives_someone_elses_picks_and_purges_the_archive() {
    // #178, #162. Archiving is what an admin gets instead of editing or
    // deleting another person's picks; purging is the one destructive step,
    // and both are audited with whose work it was.
    let hash = password_hash();
    let (dir, app) = app_with(vec![
        activated("pia", Role::Picker, DownloadScope::Picks, &hash),
        activated("olga", Role::Operator, DownloadScope::All, &hash),
        activated("ada", Role::Admin, DownloadScope::None, &hash),
        activated("nils", Role::Picker, DownloadScope::None, &hash),
    ]);
    let pia = sign_in(&app, "pia").await;
    let saved = put(
        &app,
        &interpretation_uri("pia"),
        &document(RADARGRAM),
        Some(&pia),
    )
    .await;
    assert!(saved.status.is_success(), "{}", saved.text);
    let version = saved.etag.clone().expect("a save returns its version");
    let archive_uri = format!("{}/archive", interpretation_uri("pia"));

    // Not even the owner archives through this route, nor an operator.
    for session in [&pia, &sign_in(&app, "olga").await] {
        let refused = post(&app, &archive_uri, &json!({}), Some(session)).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
    }

    let ada = sign_in(&app, "ada").await;
    // A version that has moved on is refused and moves nothing.
    let stale = post_with_if_match(&app, &archive_uri, &json!({}), "\"not-it\"", Some(&ada)).await;
    assert_eq!(
        stale.status,
        StatusCode::PRECONDITION_FAILED,
        "{}",
        stale.text
    );
    let archived = post_with_if_match(&app, &archive_uri, &json!({}), &version, Some(&ada)).await;
    assert_eq!(archived.status, StatusCode::OK, "{}", archived.text);
    let removal = archived.body["removal"].as_str().unwrap().to_string();
    let again = post(&app, &archive_uri, &json!({}), Some(&ada)).await;
    assert_eq!(again.status, StatusCode::NOT_FOUND, "{}", again.text);

    // Pia's picks are gone from the radargram and listed as archived, to
    // her as well.
    let gone = get(&app, &interpretation_uri("pia"), Some(&pia)).await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
    let summary = get(&app, "/api/v1/interpretations", Some(&pia)).await;
    assert_eq!(summary.body["interpretations"][0]["state"], "archived");
    assert_eq!(summary.body["interpretations"][0]["removal"], removal);
    assert_eq!(summary.body["may_archive"], false);
    assert_eq!(
        get(&app, "/api/v1/interpretations", Some(&ada)).await.body["may_archive"],
        true
    );

    // Downloading it is the picks scope's decision, as for live picks: a
    // picker without it is refused, the picker with it gets the file.
    let file_uri = format!("/api/v1/interpretations/archived/{RADARGRAM}/{removal}/pia");
    let nils = sign_in(&app, "nils").await;
    let refused = get(&app, &file_uri, Some(&nils)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
    let file = get(&app, &file_uri, Some(&pia)).await;
    assert_eq!(file.status, StatusCode::OK, "{}", file.text);
    assert_eq!(file.body["features"][0]["properties"]["label"], "bed");
    let traversal = get(
        &app,
        &format!("/api/v1/interpretations/archived/{RADARGRAM}/..%2F..%2F/pia"),
        Some(&pia),
    )
    .await;
    assert_eq!(
        traversal.status,
        StatusCode::NOT_FOUND,
        "{}",
        traversal.text
    );

    // Purging: admin only, and only what exists.
    let olga = sign_in(&app, "olga").await;
    let refused = delete(&app, &file_uri, Some(&olga)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
    let unknown = delete(
        &app,
        &format!("/api/v1/interpretations/archived/{RADARGRAM}/no-such-removal"),
        Some(&ada),
    )
    .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND, "{}", unknown.text);
    let purged = delete(&app, &file_uri, Some(&ada)).await;
    assert_eq!(purged.status, StatusCode::OK, "{}", purged.text);
    assert_eq!(purged.body["users"], json!(["pia"]));
    let summary = get(&app, "/api/v1/interpretations", Some(&ada)).await;
    assert_eq!(summary.body["interpretations"], json!([]));

    let entries = crate::project::audit::read(open_project(dir.path()).documents()).unwrap();
    let actions: Vec<_> = entries
        .iter()
        .map(|e| (e.action.clone(), e.user.clone()))
        .collect();
    assert!(actions.contains(&(crate::project::audit::Action::Archived, "ada".to_string())));
    assert!(actions.contains(&(crate::project::audit::Action::Purged, "ada".to_string())));
    let purge = entries
        .iter()
        .find(|e| e.action == crate::project::audit::Action::Purged)
        .unwrap();
    assert!(purge.note.as_deref().unwrap().contains("pia"), "{purge:?}");
}

/// Put an archived interpretation on disk, as a removal would have.
fn place_archived(root: &StdPath, radargram: &str, removal: &str, user: &str, body: &Value) {
    let path = data(root)
        .join("interpretations/_archived")
        .join(radargram)
        .join(removal)
        .join(format!("{user}.gprinterp.json"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body.to_string()).unwrap();
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn only_an_admin_restores_archived_picks_and_never_over_live_ones() {
    // #435. Restoring undoes an archive, so it is the admin's as archiving
    // is, and it never merges with or replaces picks drawn since.
    let hash = password_hash();
    let (dir, app) = app_with(vec![
        activated("pia", Role::Picker, DownloadScope::Picks, &hash),
        activated("olga", Role::Operator, DownloadScope::All, &hash),
        activated("ada", Role::Admin, DownloadScope::None, &hash),
    ]);
    let pia = sign_in(&app, "pia").await;
    let saved = put(
        &app,
        &interpretation_uri("pia"),
        &document(RADARGRAM),
        Some(&pia),
    )
    .await;
    let version = saved.etag.clone().unwrap();
    let ada = sign_in(&app, "ada").await;
    let archived = post_with_if_match(
        &app,
        &format!("{}/archive", interpretation_uri("pia")),
        &json!({}),
        &version,
        Some(&ada),
    )
    .await;
    assert_eq!(archived.status, StatusCode::OK, "{}", archived.text);
    let removal = archived.body["removal"].as_str().unwrap().to_string();
    let restore_uri = format!("/api/v1/interpretations/archived/{RADARGRAM}/{removal}/pia/restore");

    for session in [&pia, &sign_in(&app, "olga").await] {
        let refused = post(&app, &restore_uri, &json!({}), Some(session)).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
    }

    // Pia has drawn again since: the archived picks cannot come back over
    // those, and the pick manager says so before anyone tries.
    let again = put(
        &app,
        &interpretation_uri("pia"),
        &document(RADARGRAM),
        Some(&pia),
    )
    .await;
    assert!(again.status.is_success(), "{}", again.text);
    let rows = get(&app, "/api/v1/interpretations", Some(&ada)).await.body;
    let archived_row = rows["interpretations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["state"] == "archived")
        .unwrap()
        .clone();
    assert_eq!(archived_row["restorable"], false, "{rows}");
    let occupied = post(&app, &restore_uri, &json!({}), Some(&ada)).await;
    assert_eq!(occupied.status, StatusCode::CONFLICT, "{}", occupied.text);
    assert_eq!(occupied.body["error"]["code"], "interpretation_exists");

    let removed = delete(&app, &interpretation_uri("pia"), Some(&pia)).await;
    assert!(removed.status.is_success(), "{}", removed.text);
    let rows = get(&app, "/api/v1/interpretations", Some(&ada)).await.body;
    assert_eq!(rows["interpretations"][0]["restorable"], true, "{rows}");

    let restored = post(&app, &restore_uri, &json!({}), Some(&ada)).await;
    assert_eq!(restored.status, StatusCode::OK, "{}", restored.text);
    assert_eq!(restored.body["current"], true, "{}", restored.text);
    let back = get(&app, &interpretation_uri("pia"), Some(&pia)).await;
    assert_eq!(back.status, StatusCode::OK, "{}", back.text);
    assert_eq!(back.body["features"][0]["properties"]["label"], "bed");
    let rows = get(&app, "/api/v1/interpretations", Some(&ada)).await.body;
    assert_eq!(
        rows["interpretations"].as_array().unwrap().len(),
        1,
        "{rows}"
    );
    assert_eq!(rows["interpretations"][0]["state"], "live");
    let twice = post(&app, &restore_uri, &json!({}), Some(&ada)).await;
    assert_eq!(twice.status, StatusCode::NOT_FOUND, "{}", twice.text);

    // Drawn on an earlier revision: restored as it was, and so stale, for
    // the viewer to carry and Olga to adopt, not rewritten here.
    let mut older = document(RADARGRAM);
    older["source"] = json!({"revision_id": "older"});
    place_archived(
        dir.path(),
        RADARGRAM,
        "2026-01-01T00-00-00Z",
        "olga",
        &older,
    );
    let restored = post(
        &app,
        &format!("/api/v1/interpretations/archived/{RADARGRAM}/2026-01-01T00-00-00Z/olga/restore"),
        &json!({}),
        Some(&ada),
    )
    .await;
    assert_eq!(restored.status, StatusCode::OK, "{}", restored.text);
    assert_eq!(restored.body["current"], false);
    assert_eq!(restored.body["revision_id"], "older");
    let rows = get(&app, "/api/v1/interpretations", Some(&ada)).await.body;
    let olga_row = rows["interpretations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["user"] == "olga")
        .unwrap()
        .clone();
    assert_eq!(olga_row["state"], "stale", "{rows}");

    // Nothing to restore onto.
    place_archived(
        dir.path(),
        "gone",
        "2026-01-01T00-00-00Z",
        "pia",
        &document("gone"),
    );
    let rows = get(&app, "/api/v1/interpretations", Some(&ada)).await.body;
    let gone_row = rows["interpretations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["radargram_id"] == "gone")
        .unwrap()
        .clone();
    assert_eq!(gone_row["restorable"], false, "{rows}");
    let refused = post(
        &app,
        "/api/v1/interpretations/archived/gone/2026-01-01T00-00-00Z/pia/restore",
        &json!({}),
        Some(&ada),
    )
    .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.text);
    assert_eq!(refused.body["error"]["code"], "not_in_catalog");

    let entries = crate::project::audit::read(open_project(dir.path()).documents()).unwrap();
    let restores: Vec<_> = entries
        .iter()
        .filter(|e| e.action == crate::project::audit::Action::Restored)
        .collect();
    assert_eq!(restores.len(), 2, "{entries:?}");
    assert!(restores.iter().all(|e| e.user == "ada"));
    assert!(restores[0].note.as_deref().unwrap().contains("pia"));
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_bulk_download_takes_the_picks_scope() {
    // #435. The same gate as one file, for live and archived picks alike.
    let hash = password_hash();
    let (_dir, app) = app_with(vec![
        activated("pia", Role::Picker, DownloadScope::Picks, &hash),
        activated("nils", Role::Picker, DownloadScope::None, &hash),
    ]);
    let pia = sign_in(&app, "pia").await;
    let saved = put(
        &app,
        &interpretation_uri("pia"),
        &document(RADARGRAM),
        Some(&pia),
    )
    .await;
    assert!(saved.status.is_success(), "{}", saved.text);
    let body = json!({"items": [{"radargram_id": RADARGRAM, "user": "pia"}]});

    let nils = sign_in(&app, "nils").await;
    let refused = post(&app, "/api/v1/interpretations/download", &body, Some(&nils)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
    // Whatever the site's policy gives an anonymous reader for one file,
    // it gives for many.
    let one = get(&app, &format!("{}/raw", interpretation_uri("pia")), None).await;
    let anonymous = post(&app, "/api/v1/interpretations/download", &body, None).await;
    assert_eq!(anonymous.status, one.status, "{}", anonymous.text);

    let zip = post(&app, "/api/v1/interpretations/download", &body, Some(&pia)).await;
    assert_eq!(zip.status, StatusCode::OK, "{}", zip.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn moving_someone_elses_picks_needs_an_administrator_and_names_are_theirs() {
    // #500. Transferring writes documents in their owners' names, so it is
    // the administrator's as restoring them is; an operator may move only
    // their own. Who is working on a radargram is named to admins only.
    let hash = password_hash();
    let dir = new_site();
    write_test_nc(&radargrams(dir.path()).join("line-01.nc"), RADARGRAM);
    write_test_nc(&radargrams(dir.path()).join("line-02.nc"), "line-02");
    write_people(
        dir.path(),
        &UserSet {
            users: vec![
                activated("pia", Role::Picker, DownloadScope::None, hash),
                activated("olga", Role::Operator, DownloadScope::All, hash),
                activated("ada", Role::Admin, DownloadScope::All, hash),
            ],
            ..UserSet::default()
        },
    );
    let app = site_router(dir.path(), AccessOptions::default());
    let pia = sign_in(&app, "pia").await;
    let page = get(&app, &format!("/view/{RADARGRAM}"), Some(&pia)).await;
    assert_eq!(page.status, StatusCode::OK);
    let mut picks = document(RADARGRAM);
    picks["date_modified"] = json!(crate::datetime::now_rfc3339());
    let saved = put(&app, &interpretation_uri("pia"), &picks, Some(&pia)).await;
    assert!(saved.status.is_success(), "{}", saved.text);

    let olga = sign_in(&app, "olga").await;
    let ada = sign_in(&app, "ada").await;
    let activity = format!("/api/v1/datasets/{RADARGRAM}/activity");
    let refused = get(&app, &activity, Some(&pia)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
    let unnamed = get(&app, &activity, Some(&olga)).await;
    assert_eq!(unnamed.status, StatusCode::OK, "{}", unnamed.text);
    assert_eq!(unnamed.body["level"], "hour", "{}", unnamed.text);
    assert_eq!(unnamed.body["others"][0]["user"], Value::Null);
    assert_eq!(unnamed.body["may_transfer"], false);
    assert!(unnamed.body["others"][0]["saved_at"].is_string());
    assert!(unnamed.body["others"][0]["opened_at"].is_string());
    let named = get(&app, &activity, Some(&ada)).await;
    assert_eq!(named.body["others"][0]["user"], "pia", "{}", named.text);
    assert_eq!(named.body["may_transfer"], true);

    let transfer = format!("/api/v1/datasets/{RADARGRAM}/transfer");
    let body = json!({"to": "line-02", "remove_source": true});
    for session in [&pia, &olga] {
        let refused = post(&app, &transfer, &body, Some(session)).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
    }
    // Refused before anything moved or was removed.
    let still = get(&app, &interpretation_uri("pia"), Some(&pia)).await;
    assert_eq!(still.status, StatusCode::OK, "{}", still.text);

    let moved = post(&app, &transfer, &body, Some(&ada)).await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.text);
    assert_eq!(moved.body["moved"][0]["user"], "pia");
    assert_eq!(moved.body["removed"]["archived"], 1);
    let there = get(
        &app,
        "/api/v1/datasets/line-02/interpretations/pia",
        Some(&pia),
    )
    .await;
    assert_eq!(there.status, StatusCode::OK, "{}", there.text);
    assert_eq!(
        there.body["meta"]["ridal_transferred_from"]["by"], "ada",
        "{}",
        there.text
    );
}
