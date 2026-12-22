//! Holds `assets/ui.css` to the rules in `docs/project/gui-design.md`.
//!
//! The old stylesheet grew a new button style per page because nothing said
//! no. These tests are what says it: a colour of its own, a class that
//! touches pages it should not, or a component nobody can find all fail
//! here rather than in a review.

use std::collections::{BTreeMap, BTreeSet};

const CSS: &str = include_str!("assets/ui.css");
const COMPONENTS: &str = include_str!("assets/components.html");

/// The stylesheet without its comments, which name classes and colours too.
fn css() -> String {
    let mut out = String::with_capacity(CSS.len());
    let mut rest = CSS;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        let end = rest[start..].find("*/").expect("an unclosed comment");
        rest = &rest[start + end + 2..];
    }
    out.push_str(rest);
    out
}

/// The first `:root` block, where the tokens are, and everything after it.
fn tokens_and_rules() -> (String, String) {
    let css = css();
    let start = css.find(":root {").expect("ui.css must define its tokens");
    let end = start + css[start..].find('}').unwrap();
    (css[start..end].to_string(), css[end..].to_string())
}

fn is_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

/// Every name in `text` that starts with `prefix` and is not the tail of a
/// longer one, so `ui-` does not match in `--ui-act`.
fn names(text: &str, prefix: &str) -> BTreeSet<String> {
    text.match_indices(prefix)
        .filter(|(at, _)| !text[..*at].ends_with(is_name))
        .map(|(at, _)| text[at..].chars().take_while(|c| is_name(*c)).collect())
        .collect()
}

/// The one class without the prefix: a plain button that removes something.
const PLAIN_DANGER: &str = "danger";

/// The classes the stylesheet's selectors name.
fn styled_classes() -> BTreeSet<String> {
    let css = css();
    let mut found = BTreeSet::new();
    // What precedes a `{` is a selector or an at-rule; what precedes a `}`
    // is declarations, where a `.` is a decimal point.
    for chunk in css.split_inclusive('{') {
        let Some(selector) = chunk.strip_suffix('{') else {
            continue;
        };
        let selector = selector.rsplit(['}', ';']).next().unwrap();
        for part in selector.split('.').skip(1) {
            found.insert(part.chars().take_while(|c| is_name(*c)).collect());
        }
    }
    found
}

/// Pages that have not moved to the new design load the same stylesheet
/// once their shared parts do, so nothing in it may apply to them.
#[test]
fn every_rule_applies_to_ui_classes_only() {
    let classes = styled_classes();
    assert!(classes.len() > 40, "found only {classes:?}");
    for class in &classes {
        assert!(
            class == "ui" || class == PLAIN_DANGER || class.starts_with("ui-"),
            "ui.css styles .{class}; its classes start with `ui-`"
        );
    }
    for chunk in css().split_inclusive('{') {
        let Some(selector) = chunk.strip_suffix('{') else {
            continue;
        };
        let selector = selector.rsplit(['}', ';']).next().unwrap().trim();
        if selector.starts_with('@') {
            continue;
        }
        // Commas inside `:where(…)` and `:not(…)` do not separate rules.
        let mut depth = 0;
        let separate = |c: char| {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            c == ',' && depth == 0
        };
        for one in selector.split(separate).map(str::trim) {
            assert!(
                one.contains(".ui") || one.starts_with(":root"),
                "`{one}` in ui.css applies to pages that do not use it"
            );
        }
    }
}

/// A colour written into a rule has no dark value, and is how two blues
/// that are nearly the same come about.
#[test]
fn colours_are_tokens() {
    let (tokens, rules) = tokens_and_rules();
    for forbidden in ["#", "rgb(", "rgba(", "hsl(", "oklch(", "light-dark("] {
        assert!(
            !rules.contains(forbidden),
            "a rule in ui.css has a colour of its own ({forbidden}…); use a token"
        );
    }

    let defined: BTreeSet<String> = tokens
        .lines()
        .filter_map(|line| line.trim().split_once(':'))
        .map(|(name, _)| name.to_string())
        .filter(|name| name.starts_with("--ui-"))
        .collect();
    let used: BTreeSet<String> = names(&rules, "--ui-");
    assert_eq!(
        used.difference(&defined).collect::<Vec<_>>(),
        Vec::<&String>::new(),
        "used in ui.css but not defined"
    );
    assert_eq!(
        defined.difference(&used).collect::<Vec<_>>(),
        Vec::<&String>::new(),
        "defined in ui.css but not used"
    );
}

/// A fade makes a button feel slow, however short it is.
#[test]
fn nothing_fades_or_slides() {
    let (_, rules) = tokens_and_rules();
    for property in ["transition", "animation", "@keyframes"] {
        assert!(!rules.contains(property), "ui.css uses `{property}`");
    }
}

/// What cannot be seen cannot be reused, so somebody would write it again.
#[test]
fn every_component_is_on_the_component_page() {
    let shown = names(COMPONENTS, "ui-");
    let missing: Vec<_> = styled_classes()
        .into_iter()
        .filter(|class| class != "ui" && class != PLAIN_DANGER && !shown.contains(class))
        .collect();
    assert!(
        missing.is_empty(),
        "add an example to components.html: {missing:?}"
    );
}

/// A misspelt class, or one whose rule was removed, styles nothing and says
/// nothing. The directories are read, so a new page needs no line here.
#[test]
fn every_ui_class_in_use_exists() {
    let styled = styled_classes();
    let server = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/server");
    let mut unknown: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for dir in ["templates", "assets"] {
        for entry in std::fs::read_dir(server.join(dir)).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if ![".jinja", ".js", ".html"].iter().any(|s| name.ends_with(s)) {
                continue;
            }
            // `ui.css` and `docs/...` hold no `ui-`, so every match is a class.
            for class in names(&std::fs::read_to_string(&path).unwrap(), "ui-") {
                if !styled.contains(&class) {
                    unknown.entry(name.clone()).or_default().push(class);
                }
            }
        }
    }
    assert!(unknown.is_empty(), "not in ui.css: {unknown:?}");
}

/// The light and dark value of each colour token.
fn colours() -> BTreeMap<String, [[f64; 3]; 2]> {
    let hex = |text: &str| -> [f64; 3] {
        let digits = text.trim().trim_start_matches('#');
        assert_eq!(digits.len(), 6, "write {text} with six digits");
        [0, 2, 4].map(|at| f64::from(u8::from_str_radix(&digits[at..at + 2], 16).unwrap()) / 255.0)
    };
    tokens_and_rules()
        .0
        .lines()
        .filter_map(|line| {
            let (name, value) = line.trim().strip_prefix("--ui-")?.split_once(':')?;
            let pair = value.trim().strip_prefix("light-dark(")?;
            let (light, dark) = pair.strip_suffix(");")?.split_once(',')?;
            Some((name.to_string(), [hex(light), hex(dark)]))
        })
        .collect()
}

/// WCAG 2's contrast ratio.
fn contrast(a: [f64; 3], b: [f64; 3]) -> f64 {
    let luminance = |rgb: [f64; 3]| {
        let [r, g, b] = rgb.map(|c| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Text is read outdoors on a laptop as well as at a desk, in both themes.
/// 4.5 for text and 3 for outlines and marks are WCAG 2's AA levels.
#[test]
fn text_and_outlines_stand_out_in_both_themes() {
    let colours = colours();
    let surfaces = ["frame", "panel", "well", "group", "chosen", "hover"].as_slice();
    let mut weak = Vec::new();
    for (foreground, backgrounds, least) in [
        ("ink", surfaces, 4.5),
        ("muted", surfaces, 4.5),
        ("act", &["frame", "panel", "well", "chosen", "hover"], 4.5),
        ("ink", &["press"], 4.5),
        ("act", &["press"], 3.0),
        ("danger", &["press"], 3.0),
        ("on-act", &["act"], 4.5),
        ("danger", &["frame", "panel", "well", "danger-bg"], 4.5),
        ("ink", &["danger-bg", "line"], 4.5),
        ("warning", &["warning-bg"], 4.5),
        ("edge", &["panel", "well"], 3.0),
        ("mark", &["panel", "well"], 3.0),
        ("done", &["panel", "well"], 3.0),
        ("warning-edge", &["panel", "well"], 3.0),
    ] {
        for background in backgrounds {
            for (theme, name) in ["light", "dark"].iter().enumerate() {
                let ratio = contrast(colours[foreground][theme], colours[*background][theme]);
                if ratio < least {
                    weak.push(format!(
                        "{foreground} on {background}, {name}: {ratio:.2} < {least}"
                    ));
                }
            }
        }
    }
    assert!(weak.is_empty(), "too little contrast:\n{}", weak.join("\n"));
}
