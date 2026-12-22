//! Notes over HTTP (#587): who reads, who posts, and what a blind post
//! hides, through the real site router.
//!
//! Every test builds an `AppState`, which opens a NetCDF, so they carry the
//! same `#[serial_test::serial(netcdf)]` guard as the other route tests.

use axum::http::StatusCode;
use axum::Router;
use serde_json::{json, Value};

use super::access_tests::{
    activated, delete, get, new_site, post, put, radargrams, site_router, write_people, UserSet,
};
use super::app::AccessOptions;
use super::interp_routes_tests::{
    write_test_nc_uncorrected, write_test_nc_with_axes, write_test_nc_with_axes_at,
};
use super::test_support::{password_hash, sign_in, write_test_nc, Response};
use crate::project::roles::{DownloadScope, Role};

const THREAD: &str = "/api/v1/notes/threads/radargram:line-01";

/// A site with `line-01` and one person per role: `admin`, `operator`,
/// a second operator `op2`, `picker`, a second picker `pick2`, `viewer`.
fn app(access: AccessOptions) -> (tempfile::TempDir, Router) {
    let dir = new_site();
    write_test_nc_with_axes(&radargrams(dir.path()).join("line-01.nc"), "line-01", None);
    let hash = password_hash();
    let all = DownloadScope::All;
    write_people(
        dir.path(),
        &UserSet {
            users: vec![
                activated("admin", Role::Admin, all, hash),
                activated("operator", Role::Operator, all, hash),
                activated("op2", Role::Operator, all, hash),
                activated("picker", Role::Picker, all, hash),
                activated("pick2", Role::Picker, all, hash),
                activated("viewer", Role::Viewer, all, hash),
            ],
            ..UserSet::default()
        },
    );
    let router = site_router(dir.path(), access);
    (dir, router)
}

/// Sign everyone in, in the order [`app`] lists them.
async fn sessions(app: &Router) -> [String; 6] {
    [
        sign_in(app, "admin").await,
        sign_in(app, "operator").await,
        sign_in(app, "op2").await,
        sign_in(app, "picker").await,
        sign_in(app, "pick2").await,
        sign_in(app, "viewer").await,
    ]
}

async fn say(app: &Router, thread: &str, body: Value, session: &str) -> Response {
    post(app, thread, &body, Some(session)).await
}

fn texts(response: &Response) -> Vec<String> {
    response.body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["kind"] != "event")
        .map(|entry| entry["text"].as_str().unwrap_or("").to_string())
        .collect()
}

fn entry_uri(id: &Value, action: &str) -> String {
    format!("{THREAD}/entries/{id}{action}")
}

async fn set_read_role(app: &Router, role: &str, admin: &str) -> Response {
    put(
        app,
        "/api/v1/projects/glac/access",
        &json!({"notes_read_role": role}),
        Some(admin),
    )
    .await
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn by_default_operators_read_and_pickers_post_blind() {
    let (_dir, app) = app(AccessOptions::default());
    let [admin, operator, _, picker, pick2, viewer] = sessions(&app).await;

    let task = say(
        &app,
        THREAD,
        json!({"text": "Needs more gain", "kind": "task"}),
        &operator,
    )
    .await;
    assert_eq!(task.status, StatusCode::CREATED, "{}", task.text);
    assert_eq!(task.body["kind"], "task");
    assert!(task.body["revision"].is_string(), "{}", task.text);
    assert_eq!(task.body["blind"], false);

    // A picker does not see the operators' notes, but can flag something.
    let seen = get(&app, THREAD, Some(&picker)).await;
    assert_eq!(seen.status, StatusCode::OK, "{}", seen.text);
    assert!(texts(&seen).is_empty(), "{}", seen.text);
    assert_eq!(seen.body["may"]["read"], false);
    assert_eq!(seen.body["may"]["blind"], true);
    assert_eq!(seen.body["may"]["post"], false);

    let flag = say(
        &app,
        THREAD,
        json!({"text": "DEM looks off at trace 400"}),
        &picker,
    )
    .await;
    assert_eq!(flag.status, StatusCode::CREATED, "{}", flag.text);
    assert_eq!(flag.body["blind"], true);

    // The operators discuss it; the picker sees only their own post.
    let reply = say(
        &app,
        THREAD,
        json!({"text": "Is this the 2008 DEM?", "reply_to": flag.body["id"]}),
        &admin,
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text);
    assert_eq!(
        texts(&get(&app, THREAD, Some(&picker)).await),
        ["DEM looks off at trace 400"]
    );
    assert!(texts(&get(&app, THREAD, Some(&pick2)).await).is_empty());
    assert_eq!(
        texts(&get(&app, THREAD, Some(&operator)).await),
        [
            "Needs more gain",
            "DEM looks off at trace 400",
            "Is this the 2008 DEM?"
        ]
    );

    // A viewer sees nothing at all, and an anonymous reader is asked to
    // sign in.
    let refused = get(&app, THREAD, Some(&viewer)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
    assert_eq!(refused.body["error"]["code"], "notes_not_shared");
    assert_eq!(
        get(&app, THREAD, None).await.status,
        StatusCode::UNAUTHORIZED
    );
    let refused = say(&app, THREAD, json!({"text": "hi"}), &viewer).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_blind_post_goes_only_to_a_radargram_and_never_as_a_reply() {
    let (_dir, app) = app(AccessOptions::default());
    let [_, operator, _, picker, ..] = sessions(&app).await;
    for thread in [
        "/api/v1/notes/threads/project",
        "/api/v1/notes/threads/group:grp",
    ] {
        let refused = say(&app, thread, json!({"text": "x"}), &picker).await;
        assert_eq!(
            refused.status,
            StatusCode::FORBIDDEN,
            "{thread}: {}",
            refused.text
        );
    }
    let note = say(&app, THREAD, json!({"text": "Operators' note"}), &operator).await;
    let refused = say(
        &app,
        THREAD,
        json!({"text": "A reply", "reply_to": note.body["id"]}),
        &picker,
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn when_the_admin_opens_notes_to_viewers_they_read_but_never_write() {
    let (_dir, app) = app(AccessOptions::default());
    let [admin, operator, _, picker, _, viewer] = sessions(&app).await;
    say(&app, THREAD, json!({"text": "For everyone"}), &operator).await;

    let refused = set_read_role(&app, "admin", &admin).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.text);
    let saved = set_read_role(&app, "viewer", &admin).await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    assert_eq!(saved.body["notes_read_role"], "viewer");

    let read = get(&app, THREAD, Some(&viewer)).await;
    assert_eq!(texts(&read), ["For everyone"]);
    assert_eq!(read.body["may"]["post"], false);
    assert_eq!(read.body["may"]["blind"], false);
    let refused = say(&app, THREAD, json!({"text": "Can I?"}), &viewer).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);

    // A picker now reads and posts openly, to any thread.
    let open = say(
        &app,
        "/api/v1/notes/threads/project",
        json!({"text": "Hello"}),
        &picker,
    )
    .await;
    assert_eq!(open.status, StatusCode::CREATED, "{}", open.text);
    assert_eq!(open.body["blind"], false);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn only_the_author_edits_and_only_the_author_or_an_admin_deletes_or_converts() {
    let (_dir, app) = app(AccessOptions::default());
    let [admin, operator, op2, ..] = sessions(&app).await;
    let note = say(&app, THREAD, json!({"text": "Typo here"}), &operator).await;
    let id = &note.body["id"];

    let refused = send_patch(&app, &entry_uri(id, ""), json!({"text": "Mine now"}), &op2).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
    let refused = send_patch(
        &app,
        &entry_uri(id, ""),
        json!({"text": "Mine now"}),
        &admin,
    )
    .await;
    assert_eq!(
        refused.status,
        StatusCode::FORBIDDEN,
        "an admin does not edit another's words"
    );
    let edited = send_patch(
        &app,
        &entry_uri(id, ""),
        json!({"text": "Fixed"}),
        &operator,
    )
    .await;
    assert_eq!(edited.status, StatusCode::OK, "{}", edited.text);
    assert_eq!(edited.body["text"], "Fixed");
    assert!(edited.body["edited_at"].is_string());

    let refused = post(
        &app,
        &entry_uri(id, "/convert"),
        &json!({"kind": "task"}),
        Some(&op2),
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
    let converted = post(
        &app,
        &entry_uri(id, "/convert"),
        &json!({"kind": "task"}),
        Some(&admin),
    )
    .await;
    assert_eq!(converted.status, StatusCode::OK, "{}", converted.text);
    assert_eq!(converted.body["kind"], "task");

    assert_eq!(
        delete(&app, &entry_uri(id, ""), Some(&op2)).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        delete(&app, &entry_uri(id, ""), Some(&admin)).await.status,
        StatusCode::NO_CONTENT
    );
    let thread = get(&app, THREAD, Some(&operator)).await;
    let stub = &thread.body["entries"][0];
    assert_eq!(stub["deleted"]["by"], "admin");
    assert_eq!(stub["text"], "", "{stub}");
}

async fn send_patch(app: &Router, uri: &str, body: Value, session: &str) -> Response {
    use axum::body::Body;
    use axum::http::header;
    super::test_support::send(
        app,
        super::access_tests::request("PATCH", uri, Some(session))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
    )
    .await
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn any_operator_resolves_and_the_author_of_a_blind_task_may_reopen_it() {
    let (_dir, app) = app(AccessOptions::default());
    let [_, operator, op2, picker, pick2, _] = sessions(&app).await;
    let flag = say(
        &app,
        THREAD,
        json!({"text": "Increase the gain", "kind": "task"}),
        &picker,
    )
    .await;
    let id = &flag.body["id"];

    let refused = post(&app, &entry_uri(id, "/resolve"), &json!({}), Some(&picker)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
    let resolved = post(&app, &entry_uri(id, "/resolve"), &json!({}), Some(&op2)).await;
    assert_eq!(resolved.status, StatusCode::OK, "{}", resolved.text);
    assert_eq!(resolved.body["resolved"]["by"], "op2");
    let again = post(
        &app,
        &entry_uri(id, "/resolve"),
        &json!({}),
        Some(&operator),
    )
    .await;
    assert_eq!(again.status, StatusCode::CONFLICT, "{}", again.text);

    // The picker learns it was resolved, though not from the event line.
    let mine = get(&app, THREAD, Some(&picker)).await;
    assert_eq!(mine.body["entries"].as_array().unwrap().len(), 1);
    assert_eq!(mine.body["entries"][0]["resolved"]["by"], "op2");

    // Another picker may not reopen it; the author can.
    let refused = post(&app, &entry_uri(id, "/reopen"), &json!({}), Some(&pick2)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
    let reopened = post(&app, &entry_uri(id, "/reopen"), &json!({}), Some(&picker)).await;
    assert_eq!(reopened.status, StatusCode::OK, "{}", reopened.text);
    assert!(reopened.body["resolved"].is_null());

    // Both are recorded for those who read the thread.
    let thread = get(&app, THREAD, Some(&operator)).await;
    let events: Vec<_> = thread.body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["kind"] == "event")
        .map(|entry| (entry["by"].clone(), entry["event"]["type"].clone()))
        .collect();
    assert_eq!(
        events,
        [
            (json!("op2"), json!("resolved")),
            (json!("picker"), json!("reopened"))
        ]
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn unread_follows_what_others_said_and_clears_when_seen() {
    let (_dir, app) = app(AccessOptions::default());
    let [admin, operator, ..] = sessions(&app).await;
    let summary = |session: String| {
        let app = app.clone();
        async move { get(&app, "/api/v1/notes/summary", Some(&session)).await }
    };

    let task = say(
        &app,
        THREAD,
        json!({"text": "Check the DEM", "kind": "task"}),
        &operator,
    )
    .await;
    let mine = summary(operator.clone()).await;
    assert_eq!(mine.body["threads"][0]["unread"], false, "{}", mine.text);
    let theirs = summary(admin.clone()).await;
    assert_eq!(theirs.body["threads"][0]["thread"], "radargram:line-01");
    assert_eq!(theirs.body["threads"][0]["unread"], true);
    assert_eq!(theirs.body["threads"][0]["open_tasks"], 1);

    let seen = put(
        &app,
        &format!("{THREAD}/seen"),
        &json!({"entry": 99}),
        Some(&admin),
    )
    .await;
    assert_eq!(seen.status, StatusCode::OK, "{}", seen.text);
    assert_eq!(seen.body["seen"], 1, "clamped to the last entry");
    assert_eq!(
        summary(admin.clone()).await.body["threads"][0]["unread"],
        false
    );

    // A resolution is an event: it changes the count, not the marker.
    post(
        &app,
        &entry_uri(&task.body["id"], "/resolve"),
        &json!({}),
        Some(&operator),
    )
    .await;
    let after = summary(admin.clone()).await;
    assert_eq!(after.body["threads"][0]["unread"], false);
    assert_eq!(after.body["threads"][0]["open_tasks"], 0);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn recent_notes_are_newest_first_across_threads_and_filtered_by_sight() {
    let (_dir, app) = app(AccessOptions::default());
    let [admin, operator, _, picker, ..] = sessions(&app).await;
    say(
        &app,
        "/api/v1/notes/threads/project",
        json!({"text": "First"}),
        &admin,
    )
    .await;
    say(&app, THREAD, json!({"text": "Second"}), &picker).await;
    say(&app, THREAD, json!({"text": "Third"}), &operator).await;

    let recent = get(&app, "/api/v1/notes/recent?limit=2", Some(&operator)).await;
    assert_eq!(recent.status, StatusCode::OK, "{}", recent.text);
    let entries = recent.body["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    // Within one second the order falls back to thread and id, so only
    // the set is certain here; all three are newer than nothing.
    let all = get(&app, "/api/v1/notes/recent", Some(&operator)).await;
    assert_eq!(all.body["entries"].as_array().unwrap().len(), 3);

    let theirs = get(&app, "/api/v1/notes/recent", Some(&picker)).await;
    let entries = theirs.body["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["entry"]["text"], "Second");
    assert_eq!(entries[0]["thread"], "radargram:line-01");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn only_what_exists_can_be_written_about() {
    let (_dir, app) = app(AccessOptions::default());
    let [admin, ..] = sessions(&app).await;
    let missing = say(
        &app,
        "/api/v1/notes/threads/radargram:line-99",
        json!({"text": "x"}),
        &admin,
    )
    .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND, "{}", missing.text);
    let group = "/api/v1/notes/threads/group:grp";
    let empty = say(&app, group, json!({"text": "x"}), &admin).await;
    assert_eq!(empty.status, StatusCode::NOT_FOUND, "{}", empty.text);
    let bad = get(&app, "/api/v1/notes/threads/layer:bed", Some(&admin)).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST, "{}", bad.text);

    let grouped = put(
        &app,
        "/api/v1/datasets/line-01/properties",
        &json!({"grouping": "group", "group_id": "grp"}),
        Some(&admin),
    )
    .await;
    assert!(grouped.status.is_success(), "{}", grouped.text);
    let posted = say(&app, group, json!({"text": "The whole campaign"}), &admin).await;
    assert_eq!(posted.status, StatusCode::CREATED, "{}", posted.text);
    assert!(posted.body["revision"].is_null());
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_read_only_server_shows_notes_but_takes_none() {
    let (dir, app) = app(AccessOptions::default());
    let [_, operator, ..] = sessions(&app).await;
    say(&app, THREAD, json!({"text": "Written before"}), &operator).await;

    let read_only = site_router(
        dir.path(),
        AccessOptions {
            read_only: true,
            ..AccessOptions::default()
        },
    );
    let operator = sign_in(&read_only, "operator").await;
    let read = get(&read_only, THREAD, Some(&operator)).await;
    assert_eq!(texts(&read), ["Written before"]);
    assert_eq!(read.body["may"]["post"], false);
    let refused = say(&read_only, THREAD, json!({"text": "x"}), &operator).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
    assert_eq!(refused.body["error"]["code"], "read_only");
    // Reading is the reader's own state, so it is still kept.
    let seen = put(
        &read_only,
        &format!("{THREAD}/seen"),
        &json!({"entry": 1}),
        Some(&operator),
    )
    .await;
    assert_eq!(seen.status, StatusCode::OK, "{}", seen.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn ridal_gui_is_one_person_talking_to_themselves() {
    let dir = super::test_support::new_project();
    write_test_nc(
        &super::test_support::project_radargrams(dir.path()).join("line-01.nc"),
        "line-01",
    );
    let app = super::access_tests::gui_router(dir.path(), AccessOptions::default());
    let uri = "/api/v1/projects/default/notes/threads/radargram:line-01";
    let posted = post(
        &app,
        uri,
        &json!({"text": "Note to self", "kind": "task"}),
        None,
    )
    .await;
    assert_eq!(posted.status, StatusCode::CREATED, "{}", posted.text);
    assert_eq!(posted.body["by"], crate::identity::DEFAULT_USER);
    let resolved = post(
        &app,
        &format!("{uri}/entries/{}/resolve", posted.body["id"]),
        &json!({}),
        None,
    )
    .await;
    assert_eq!(resolved.status, StatusCode::OK, "{}", resolved.text);
    let thread = get(&app, uri, None).await;
    assert_eq!(thread.body["may"]["read"], true);
    assert_eq!(thread.body["may"]["moderate"], false);
}

/// A radargram called `id` processed at `at`, as an upload's bytes: a
/// different `at` is a different revision.
fn radargram_bytes(id: &str, at: &str) -> Vec<u8> {
    let staging = tempfile::tempdir().unwrap();
    let path = staging.path().join("upload.nc");
    write_test_nc_with_axes_at(&path, id, None, at);
    std::fs::read(&path).unwrap()
}

/// The events of a thread as `(by, type, how)`.
fn events(thread: &Response) -> Vec<(Value, Value, Value)> {
    thread.body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["kind"] == "event")
        .map(|entry| {
            (
                entry["by"].clone(),
                entry["event"]["type"].clone(),
                entry["event"]["how"].clone(),
            )
        })
        .collect()
}

async fn replace(app: &Router, id: &str, bytes: Vec<u8>, session: &str) -> Response {
    let staged = super::access_tests::post_bytes(
        app,
        &format!("/api/v1/datasets/{id}/replace"),
        bytes,
        Some(session),
    )
    .await;
    assert_eq!(staged.status, StatusCode::OK, "{}", staged.text);
    let token = staged.body["token"].as_str().unwrap();
    post(
        app,
        &format!("/api/v1/datasets/{id}/replace/{token}"),
        &json!({}),
        Some(session),
    )
    .await
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn every_new_revision_is_recorded_once_with_who_made_it() {
    let (dir, app) = app(AccessOptions::default());
    let [admin, ..] = sessions(&app).await;
    let thread = "/api/v1/notes/threads/radargram:line-02";

    let added = super::access_tests::post_bytes(
        &app,
        "/api/v1/datasets?filename=line-02.nc",
        radargram_bytes("line-02", "2026-01-01T00:00:00Z"),
        Some(&admin),
    )
    .await;
    assert_eq!(added.status, StatusCode::CREATED, "{}", added.text);
    let first = get(&app, thread, Some(&admin)).await;
    assert_eq!(
        events(&first),
        [(json!("admin"), json!("revised"), json!("added"))]
    );
    assert!(first.body["entries"][0]["event"]["from"].is_null());
    let first_revision = first.body["entries"][0]["event"]["to"].clone();

    let replaced = replace(
        &app,
        "line-02",
        radargram_bytes("line-02", "2026-02-01T00:00:00Z"),
        &admin,
    )
    .await;
    assert_eq!(replaced.status, StatusCode::OK, "{}", replaced.text);
    let second = get(&app, thread, Some(&admin)).await;
    // Once: discovery, which ran after the replacement, did not record it
    // again as nobody's.
    assert_eq!(
        events(&second),
        [
            (json!("admin"), json!("revised"), json!("added")),
            (json!("admin"), json!("revised"), json!("replaced")),
        ]
    );
    let event = &second.body["entries"][1]["event"];
    assert_eq!(event["from"], first_revision);
    assert_eq!(event["to"], replaced.body["to_revision"]);

    // A file written on the command line while the server is down is
    // noticed when it starts, and named as nobody's.
    write_test_nc_with_axes_at(
        &radargrams(dir.path()).join("line-02.nc"),
        "line-02",
        None,
        "2026-03-01T00:00:00Z",
    );
    let restarted = site_router(dir.path(), AccessOptions::default());
    let admin = sign_in(&restarted, "admin").await;
    let third = get(&restarted, thread, Some(&admin)).await;
    let found = events(&third);
    assert_eq!(found.len(), 3, "{}", third.text);
    assert_eq!(
        found[2],
        (Value::Null, json!("revised"), json!("discovered"))
    );
    assert_eq!(
        third.body["entries"][2]["event"]["from"],
        replaced.body["to_revision"]
    );

    // And a second start finds nothing new.
    let again = site_router(dir.path(), AccessOptions::default());
    let admin = sign_in(&again, "admin").await;
    assert_eq!(events(&get(&again, thread, Some(&admin)).await).len(), 3);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_removed_radargrams_notes_are_archived_and_restored_only_on_request() {
    let (_dir, app) = app(AccessOptions::default());
    let [admin, operator, ..] = sessions(&app).await;
    say(
        &app,
        THREAD,
        json!({"text": "Check the DEM", "kind": "task"}),
        &operator,
    )
    .await;

    let removed = delete(&app, "/api/v1/datasets/line-01", Some(&admin)).await;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.text);
    let gone = get(&app, THREAD, Some(&operator)).await;
    assert!(
        gone.body["entries"].as_array().unwrap().is_empty(),
        "{}",
        gone.text
    );

    // Only an administrator sees the archive.
    let refused = get(&app, "/api/v1/notes/archive", Some(&operator)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
    let archive = get(&app, "/api/v1/notes/archive", Some(&admin)).await;
    assert_eq!(archive.status, StatusCode::OK, "{}", archive.text);
    let listed = &archive.body["archived"][0];
    assert_eq!(listed["radargram_id"], "line-01");
    assert_eq!(
        (listed["notes"].clone(), listed["open_tasks"].clone()),
        (json!(1), json!(1))
    );
    let removal = listed["removal"].as_str().unwrap().to_string();
    let archived_uri = format!("/api/v1/notes/archive/line-01/{removal}");
    let archived = get(&app, &archived_uri, Some(&admin)).await;
    assert_eq!(archived.status, StatusCode::OK, "{}", archived.text);
    assert_eq!(
        events(&archived).last().unwrap(),
        &(json!("admin"), json!("removed"), Value::Null)
    );

    // Nothing to restore onto until the radargram is back.
    let restore = format!("{archived_uri}/restore");
    let early = post(&app, &restore, &json!({}), Some(&admin)).await;
    assert_eq!(early.status, StatusCode::NOT_FOUND, "{}", early.text);
    assert_eq!(early.body["error"]["code"], "no_such_radargram");

    // A file added again under the id starts a thread of its own.
    let added = super::access_tests::post_bytes(
        &app,
        "/api/v1/datasets?filename=line-01.nc",
        radargram_bytes("line-01", "2026-05-01T00:00:00Z"),
        Some(&admin),
    )
    .await;
    assert_eq!(added.status, StatusCode::CREATED, "{}", added.text);
    let fresh = get(&app, THREAD, Some(&operator)).await;
    assert!(texts(&fresh).is_empty(), "{}", fresh.text);

    let restored = post(&app, &restore, &json!({}), Some(&admin)).await;
    assert_eq!(restored.status, StatusCode::NO_CONTENT, "{}", restored.text);
    let back = get(&app, THREAD, Some(&operator)).await;
    assert_eq!(texts(&back), ["Check the DEM"]);
    let kinds: Vec<_> = events(&back).into_iter().map(|(_, kind, _)| kind).collect();
    assert_eq!(
        kinds,
        [json!("removed"), json!("revised"), json!("restored")]
    );
    let ids: Vec<u64> = back.body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["id"].as_u64().unwrap())
        .collect();
    assert!(ids.windows(2).all(|pair| pair[0] < pair[1]), "{ids:?}");
    let empty = get(&app, "/api/v1/notes/archive", Some(&admin)).await;
    assert!(empty.body["archived"].as_array().unwrap().is_empty());
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_rename_moves_the_thread_and_everyones_place_in_it() {
    let (_dir, app) = app(AccessOptions::default());
    let [admin, operator, ..] = sessions(&app).await;
    say(
        &app,
        THREAD,
        json!({"text": "Odd feature at trace 20"}),
        &admin,
    )
    .await;
    let seen = put(
        &app,
        &format!("{THREAD}/seen"),
        &json!({"entry": 99}),
        Some(&operator),
    )
    .await;
    assert_eq!(seen.status, StatusCode::OK, "{}", seen.text);

    let copied = post(
        &app,
        "/api/v1/datasets/line-01/copy",
        &json!({"to": "line-one"}),
        Some(&admin),
    )
    .await;
    assert_eq!(copied.status, StatusCode::CREATED, "{}", copied.text);
    let moved = post(
        &app,
        "/api/v1/datasets/line-01/transfer",
        &json!({"to": "line-one", "remove_source": true}),
        Some(&admin),
    )
    .await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.text);

    let renamed = get(
        &app,
        "/api/v1/notes/threads/radargram:line-one",
        Some(&operator),
    )
    .await;
    assert_eq!(texts(&renamed), ["Odd feature at trace 20"]);
    let last = renamed.body["entries"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(last["event"], json!({"type": "renamed", "from": "line-01"}));
    // Not archived: it moved.
    let archive = get(&app, "/api/v1/notes/archive", Some(&admin)).await;
    assert!(
        archive.body["archived"].as_array().unwrap().is_empty(),
        "{}",
        archive.text
    );

    let summary = get(&app, "/api/v1/notes/summary", Some(&operator)).await;
    let threads = summary.body["threads"].as_array().unwrap();
    let line_one = threads
        .iter()
        .find(|thread| thread["thread"] == "radargram:line-one")
        .unwrap();
    assert_eq!(line_one["unread"], false, "{line_one}");
    assert!(threads
        .iter()
        .all(|thread| thread["thread"] != "radargram:line-01"));
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_group_with_no_radargrams_left_keeps_its_notes_as_orphaned() {
    let (_dir, app) = app(AccessOptions::default());
    let [admin, ..] = sessions(&app).await;
    let properties = "/api/v1/datasets/line-01/properties";
    put(
        &app,
        properties,
        &json!({"grouping": "group", "group_id": "grp"}),
        Some(&admin),
    )
    .await;
    let group = "/api/v1/notes/threads/group:grp";
    let posted = say(&app, group, json!({"text": "The 2022 campaign"}), &admin).await;
    assert_eq!(posted.status, StatusCode::CREATED, "{}", posted.text);
    let orphaned = |summary: &Response| {
        summary.body["threads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|thread| thread["thread"] == "group:grp")
            .unwrap()["orphaned"]
            .clone()
    };
    assert_eq!(
        orphaned(&get(&app, "/api/v1/notes/summary", Some(&admin)).await),
        false
    );

    put(
        &app,
        properties,
        &json!({"grouping": "ungrouped"}),
        Some(&admin),
    )
    .await;
    assert_eq!(
        orphaned(&get(&app, "/api/v1/notes/summary", Some(&admin)).await),
        true
    );
    assert_eq!(
        texts(&get(&app, group, Some(&admin)).await),
        ["The 2022 campaign"]
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn the_pages_offer_notes_only_to_someone_signed_in() {
    let (_dir, app) = app(AccessOptions::default());
    let [admin, ..] = sessions(&app).await;
    put(
        &app,
        "/api/v1/datasets/line-01/properties",
        &json!({"grouping": "group", "group_id": "grp"}),
        Some(&admin),
    )
    .await;

    let viewer = get(&app, "/view/line-01", Some(&admin)).await;
    assert_eq!(viewer.status, StatusCode::OK, "{}", viewer.text);
    assert!(viewer
        .text
        .contains(r#"data-notes-thread="radargram:line-01""#));
    assert!(viewer.text.contains("/static/notes.js"));
    let catalog = get(&app, "/", Some(&admin)).await;
    assert_eq!(catalog.status, StatusCode::OK, "{}", catalog.text);
    for expected in [
        r#"data-notes-open="project""#,
        r#"data-notes-open="group:grp""#,
        r#"data-notes-badge="radargram:line-01""#,
        "/static/notes.js",
    ] {
        assert!(catalog.text.contains(expected), "{expected}");
    }
    let settings = get(&app, "/settings", Some(&admin)).await;
    assert!(settings.text.contains(r#"id="notes-read-role""#));

    // Nobody signed in: no box, no buttons, no script asking for them.
    let anonymous = get(&app, "/view/line-01", None).await;
    assert_eq!(anonymous.status, StatusCode::OK, "{}", anonymous.text);
    assert!(!anonymous.text.contains("notes-box"));
    let anonymous = get(&app, "/", None).await;
    assert!(!anonymous.text.contains("data-notes-open"));
    assert!(!anonymous.text.contains("/static/notes.js"));
}

/// The revision `line-01` is served at.
async fn revision(app: &Router, session: &str) -> Value {
    let axes = get(
        app,
        "/api/v1/datasets/line-01/axes/gprinterp",
        Some(session),
    )
    .await;
    assert_eq!(axes.status, StatusCode::OK, "{}", axes.text);
    axes.body["revision_id"].clone()
}

/// The entry of `thread` that says `text`.
fn saying(thread: &Response, text: &str) -> Value {
    thread.body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["text"] == text)
        .unwrap_or_else(|| panic!("no '{text}' in {}", thread.text))
        .clone()
}

fn box_on(revision: &Value) -> Value {
    json!({
        "shape": "extent",
        "revision": revision,
        "traces": [10.0, 20.5],
        "samples": [1.0, 6.0],
    })
}

/// `line-01`, processed again at `at`: without a zero correction when
/// `uncorrected`, whose first sample is then ten samples earlier.
fn reprocessed(at: &str, uncorrected: bool) -> Vec<u8> {
    let staging = tempfile::tempdir().unwrap();
    let path = staging.path().join("upload.nc");
    if uncorrected {
        write_test_nc_uncorrected(&path, "line-01", at);
    } else {
        write_test_nc_with_axes_at(&path, "line-01", None, at);
    }
    std::fs::read(&path).unwrap()
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_note_can_say_where_and_its_author_can_change_that() {
    let (_dir, app) = app(AccessOptions::default());
    let [_, operator, _, picker, ..] = sessions(&app).await;
    let rev = revision(&app, &operator).await;

    // A view: an extent with how it was displayed.
    let mut view = box_on(&rev);
    let display = json!({
        "profile": "default", "x_scale": 2.0, "topographic": false,
        "contrast": 0.5, "brightness": -0.25,
    });
    view["display"] = display.clone();
    let posted = say(
        &app,
        THREAD,
        json!({"text": "What is this?", "place": view}),
        &operator,
    )
    .await;
    assert_eq!(posted.status, StatusCode::CREATED, "{}", posted.text);
    let place = &posted.body["place"];
    assert_eq!(place["display"], display);
    assert_eq!(place["current"]["status"], "current");
    assert_eq!(place["current"]["traces"], json!([10.0, 20.5]));
    // How it is carried is the server's business.
    assert!(place.get("x_anchors").is_none(), "{place}");

    // Text alone leaves the place, `null` takes it away, and a new one
    // replaces it.
    let uri = entry_uri(&posted.body["id"], "");
    let kept = send_patch(&app, &uri, json!({"text": "What is that?"}), &operator).await;
    assert_eq!(kept.body["place"]["traces"], json!([10.0, 20.5]));
    let gone = send_patch(
        &app,
        &uri,
        json!({"text": "What is that?", "place": null}),
        &operator,
    )
    .await;
    assert_eq!(gone.status, StatusCode::OK, "{}", gone.text);
    assert!(gone.body["place"].is_null(), "{}", gone.text);
    let point = json!({
        "shape": "point", "revision": rev, "traces": [3.0, 3.0], "samples": [2.0, 2.0],
    });
    let again = send_patch(
        &app,
        &uri,
        json!({"text": "What is that?", "place": point}),
        &operator,
    )
    .await;
    assert_eq!(again.body["place"]["shape"], "point", "{}", again.text);

    // A blind post can point too, and its author sees where.
    let flag = say(
        &app,
        THREAD,
        json!({"text": "Gap here", "place": box_on(&rev)}),
        &picker,
    )
    .await;
    assert_eq!(flag.status, StatusCode::CREATED, "{}", flag.text);
    let own = get(&app, THREAD, Some(&picker)).await;
    assert_eq!(texts(&own), ["Gap here"]);
    assert_eq!(
        saying(&own, "Gap here")["place"]["current"]["status"],
        "current"
    );

    // Deleting an entry deletes where it was.
    assert_eq!(
        delete(&app, &uri, Some(&operator)).await.status,
        StatusCode::NO_CONTENT
    );
    let after = get(&app, THREAD, Some(&operator)).await;
    assert!(saying(&after, "")["place"].is_null(), "{}", after.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_place_that_makes_no_sense_is_refused_and_nothing_is_posted() {
    let (_dir, app) = app(AccessOptions::default());
    let [_, operator, ..] = sessions(&app).await;
    let rev = revision(&app, &operator).await;
    let with = |key: &str, value: Value| {
        let mut place = box_on(&rev);
        place[key] = value;
        place
    };
    let display = |key: &str, value: Value| {
        let mut display = json!({
            "profile": "default", "x_scale": 1.0, "topographic": false,
            "contrast": 0.0, "brightness": 0.0,
        });
        display[key] = value;
        with("display", display)
    };
    let bad = StatusCode::BAD_REQUEST;
    for (thread, place, status, code) in [
        (
            THREAD,
            with("traces", json!([10.0, 40.0])),
            bad,
            "invalid_place",
        ),
        (
            THREAD,
            with("traces", json!([20.0, 10.0])),
            bad,
            "invalid_place",
        ),
        (THREAD, with("shape", json!("point")), bad, "invalid_place"),
        (THREAD, display("x_scale", json!(3.0)), bad, "invalid_place"),
        (
            THREAD,
            display("contrast", json!(9.0)),
            bad,
            "invalid_place",
        ),
        (
            THREAD,
            display("profile", json!("nope")),
            bad,
            "unknown_render_profile",
        ),
        (
            THREAD,
            with("revision", json!("0123456789abcdef")),
            StatusCode::CONFLICT,
            "revision_mismatch",
        ),
        (
            "/api/v1/notes/threads/project",
            box_on(&rev),
            bad,
            "invalid_place",
        ),
    ] {
        let refused = say(
            &app,
            thread,
            json!({"text": "x", "place": place}),
            &operator,
        )
        .await;
        assert_eq!(refused.status, status, "{place}: {}", refused.text);
        assert_eq!(refused.body["error"]["code"], code, "{place}");
    }
    assert!(texts(&get(&app, THREAD, Some(&operator)).await).is_empty());
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_place_follows_its_data_through_reprocessing() {
    let (_dir, app) = app(AccessOptions::default());
    let [admin, operator, ..] = sessions(&app).await;
    let first = revision(&app, &operator).await;
    say(
        &app,
        THREAD,
        json!({"text": "Here", "place": box_on(&first)}),
        &operator,
    )
    .await;

    // The same grid: carried to the same place.
    let same = replace(
        &app,
        "line-01",
        reprocessed("2026-02-01T00:00:00Z", false),
        &admin,
    )
    .await;
    assert_eq!(same.status, StatusCode::OK, "{}", same.text);
    let place = saying(&get(&app, THREAD, Some(&operator)).await, "Here")["place"].clone();
    assert_eq!(place["revision"], first);
    let current = &place["current"];
    assert_eq!(current["status"], "carried", "{place}");
    assert_eq!(current["revision"], revision(&app, &operator).await);
    let traces = current["traces"][0].as_f64().unwrap();
    assert!((traces - 10.0).abs() < 1e-6, "{place}");

    // Without the zero correction the file starts ten samples earlier and
    // ends before the box: it is nowhere here, and says so.
    let earlier = replace(
        &app,
        "line-01",
        reprocessed("2026-03-01T00:00:00Z", true),
        &admin,
    )
    .await;
    assert_eq!(earlier.status, StatusCode::OK, "{}", earlier.text);
    let thread = get(&app, THREAD, Some(&operator)).await;
    let current = saying(&thread, "Here")["place"]["current"].clone();
    assert_eq!(current["status"], "outside", "{current}");
    assert!(current["traces"].is_null() && current["message"].is_string());

    // What was marked is untouched, so a later revision has it back.
    let back = replace(
        &app,
        "line-01",
        reprocessed("2026-04-01T00:00:00Z", false),
        &admin,
    )
    .await;
    assert_eq!(back.status, StatusCode::OK, "{}", back.text);
    let thread = get(&app, THREAD, Some(&operator)).await;
    let place = saying(&thread, "Here")["place"].clone();
    assert_eq!(place["current"]["status"], "carried", "{place}");
    assert_eq!(place["traces"], json!([10.0, 20.5]));

    // Listings over several threads name it without placing it.
    let recent = get(&app, "/api/v1/notes/recent", Some(&operator)).await;
    let entry = recent.body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| &item["entry"])
        .find(|entry| entry["text"] == "Here")
        .unwrap();
    assert_eq!(entry["place"]["shape"], "extent");
    assert!(entry["place"]["current"].is_null(), "{entry}");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_place_survives_a_rename_and_the_archive() {
    let (_dir, app) = app(AccessOptions::default());
    let [admin, operator, ..] = sessions(&app).await;
    let rev = revision(&app, &operator).await;
    say(
        &app,
        THREAD,
        json!({"text": "Here", "place": box_on(&rev)}),
        &operator,
    )
    .await;
    let removed = delete(&app, "/api/v1/datasets/line-01", Some(&admin)).await;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.text);
    let archive = get(&app, "/api/v1/notes/archive", Some(&admin)).await;
    let removal = archive.body["archived"][0]["removal"].as_str().unwrap();
    super::access_tests::post_bytes(
        &app,
        "/api/v1/datasets?filename=line-01.nc",
        reprocessed("2026-05-01T00:00:00Z", false),
        Some(&admin),
    )
    .await;
    let restored = post(
        &app,
        &format!("/api/v1/notes/archive/line-01/{removal}/restore"),
        &json!({}),
        Some(&admin),
    )
    .await;
    assert_eq!(restored.status, StatusCode::NO_CONTENT, "{}", restored.text);

    post(
        &app,
        "/api/v1/datasets/line-01/copy",
        &json!({"to": "line-one"}),
        Some(&admin),
    )
    .await;
    let moved = post(
        &app,
        "/api/v1/datasets/line-01/transfer",
        &json!({"to": "line-one", "remove_source": true}),
        Some(&admin),
    )
    .await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.text);
    let thread = get(
        &app,
        "/api/v1/notes/threads/radargram:line-one",
        Some(&operator),
    )
    .await;
    let current = saying(&thread, "Here")["place"]["current"].clone();
    assert_eq!(current["status"], "carried", "{current}");
    let last = current["traces"][1].as_f64().unwrap();
    assert!((last - 20.5).abs() < 1e-6, "{current}");
}
