//! Embedded frontend assets (#120): production must not require a
//! separate Node dev server or an assets directory alongside the binary.

use std::sync::OnceLock;

use axum::extract::Request;
use axum::http::{header, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

/// One embedded asset's response, with an `ETag` of its contents.
///
/// `no-cache` makes the browser ask before reusing a copy, so a new build
/// is picked up on the next load; the `ETag` is what lets that question be
/// answered with an empty 304 ([`not_modified`]) rather than the whole
/// file again. Without one a catalog page fetched some 600 kB of scripts
/// and styles on every load. Weak, because the compression layer may
/// change the bytes on the wire and not their meaning.
fn embedded(
    bytes: &'static [u8],
    content_type: &'static str,
    etag: &'static OnceLock<String>,
) -> Response {
    let etag = etag.get_or_init(|| format!("W/\"{}\"", &blake3::hash(bytes).to_hex()[..20]));
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-cache"),
            (header::ETAG, etag.as_str()),
        ],
        bytes,
    )
        .into_response()
}

/// Answer a request whose `If-None-Match` names the response's own `ETag`
/// with `304 Not Modified` and no body.
///
/// Layered on the static routes only. Weak comparison, as RFC 9110 asks of
/// `If-None-Match`: a `W/` prefix on either side is ignored.
pub async fn not_modified(request: Request, next: Next) -> Response {
    let wanted = request.headers().get(header::IF_NONE_MATCH).cloned();
    let response = next.run(request).await;
    let (Some(wanted), Some(etag)) = (wanted, response.headers().get(header::ETAG)) else {
        return response;
    };
    let opaque = |tag: &str| tag.trim().trim_start_matches("W/").to_string();
    let (Ok(wanted), Ok(etag)) = (wanted.to_str(), etag.to_str()) else {
        return response;
    };
    let matches = wanted
        .split(',')
        .any(|tag| tag.trim() == "*" || opaque(tag) == opaque(etag));
    if !response.status().is_success() || !matches {
        return response;
    }
    let mut not_modified = StatusCode::NOT_MODIFIED.into_response();
    for name in [header::ETAG, header::CACHE_CONTROL] {
        if let Some(value) = response.headers().get(&name) {
            not_modified.headers_mut().insert(name, value.clone());
        }
    }
    not_modified
}

/// Embed and serve one asset. `$path` is relative to `src/server/assets/`.
///
/// Note the `vendor/` prefix is written out at each call site rather than
/// baked into the macro: `scripts/vendor_leaflet.sh` does `rm -rf` on
/// `assets/vendor/`, so first-party files must live *outside* it or they
/// are silently deleted on the next Leaflet refresh.
macro_rules! embedded_asset {
    ($fn_name:ident, $path:literal, $content_type:literal) => {
        pub async fn $fn_name() -> Response {
            static ETAG: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            embedded(
                include_bytes!(concat!("assets/", $path)),
                $content_type,
                &ETAG,
            )
        }
    };
}

/// Like `embedded_asset!`, but for a path relative to the repo root
/// rather than `src/server/assets/` -- for `images/logo.{svg,png}`, which
/// live at the repo root (not under `assets/`) and must not move under
/// `assets/vendor/`, since `scripts/vendor_leaflet.sh` does `rm -rf` on
/// that directory.
macro_rules! embedded_repo_asset {
    ($fn_name:ident, $path:literal, $content_type:literal) => {
        pub async fn $fn_name() -> Response {
            static ETAG: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            embedded(
                include_bytes!(concat!("../../", $path)),
                $content_type,
                &ETAG,
            )
        }
    };
}

// Third-party, managed by scripts/vendor_leaflet.sh -- do not edit by hand.
embedded_asset!(leaflet_js, "vendor/leaflet.js", "text/javascript");
embedded_asset!(leaflet_css, "vendor/leaflet.css", "text/css");
embedded_asset!(marker_icon, "vendor/images/marker-icon.png", "image/png");
embedded_asset!(
    marker_icon_2x,
    "vendor/images/marker-icon-2x.png",
    "image/png"
);
embedded_asset!(
    marker_shadow,
    "vendor/images/marker-shadow.png",
    "image/png"
);
embedded_asset!(layers_png, "vendor/images/layers.png", "image/png");
embedded_asset!(layers_2x_png, "vendor/images/layers-2x.png", "image/png");

// First-party. `app.js` is shared; `index.js`/`viewer.js` are the
// per-page scripts, extracted from their templates so page logic is
// ordinary static JS rather than something only reachable through
// minijinja. The templates keep only what must be interpolated.
embedded_asset!(app_css, "app.css", "text/css");
// The components pages are moving to, and the page that shows them all
// (docs/project/gui-design.md).
embedded_asset!(ui_css, "ui.css", "text/css");
embedded_asset!(
    components_html,
    "components.html",
    "text/html; charset=utf-8"
);
embedded_asset!(components_js, "components.js", "text/javascript");
embedded_asset!(app_js, "app.js", "text/javascript");
embedded_asset!(index_js, "index.js", "text/javascript");
embedded_asset!(viewer_js, "viewer.js", "text/javascript");
embedded_asset!(layers_js, "layers.js", "text/javascript");
embedded_asset!(process_js, "process.js", "text/javascript");
embedded_asset!(radargram_edit_js, "radargram_edit.js", "text/javascript");
embedded_asset!(processing_js, "processing.js", "text/javascript");
embedded_asset!(ingest_js, "ingest.js", "text/javascript");
embedded_asset!(settings_js, "settings.js", "text/javascript");
embedded_asset!(site_js, "site.js", "text/javascript");
embedded_asset!(login_js, "login.js", "text/javascript");
embedded_asset!(picker_js, "picker.js", "text/javascript");
embedded_asset!(panel_js, "panel.js", "text/javascript");
embedded_asset!(figure_js, "figure.js", "text/javascript");
embedded_asset!(profile_editor_js, "profile_editor.js", "text/javascript");
embedded_asset!(notes_js, "notes.js", "text/javascript");
embedded_asset!(note_places_js, "note_places.js", "text/javascript");

// Repo-root, first-party. Shown beside the "Ridal" wordmark in the shared
// header (base.html.jinja); logo.png doubles as the favicon.
embedded_repo_asset!(logo_svg, "images/logo.svg", "image/svg+xml");
embedded_repo_asset!(favicon, "images/logo.png", "image/png");

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_asset_the_browser_has_is_not_sent_again() {
        use tower::ServiceExt;
        let get = |etag: Option<&str>| {
            let mut request = axum::http::Request::get("/static/index.js");
            if let Some(etag) = etag {
                request = request.header(header::IF_NONE_MATCH, etag);
            }
            crate::server::app::static_router()
                .oneshot(request.body(axum::body::Body::empty()).unwrap())
        };

        let first = get(None).await.unwrap();
        assert_eq!(first.status(), StatusCode::OK);
        let etag = first.headers()[header::ETAG].to_str().unwrap().to_string();
        assert!(etag.starts_with("W/\""), "{etag}");
        assert_eq!(first.headers()[header::CACHE_CONTROL], "no-cache");

        // Asked again with it, weak or strong, alone or in a list: 304 and
        // no body.
        for asked in [
            etag.clone(),
            etag.trim_start_matches("W/").to_string(),
            format!("\"other\", {etag}"),
        ] {
            let again = get(Some(&asked)).await.unwrap();
            assert_eq!(again.status(), StatusCode::NOT_MODIFIED, "{asked}");
            assert_eq!(again.headers()[header::ETAG], etag.as_str());
            let body = axum::body::to_bytes(again.into_body(), usize::MAX)
                .await
                .unwrap();
            assert!(body.is_empty());
        }
        // A copy from another build is sent the new one.
        let stale = get(Some("W/\"0000\"")).await.unwrap();
        assert_eq!(stale.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn leaflet_js_is_served_with_correct_content_type_and_is_nonempty() {
        let response = leaflet_js().await;
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/javascript"
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(!body.is_empty());
        assert!(body.starts_with(b"/* @preserve") || body.len() > 1000);
    }

    async fn body_of(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn app_css_defines_light_and_dark_token_sets() {
        let response = app_css().await;
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/css"
        );
        let css = body_of(response).await;

        // Pins the token contract cheaply: the whole theme is built on
        // these, and a dark override block is what makes
        // `color-scheme: light dark` an actual theme rather than a
        // declaration with light-only values behind it.
        for token in [
            "--color-bg",
            "--color-surface",
            "--color-text",
            "--color-border",
            "--color-accent",
            "--space-4",
            "--text-sm",
        ] {
            assert!(css.contains(token), "missing token {token}");
        }
        assert!(
            css.contains("prefers-color-scheme: dark"),
            "dark theme overrides must exist"
        );
    }

    #[tokio::test]
    async fn logo_svg_and_favicon_are_served_with_correct_content_types_and_are_nonempty() {
        let response = logo_svg().await;
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "image/svg+xml"
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(!body.is_empty());

        let response = favicon().await;
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "image/png"
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(!body.is_empty());
    }

    #[tokio::test]
    async fn app_js_defines_the_shared_constants_global() {
        let response = app_js().await;
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/javascript"
        );
        let js = body_of(response).await;
        assert!(js.contains("const RIDAL"));
        for key in [
            "trackColor",
            "siblingColor",
            "cursorColor",
            "basemap",
            "fetchJson",
            "reportError",
        ] {
            assert!(js.contains(key), "missing shared constant {key}");
        }
    }

    /// The built-in basemap is written twice -- in `basemaps.rs`, which
    /// every page is served from, and in `app.js`, as the fallback for a
    /// page carrying no basemap attribute at all.
    ///
    /// Only the second can go stale silently: a page would keep working,
    /// drawing different imagery than the project believes it offers, with
    /// nothing failing anywhere. Hence a test rather than a comment.
    #[test]
    fn the_built_in_matches_the_fallback_in_app_js() {
        let js = include_str!("assets/app.js");
        let built_in = crate::project::basemaps::built_in();
        for expected in [
            built_in.id.as_str(),
            built_in.name.as_str(),
            built_in.url.as_str(),
            built_in.attribution.as_deref().unwrap(),
        ] {
            assert!(
                js.contains(expected),
                "app.js's built-in fallback has drifted from basemaps.rs: it does \
                 not contain {expected:?}"
            );
        }
        assert!(
            js.contains(&format!("tile_size: {}", built_in.tile_size()))
                && js.contains(&format!("max_zoom: {}", built_in.max_zoom())),
            "app.js's built-in fallback must carry the same resolved tile size \
             and zoom as basemaps.rs"
        );
    }

    #[tokio::test]
    async fn page_scripts_are_served_and_contain_no_template_syntax() {
        // These were extracted out of their jinja templates; the whole
        // point is that they are now plain static assets. A stray `{{ }}`
        // would mean something template-dependent came along with them
        // and would reach the browser uninterpolated.
        for (name, response) in [
            ("index.js", index_js().await),
            ("viewer.js", viewer_js().await),
        ] {
            assert_eq!(
                response.headers().get(header::CONTENT_TYPE).unwrap(),
                "text/javascript",
                "{name}"
            );
            let js = body_of(response).await;
            assert!(!js.is_empty(), "{name} is empty");
            assert!(
                !js.contains("{{") && !js.contains("{%"),
                "{name} still contains template syntax"
            );
            // Both pages fetch through the shared wrapper rather than a
            // bare `.then(r => r.json())`, which discards the server's
            // error envelope.
            assert!(js.contains("RIDAL.fetchJson"), "{name} bypasses fetchJson");
            assert!(
                !js.contains("r.json()"),
                "{name} still has a bare fetch-and-parse"
            );
        }
    }

    /// No page script may render an error Ridal did not write as though
    /// it had (#248).
    ///
    /// Every route answers a failure with the same envelope (#120), so a
    /// failure carrying no envelope came from in front of Ridal -- in a
    /// served deployment, the reverse proxy the documentation recommends. The
    /// fallbacks used to read `Could not add it (${response.status}).`,
    /// which is how a proxy's 1 MB body limit reached a user as four
    /// characters and no way to act on them.
    ///
    /// A test rather than a comment because the failure is silent and the
    /// shape is easy to reintroduce: the next `||` fallback written by hand
    /// looks perfectly reasonable beside the others, and nothing breaks
    /// until somebody deploys behind a proxy and cannot say why.
    #[test]
    fn no_page_script_falls_back_to_a_bare_status_code() {
        for (name, js) in [
            ("index.js", include_str!("assets/index.js")),
            ("viewer.js", include_str!("assets/viewer.js")),
            ("picker.js", include_str!("assets/picker.js")),
            ("panel.js", include_str!("assets/panel.js")),
            ("process.js", include_str!("assets/process.js")),
            (
                "radargram_edit.js",
                include_str!("assets/radargram_edit.js"),
            ),
            ("figure.js", include_str!("assets/figure.js")),
            (
                "profile_editor.js",
                include_str!("assets/profile_editor.js"),
            ),
            ("layers.js", include_str!("assets/layers.js")),
            ("processing.js", include_str!("assets/processing.js")),
            ("settings.js", include_str!("assets/settings.js")),
            ("login.js", include_str!("assets/login.js")),
            ("site.js", include_str!("assets/site.js")),
            ("note_places.js", include_str!("assets/note_places.js")),
            ("notes.js", include_str!("assets/notes.js")),
        ] {
            // The envelope-or-fallback shape. What follows `||` must be
            // the shared message, not a hand-written status string.
            //
            // Scanned by byte offset rather than line by line: the operand
            // often wraps onto the next line, and a per-line check silently
            // passes over exactly the ones that do.
            for (offset, _) in js.match_indices("error?.message ||") {
                let tail = &js[offset..];
                let operand = &tail[..tail.len().min(120)];
                assert!(
                    operand.contains("RIDAL.upstreamMessage"),
                    "{name}:{} falls back to its own message instead of \
                     RIDAL.upstreamMessage, so a failure written by a proxy \
                     in front of Ridal would be shown as if Ridal wrote it: \
                     {operand:?}",
                    js[..offset].lines().count()
                );
            }
        }
    }

    /// `upstreamMessage` has to stay legible to the person who cannot fix
    /// it (#248).
    ///
    /// Whoever hits this is uploading a radargram and has no reason to know
    /// what a reverse proxy is, so the message carries three things that are
    /// easy to lose while editing the wording: that it is the server's setup
    /// and not their file, who to take it to, and the setting that person
    /// has to change. Without the last one the administrator gets a report
    /// they cannot act on either, which is the same dead end one step along.
    #[test]
    fn the_upstream_message_points_at_an_administrator() {
        let js = include_str!("assets/app.js");
        let start = js
            .find("upstreamMessage(status)")
            .expect("app.js must define RIDAL.upstreamMessage");
        let body = &js[start..];
        let body = &body[..body.find("\n  },").expect("unterminated method")];

        // The message is built by concatenating literals across several
        // lines, so no phrase in it is contiguous in the source. Joining the
        // literal contents is what lets the assertions below be about the
        // wording a user reads rather than about where the lines happen to
        // wrap -- otherwise reflowing the source breaks the test without
        // changing the message.
        let mut spoken = String::new();
        let mut quote: Option<char> = None;
        let mut previous = '\0';
        for character in body.chars() {
            match quote {
                Some(open) if character == open && previous != '\\' => quote = None,
                Some(_) => spoken.push(character),
                None if character == '"' || character == '`' => quote = Some(character),
                None => {}
            }
            previous = character;
        }
        let spoken = spoken.as_str();

        for expected in [
            // Not your fault. The helper is reached from saves and deletes
            // as well as uploads, so this cannot be phrased about a file.
            "not with anything you did",
            // Who can actually fix it.
            "administers this Ridal server",
            // What that person has to change -- nginx's 1 MB default is the
            // whole of #248.
            "client_max_body_size",
            // And, for the 413, that the obvious retries are a waste of
            // time. The 502 branch deliberately says the opposite, so this
            // must not be asserted for every status.
            "will not help",
        ] {
            assert!(
                spoken.contains(expected),
                "RIDAL.upstreamMessage no longer mentions {expected:?}"
            );
        }
    }

    /// The dark palette is written twice -- once for `prefers-color-scheme`
    /// and once for an explicit `data-theme="dark"` (#141) -- because CSS
    /// cannot share a declaration block between a media query and an
    /// attribute selector.
    ///
    /// Two copies drift. The failure would be quiet and half-visible: a
    /// token changed in one place leaves the people who chose dark looking
    /// at a page slightly different from the people whose device chose it
    /// for them.
    #[test]
    fn the_two_dark_theme_blocks_agree() {
        let css = strip_css_comments(include_str!("assets/app.css"));

        /// The `--token: value;` lines of the block starting at `marker`.
        fn tokens_after(css: &str, marker: &str) -> Vec<String> {
            let start = css
                .find(marker)
                .unwrap_or_else(|| panic!("app.css must contain a block starting with {marker:?}"))
                + marker.len();
            css[start..]
                .lines()
                .take_while(|line| !line.contains('}'))
                .map(str::trim)
                .filter(|line| line.starts_with("--"))
                .map(str::to_string)
                .collect()
        }

        let by_device = tokens_after(&css, ":root:not([data-theme=\"light\"]) {");
        let by_choice = tokens_after(&css, ":root[data-theme=\"dark\"] {");
        assert!(
            by_device.len() > 10,
            "the dark palette should be a full token set, found {by_device:?}"
        );
        assert_eq!(
            by_device, by_choice,
            "the dark palette must be identical whether the device asked for \
             it or the person did"
        );
    }

    /// The settings page derives an id from a display name, and shows the
    /// result while you type -- so the rule lives in `app.js` as a twin of
    /// `sanitize_to_slug` in `identity.rs`.
    ///
    /// A twin can drift, and this one would drift quietly: the page would
    /// keep working and simply store a different id than Ridal would derive
    /// for the same name. Rust cannot run the JavaScript, so this pins both
    /// halves of the contract it can reach -- the Rust rule by example, and
    /// the table and charset the JavaScript uses by inspection.
    #[test]
    fn the_browsers_slug_rule_mirrors_the_servers() {
        // The Rust side, by example. Accented letters are transliterated
        // rather than collapsed, which is the part most likely to be
        // dropped by a reimplementation.
        for (input, expected) in [
            ("Drønbreen ortofoto 2024", "dronbreen-ortofoto-2024"),
            ("Ålesund / Ærø", "aalesund-aero"),
            ("München Straße", "munchen-strasse"),
            ("Café Ñoño", "cafe-nono"),
        ] {
            assert_eq!(
                crate::identity::RadargramId::from_fallback(input)
                    .unwrap()
                    .as_str(),
                expected,
                "the Rust slug rule changed for {input:?}"
            );
        }

        // And the JavaScript side, by inspection.
        let js = include_str!("assets/app.js");
        assert!(js.contains("slugify"), "app.js must derive ids");
        for entry in [
            "\"ø\": \"o\"",
            "\"æ\": \"ae\"",
            "\"å\": \"aa\"",
            "\"ä\": \"a\"",
            "\"ü\": \"u\"",
            "\"ß\": \"ss\"",
            "\"ñ\": \"n\"",
        ] {
            assert!(
                js.contains(entry),
                "app.js's slug rule must transliterate as identity.rs does, \
                 missing {entry}"
            );
        }
        assert!(
            js.contains("/[a-z0-9_-]/"),
            "app.js's slug rule must keep the same charset as identity.rs"
        );
    }

    /// The derived-item and group editors derive an *identifier* (not a slug)
    /// from a display name, through a second `app.js` twin of
    /// `sanitize_to_identifier`. It had no guard at all before #186 and its
    /// table had already drifted narrower than the Rust rule.
    #[test]
    fn the_browsers_identifier_rule_mirrors_the_servers() {
        for (input, expected) in [
            ("Drønbreen", "dronbreen"),
            ("Ålesund", "alesund"),
            ("München Straße", "munchen_strasse"),
            ("Café Ñoño", "cafe_nono"),
        ] {
            assert_eq!(
                crate::identity::sanitize_to_identifier(input, &[]),
                expected,
                "the Rust identifier rule changed for {input:?}"
            );
        }

        let js = include_str!("assets/app.js");
        assert!(
            js.contains("function sanitizeIdentifier"),
            "app.js must derive identifiers"
        );
        for entry in [
            "å: \"a\"",
            "ä: \"a\"",
            "ö: \"o\"",
            "æ: \"ae\"",
            "ü: \"u\"",
            "ß: \"ss\"",
            "ñ: \"n\"",
            "ç: \"c\"",
        ] {
            assert!(
                js.contains(entry),
                "app.js's identifier rule must transliterate as identity.rs \
                 does, missing {entry}"
            );
        }
    }

    fn strip_css_comments(css: &str) -> String {
        let mut out = String::with_capacity(css.len());
        let mut rest = css;
        while let Some(start) = rest.find("/*") {
            out.push_str(&rest[..start]);
            match rest[start..].find("*/") {
                Some(end) => rest = &rest[start + end + 2..],
                None => return out,
            }
        }
        out.push_str(rest);
        out
    }

    /// `hidden` must win over any author `display` rule.
    ///
    /// The UA stylesheet's `[hidden] { display: none }` loses to any author
    /// rule that sets `display`, so an element carrying both `hidden` and a
    /// class like `.controls` (`display: flex`) stays visible *and
    /// clickable*. The picker's "Selected line" panel shipped that way: it
    /// was permanently on screen, and its Delete button -- with no
    /// selection -- ran `features.splice(null, 1)`, which coerces to index
    /// 0 and deletes the first line on every press.
    ///
    /// Nothing about the markup or the JavaScript looks wrong when this
    /// happens, which is why it is pinned here.
    #[test]
    fn hidden_beats_author_display_rules() {
        // Comments first: the explanation above the rule also mentions
        // `[hidden]`, and would otherwise be found instead of the rule.
        let css = strip_css_comments(include_str!("assets/app.css"));
        let rule = css
            .split('}')
            .find(|block| block.contains("[hidden]"))
            .expect("app.css must define a [hidden] rule");
        assert!(
            rule.contains("display") && rule.contains("none") && rule.contains("!important"),
            "the [hidden] rule must be `display: none !important`, or an author \
             `display` rule will keep a hidden element visible and clickable. Found: {rule}"
        );
    }

    /// Names declared at the top level of a classic script.
    ///
    /// A crude scan -- a declaration keyword in column zero -- which is
    /// exactly right for these files, since every nested declaration in
    /// them is indented.
    fn top_level_declarations(source: &str) -> Vec<String> {
        source
            .lines()
            .filter_map(|line| {
                let rest = ["const ", "let ", "var ", "function ", "class "]
                    .iter()
                    .find_map(|keyword| line.strip_prefix(keyword))?;
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                    .collect();
                (!name.is_empty()).then_some(name)
            })
            .collect()
    }

    /// The scripts each page loads, in load order. Must match
    /// `base.html.jinja` plus each template's `extrascript` block.
    fn page_bundles() -> Vec<(&'static str, Vec<(&'static str, &'static str)>)> {
        let app = ("app.js", include_str!("assets/app.js"));
        vec![
            (
                "index",
                vec![
                    app,
                    (
                        "radargram_edit.js",
                        include_str!("assets/radargram_edit.js"),
                    ),
                    ("index.js", include_str!("assets/index.js")),
                    ("notes.js", include_str!("assets/notes.js")),
                ],
            ),
            (
                "viewer",
                vec![
                    app,
                    ("viewer.js", include_str!("assets/viewer.js")),
                    ("picker.js", include_str!("assets/picker.js")),
                    ("panel.js", include_str!("assets/panel.js")),
                    ("process.js", include_str!("assets/process.js")),
                    (
                        "radargram_edit.js",
                        include_str!("assets/radargram_edit.js"),
                    ),
                    ("figure.js", include_str!("assets/figure.js")),
                    (
                        "profile_editor.js",
                        include_str!("assets/profile_editor.js"),
                    ),
                    ("note_places.js", include_str!("assets/note_places.js")),
                    ("notes.js", include_str!("assets/notes.js")),
                ],
            ),
            (
                "layers",
                vec![app, ("layers.js", include_str!("assets/layers.js"))],
            ),
            (
                "processing",
                vec![app, ("processing.js", include_str!("assets/processing.js"))],
            ),
            (
                "settings",
                vec![app, ("settings.js", include_str!("assets/settings.js"))],
            ),
            (
                "login",
                vec![app, ("login.js", include_str!("assets/login.js"))],
            ),
            (
                "site",
                vec![app, ("site.js", include_str!("assets/site.js"))],
            ),
            (
                "site_settings",
                vec![app, ("site.js", include_str!("assets/site.js"))],
            ),
        ]
    }

    /// Two scripts on one page must not declare the same top-level name.
    ///
    /// Classic scripts share a single global scope, so a duplicated `const`
    /// is a `SyntaxError` that kills the *whole* later file -- silently,
    /// with no server-side symptom at all. This shipped once: `picker.js`
    /// declared `const CFG`, which `viewer.js` already did, and every
    /// picking control stopped working while the page still rendered
    /// perfectly. Hence a test rather than a convention.
    #[test]
    fn no_two_scripts_on_a_page_declare_the_same_global() {
        for (page, scripts) in page_bundles() {
            let mut seen: Vec<(String, &str)> = Vec::new();
            for (name, source) in scripts {
                for declaration in top_level_declarations(source) {
                    if let Some((_, first)) = seen.iter().find(|(d, _)| *d == declaration) {
                        panic!(
                            "the {page} page loads {first} and {name}, which both declare a \
                             top-level `{declaration}`. Classic scripts share one global \
                             scope, so {name} would fail to parse entirely. Wrap it in an \
                             IIFE, or rename the declaration."
                        );
                    }
                    seen.push((declaration, name));
                }
            }
        }
    }

    /// The scanner has to actually find declarations, or the test above
    /// passes by seeing nothing.
    #[test]
    fn the_declaration_scanner_finds_what_it_should() {
        let source = "const A = 1;\nlet b = 2;\nfunction c() {\n  const nested = 3;\n}\n";
        assert_eq!(top_level_declarations(source), vec!["A", "b", "c"]);
        assert!(
            top_level_declarations(include_str!("assets/viewer.js")).contains(&"CFG".to_string()),
            "viewer.js should declare a top-level CFG"
        );
    }

    /// picker.js runs beside viewer.js, which already occupies most of the
    /// obvious names, so it is wrapped in an IIFE and must stay that way.
    #[test]
    fn picker_declares_nothing_globally() {
        let declarations = top_level_declarations(include_str!("assets/picker.js"));
        assert!(
            declarations.is_empty(),
            "picker.js must stay inside its IIFE; found {declarations:?}"
        );
    }

    /// Project-scoped URLs must come from the page's base, not be spelled
    /// out (#214).
    ///
    /// The server writes `api_base`, `site_api_base` and `page_base` on the
    /// body, and `RIDAL.apiPath` / `RIDAL.siteApiPath` / `RIDAL.pagePath`
    /// build from them. That is what makes moving the routes under a project
    /// key -- or serving Ridal under a reverse-proxy subpath -- a server
    /// change rather than a hunt through every script and template. One
    /// hard-coded `/api/v1/...` or `/view/...` would keep pointing at the
    /// old root, and nothing would fail until the move.
    ///
    /// Server-level paths are not project-scoped and stay at the root:
    /// `/static`, `/favicon.ico`, `/login`, `/invite/`, and the site routes.
    /// The `/api/v1` literals in `app.js` are base *fallbacks* and carry no
    /// trailing slash, so they do not match.
    #[test]
    fn project_urls_are_built_from_the_page_base() {
        for (name, text) in [
            ("app.js", include_str!("assets/app.js")),
            ("index.js", include_str!("assets/index.js")),
            ("viewer.js", include_str!("assets/viewer.js")),
            ("picker.js", include_str!("assets/picker.js")),
            ("panel.js", include_str!("assets/panel.js")),
            ("process.js", include_str!("assets/process.js")),
            (
                "radargram_edit.js",
                include_str!("assets/radargram_edit.js"),
            ),
            ("figure.js", include_str!("assets/figure.js")),
            (
                "profile_editor.js",
                include_str!("assets/profile_editor.js"),
            ),
            ("layers.js", include_str!("assets/layers.js")),
            ("processing.js", include_str!("assets/processing.js")),
            ("settings.js", include_str!("assets/settings.js")),
            ("login.js", include_str!("assets/login.js")),
            ("site.js", include_str!("assets/site.js")),
            ("note_places.js", include_str!("assets/note_places.js")),
            ("notes.js", include_str!("assets/notes.js")),
            ("base.html.jinja", include_str!("templates/base.html.jinja")),
            (
                "index.html.jinja",
                include_str!("templates/index.html.jinja"),
            ),
            (
                "viewer.html.jinja",
                include_str!("templates/viewer.html.jinja"),
            ),
            (
                "layers.html.jinja",
                include_str!("templates/layers.html.jinja"),
            ),
            (
                "settings.html.jinja",
                include_str!("templates/settings.html.jinja"),
            ),
            (
                "login.html.jinja",
                include_str!("templates/login.html.jinja"),
            ),
            (
                "invite.html.jinja",
                include_str!("templates/invite.html.jinja"),
            ),
            (
                "error.html.jinja",
                include_str!("templates/error.html.jinja"),
            ),
            ("site.html.jinja", include_str!("templates/site.html.jinja")),
            (
                "site_settings.html.jinja",
                include_str!("templates/site_settings.html.jinja"),
            ),
        ] {
            for forbidden in [
                "/api/v1/",
                "\"/view/",
                "`/view/",
                "href=\"/view",
                "href=\"/layers",
                "href=\"/settings",
            ] {
                assert!(
                    !text.contains(forbidden),
                    "{name} hard-codes {forbidden}; build it from the page base \
                     (RIDAL.apiPath / siteApiPath / pagePath, or api_base / \
                     site_api_base / page_base in a template)"
                );
            }
        }
    }

    /// Every data table pans inside a `.table-scroll` wrapper (#295, #465).
    ///
    /// A table outside one widens the whole page on a phone, and nothing
    /// shows it on the wide screen a page is usually written on: the DEM
    /// list on the processing page went out that way beside two tables
    /// that had the wrapper. So a template's `layers-table` must open
    /// directly inside one, and a script must build its tables through
    /// `RIDAL.scrollingTable`, which adds both.
    ///
    /// The directories are read rather than listed, so a new page or script
    /// is checked without anyone remembering to add it here.
    #[test]
    fn every_data_table_scrolls_on_a_narrow_screen() {
        let server = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/server");
        let files = |dir: &str, suffix: &str| -> Vec<(String, String)> {
            let mut found: Vec<(String, String)> = std::fs::read_dir(server.join(dir))
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.to_string_lossy().ends_with(suffix))
                .map(|path| {
                    let name = path.file_name().unwrap().to_string_lossy().into_owned();
                    (name, std::fs::read_to_string(&path).unwrap())
                })
                .collect();
            found.sort();
            assert!(!found.is_empty(), "no {suffix} files in {dir}");
            found
        };

        for (name, html) in files("templates", ".html.jinja") {
            let lines: Vec<&str> = html.lines().collect();
            for (number, line) in lines.iter().enumerate() {
                if !(line.contains("<table") && line.contains("layers-table")) {
                    continue;
                }
                let before = lines[..number]
                    .iter()
                    .rev()
                    .map(|l| l.trim())
                    .find(|l| !l.is_empty());
                assert_eq!(
                    before,
                    Some(r#"<div class="table-scroll">"#),
                    "{name}:{} is a data table outside a .table-scroll, so it \
                     widens the page on a phone",
                    number + 1
                );
            }
        }

        // The helper is the one place allowed to make a table.
        let helper = |js: &str| -> Option<(usize, usize)> {
            let start = js.find("  scrollingTable(")?;
            let end = start + js[start..].find("\n  },\n")?;
            Some((start, end))
        };
        let mut helpers = 0;
        for (name, js) in files("assets", ".js") {
            let mut js = js;
            if let Some((start, end)) = helper(&js) {
                helpers += 1;
                js.replace_range(start..end, "");
            }
            for (number, line) in js.lines().enumerate() {
                let trimmed = line.trim();
                let makes_a_table = ["createElement(\"table\")", "createElement('table')"]
                    .iter()
                    .chain(&["el('table'", "el(\"table\""])
                    .any(|pattern| trimmed.contains(pattern))
                    // `el(` with its tag on the next line.
                    || trimmed == "'table'," || trimmed == "\"table\","
                    // The class, not the layers page's `#layers-table`.
                    || trimmed
                        .match_indices("layers-table")
                        .any(|(at, _)| !trimmed[..at].ends_with('#'));
                assert!(
                    !makes_a_table,
                    "{name}:{} builds a table without RIDAL.scrollingTable, so \
                     it may widen the page on a phone: {trimmed}",
                    number + 1
                );
            }
        }
        assert_eq!(helpers, 1, "RIDAL.scrollingTable not found in app.js");
    }
}
