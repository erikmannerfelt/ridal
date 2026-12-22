//! What one person likes to look at a project through (#131).
//!
//! ```text
//! preferences/<user>.json
//! ```
//!
//! # Why these are not project settings
//!
//! The render profile and the horizontal scale were built as project-wide
//! settings, and that was a modelling error. They are not policy about the
//! project -- they are preferences about how one person likes to look at it.
//! Two people should be able to disagree, and neither should need permission
//! to.
//!
//! The test when adding one: *could two users reasonably want different
//! answers?* If yes it is a preference and belongs here, cascading
//! request -> user -> project -> built-in. If a disagreement would be
//! incoherent -- two people cannot each decide whether the catalog needs a
//! login -- it is policy, and belongs in [`super::members::MemberSet`] or
//! `ridal.toml` instead.
//!
//! # Why a document of their own
//!
//! Not a field in `users.json`. Credentials are written rarely and read on
//! every request; preferences are the opposite. Keeping them apart means
//! changing your default profile does not rewrite the file holding
//! everyone's password hashes.
//!
//! Anonymous readers have no user layer, since there is nowhere to keep one.
//! They fall through to the project default and can still override per page
//! with `?profile=`. Preferences are one more thing logging in gets you,
//! rather than a reason to require it.
//!
//! # Every choice in "My settings" offers "Project default" (#176)
//!
//! A dropdown on the settings page must have an explicit *unset* entry,
//! named for the layer below it -- "Project default", or "Follow this
//! device" where there is no project layer. It is what someone picks to stop
//! having an opinion, and it is why a project default can still reach them
//! afterwards.
//!
//! That means a preference is never collapsed to absence because its value
//! happens to equal the fallback. The horizontal scale was, on the grounds
//! that 1x is neutral, and the effect was that "I want 1x" could not be said
//! at all in a project whose default was 2x. Absence means *deferring*, not
//! *agreeing*.
//!
//! [`Preferences::show_picks`] is the standing exception: it is a checkbox
//! rather than a dropdown, a third "project default" state would need a
//! control that does not exist yet, and there is no project layer under it
//! to defer to. [`Preferences::open_zoomed_out`] and
//! [`Preferences::show_vertex_tooltips`] are the same kind of setting and
//! follow it.

#![cfg_attr(
    not(feature = "server"),
    allow(
        dead_code,
        reason = "preferences are set through the browser; a CLI-only build \
                  still needs the types to inspect a project"
    )
)]

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::store::{DocumentStore, Expectation, StoreError, Version};
use crate::identity::UserId;

pub const SUFFIX: &str = ".json";

/// One user's viewing preferences.
///
/// Every field is optional, and absent means "no preference" rather than a
/// stored copy of the default. That is what lets an administrator change the
/// project default and have it reach exactly the people who never chose.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Preferences {
    /// Render profile. A plain string for the same reason the project's is:
    /// which profiles exist is a server concept, checked at the HTTP
    /// boundary where a bad value can be refused with a useful message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render_profile: Option<String>,
    /// Profile the catalog's overviews are drawn with: a shared profile's
    /// name, or `auto` for the one that goes with the viewer profile.
    /// `None` falls through to the project's and then to `auto`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overview_profile: Option<String>,
    /// Horizontal stretch, as a multiplier. `None` means no preference,
    /// which falls through to the project's and then to 1x.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x_scale: Option<f64>,
    /// Light or dark, overriding what the browser asks for (#141).
    ///
    /// `None` is not a third colour: it means "whatever this device says",
    /// which is what the pages did before there was a setting at all. Only
    /// an actual override is stored, so someone who has not chosen still
    /// follows their system when it switches at dusk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Whether the viewer draws the interpretations over the radargram
    /// (#143).
    ///
    /// `None` means shown, which is what the viewer did before the toggle
    /// existed, and is what *both* "I have not chosen" and an explicit tick
    /// store: shown deliberately uses the unset representation.
    ///
    /// That is the exception this module's rule names. Every other setting
    /// keeps the neutral value it is sent, because its dropdown offers
    /// "Project default" as a separate entry -- a checkbox has no third
    /// state to offer, and there is no project layer under this one to
    /// defer to, so the two are genuinely the same answer here.
    ///
    /// This is a *starting* state, not a lock: the viewer's own toggle
    /// changes what is on screen without saving, and beginning to pick
    /// brings the picks back regardless -- editing what you cannot see is
    /// not a thing to allow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_picks: Option<bool>,
    /// Point spacing the layer-point download dialogs open on (#166).
    ///
    /// `None` falls through to the project's and then to `auto`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level2_spacing: Option<String>,
    /// File format -- and with it the coordinates -- the layer-point
    /// download dialogs open on (#166). `None` falls through to the
    /// project's and then to GeoJSON in WGS84.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level2_format: Option<String>,
    /// Which basemap the maps draw on, by id (#177). `None` falls through
    /// to the project's default and then to the first one offered.
    ///
    /// Squarely a preference by this module's own test: two people looking
    /// at the same survey can reasonably want imagery and a topographic map
    /// respectively, and neither needs permission for that. An id that the
    /// project no longer offers falls back rather than failing, the same way
    /// a retired render profile does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basemap: Option<String>,
    /// Whether the catalog opens with each group's radargrams listed, or
    /// with them hidden behind the group's "Show all" button (#314).
    ///
    /// `None` falls through to the project's `[catalog]` default and then to
    /// shown. A dropdown with "Project default" rather than a checkbox, so
    /// unlike [`Preferences::show_picks`] both answers are kept as sent: a
    /// person in a project that hides them can still say "show them to me".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_group_radargrams: Option<bool>,
    /// Which groups' maps the catalog opens with shown; the others wait
    /// behind their "Show map" button. On the same terms as
    /// [`Preferences::show_group_radargrams`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_group_maps: Option<super::GroupMaps>,
    /// Whether the viewer opens on the whole radargram rather than on its
    /// start at full depth (#315).
    ///
    /// Per person and deliberately without a project layer: opening zoomed
    /// in is what keeps a class of students opening radargrams at once from
    /// asking the server to render every chunk of every one. Opening zoomed
    /// out is a choice someone makes for themselves knowing that, not one
    /// a project makes for everyone.
    ///
    /// A checkbox, so it follows [`Preferences::show_picks`]'s exception:
    /// only `true` is stored, and unticking it stores absence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_zoomed_out: Option<bool>,
    /// Whether the handles on a line being edited explain themselves on
    /// hover -- "Drag to move, tap for options", "Add vertex here" (#363).
    ///
    /// Instructions, which help the first few minutes and get in the way
    /// after that, so they can be switched off from the editing panel and
    /// stay off. Per person and per project with no project layer under it:
    /// whether you still need the hints is not the project's call.
    ///
    /// A checkbox, so it follows [`Preferences::show_picks`]'s exception:
    /// shown is stored as absence, and only `false` is kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_vertex_tooltips: Option<bool>,
}

#[derive(Debug)]
pub enum PreferencesError {
    Store(StoreError),
    Malformed { path: PathBuf, message: String },
}

impl std::fmt::Display for PreferencesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PreferencesError::Store(e) => write!(f, "{e}"),
            PreferencesError::Malformed { path, message } => write!(
                f,
                "{} is not a valid preferences document: {message}",
                path.display()
            ),
        }
    }
}

impl std::error::Error for PreferencesError {}

impl From<StoreError> for PreferencesError {
    fn from(e: StoreError) -> Self {
        PreferencesError::Store(e)
    }
}

fn path_of(user: &UserId) -> PathBuf {
    PathBuf::from(super::PREFERENCES_DIR).join(format!("{}{SUFFIX}", user.as_str()))
}

/// Read one user's preferences. A user who has never saved any reads as the
/// default -- all unset -- rather than as an absence the caller must handle.
pub fn read(store: &DocumentStore, user: &UserId) -> Result<Preferences, PreferencesError> {
    let relative = path_of(user);
    let Some(stored) = store.read(&relative)? else {
        return Ok(Preferences::default());
    };
    serde_json::from_str(&stored.text).map_err(|e| PreferencesError::Malformed {
        path: store.root().join(&relative),
        message: e.to_string(),
    })
}

/// Read one user's preferences without failing on a malformed document.
///
/// For the request path, where a hand-broken preferences file should cost
/// that person their profile choice rather than every page they open. The
/// settings page uses [`read`] instead, so the fault is visible where it can
/// be fixed.
pub fn read_lenient(store: &DocumentStore, user: &UserId) -> Preferences {
    read(store, user).unwrap_or_default()
}

/// Replace one user's preferences.
pub fn write(
    store: &DocumentStore,
    user: &UserId,
    preferences: &Preferences,
    expected: &Expectation,
) -> Result<Version, PreferencesError> {
    let mut text =
        serde_json::to_string_pretty(preferences).map_err(|e| PreferencesError::Malformed {
            path: store.root().join(path_of(user)),
            message: e.to_string(),
        })?;
    text.push('\n');
    Ok(store.write(&path_of(user), &text, expected)?)
}

/// Forget one user's preferences. Returns whether there were any.
///
/// Called when an account is deleted: a preference is about a person, and
/// keeping it would be the one piece of a departed account that lingers.
/// Their *picks* are deliberately not removed -- those are attributed
/// scientific data, and the account going away must not destroy them.
pub fn remove(store: &DocumentStore, user: &UserId) -> Result<bool, PreferencesError> {
    Ok(store.remove(&path_of(user), &Expectation::Any)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::GroupMaps;

    fn store() -> (tempfile::TempDir, DocumentStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = DocumentStore::new(dir.path().to_path_buf());
        (dir, store)
    }

    fn user(name: &str) -> UserId {
        UserId::new(name).unwrap()
    }

    #[test]
    fn a_user_who_has_never_saved_reads_as_unset() {
        let (_dir, store) = store();
        let preferences = read(&store, &user("erik")).unwrap();
        assert_eq!(preferences, Preferences::default());
        assert!(preferences.render_profile.is_none());
        assert!(preferences.x_scale.is_none());
        assert!(preferences.theme.is_none());
        assert!(preferences.show_picks.is_none());
        assert!(preferences.basemap.is_none());
        assert!(preferences.show_group_radargrams.is_none());
        assert!(preferences.open_zoomed_out.is_none());
    }

    #[test]
    fn preferences_round_trip_and_are_per_user() {
        let (_dir, store) = store();
        write(
            &store,
            &user("erik"),
            &Preferences {
                render_profile: Some("abslog".to_string()),
                overview_profile: None,
                x_scale: Some(2.0),
                theme: Some("dark".to_string()),
                show_picks: Some(false),
                level2_spacing: Some("10".to_string()),
                level2_format: Some("csv".to_string()),
                basemap: Some("osm".to_string()),
                show_group_radargrams: Some(false),
                show_group_maps: Some(GroupMaps::Listed),
                open_zoomed_out: Some(true),
                show_vertex_tooltips: Some(false),
            },
            &Expectation::Absent,
        )
        .unwrap();

        let erik = read(&store, &user("erik")).unwrap();
        assert_eq!(erik.render_profile.as_deref(), Some("abslog"));
        assert_eq!(erik.x_scale, Some(2.0));
        assert_eq!(erik.theme.as_deref(), Some("dark"));
        assert_eq!(erik.show_picks, Some(false));
        assert_eq!(erik.level2_spacing.as_deref(), Some("10"));
        assert_eq!(erik.level2_format.as_deref(), Some("csv"));
        assert_eq!(erik.basemap.as_deref(), Some("osm"));
        assert_eq!(erik.show_group_radargrams, Some(false));
        assert_eq!(erik.show_group_maps, Some(GroupMaps::Listed));
        assert_eq!(erik.open_zoomed_out, Some(true));
        assert_eq!(erik.show_vertex_tooltips, Some(false));
        // The point of the whole module: two people can disagree.
        assert_eq!(
            read(&store, &user("student")).unwrap(),
            Preferences::default()
        );
    }

    #[test]
    fn an_unset_field_is_left_out_of_the_file_rather_than_stored_as_a_default() {
        // Absence is what lets a project default reach the people who never
        // chose. Storing the built-in value would silently opt them out.
        let (dir, store) = store();
        write(
            &store,
            &user("erik"),
            &Preferences {
                render_profile: Some("abslog".to_string()),
                overview_profile: None,
                x_scale: None,
                theme: None,
                show_picks: None,
                level2_spacing: None,
                level2_format: None,
                basemap: None,
                show_group_radargrams: None,
                show_group_maps: None,
                open_zoomed_out: None,
                show_vertex_tooltips: None,
            },
            &Expectation::Absent,
        )
        .unwrap();

        let text = std::fs::read_to_string(dir.path().join("preferences/erik.json")).unwrap();
        assert!(text.contains("render_profile"), "{text}");
        assert!(!text.contains("x_scale"), "{text}");
        // The same rule for every optional one: unset stays out of the file,
        // so a later project default still reaches this person.
        for absent in [
            "theme",
            "show_picks",
            "level2_spacing",
            "level2_format",
            "show_group_radargrams",
            "show_group_maps",
            "open_zoomed_out",
            "show_vertex_tooltips",
        ] {
            assert!(!text.contains(absent), "{absent} should be absent:\n{text}");
        }
        assert!(!text.contains("basemap"), "{text}");
    }

    #[test]
    fn a_malformed_document_is_an_error_to_read_and_a_default_to_serve() {
        let (_dir, store) = store();
        store
            .write(&path_of(&user("erik")), "{ not json", &Expectation::Any)
            .unwrap();

        assert!(matches!(
            read(&store, &user("erik")),
            Err(PreferencesError::Malformed { .. })
        ));
        // The request path must not turn one broken file into a broken page.
        assert_eq!(read_lenient(&store, &user("erik")), Preferences::default());
    }

    #[test]
    fn removing_preferences_reports_whether_there_were_any() {
        let (_dir, store) = store();
        assert!(!remove(&store, &user("erik")).unwrap());
        write(
            &store,
            &user("erik"),
            &Preferences {
                render_profile: Some("positive".to_string()),
                overview_profile: None,
                x_scale: None,
                theme: None,
                show_picks: None,
                level2_spacing: None,
                level2_format: None,
                basemap: None,
                show_group_radargrams: None,
                show_group_maps: None,
                open_zoomed_out: None,
                show_vertex_tooltips: None,
            },
            &Expectation::Absent,
        )
        .unwrap();
        assert!(remove(&store, &user("erik")).unwrap());
        assert_eq!(read(&store, &user("erik")).unwrap(), Preferences::default());
    }
}
