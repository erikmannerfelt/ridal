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
