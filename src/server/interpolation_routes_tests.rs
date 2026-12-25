//! HTTP-level tests for outlines and interpolation.
//!
//! What a surface looks like is tested in [`crate::spatial`]. These are about
//! what goes into one: above all that it never shows a picker what somebody
//! else picked, since a surface gives that away as well as a line does.

use axum::http::StatusCode;
use axum::Router;
use serde_json::{json, Value};

use super::access_tests::{activated, delete, get, post, put};
use super::derived_routes_tests::{app_with_picks, derived_set};
use super::test_support::{password_hash, sign_in};
use crate::project::roles::{DownloadScope, Role};

/// The sample interval in depth of the radargram of [`app_with_picks`].
const DEPTH: f64 = 0.02;

/// Two squares side by side: the radargram is on the western one.
fn squares() -> Value {
    let square = |name: &str, west: f64, east: f64| {
        json!({
            "type": "Feature",
            "properties": {"name": name},
            "geometry": {"type": "Polygon", "coordinates": [[
                [west, 77.99], [east, 77.99], [east, 78.01], [west, 78.01], [west, 77.99],
            ]]},
        })
    };
    json!({
        "type": "FeatureCollection",
        "features": [square("Vestbreen", 14.95, 15.02), square("Austbreen", 15.02, 15.09)],
    })
}

const OUTLINE: &str = "/api/v1/outlines/squares?name=Squares&filename=squares.geojson";

/// Settings for a radargram of 40 m, too short to fit anything to.
fn settings(more: Value) -> Value {
    let mut all = json!({
        "outline": "squares", "edge": {"kind": "limit"},
        "method": "kriging", "cell": 50.0, "range": 500.0,
    });
    for (key, value) in more.as_object().unwrap() {
        all[key] = value.clone();
    }
    all
}

/// Alice picked at sample 2, Bob at 4, and an operator made an item of the
/// median and added [`squares`].
async fn ready() -> (tempfile::TempDir, Router) {
    let hash = password_hash();
    let (dir, app) = app_with_picks(
        vec![
            activated("alice", Role::Picker, DownloadScope::Results, &hash),
            activated("bob", Role::Picker, DownloadScope::None, &hash),
            activated("op", Role::Operator, DownloadScope::Results, &hash),
            activated("boss", Role::Admin, DownloadScope::Picks, &hash),
        ],
        &[("alice", 2.0), ("bob", 4.0)],
    );
    let op = sign_in(&app, "op").await;
    let items = derived_set(json!([{
        "id": "bed_median", "name": "Bed", "expression": "median(bed)",
        "unit": "meters", "scope": "project",
    }]));
    let made = put(&app, "/api/v1/derived", &items, Some(&op)).await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.text);
    let added = put(&app, OUTLINE, &squares(), Some(&op)).await;
    assert_eq!(added.status, StatusCode::OK, "{}", added.text);
    assert_eq!(added.body["polygons"], 2);
    (dir, app)
}

async fn interpolate(app: &Router, session: &str, more: Value) -> super::test_support::Response {
    post(app, "/api/v1/interpolation", &settings(more), Some(session)).await
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_surface_shows_a_picker_only_their_own_picks() {
    let (_dir, app) = ready().await;
    let alice = sign_in(&app, "alice").await;
    let op = sign_in(&app, "op").await;
    for what in [
        json!({"item": "bed_median"}),
        json!({"expression": "median(bed)"}),
    ] {
        let answer = interpolate(&app, &alice, what).await;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.text);
        let mean = answer.body["mean"].as_f64().unwrap();
        assert!((mean - 2.0 * DEPTH).abs() < 1e-3, "{mean}");
        for value in answer.body["lines"][0]["values"].as_array().unwrap() {
            assert!((value[2].as_f64().unwrap() - 2.0 * DEPTH).abs() < 1e-3);
        }
    }
    let answer = interpolate(&app, &op, json!({"item": "bed_median"})).await;
    let mean = answer.body["mean"].as_f64().unwrap();
    assert!((mean - 3.0 * DEPTH).abs() < 1e-3, "{mean}");
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn interpolating_needs_the_results_scope_and_adding_an_outline_an_operator() {
    let (_dir, app) = ready().await;
    let alice = sign_in(&app, "alice").await;
    let bob = sign_in(&app, "bob").await;
    let refused = interpolate(&app, &bob, json!({"item": "bed_median"})).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
    let refused = put(&app, OUTLINE, &squares(), Some(&alice)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
    let refused = delete(&app, "/api/v1/outlines/squares", Some(&alice)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn polygons_are_those_with_values_unless_chosen() {
    let (_dir, app) = ready().await;
    let op = sign_in(&app, "op").await;
    let item = json!({"item": "bed_median"});
    let answer = interpolate(&app, &op, item.clone()).await;
    assert_eq!(answer.body["polygons"], json!([0]), "{}", answer.text);

    let mut filtered = item.clone();
    filtered["filter"] = json!("name == \"Austbreen\"");
    let answer = interpolate(&app, &op, filtered).await;
    // It is there, but nobody has measured it.
    assert!(answer.status.is_client_error(), "{}", answer.text);

    let mut unknown = item;
    unknown["polygons"] = json!([7]);
    let answer = interpolate(&app, &op, unknown).await;
    assert_eq!(
        answer.body["error"]["code"], "no_polygons",
        "{}",
        answer.text
    );
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn an_outline_is_listed_read_and_deleted() {
    let (_dir, app) = ready().await;
    let op = sign_in(&app, "op").await;
    let listed = get(&app, "/api/v1/outlines", Some(&op)).await;
    assert_eq!(
        listed.body["outlines"][0]["name"], "Squares",
        "{}",
        listed.text
    );
    let read = get(&app, "/api/v1/outlines/squares", Some(&op)).await;
    assert_eq!(read.body["features"][1]["properties"]["name"], "Austbreen");
    let gone = delete(&app, "/api/v1/outlines/squares", Some(&op)).await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT, "{}", gone.text);
    let answer = interpolate(&app, &op, json!({"item": "bed_median"})).await;
    assert_eq!(answer.status, StatusCode::NOT_FOUND, "{}", answer.text);
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn the_page_says_what_is_missing_and_the_file_is_a_tiff() {
    let (_dir, app) = ready().await;
    let bob = sign_in(&app, "bob").await;
    let alice = sign_in(&app, "alice").await;
    let page = get(&app, "/interpolation", Some(&bob)).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    assert!(page.text.contains("download scope"), "{}", page.text);
    let page = get(&app, "/interpolation", Some(&alice)).await;
    assert!(page.text.contains("interpolation-map"), "{}", page.text);
    // A picker cannot add an outline, so is not offered to.
    assert!(!page.text.contains("add-outline"), "{}", page.text);

    let body = json!({"settings": settings(json!({"item": "bed_median"}))});
    let file = post(&app, "/api/v1/interpolation/geotiff", &body, Some(&alice)).await;
    assert_eq!(file.status, StatusCode::OK, "{}", file.text);
    assert!(file.text.starts_with("II*"));
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_surface_can_be_of_a_part_of_the_outline() {
    let (_dir, app) = ready().await;
    let op = sign_in(&app, "op").await;
    let whole = interpolate(&app, &op, json!({"item": "bed_median"})).await;
    let area = |answer: &super::test_support::Response| {
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.text);
        answer.body["area"].as_f64().unwrap()
    };
    // The outline is of some 1.6 km by 2.2 km, and the radargram of 40 m.
    assert!(area(&whole) > 3e6);
    assert!(whole.body["resolution"]["cell"].as_f64().unwrap() > 0.0);
    let near = json!({"item": "bed_median", "domain": {"kind": "near_lines", "distance": 200.0}});
    let near = interpolate(&app, &op, near).await;
    assert!((1.2e5..1.7e5).contains(&area(&near)), "{}", area(&near));

    // About 230 m by 220 m, and the same as another outline of the project.
    let ring = json!([
        [14.995, 77.999],
        [15.005, 77.999],
        [15.005, 78.001],
        [14.995, 78.001]
    ]);
    let drawn = json!({"item": "bed_median", "domain": {"kind": "drawn", "ring": ring}});
    let drawn = interpolate(&app, &op, drawn).await;
    assert!((4.5e4..6e4).contains(&area(&drawn)), "{}", area(&drawn));
    let mut closed = ring.as_array().unwrap().clone();
    closed.push(closed[0].clone());
    let added = put(
        &app,
        "/api/v1/outlines/part?name=Part&filename=part.geojson",
        &json!({"type": "Polygon", "coordinates": [closed]}),
        Some(&op),
    )
    .await;
    assert_eq!(added.status, StatusCode::OK, "{}", added.text);
    let part = json!({"item": "bed_median", "domain": {"kind": "outline", "outline": "part"}});
    assert_eq!(area(&interpolate(&app, &op, part).await), area(&drawn));

    for (domain, code) in [
        (
            json!({"kind": "drawn", "ring": [[15.0, 78.0], [15.1, 78.0]]}),
            "invalid_domain",
        ),
        (
            json!({"kind": "near_lines", "distance": 0.0}),
            "invalid_setting",
        ),
        (
            json!({"kind": "outline", "outline": "none"}),
            "no_such_outline",
        ),
        (
            json!({"kind": "drawn", "ring": [[16.0, 78.0], [16.1, 78.0], [16.0, 78.1]]}),
            "interpolation_failed",
        ),
    ] {
        let refused = interpolate(&app, &op, json!({"item": "bed_median", "domain": domain})).await;
        assert_eq!(refused.body["error"]["code"], code, "{}", refused.text);
    }
}

const MAPS: &str = "/api/v1/interpolation/maps";

async fn save(app: &Router, session: &str, name: &str) -> super::test_support::Response {
    let body = json!({"name": name, "settings": settings(json!({"item": "bed_median"}))});
    post(app, MAPS, &body, Some(session)).await
}

async fn patch(
    app: &Router,
    uri: &str,
    body: Value,
    session: &str,
) -> super::test_support::Response {
    super::test_support::send(
        app,
        super::access_tests::request("PATCH", uri, Some(session))
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap(),
    )
    .await
}

/// A map gives away the picks it is made of.
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_saved_map_is_its_makers_and_the_operators_until_it_is_shared() {
    let (_dir, app) = ready().await;
    let hash = "/api/v1/interpolation/maps/bed";
    let alice = sign_in(&app, "alice").await;
    let bob = sign_in(&app, "bob").await;
    let op = sign_in(&app, "op").await;
    let saved = save(&app, &alice, "Bed").await;
    assert_eq!(saved.status, StatusCode::CREATED, "{}", saved.text);
    assert_eq!(saved.body["id"], "bed");
    assert!(saved.body["bytes"].as_u64().unwrap() > 1000);
    // Bob may pick, but not take results away.
    let refused = save(&app, &bob, "Bed").await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);

    let count = |list: &super::test_support::Response| list.body["maps"].as_array().unwrap().len();
    assert_eq!(count(&get(&app, MAPS, Some(&alice)).await), 1);
    assert_eq!(count(&get(&app, MAPS, Some(&bob)).await), 0);
    let all = get(&app, MAPS, Some(&op)).await;
    assert_eq!(count(&all), 1);
    // The operator sees how much there is, none of which is theirs.
    assert_eq!(all.body["bytes"], all.body["maps"][0]["bytes"]);
    assert_eq!(
        (&all.body["own_bytes"], &all.body["allowance"]),
        (&json!(0), &Value::Null)
    );
    assert_eq!(
        delete(&app, hash, Some(&bob)).await.status,
        StatusCode::NOT_FOUND
    );

    let shared = patch(&app, hash, json!({"shared": true}), &alice).await;
    assert_eq!(shared.status, StatusCode::OK, "{}", shared.text);
    let list = get(&app, MAPS, Some(&bob)).await;
    assert_eq!(list.body["maps"][0]["may_change"], false, "{}", list.text);
    // To see it is not to own it.
    for refused in [
        delete(&app, hash, Some(&bob)).await,
        patch(&app, hash, json!({"name": "Mine"}), &bob).await,
    ] {
        assert_eq!(
            refused.body["error"]["code"], "not_your_map",
            "{}",
            refused.text
        );
    }
    let gone = delete(&app, hash, Some(&op)).await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT, "{}", gone.text);
    assert_eq!(count(&get(&app, MAPS, Some(&alice)).await), 0);
}

/// Whether two answers say the same, but for the last digit of a number, which
/// reading it from JSON may change. Not `assert_eq`, whose message would be
/// the whole picture twice.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => {
            let (a, b) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            (a - b).abs() <= 1e-12 * a.abs().max(b.abs())
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(k, v)| b.get(k).is_some_and(|b| same(v, b)))
        }
        _ => a == b,
    }
}

#[tokio::test]
#[serial_test::serial(netcdf)]
async fn a_saved_map_stays_as_it_was_and_says_when_the_picks_have_changed() {
    let (dir, app) = ready().await;
    let alice = sign_in(&app, "alice").await;
    let op = sign_in(&app, "op").await;
    let live = interpolate(&app, &alice, json!({"item": "bed_median"})).await;
    save(&app, &alice, "Bed").await;
    let uri = format!("{MAPS}/bed");
    let opened = get(&app, &uri, Some(&alice)).await;
    assert_eq!(opened.status, StatusCode::OK, "{}", opened.text);
    // Drawn from the files, it is what was drawn before there were any.
    assert!(same(&opened.body["surface"], &live.body));
    assert_eq!(opened.body["changed"], false);
    // An operator with only `results` may not see one person's picks, and the
    // administrator's median is of other picks than hers.
    let refused = get(&app, &uri, Some(&op)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
    let refused = get(&app, &format!("{uri}/geotiff"), Some(&op)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
    let boss = sign_in(&app, "boss").await;
    let theirs = get(&app, &uri, Some(&boss)).await;
    assert_eq!(theirs.status, StatusCode::OK, "{}", theirs.text);
    assert_eq!(theirs.body["changed"], Value::Null);
    let file = get(
        &app,
        &format!("{uri}/geotiff?uncertainty=true"),
        Some(&alice),
    )
    .await;
    assert!(file.text.starts_with("II*"));

    // The settings can be sent back as they are.
    let again = post(
        &app,
        "/api/v1/interpolation",
        &opened.body["settings"],
        Some(&alice),
    )
    .await;
    assert!(same(&again.body, &live.body));

    let picks =
        super::access_tests::data(dir.path()).join("interpretations/line-01/alice.gprinterp.json");
    let text = std::fs::read_to_string(&picks).unwrap();
    std::fs::write(&picks, text.replace("2.0", "3.0")).unwrap();
    let opened = get(&app, &uri, Some(&alice)).await;
    assert_eq!(opened.body["changed"], true, "{}", opened.text);
    assert!(same(&opened.body["surface"], &live.body));
}

/// A cell of nothing is refused with one that would do, and a full project
/// before anything is written.
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn neither_a_tiny_cell_nor_many_maps_can_fill_the_server() {
    let (dir, app) = ready().await;
    let op = sign_in(&app, "op").await;
    let alice = sign_in(&app, "alice").await;
    for cell in [5e-9, 1e-3] {
        let body = json!({"item": "bed_median", "cell": cell});
        let refused = interpolate(&app, &alice, body.clone()).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.text);
        assert!(refused.text.contains("is the finest"), "{}", refused.text);
        let body = json!({"name": "Fine", "settings": settings(body)});
        let refused = post(&app, MAPS, &body, Some(&alice)).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.text);
    }

    // As if she had saved up to a little below what she may.
    save(&app, &alice, "Bed").await;
    let maps = super::access_tests::data(dir.path()).join("maps");
    let big = std::fs::OpenOptions::new()
        .write(true)
        .open(maps.join("bed/values.tif"))
        .unwrap();
    big.set_len(250 * 1024 * 1024 - 1000).unwrap();
    let full = save(&app, &alice, "One more").await;
    assert_eq!(full.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", full.text);
    assert_eq!(full.body["error"]["code"], "maps_full");
    // It is hers that are full.
    assert_eq!(save(&app, &op, "Bed").await.body["id"], "bed-2");

    let boss = sign_in(&app, "boss").await;
    let limit = json!({"max_bytes": 1000});
    let limit = put(&app, "/api/v1/settings", &limit, Some(&boss)).await;
    assert_eq!(limit.status, StatusCode::OK, "{}", limit.text);
    let full = save(&app, &op, "Another").await;
    assert_eq!(full.body["error"]["code"], "project_full", "{}", full.text);
    let kept: Vec<_> = std::fs::read_dir(&maps).unwrap().collect();
    assert_eq!(kept.len(), 2);
}

/// Releasing what everyone picked is an administrator's decision, and a map is
/// not a way around it.
#[tokio::test]
#[serial_test::serial(netcdf)]
async fn only_an_administrator_shares_a_map_of_picks_that_are_not_released() {
    let (_dir, app) = ready().await;
    let alice = sign_in(&app, "alice").await;
    let op = sign_in(&app, "op").await;
    let boss = sign_in(&app, "boss").await;
    save(&app, &alice, "Hers").await;
    save(&app, &op, "Everyones").await;
    let share = json!({"shared": true});
    for name in ["hers", "everyones"] {
        let uri = format!("{MAPS}/{name}");
        let refused = patch(&app, &uri, share.clone(), &op).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);
        assert_eq!(refused.body["error"]["code"], "sharing_needs_admin");
        // Tidying up is still an operator's.
        let renamed = patch(&app, &uri, json!({"name": "Renamed"}), &op).await;
        assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.text);
        let shared = patch(&app, &uri, share.clone(), &boss).await;
        assert_eq!(shared.status, StatusCode::OK, "{}", shared.text);
    }
    let body = json!({
        "name": "At once", "shared": true, "settings": settings(json!({"item": "bed_median"})),
    });
    let refused = post(&app, MAPS, &body, Some(&op)).await;
    assert_eq!(
        refused.body["error"]["code"], "sharing_needs_admin",
        "{}",
        refused.text
    );
    // Once it is released, it is for everyone.
    let items = derived_set(json!([{
        "id": "bed_median", "name": "Bed", "expression": "median(bed)",
        "unit": "meters", "scope": "project", "audience": "released",
    }]));
    let released = put(&app, "/api/v1/derived", &items, Some(&boss)).await;
    assert_eq!(released.status, StatusCode::OK, "{}", released.text);
    let shared = post(&app, MAPS, &body, Some(&op)).await;
    assert_eq!(shared.status, StatusCode::CREATED, "{}", shared.text);
    // Then anyone can tell whether it is still the same.
    let opened = get(&app, &format!("{MAPS}/at-once"), Some(&alice)).await;
    assert_eq!(opened.body["changed"], false, "{}", opened.text);
}
