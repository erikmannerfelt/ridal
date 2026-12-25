//! MiniJinja environment with embedded templates (#120).
//!
//! Templates are embedded via `include_str!` at compile time, not read
//! from disk at runtime -- production must not require a separate
//! frontend/template directory alongside the binary.

use minijinja::Environment;

pub fn environment() -> Environment<'static> {
    let mut env = Environment::new();
    // Where this page's URLs live, so relocating the routes is a server
    // change rather than a hunt through templates and scripts (#214). A
    // page render may override any of them; these are the root shape, which
    // `ridal gui` and the tests use. `api_base` is project-scoped,
    // `site_api_base` is not, and `page_base` is the prefix for project
    // pages (`""` here, `/p/{key}` when a site serves them).
    env.add_global("api_base", "/api/v1");
    env.add_global("site_api_base", "/api/v1");
    env.add_global("page_base", "");
    // The documentation the GUI links to (#293). One place to change it,
    // and a page render may override it the way it can the bases above.
    // `stable` rather than `latest`: a server serves a release, and its
    // help should describe the release it is.
    env.add_global("docs_base", "https://ridal.readthedocs.io/en/stable/");
    // What "Replace with default steps" in the process dialog puts in the
    // steps box: `ridal process --default`, without the topographic variant.
    env.add_global(
        "default_processing_steps",
        minijinja::Value::from_serialize(crate::processing::default_processing_profile()),
    );
    // The step help in every steps box (#423): each step's signature,
    // summary and arguments, from the registry `docs/reference/steps.md` is
    // generated from too.
    let step_catalog = crate::processing::steps::catalog();
    env.add_global(
        "step_catalog_json",
        serde_json::to_string(&step_catalog).expect("the step catalog serializes"),
    );
    env.add_global(
        "step_catalog",
        minijinja::Value::from_serialize(step_catalog),
    );
    // Every override key (#564), for the forms that take raw data to build
    // their boxes from: a key added to `OVERRIDE_KEYS` appears in them.
    env.add_global(
        "override_keys_json",
        serde_json::to_string(crate::sidecar::OVERRIDE_KEYS).expect("the override keys serialize"),
    );
    env.add_template("base.html.jinja", include_str!("templates/base.html.jinja"))
        .expect("base template must parse");
    env.add_template(
        "index.html.jinja",
        include_str!("templates/index.html.jinja"),
    )
    .expect("index template must parse");
    env.add_template(
        "process_dialog.html.jinja",
        include_str!("templates/process_dialog.html.jinja"),
    )
    .expect("process dialog template must parse");
    env.add_template(
        "radargram_dialogs.html.jinja",
        include_str!("templates/radargram_dialogs.html.jinja"),
    )
    .expect("radargram dialogs template must parse");
    env.add_template(
        "viewer.html.jinja",
        include_str!("templates/viewer.html.jinja"),
    )
    .expect("viewer template must parse");
    env.add_template(
        "layers.html.jinja",
        include_str!("templates/layers.html.jinja"),
    )
    .expect("layers template must parse");
    env.add_template(
        "processing.html.jinja",
        include_str!("templates/processing.html.jinja"),
    )
    .expect("processing template must parse");
    env.add_template(
        "interpolation.html.jinja",
        include_str!("templates/interpolation.html.jinja"),
    )
    .expect("interpolation template must parse");
    env.add_template(
        "ingest.html.jinja",
        include_str!("templates/ingest.html.jinja"),
    )
    .expect("ingest template must parse");
    env.add_template(
        "settings.html.jinja",
        include_str!("templates/settings.html.jinja"),
    )
    .expect("settings template must parse");
    env.add_template(
        "login.html.jinja",
        include_str!("templates/login.html.jinja"),
    )
    .expect("login template must parse");
    env.add_template(
        "invite.html.jinja",
        include_str!("templates/invite.html.jinja"),
    )
    .expect("invite template must parse");
    env.add_template(
        "error.html.jinja",
        include_str!("templates/error.html.jinja"),
    )
    .expect("error template must parse");
    env.add_template("site.html.jinja", include_str!("templates/site.html.jinja"))
        .expect("site template must parse");
    env.add_template(
        "site_settings.html.jinja",
        include_str!("templates/site_settings.html.jinja"),
    )
    .expect("site settings template must parse");
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_templates_load_without_error() {
        // environment() itself panics on a template error, so simply
        // constructing it is the test; this also confirms each named
        // template is actually registered under the name routes.rs uses.
        let env = environment();
        for name in [
            "base.html.jinja",
            "index.html.jinja",
            "process_dialog.html.jinja",
            "radargram_dialogs.html.jinja",
            "viewer.html.jinja",
            "layers.html.jinja",
            "processing.html.jinja",
            "interpolation.html.jinja",
            "ingest.html.jinja",
            "settings.html.jinja",
            "login.html.jinja",
            "invite.html.jinja",
            "error.html.jinja",
            "site.html.jinja",
            "site_settings.html.jinja",
        ] {
            assert!(env.get_template(name).is_ok(), "missing template {name}");
        }
    }

    /// Every raw-file picker offers every file of every format Ridal reads:
    /// "All supported types" once left out IceRadar and VIRL (#537).
    #[test]
    fn raw_file_pickers_accept_every_format() {
        for (name, html) in [
            (
                "ingest.html.jinja",
                include_str!("templates/ingest.html.jinja"),
            ),
            (
                "process_dialog.html.jinja",
                include_str!("templates/process_dialog.html.jinja"),
            ),
        ] {
            let accept = html
                .split("accept=\"")
                .nth(1)
                .and_then(|rest| rest.split('"').next())
                .unwrap_or_else(|| panic!("{name} has no accept list"))
                .to_ascii_lowercase();
            let accepted: Vec<&str> = accept.split(',').collect();
            for format in crate::formats::all_formats() {
                for extension in [
                    format.files.header,
                    format.files.data,
                    format.files.coordinates,
                ] {
                    // A SkyHub `-position.csv` is picked as a `.csv`.
                    let extension = extension.to_ascii_lowercase();
                    let extension = format!(".{}", extension.rsplit('.').next().unwrap());
                    assert!(
                        accepted.contains(&extension.as_str()),
                        "{name} does not accept {extension} ({})",
                        format.name
                    );
                }
            }
        }
    }

    /// A `.warning` box that a script writes into must be a <div> (#248).
    ///
    /// `RIDAL.setMessage` renders a blank-line-separated message as one <p>
    /// per paragraph, so that the line naming what an administrator has to
    /// change is held apart from the line telling the reader it is not their
    /// fault. A <p> cannot legally contain a <p>: the host has to be a
    /// container.
    ///
    /// A test rather than a comment because nothing visibly breaks. The DOM
    /// permits what the parser would not, so the nested paragraphs render --
    /// near enough correctly that this survives review, and the invalid
    /// markup surfaces later as a spacing oddity nobody traces back here.
    #[test]
    fn scripted_warning_boxes_can_hold_paragraphs() {
        for (name, html) in [
            (
                "index.html.jinja",
                include_str!("templates/index.html.jinja"),
            ),
            (
                "layers.html.jinja",
                include_str!("templates/layers.html.jinja"),
            ),
            (
                "processing.html.jinja",
                include_str!("templates/processing.html.jinja"),
            ),
            (
                "interpolation.html.jinja",
                include_str!("templates/interpolation.html.jinja"),
            ),
            (
                "ingest.html.jinja",
                include_str!("templates/ingest.html.jinja"),
            ),
            (
                "settings.html.jinja",
                include_str!("templates/settings.html.jinja"),
            ),
            (
                "site_settings.html.jinja",
                include_str!("templates/site_settings.html.jinja"),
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
                "viewer.html.jinja",
                include_str!("templates/viewer.html.jinja"),
            ),
            (
                "process_dialog.html.jinja",
                include_str!("templates/process_dialog.html.jinja"),
            ),
            (
                "radargram_dialogs.html.jinja",
                include_str!("templates/radargram_dialogs.html.jinja"),
            ),
        ] {
            for (number, line) in html.lines().enumerate() {
                let trimmed = line.trim();
                // An empty element carrying an id is one a script fills in;
                // a `.warning` written out in the template is static prose
                // and never receives a message.
                if !trimmed.starts_with("<p ")
                    || !trimmed.contains("id=")
                    || !trimmed.contains(r#"class="warning""#)
                {
                    continue;
                }
                panic!(
                    "{name}:{} is a <p>, so RIDAL.setMessage cannot put \
                     paragraphs in it. Make it a <div>: {trimmed}",
                    number + 1
                );
            }
        }
    }

    #[test]
    fn interpolated_values_are_html_escaped() {
        // Load-bearing, and not obvious from the filenames: minijinja
        // decides auto-escaping from the extension, and treats a trailing
        // `.jinja` as ignorable -- so `invite.html.jinja` is escaped as
        // `.html` would be. Rename these templates to `.tmpl` and every
        // interpolation below silently becomes an injection point.
        //
        // The invite page is the sharpest case: its token comes straight
        // from the URL path and the page is deliberately reachable without
        // signing in.
        let env = environment();
        let hostile = "\" onmouseover=alert(1) x=\"";
        let out = env
            .get_template("invite.html.jinja")
            .unwrap()
            .render(minijinja::context! {
                token => hostile,
                min_password_len => 10,
            })
            .unwrap();
        // The property is that the quotes cannot close the attribute, not
        // that the payload's characters are absent: they stay, inert,
        // inside the value.
        assert!(
            out.contains(r#"data-token="&quot; onmouseover=alert(1) x=&quot;""#),
            "the quotes must be escaped so the attribute cannot be closed: {out}"
        );

        // And a free-text project name, which reaches every page's menu bar
        // from `ridal.toml` rather than from a request.
        let out = env
            .get_template("settings.html.jinja")
            .unwrap()
            .render(minijinja::context! {
                project => true,
                project_title => "<script>alert(1)</script>",
                in_project => true,
                project_root => "/tmp",
            })
            .unwrap();
        assert!(!out.contains("<script>alert(1)</script>"), "{out}");
        assert!(out.contains("&lt;script&gt;"), "{out}");
    }

    /// The basemaps reach the browser as a body attribute, so the value is
    /// escaped as an attribute rather than trusted as script.
    ///
    /// This is what makes a free-text basemap name safe: it comes from
    /// `ridal.toml`, which an `operator` may write through the settings
    /// page, and the same JSON inside a `<script>` block would end the
    /// block at the first `</script>` in it.
    #[test]
    fn the_basemaps_are_delivered_as_an_escaped_attribute() {
        let env = environment();
        let hostile = serde_json::json!([{
            "id": "x",
            "name": "</script><img src=x onerror=alert(1)>",
            "url": "https://tile.example.org/{z}/{x}/{y}.png",
        }])
        .to_string();
        let out = env
            .get_template("layers.html.jinja")
            .unwrap()
            .render(minijinja::context! {
                project => true,
                basemaps_json => hostile,
                active_basemap => "x",
            })
            .unwrap();

        assert!(out.contains("data-basemaps=\""), "{out}");
        assert!(!out.contains("</script><img"), "{out}");
        // The payload's characters stay, inert: minijinja escapes `<`, `>`,
        // `"` and even `/`, so what reaches the attribute is
        // `&lt;&#x2f;script&gt;`.
        assert!(out.contains("&lt;") && out.contains("&gt;"), "{out}");
        // Specific: the page has a real <img> of its own, the wordmark.
        assert!(!out.contains("<img src=x"), "{out}");
        // And the quotes cannot close the attribute they sit in.
        assert!(!out.contains("data-basemaps=\"[{\"id\""), "{out}");
    }

    /// Every `<script>` in every template loads a file: an inline one would
    /// be refused by the Content Security Policy (`script-src 'self'`,
    /// #517), and server values go in `data-` attributes instead. Read from
    /// the directory, so a new template is covered without being listed.
    #[test]
    fn no_template_has_an_inline_script() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/server/templates");
        let mut checked = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "jinja") {
                continue;
            }
            let mut text = std::fs::read_to_string(&path).unwrap();
            // Comments may mention `<script>` in prose.
            while let Some(start) = text.find("{#") {
                let end = text[start..]
                    .find("#}")
                    .map_or(text.len(), |e| start + e + 2);
                text.replace_range(start..end, "");
            }
            for (at, _) in text.match_indices("<script") {
                let tag = &text[at..at + text[at..].find('>').unwrap()];
                assert!(
                    tag.contains(" src="),
                    "{}: an inline script, `{tag}>`",
                    path.display()
                );
            }
            checked += 1;
        }
        assert!(
            checked > 10,
            "only {checked} templates found in {}",
            dir.display()
        );
    }

    /// A page with no map carries no attribute at all, rather than an empty
    /// one that `JSON.parse` would choke on.
    #[test]
    fn a_page_without_basemaps_gets_no_attribute() {
        let env = environment();
        let out = env
            .get_template("layers.html.jinja")
            .unwrap()
            .render(minijinja::context! { project => true })
            .unwrap();
        assert!(out.contains("<body"), "{out}");
        assert!(!out.contains("data-basemaps"), "{out}");
    }

    /// The page base is what makes a later move to `/p/{key}` a server
    /// change (#214). The layout must both carry the bases for the scripts
    /// and prefix its own project links from them.
    #[test]
    fn the_page_base_prefixes_project_links() {
        let env = environment();
        let out = env
            .get_template("base.html.jinja")
            .unwrap()
            .render(minijinja::context! {
                page_base => "/p/glac",
                api_base => "/api/v1/projects/glac",
                site_api_base => "/api/v1",
                in_project => true,
            })
            .unwrap();
        assert!(out.contains(r#"data-page-base="/p/glac""#), "{out}");
        assert!(
            out.contains(r#"data-api-base="/api/v1/projects/glac""#),
            "{out}"
        );
        assert!(out.contains(r#"data-site-api-base="/api/v1""#), "{out}");
        assert!(out.contains(r#"href="/p/glac/layers""#), "{out}");
        assert!(out.contains(r#"href="/p/glac/settings""#), "{out}");
        assert!(!out.contains(r#"href="/layers""#), "{out}");
        // #293: the documentation link is external and always present,
        // whatever the page's project scope.
        assert!(
            out.contains(r#"data-docs-base="https://ridal.readthedocs.io/en/stable/""#),
            "{out}"
        );
        assert!(
            out.contains(r#"href="https://ridal.readthedocs.io/en/stable/""#),
            "{out}"
        );
        assert!(out.contains(">Documentation</a>"), "{out}");
    }

    #[test]
    fn error_template_renders_with_expected_context() {
        let env = environment();
        let tmpl = env.get_template("error.html.jinja").unwrap();
        let out = tmpl
            .render(minijinja::context! {
                status => 404,
                code => "dataset_not_found",
                message => "no such dataset",
            })
            .unwrap();
        assert!(out.contains("404"));
        assert!(out.contains("dataset_not_found"));
        assert!(out.contains("no such dataset"));
    }
}
