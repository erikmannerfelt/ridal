//! Showing an interpretation on a revision it was not drawn on (#148).
//!
//! ```text
//! GET /api/v1/datasets/{id}/interpretations/{user}/carried
//! ```
//!
//! A radargram can be reprocessed. The picks drawn on the old revision are
//! still what somebody meant, but the coordinates in them index the *old*
//! grid, and drawing them against the new one puts them wherever the two
//! happen to disagree. gprinterp SPEC §8.1 carries a coordinate across by
//! evaluating it through the axes it was drawn against and inverting the
//! axes it is being read against, which is what
//! [`gprinterp::reanchor`] does.
//!
//! # Nothing is written
//!
//! This is the read half of #148. The stored document is never touched:
//! what comes back is a *view* of it on the current revision, and the
//! picker refuses to save a document whose `source.revision_id` is not the
//! one it is looking at. Promoting a carried document to the authored one
//! is a deliberate act with a consequence report in front of it, and that
//! is the next piece of work rather than this one.
//!
//! Keeping the two apart is the whole safety property. A carried view can
//! be wrong — the tiers below exist precisely because it can be — and a
//! wrong view is a thing you look at and disbelieve, while a wrong stored
//! document is a thing you find out about later.
//!
//! # Why tiers rather than a boolean
//!
//! "Did it work" has more than two answers here, and they have genuinely
//! different consequences for the person looking at the screen:
//!
//! - a pick that moved by a hundredth of a trace is the same pick;
//! - a `y` carried across an antenna-separation correction is off by a
//!   real distance that SPEC §8.3 forbids presenting as exact;
//! - a pick that fell outside the new revision is *gone from the view*,
//!   and someone counting layers needs to know one is missing;
//! - a document with no shared anchor cannot be placed at all, and the
//!   honest answer is a refusal rather than a best effort.
//!
//! Collapsing those into "approximate" would put the first and the third
//! behind the same word.

use serde::{Deserialize, Serialize};

use crate::interp::anchors::Axes;

/// How much the carried view can be trusted, worst first when reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Drawn on this revision. Nothing was carried and nothing can be
    /// wrong.
    Current,
    /// Carried, with every feature placed and nothing moved far enough to
    /// land on a different trace or sample.
    ///
    /// Still not *exact*: SPEC §8.3 forbids presenting a carried `y` as
    /// exact however small the displacement, because the two revisions may
    /// measure travel time against different things. This tier says the
    /// picks are where they were, not that the depths are.
    Carried,
    /// Carried, every feature placed, but coordinates moved by enough to
    /// matter — more than half an index unit, so a pick draws on a
    /// different trace or sample than it was put on.
    Approximate,
    /// Carried, and some of the picks fell outside the new revision. §8.1
    /// is explicit that these are dropped and counted, never clamped to the
    /// edge: a pick pushed onto the boundary is a pick in a place nobody
    /// put it. A line that crosses the edge is cut there rather than
    /// dropped (#434), and counts here only when more than half an index
    /// of it was cut away: a line drawn to the edge that ends a fraction of
    /// a trace past it has lost nothing anybody picked.
    Partial,
    /// Not carried at all. There is no shared anchor axis, or the document
    /// carries no axes to carry it through.
    Refused,
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "the callers arrive with the promotion gate (F3 of #148): \
                  deciding whether a carried view may be written down means \
                  asking both of these, and the browser asks them of the \
                  serialized tier rather than through Rust"
    )
)]
impl Severity {
    /// Whether there is a view to draw at all.
    pub fn has_view(self) -> bool {
        !matches!(self, Severity::Refused)
    }

    /// Whether the coordinates may be presented as exact.
    ///
    /// True only for the revision the picks were drawn on. SPEC §8.3 is
    /// unconditional about this: a `y` carried across revisions is never
    /// exact, however small the displacement, because the two revisions
    /// may not measure travel time against the same thing. A depth read
    /// off a carried view is an estimate.
    pub fn is_exact(self) -> bool {
        matches!(self, Severity::Current)
    }
}

/// How far a coordinate may move and still be the same pick.
///
/// Half an index unit: below this a vertex draws on the same trace and the
/// same sample it was put on, so nothing has visibly moved. Above it, the
/// pick is somewhere else on screen, which is worth saying even when every
/// feature was placed.
const SAME_PLACE: f64 = 0.5;

/// A feature that could not be placed on the new revision.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub struct Dropped {
    /// Its position in the document's `features`.
    pub index: usize,
    #[cfg_attr(feature = "server", schema(required = true))]
    pub id: Option<String>,
    #[cfg_attr(feature = "server", schema(required = true))]
    pub label: Option<String>,
}

/// A feature that ran past the edge of the new revision and was cut there
/// (#434): the part inside is the line as drawn, the part outside is gone.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub struct Clipped {
    /// Its position in the document's `features`.
    pub index: usize,
    #[cfg_attr(feature = "server", schema(required = true))]
    pub id: Option<String>,
    #[cfg_attr(feature = "server", schema(required = true))]
    pub label: Option<String>,
    /// How many of its vertices fell outside.
    pub vertices_outside: usize,
    /// How far past the edge it reached, in traces and samples of the new
    /// revision.
    pub beyond_traces: f64,
    pub beyond_samples: f64,
}

impl Clipped {
    /// Whether what was cut away is more than an overshoot of the edge.
    pub fn lost_picks(&self) -> bool {
        self.beyond_traces > SAME_PLACE || self.beyond_samples > SAME_PLACE
    }
}

/// How far the carried coordinates moved, in index units.
///
/// Traces and samples rather than metres or nanoseconds, because that is
/// what the viewer draws in and what "did this pick move" means on screen.
/// The median says whether the revisions broadly agree; the worst says
/// whether any single vertex went somewhere else, which an average would
/// hide behind a thousand that did not.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub struct Displacement {
    pub median_traces: f64,
    pub worst_traces: f64,
    pub median_samples: f64,
    pub worst_samples: f64,
}

///
/// Every field is sent, `null` when it does not apply, so a client reads one
/// shape whatever happened.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub struct CarryReport {
    pub severity: Severity,
    /// The revision the document says it was drawn on, where it says.
    #[cfg_attr(feature = "server", schema(required = true))]
    pub from_revision: Option<String>,
    pub to_revision: String,
    /// Which anchor axis each side was carried through, when it was.
    #[cfg_attr(feature = "server", schema(required = true))]
    pub x_anchor: Option<String>,
    #[cfg_attr(feature = "server", schema(required = true))]
    pub y_anchor: Option<String>,
    /// How many features were placed on the new revision.
    pub kept: usize,
    pub dropped: Vec<Dropped>,
    /// Features kept, but cut at the edge of the new revision.
    pub clipped: Vec<Clipped>,
    /// How far the placed features moved, leaving out those that were cut.
    /// `null` when nothing was carried, when any feature was dropped, or
    /// when every feature was cut.
    #[cfg_attr(feature = "server", schema(required = true))]
    pub moved: Option<Displacement>,
    /// Why it could not be carried. Set exactly when the severity is
    /// `refused`.
    #[cfg_attr(feature = "server", schema(required = true))]
    pub refusal: Option<String>,
    /// One sentence for the banner, written for whoever is looking at the
    /// radargram rather than for a log.
    pub headline: String,
    /// Reasons to check the carried picks against the data that the axes
    /// cannot see, such as one revision being migrated and the other not
    /// (#370). Empty when there are none.
    pub warnings: Vec<String>,
}

/// The carried view, and what it cost.
#[derive(Debug, Clone)]
pub struct Carried {
    /// The document as it should be *drawn*. `None` when refused.
    pub document: Option<gprinterp::Document>,
    pub report: CarryReport,
}

/// The revision a document says it was drawn on.
fn source_revision(document: &gprinterp::Document) -> Option<String> {
    document.source.as_ref().and_then(|s| s.revision_id.clone())
}

/// Convert ridal's axis block into the target description gprinterp wants.
///
/// Through JSON rather than field by field. Both sides model SPEC §7.5 and
/// ridal's type exists to *serialize* to it, so the JSON is the shared
/// definition; a hand-written conversion would be a second, silently
/// diverging copy of a shape the SPEC already fixes.
pub(super) fn target_axes(axes: &Axes) -> Result<gprinterp::RevisionAxes, &'static str> {
    let pull = |axis: &Option<crate::interp::anchors::Axis>| -> Vec<gprinterp::AnchorAxis> {
        axis.as_ref()
            .map(|axis| {
                axis.anchor
                    .iter()
                    .filter_map(|a| {
                        serde_json::to_value(a)
                            .ok()
                            .and_then(|v| serde_json::from_value(v).ok())
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let x = pull(&axes.x);
    let y = pull(&axes.y);
    // Named separately, because the two are missing for different reasons
    // and only one of them is common. A `y` axis is absent when time zero
    // has never been located — no zero correction has run — and "this
    // radargram does not describe its axes" would send someone looking for
    // a problem in the wrong place.
    match (x.is_empty(), y.is_empty()) {
        (false, false) => Ok(gprinterp::RevisionAxes { x, y }),
        (true, true) => Err("this revision describes neither of its axes"),
        (true, false) => Err("this revision does not describe its trace axis"),
        // Deliberately not "time zero was never located". That was the
        // only way to have no `y` axis when this message was written; an
        // uncorrected revision now offers `recording_time`, so reaching
        // here means something else -- a per-trace crop, an unusable
        // sample interval -- and naming the wrong cause sends the reader
        // looking in the wrong place.
        (false, true) => Err(
            "this revision offers no usable sample axis: neither a travel time nor \
             the recording clock could be described for it",
        ),
    }
}

/// Give a document the axes a snapshot preserved, when it carries none.
///
/// The case this exists for: interpretations saved before the picker
/// emitted `coordinates.axes` at all. They record which revision they were
/// drawn on and nothing about what its indices meant, so §8.1 has nothing
/// to evaluate them through and refuses — permanently, for picks that are
/// otherwise perfectly good.
///
/// #148's snapshots are exactly the missing half. A superseded revision's
/// mapping is kept precisely so a document drawn on it can still be
/// placed, and rescuing documents that never carried their own axes is
/// named there as one of the reasons for keeping them.
///
/// An `explicit` mapping, one value per index, because that is what a
/// snapshot is: the axis as it stood, not a summary of it. A document that
/// already carries its own axes is returned untouched — what it says about
/// itself beats what was inferred about it.
pub fn with_snapshot_axes(
    document: &gprinterp::Document,
    snapshot: &crate::project::revisions::AxisSnapshot,
) -> gprinterp::Document {
    let already = document
        .coordinates
        .as_ref()
        .and_then(|c| c.axes.as_ref())
        .is_some_and(|axes| {
            !axes
                .x
                .as_ref()
                .map(|a| a.anchors())
                .unwrap_or(&[])
                .is_empty()
                && !axes
                    .y
                    .as_ref()
                    .map(|a| a.anchors())
                    .unwrap_or(&[])
                    .is_empty()
        });
    if already {
        return with_snapshot_recording_clock(document, snapshot);
    }
    let Some(y_anchor) = snapshot.y_anchor.as_deref() else {
        // A snapshot that never recorded which anchor its values are is
        // not a mapping anything may be carried through: the numbers alone
        // cannot say whether they are travel time or a recording clock,
        // and guessing is the mistake §8.3 is about.
        return document.clone();
    };
    if snapshot.x_values.len() < 2 || snapshot.y_values.len() < 2 {
        return document.clone();
    }

    let explicit = |name: &str, values: &[f64], unit: &str| {
        serde_json::json!({
            "name": name,
            "unit": unit,
            "type": "explicit",
            "values": values,
        })
    };
    // Both of the revision's `y` anchors where it had two. Offering only
    // the preferred one left a corrected revision's snapshot unable to
    // relate to an uncorrected revision, which has only the recording
    // clock -- no shared anchor, though both files have that mapping and
    // it is exact.
    let mut y = vec![explicit(y_anchor, &snapshot.y_values, "ns")];
    if let Some(alternate) = snapshot_alternate(snapshot) {
        y.push(alternate);
    }
    let axes = serde_json::json!({
        "x": {"anchor": [explicit("trace_time", &snapshot.x_values, "s")]},
        "y": {"anchor": y},
    });

    let mut out = document.clone();
    let coordinates = out.coordinates.get_or_insert_with(Default::default);
    coordinates.axes = serde_json::from_value(axes).ok();
    out
}

/// A snapshot's second `y` anchor as a gprinterp anchor, unless it is a
/// corrected revision's clock kept the pre-#370 way, which is wrong.
fn snapshot_alternate(
    snapshot: &crate::project::revisions::AxisSnapshot,
) -> Option<serde_json::Value> {
    let alternate = snapshot.y_alternate.as_ref()?;
    if alternate.is_stale_for(snapshot.y_anchor.as_deref()) {
        return None;
    }
    Some(match &alternate.tiepoints {
        Some(points) => serde_json::json!({
            "name": alternate.name,
            "unit": "ns",
            "type": "tiepoints",
            "interpolation": "linear",
            "points": points
                .iter()
                .map(|[sample, value]| serde_json::json!({"trace": sample, "x": value}))
                .collect::<Vec<_>>(),
        }),
        None => serde_json::json!({
            "name": alternate.name,
            "unit": "ns",
            "type": "explicit",
            "values": snapshot
                .y_values
                .iter()
                .map(|v| v + alternate.offset)
                .collect::<Vec<f64>>(),
        }),
    })
}

/// A document with axes of its own, given the snapshot's recording clock in
/// place of a stale one (#370).
///
/// A document saved on a corrected revision before #370 carries the wrong,
/// regular clock, which [`carry`] sets aside. If its revision was superseded
/// since, the snapshot taken then has the clock reconstructed, and the
/// picks can go on relating to uncorrected revisions through it.
fn with_snapshot_recording_clock(
    document: &gprinterp::Document,
    snapshot: &crate::project::revisions::AxisSnapshot,
) -> gprinterp::Document {
    let Some(clock) = snapshot
        .y_alternate
        .as_ref()
        .filter(|a| a.name == "recording_time" && a.tiepoints.is_some())
        .and_then(|_| snapshot_alternate(snapshot))
    else {
        return document.clone();
    };
    let Ok(mut value) = serde_json::to_value(document) else {
        return document.clone();
    };
    let Some(anchors) = value
        .pointer_mut("/coordinates/axes/y/anchor")
        .and_then(|a| a.as_array_mut())
    else {
        return document.clone();
    };
    if !has_stale_recording_clock(anchors) {
        return document.clone();
    }
    anchors.retain(|a| a["name"] != "recording_time");
    anchors.push(clock);
    serde_json::from_value(value).unwrap_or_else(|_| document.clone())
}

/// Whether a `y` anchor list carries the recording clock a corrected
/// revision used to offer: regular, beside `twtt_normal_incidence`.
///
/// Before #370 a revision corrected for antenna separation offered its
/// recording clock as a regular axis, as though the samples had not been
/// resampled onto a depth grid. Documents saved on one, and snapshots kept
/// of one, carry that axis, and carrying through it places picks several
/// samples from where they were drawn while reporting that nothing moved.
/// The travel-time anchor's name is what tells such a revision apart.
fn has_stale_recording_clock(anchors: &[serde_json::Value]) -> bool {
    let named = |name: &str| anchors.iter().any(|a| a["name"] == name);
    named("twtt_normal_incidence")
        && anchors
            .iter()
            .any(|a| a["name"] == "recording_time" && a["type"] == "regular")
}

/// The document without a stale recording clock, and whether it had one.
///
/// Set aside rather than corrected: the document cannot say how its
/// revision was corrected, and a wrong axis is worse than a missing one.
/// What is left still carries onto any revision with the same correction,
/// through `twtt_normal_incidence`.
fn without_stale_recording_clock(document: &gprinterp::Document) -> (gprinterp::Document, bool) {
    let Ok(mut value) = serde_json::to_value(document) else {
        return (document.clone(), false);
    };
    let Some(anchors) = value
        .pointer_mut("/coordinates/axes/y/anchor")
        .and_then(|a| a.as_array_mut())
    else {
        return (document.clone(), false);
    };
    if !has_stale_recording_clock(anchors) {
        return (document.clone(), false);
    }
    anchors.retain(|a| a["name"] != "recording_time");
    match serde_json::from_value(value) {
        Ok(cleaned) => (cleaned, true),
        Err(_) => (document.clone(), false),
    }
}

/// Every `(x, y)` vertex of every feature, in order.
fn vertices(document: &gprinterp::Document) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    for feature in &document.features {
        for position in feature.geometry.positions() {
            if let (Some(x), Some(y)) = (position.x(), position.y()) {
                out.push((x, y));
            }
        }
    }
    out
}

fn median(mut values: Vec<f64>) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let middle = values.len() / 2;
    if values.len() % 2 == 1 {
        return values[middle];
    }
    // The mean of the two middle values, not the upper one. A two-vertex
    // line displaced by 0 and 10 has a typical movement of 5, and
    // reporting 10 overstates it — on the number the banner offers as the
    // ordinary case rather than the worst.
    (values[middle - 1] + values[middle]) / 2.0
}

/// How far the kept vertices moved.
///
/// Only meaningful when nothing was dropped: a drop changes which vertices
/// exist, so the two lists stop corresponding and pairing them by position
/// would compare unrelated points. A partial carry reports its drops
/// instead, which is the more serious fact anyway.
fn displacement(before: &gprinterp::Document, after: &gprinterp::Document) -> Option<Displacement> {
    let (from, to) = (vertices(before), vertices(after));
    if from.len() != to.len() || from.is_empty() {
        return None;
    }
    let dx: Vec<f64> = from
        .iter()
        .zip(&to)
        .map(|(a, b)| (b.0 - a.0).abs())
        .collect();
    let dy: Vec<f64> = from
        .iter()
        .zip(&to)
        .map(|(a, b)| (b.1 - a.1).abs())
        .collect();
    let worst = |v: &[f64]| v.iter().copied().fold(0.0_f64, f64::max);
    Some(Displacement {
        worst_traces: worst(&dx),
        worst_samples: worst(&dy),
        median_traces: median(dx),
        median_samples: median(dy),
    })
}

/// How far the farthest cut line reached past the edge, for a headline.
fn farthest(cut: &[&Clipped]) -> String {
    let traces = cut.iter().map(|c| c.beyond_traces).fold(0.0_f64, f64::max);
    let samples = cut.iter().map(|c| c.beyond_samples).fold(0.0_f64, f64::max);
    match (traces > SAME_PLACE, samples > SAME_PLACE) {
        (true, true) => format!("{traces:.0} traces and {samples:.0} samples"),
        (false, true) => format!("{samples:.0} samples"),
        _ => format!("{traces:.0} traces"),
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("{n} {one}")
    } else {
        format!("{n} {many}")
    }
}

/// A document with what the snapshot of the revision it was drawn on can
/// add to its axes.
///
/// A document that carries no axes of its own is not necessarily
/// unplaceable: #148 keeps the superseded revision's mapping precisely so
/// picks drawn before the picker emitted axes can still be carried.
/// Without this the snapshot was written, kept, listed — and never read by
/// the one thing it was for. It is also where a document saved on a
/// corrected revision before #370 gets the recording clock it should have
/// had. Every path that carries a stored document goes through this, so
/// the view, adopting and a replace's report agree on what can be placed.
pub fn with_kept_axes(
    project: &crate::project::Project,
    radargram: &crate::identity::RadargramId,
    document: &gprinterp::Document,
) -> gprinterp::Document {
    let Some(from) = document
        .source
        .as_ref()
        .and_then(|s| s.revision_id.as_deref())
    else {
        return document.clone();
    };
    let document = if drawn_on_facts(project, radargram, from).separation_corrected == Some(true) {
        without_regular_recording_clock(document)
    } else {
        document.clone()
    };
    crate::project::revisions::get(project.documents(), radargram, from)
        .ok()
        .flatten()
        .map(|snapshot| with_snapshot_axes(&document, &snapshot))
        .unwrap_or(document)
}

/// What the ledger recorded about a revision's processing.
pub fn drawn_on_facts(
    project: &crate::project::Project,
    radargram: &crate::identity::RadargramId,
    revision: &str,
) -> crate::project::revisions::ledger::RevisionFacts {
    crate::project::revisions::ledger::read(project.documents())
        .map(|(ledger, _)| {
            crate::project::revisions::ledger::facts(&ledger, radargram.as_str(), revision)
        })
        .unwrap_or_default()
}

/// `document`, stored for `radargram` in `project`, as it is drawn on the
/// revision `revision` of the file at `path`: what the viewer's
/// `GET .../carried` shows, and what a figure (#142) draws.
///
/// The axes are checked against the checksum the ledger recorded for the
/// project's current revision, which is the only thing that can see a file
/// edited in place and given back its old processing date. A file that is
/// not the current revision has no such record and is read as it is.
pub fn carried_for_drawing(
    project: &crate::project::Project,
    radargram: &crate::identity::RadargramId,
    path: &std::path::Path,
    revision: &crate::identity::RevisionId,
    document: &gprinterp::Document,
) -> Carried {
    let axes = drawing_axes(project, radargram, path, revision);
    let source = with_kept_axes(project, radargram, document);
    carry(&source, &axes, revision.as_str())
}

/// The axes of the revision `revision` of the file at `path`, which
/// [`carried_for_drawing`] carries onto: read once, for callers that carry
/// many documents onto the same revision.
pub fn drawing_axes(
    project: &crate::project::Project,
    radargram: &crate::identity::RadargramId,
    path: &std::path::Path,
    revision: &crate::identity::RevisionId,
) -> Axes {
    let baseline = crate::project::revisions::ledger::read(project.documents())
        .ok()
        .and_then(|(ledger, _)| {
            ledger
                .current(radargram.as_str())
                .filter(|record| record.revision_id == revision.as_str())
                .and_then(|record| record.axis_checksum.clone())
        });
    crate::interp::anchors::axes_for_revision_checked(
        path,
        radargram,
        revision,
        baseline.as_deref(),
    )
}

/// `document` as derived layers evaluate it on the revision `axes`
/// describes (#434), and whether it could not be carried there.
///
/// The carried view when there is one, so a consensus is computed over the
/// lines the viewer draws. A document that cannot be carried is used as it
/// is stored, as the viewer and figures draw it: leaving it out would change
/// every existing consensus that includes picks imported without a
/// revision, and silently. The flag is for saying so.
pub fn for_evaluation(
    project: &crate::project::Project,
    radargram: &crate::identity::RadargramId,
    axes: &Axes,
    revision: &str,
    document: gprinterp::Document,
) -> (gprinterp::Document, bool) {
    let source = with_kept_axes(project, radargram, &document);
    match carry(&source, axes, revision).document {
        Some(carried) => (carried, false),
        None => (document, true),
    }
}

/// Show `document` on the revision `axes` describes.
///
/// `to_revision` is the revision those axes belong to, already checked
/// against the file by [`crate::interp::anchors::axes_for_revision`].
pub fn carry(document: &gprinterp::Document, axes: &Axes, to_revision: &str) -> Carried {
    let from_revision = source_revision(document);
    let total = document.features.len();

    let refuse = |reason: String, headline: String| Carried {
        document: None,
        report: CarryReport {
            severity: Severity::Refused,
            from_revision: from_revision.clone(),
            to_revision: to_revision.to_string(),
            x_anchor: None,
            y_anchor: None,
            kept: 0,
            dropped: Vec::new(),
            clipped: Vec::new(),
            moved: None,
            refusal: Some(reason),
            headline,
            warnings: Vec::new(),
        },
    };

    // Drawn on this revision: there is nothing to carry, and saying so is
    // not the same as saying a carry succeeded.
    if from_revision.as_deref() == Some(to_revision) {
        return Carried {
            document: Some(document.clone()),
            report: CarryReport {
                severity: Severity::Current,
                from_revision,
                to_revision: to_revision.to_string(),
                x_anchor: None,
                y_anchor: None,
                kept: total,
                dropped: Vec::new(),
                clipped: Vec::new(),
                moved: None,
                refusal: None,
                headline: "These picks were drawn on the revision you are looking at.".to_string(),
                warnings: Vec::new(),
            },
        };
    }

    let (document, stale_clock) = without_stale_recording_clock(document);
    let document = &document;

    let target = match target_axes(axes) {
        Ok(target) => target,
        Err(why) => {
            return refuse(
                why.to_string(),
                format!(
                    "These picks were drawn on an earlier version and cannot be placed \
                     on this one, because {why}. They are kept exactly as drawn."
                ),
            )
        }
    };

    let outcome = match gprinterp::reanchor(document, &target) {
        Ok(outcome) => outcome,
        Err(e) if stale_clock => {
            return refuse(
                format!("{e}; the recording clock saved with the picks was set aside (#370)"),
                "These picks were drawn on a revision corrected for antenna separation, \
                 and the recording clock saved with them is from before Ridal accounted \
                 for that correction moving the samples. They can be carried onto \
                 revisions with the same correction, but not onto this one. They are \
                 kept exactly as drawn."
                    .to_string(),
            )
        }
        Err(e) => {
            return refuse(
                e.to_string(),
                format!(
                    "These picks were drawn on an earlier revision and cannot be \
                     placed on this one: {e}."
                ),
            )
        }
    };

    let dropped: Vec<Dropped> = outcome
        .dropped
        .iter()
        .map(|d| Dropped {
            index: d.index,
            id: d.id.clone(),
            label: d.label.clone(),
        })
        .collect();
    let clipped: Vec<Clipped> = outcome
        .clipped
        .iter()
        .map(|c| Clipped {
            index: c.index,
            id: c.id.clone(),
            label: c.label.clone(),
            vertices_outside: c.outside,
            beyond_traces: c.beyond_x,
            beyond_samples: c.beyond_y,
        })
        .collect();
    let kept = outcome.document.features.len();
    // With nothing dropped, kept feature `i` is input feature `i`. A cut
    // feature has vertices the input did not, so it is left out of the
    // comparison rather than paired vertex by vertex with the wrong ones.
    let moved = dropped
        .is_empty()
        .then(|| {
            let uncut = |doc: &gprinterp::Document| {
                let mut doc = doc.clone();
                doc.features = doc
                    .features
                    .into_iter()
                    .enumerate()
                    .filter(|(i, _)| !clipped.iter().any(|c| c.index == *i))
                    .map(|(_, f)| f)
                    .collect();
                doc
            };
            displacement(&uncut(document), &uncut(&outcome.document))
        })
        .flatten();
    let cut_short: Vec<&Clipped> = clipped.iter().filter(|c| c.lost_picks()).collect();

    // Worst first. A partial carry is more serious than one that merely
    // moved, because something is missing from the view rather than being
    // imprecise in it, and the banner should name the worse of the two.
    //
    // `outcome.y_is_approximate` is not consulted: gprinterp sets it for
    // every cross-revision carry, because §8.3 is unconditional, so it
    // does not distinguish between two carries. The displacement does.
    let moved_far =
        moved.is_some_and(|m| m.worst_traces > SAME_PLACE || m.worst_samples > SAME_PLACE);
    let severity = if !dropped.is_empty() || !cut_short.is_empty() {
        Severity::Partial
    } else if moved_far || moved.is_none() {
        // `None` means the vertex lists could not be compared, which on
        // this branch means the document had no vertices to compare. With
        // nothing measured there is nothing to claim, so it takes the
        // more careful of the two tiers.
        Severity::Approximate
    } else {
        Severity::Carried
    };

    let headline = match severity {
        Severity::Partial if dropped.is_empty() => format!(
            "Carried from an earlier revision, and {} past the edge of this one \
             and {} cut there, by up to {}. A pick outside the new revision is \
             left out rather than pushed to the edge.",
            plural(cut_short.len(), "line runs", "lines run"),
            if cut_short.len() == 1 { "is" } else { "are" },
            farthest(&cut_short),
        ),
        Severity::Partial => format!(
            "Carried from an earlier revision, and {} did not fit on this one — \
             {} shown{}. A pick outside the new revision is left out rather than \
             pushed to the edge.",
            plural(dropped.len(), "line", "lines"),
            plural(kept, "line is", "lines are"),
            if cut_short.is_empty() {
                String::new()
            } else {
                format!(
                    ", {} of them cut at the edge by up to {}",
                    cut_short.len(),
                    farthest(&cut_short)
                )
            },
        ),
        Severity::Approximate => format!(
            "Carried from an earlier revision through '{}' and '{}', and the picks \
             moved: {} on screen. Depth here is an estimate — the two revisions \
             need not measure travel time against the same thing.",
            outcome.x_anchor,
            outcome.y_anchor,
            moved
                .map(|m| format!(
                    "up to {:.1} traces and {:.1} samples",
                    m.worst_traces, m.worst_samples
                ))
                .unwrap_or_else(|| "by an unmeasured amount".to_string()),
        ),
        _ => format!(
            "Carried from an earlier revision through '{}' and '{}'. {} placed, \
             none of them visibly moved. Depth is still an estimate: a carried \
             travel time is never exact.",
            outcome.x_anchor,
            outcome.y_anchor,
            plural(kept, "line", "lines"),
        ),
    };

    Carried {
        document: Some(outcome.document),
        report: CarryReport {
            severity,
            from_revision,
            to_revision: to_revision.to_string(),
            x_anchor: Some(outcome.x_anchor),
            y_anchor: Some(outcome.y_anchor),
            kept,
            dropped,
            clipped,
            moved,
            refusal: None,
            headline,
            warnings: Vec::new(),
        },
    }
}

/// Add what the revisions' processing says the axes cannot account for.
///
/// Migration moves reflections within the image and leaves the grid where
/// it was, so a pick carried between a migrated and an unmigrated revision
/// is placed exactly -- on data that may have moved from under it. That is
/// a *may*: a flat reflector does not move at all. So it is a warning on a
/// carry that went ahead, never a refusal. Said only where both sides are
/// known, since an unknown is not a difference.
///
/// A moved time zero (#470) is said too: see [`time_zero_warning`].
pub fn add_processing_warnings(
    carried: &mut Carried,
    from: crate::project::revisions::ledger::RevisionFacts,
    to: crate::project::revisions::ledger::RevisionFacts,
) {
    if !carried.report.severity.has_view() || carried.report.severity == Severity::Current {
        return;
    }
    if let (Some(from), Some(to)) = (from.migrated, to.migrated) {
        if from != to {
            let (drawn, now) = if from {
                ("a migrated revision", "this one is not")
            } else {
                ("a revision that was not migrated", "this one is")
            };
            carried.report.warnings.push(format!(
                "These picks were drawn on {drawn}, and {now}. Migration moves \
                 reflections without moving the grid, so the picks are where they were \
                 drawn but the reflectors under them may have moved. Check them \
                 against the data."
            ));
        }
    }
    if let Some(warning) = time_zero_warning(carried.report.y_anchor.as_deref(), from, to) {
        carried.report.warnings.push(warning);
    }
}

/// What a difference in time zero between two revisions did to a carry.
///
/// Through the recording clock a pick stays on the same data however time
/// zero moved, which is why it is the preferred anchor; its travel time and
/// depth still changed, and that is worth a line. Through a travel time
/// (when either revision has no regular recording clock, such as after a
/// per-trace zero correction or an external NMO) the pick keeps its travel
/// time, so the data moved under it by however far time zero moved: that is
/// the warning that matters. A revision whose time zero was never located
/// carried onto one where it was, or back, is the user's own change and
/// carries exactly; it is said because every depth changed with it.
///
/// Nothing is said for moves under half a sample, which draw on the same
/// sample, or where either side is unknown.
fn time_zero_warning(
    y_anchor: Option<&str>,
    from: crate::project::revisions::ledger::RevisionFacts,
    to: crate::project::revisions::ledger::RevisionFacts,
) -> Option<String> {
    let (Some(drawn), Some(now)) = (from.time_zero_ns, to.time_zero_ns) else {
        return None;
    };
    match (drawn > 0., now > 0.) {
        (false, false) => None,
        (false, true) => Some(
            "These picks were drawn on a revision whose time zero was never located, and \
             this one has a zero correction. They are on the same data, but their travel \
             times and depths are now measured from time zero."
                .to_string(),
        ),
        (true, false) => Some(
            "These picks were drawn on a revision with a zero correction, and this one \
             has none. They are on the same data, but their travel times and depths are \
             now measured from wherever the recording started."
                .to_string(),
        ),
        (true, true) => {
            let moved = now - drawn;
            let dt = to.sample_interval_ns.or(from.sample_interval_ns)?;
            if moved.abs() <= dt / 2. {
                return None;
            }
            let direction = if moved > 0. { "later" } else { "earlier" };
            let size = format!(
                "{:.1} ns ({:.1} samples) {direction}",
                moved.abs(),
                moved.abs() / dt
            );
            Some(if y_anchor == Some("recording_time") {
                format!(
                    "Time zero is {size} here than on the revision these picks were \
                     drawn on. They are on the same data, but their travel times and \
                     depths changed by that much."
                )
            } else {
                format!(
                    "Time zero is {size} here than on the revision these picks were \
                     drawn on, and they could only be carried by travel time, which is \
                     measured from time zero. They kept their travel times, so the data \
                     under them moved by that much. Check them against the data."
                )
            })
        }
    }
}

/// The document without a regular `recording_time` anchor.
///
/// For a document the ledger knows was drawn on a revision corrected for
/// antenna separation, where that anchor can only be the stale clock of
/// [`has_stale_recording_clock`] -- including on a revision that never
/// located time zero, which has no `twtt_normal_incidence` to recognise it
/// by.
pub fn without_regular_recording_clock(document: &gprinterp::Document) -> gprinterp::Document {
    let Ok(mut value) = serde_json::to_value(document) else {
        return document.clone();
    };
    let Some(anchors) = value
        .pointer_mut("/coordinates/axes/y/anchor")
        .and_then(|a| a.as_array_mut())
    else {
        return document.clone();
    };
    let before = anchors.len();
    anchors.retain(|a| !(a["name"] == "recording_time" && a["type"] == "regular"));
    if anchors.len() == before {
        return document.clone();
    }
    serde_json::from_value(value).unwrap_or_else(|_| document.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interp::anchors::{AnchorAxis, Axis};

    /// A `regular` axis, as a radargram with even spacing declares it.
    fn regular(name: &str, unit: &str, t0: f64, dt: f64) -> Axis {
        Axis {
            anchor: vec![AnchorAxis {
                name: name.to_string(),
                unit: unit.to_string(),
                type_: "regular",
                t0: Some(t0),
                dt: Some(dt),
                points: None,
                interpolation: None,
            }],
        }
    }

    /// A `tiepoints` axis running from trace 0 to `last`.
    ///
    /// A `regular` axis is unbounded — SPEC §7.5.1 gives it a start and a
    /// step and no end — so nothing can fall outside one. Ridal emits
    /// tiepoints for `x` on any real radargram, because acquisition time
    /// is not evenly spaced, and that is what gives the axis an extent.
    fn tiepoints(name: &str, unit: &str, t0: f64, last: f64) -> Axis {
        Axis {
            anchor: vec![AnchorAxis {
                name: name.to_string(),
                unit: unit.to_string(),
                type_: "tiepoints",
                t0: None,
                dt: None,
                points: Some(vec![
                    crate::interp::anchors::Tiepoint { trace: 0.0, x: t0 },
                    crate::interp::anchors::Tiepoint {
                        trace: last,
                        x: t0 + last,
                    },
                ]),
                interpolation: Some("linear"),
            }],
        }
    }

    /// Axes for a revision whose traces start at `t0` seconds and whose
    /// samples start at `y0` nanoseconds.
    fn axes(t0: f64, y0: f64, y_name: &str) -> Axes {
        Axes {
            x: Some(regular("trace_time", "s", t0, 1.0)),
            y: Some(regular(y_name, "ns", y0, 1.0)),
        }
    }

    /// A document drawn on `from`, with one line through the given
    /// `(trace, sample)` pairs.
    fn document(from: &str, axes: &Axes, points: &[(f64, f64)]) -> gprinterp::Document {
        let coordinates = serde_json::json!({
            "space": "index",
            "axes": {
                "x": serde_json::to_value(axes.x.as_ref().unwrap()).unwrap(),
                "y": serde_json::to_value(axes.y.as_ref().unwrap()).unwrap(),
            }
        });
        serde_json::from_value(serde_json::json!({
            "key": "line-01",
            "source": {"radargram_id": "line-01", "revision_id": from},
            "coordinates": coordinates,
            "features": [{
                "type": "Feature",
                "geometry": {
                    "type": "LineString",
                    "coordinates": points.iter().map(|(x, y)| vec![*x, *y]).collect::<Vec<_>>(),
                },
                "properties": {"id": "f-0001", "label": "bed"}
            }]
        }))
        .unwrap()
    }

    #[test]
    fn the_typical_movement_is_the_middle_of_an_even_count_too() {
        // The banner offers this as the ordinary case next to the worst.
        // Taking the upper middle value reported a two-vertex line
        // displaced by 0 and 10 as typically moving 10, which is the worst
        // case wearing the label of the ordinary one.
        assert_eq!(median(vec![0.0, 10.0]), 5.0);
        assert_eq!(median(vec![10.0, 0.0]), 5.0, "order does not matter");
        assert_eq!(median(vec![1.0, 2.0, 3.0]), 2.0, "odd counts unchanged");
        assert_eq!(median(vec![7.0]), 7.0);
        assert_eq!(median(Vec::new()), 0.0);
    }

    #[test]
    fn a_difference_in_migration_is_a_warning_not_a_refusal() {
        // #370: migration moves reflections, not the grid, so the picks are
        // placed exactly and may still sit on data that moved.
        use crate::project::revisions::ledger::RevisionFacts;
        let drawn_on = axes(0.0, 0.0, "twtt");
        let doc = document("rev-a", &drawn_on, &[(2.0, 3.0), (4.0, 5.0)]);
        let facts = |migrated| RevisionFacts {
            separation_corrected: Some(false),
            migrated: Some(migrated),
            ..Default::default()
        };

        let mut carried = carry(&doc, &drawn_on, "rev-b");
        add_processing_warnings(&mut carried, facts(false), facts(true));
        assert!(carried.report.severity.has_view());
        assert_eq!(carried.report.warnings.len(), 1);
        assert!(carried.report.warnings[0].contains("may have moved"));

        for (from, to) in [
            (facts(true), facts(true)),
            (RevisionFacts::default(), facts(true)),
        ] {
            let mut carried = carry(&doc, &drawn_on, "rev-b");
            add_processing_warnings(&mut carried, from, to);
            assert!(carried.report.warnings.is_empty(), "{from:?} -> {to:?}");
        }

        // Nothing carried, nothing to warn about.
        let mut current = carry(&doc, &drawn_on, "rev-a");
        add_processing_warnings(&mut current, facts(false), facts(true));
        assert!(current.report.warnings.is_empty());
    }

    #[test]
    fn a_moved_time_zero_is_said_according_to_how_the_picks_were_carried() {
        // #470.
        use crate::project::revisions::ledger::RevisionFacts;
        let at = |time_zero| RevisionFacts {
            time_zero_ns: Some(time_zero),
            sample_interval_ns: Some(3.0),
            ..Default::default()
        };
        let clock = time_zero_warning(Some("recording_time"), at(100.), at(124.)).unwrap();
        assert!(clock.contains("24.0 ns (8.0 samples) later"), "{clock}");
        assert!(clock.contains("same data"), "{clock}");
        let travel = time_zero_warning(Some("twtt"), at(100.), at(97.)).unwrap();
        assert!(travel.contains("3.0 ns (1.0 samples) earlier"), "{travel}");
        assert!(travel.contains("Check them"), "{travel}");
        assert!(
            time_zero_warning(Some("twtt"), at(100.), at(101.)).is_none(),
            "under half a sample draws on the same sample"
        );
        let none = time_zero_warning(Some("recording_time"), at(0.), at(100.)).unwrap();
        assert!(none.contains("never located"), "{none}");
        let back = time_zero_warning(Some("recording_time"), at(100.), at(0.)).unwrap();
        assert!(back.contains("has none"), "{back}");
        assert!(time_zero_warning(Some("recording_time"), at(0.), at(0.)).is_none());
        assert!(
            time_zero_warning(Some("twtt"), RevisionFacts::default(), at(100.)).is_none(),
            "an unknown is not a difference"
        );
    }

    #[test]
    fn a_ledger_known_correction_sets_aside_a_regular_clock_without_a_travel_time() {
        // A corrected revision that never located time zero has no
        // `twtt_normal_incidence` to recognise its stale clock by, so the
        // route strips it on the ledger's word instead.
        let drawn_on = axes(0.0, 100.0, "recording_time");
        let doc = document("rev-a", &drawn_on, &[(2.0, 3.0)]);
        let stripped = without_regular_recording_clock(&doc);
        let value = serde_json::to_value(&stripped).unwrap();
        let anchors = value
            .pointer("/coordinates/axes/y/anchor")
            .and_then(|a| a.as_array())
            .map(Vec::len)
            .unwrap_or(0);
        assert_eq!(anchors, 0, "{value}");
        let refused = carry(&stripped, &axes(0.0, 100.0, "recording_time"), "rev-b");
        assert_eq!(refused.report.severity, Severity::Refused);
    }

    #[test]
    fn a_document_with_no_axes_of_its_own_can_borrow_a_snapshot() {
        // Interpretations saved before the picker emitted
        // `coordinates.axes` record which revision they were drawn on and
        // nothing about what its indices meant, so §8.1 refuses them
        // permanently. #148 keeps the superseded revision's mapping for
        // exactly this, and the snapshot was being written, kept and
        // listed without ever being read by the one thing it was for.
        let drawn_on = axes(0.0, 0.0, "twtt");
        let mut doc = document("rev-a", &drawn_on, &[(2.0, 3.0)]);
        doc.coordinates = None;

        let now = axes(0.0, 0.0, "twtt");
        let bare = carry(&doc, &now, "rev-b");
        assert_eq!(
            bare.report.severity,
            Severity::Refused,
            "nothing to evaluate it through"
        );

        // The mapping the old revision had, kept when it was superseded.
        let snapshot = crate::project::revisions::AxisSnapshot {
            radargram_id: "line-01".to_string(),
            revision_id: "rev-a".to_string(),
            y_anchor: Some("twtt".to_string()),
            y_values: (0..64).map(|i| f64::from(i)).collect(),
            x_values: (0..64).map(|i| 1_000.0 + f64::from(i)).collect(),
            y_alternate: None,
        };
        let rescued = with_snapshot_axes(&doc, &snapshot);
        let carried = carry(&rescued, &now, "rev-b");
        assert_ne!(
            carried.report.severity,
            Severity::Refused,
            "{}",
            carried.report.headline
        );
        assert!(carried.document.is_some());

        // And a document that already has axes keeps its own: what it says
        // about itself beats what was inferred about it.
        let with_own = document("rev-a", &drawn_on, &[(2.0, 3.0)]);
        assert_eq!(with_snapshot_axes(&with_own, &snapshot), with_own);
    }

    #[test]
    fn a_snapshot_lends_both_of_its_anchors() {
        // A corrected revision prefers `twtt`, so its snapshot stored only
        // that -- and a document rescued from it could then not be shown
        // on an *uncorrected* revision, which offers only the recording
        // clock. No shared anchor, though both files have that mapping and
        // it is exact.
        let drawn_on = axes(0.0, 0.0, "twtt");
        let mut doc = document("rev-a", &drawn_on, &[(2.0, 3.0)]);
        doc.coordinates = None;

        let snapshot = crate::project::revisions::AxisSnapshot {
            radargram_id: "line-01".to_string(),
            revision_id: "rev-a".to_string(),
            y_anchor: Some("twtt".to_string()),
            y_values: (0..64).map(f64::from).collect(),
            x_values: (0..64).map(|i| 1_000.0 + f64::from(i)).collect(),
            // Time zero sat 50 ns into the recording.
            y_alternate: Some(crate::project::revisions::AlternateAnchor {
                name: "recording_time".to_string(),
                offset: 50.0,
                tiepoints: None,
            }),
        };
        let rescued = with_snapshot_axes(&doc, &snapshot);
        let names: Vec<String> = rescued
            .coordinates
            .as_ref()
            .unwrap()
            .axes
            .as_ref()
            .unwrap()
            .y
            .as_ref()
            .unwrap()
            .anchors()
            .iter()
            .map(|a| a.name.clone())
            .collect();
        assert_eq!(names, vec!["twtt", "recording_time"]);

        // And it carries onto a revision that has only the clock.
        let uncorrected = Axes {
            x: Some(regular("trace_time", "s", 1_000.0, 1.0)),
            y: Some(regular("recording_time", "ns", 0.0, 1.0)),
        };
        let carried = carry(&rescued, &uncorrected, "rev-b");
        assert_ne!(
            carried.report.severity,
            Severity::Refused,
            "{}",
            carried.report.headline
        );
        assert_eq!(carried.report.y_anchor.as_deref(), Some("recording_time"));
    }

    #[test]
    fn a_snapshot_that_never_named_its_anchor_lends_nothing() {
        // Numbers alone cannot say whether they are travel time or a
        // recording clock, and guessing is the mistake §8.3 is about.
        let drawn_on = axes(0.0, 0.0, "twtt");
        let mut doc = document("rev-a", &drawn_on, &[(2.0, 3.0)]);
        doc.coordinates = None;
        let snapshot = crate::project::revisions::AxisSnapshot {
            radargram_id: "line-01".to_string(),
            revision_id: "rev-a".to_string(),
            y_anchor: None,
            y_values: (0..64).map(f64::from).collect(),
            x_values: (0..64).map(|i| 1_000.0 + f64::from(i)).collect(),
            y_alternate: None,
        };
        assert_eq!(with_snapshot_axes(&doc, &snapshot), doc);
    }

    #[test]
    fn a_document_drawn_on_this_revision_is_not_reported_as_carried() {
        // "Nothing to do" and "carried successfully" are different facts,
        // and a banner that cannot tell them apart would announce a
        // migration on every radargram anyone opens.
        let axes = axes(0.0, 0.0, "twtt");
        let doc = document("rev-a", &axes, &[(5.0, 2.0), (30.0, 3.0)]);
        let carried = carry(&doc, &axes, "rev-a");
        assert_eq!(carried.report.severity, Severity::Current);
        assert!(carried.report.moved.is_none(), "nothing was carried");
        assert_eq!(carried.document.unwrap().features.len(), 1);
    }

    #[test]
    fn a_shifted_revision_carries_and_reports_how_far_it_moved() {
        // The new revision starts ten traces later, so the same instant is
        // ten traces earlier in its index space. That is the ordinary case
        // a subset produces.
        let drawn_on = axes(0.0, 0.0, "twtt");
        let now = axes(10.0, 0.0, "twtt");
        let doc = document("rev-a", &drawn_on, &[(15.0, 2.0), (30.0, 3.0)]);

        let carried = carry(&doc, &now, "rev-b");
        assert_eq!(
            carried.report.severity,
            Severity::Approximate,
            "ten traces is a visible move"
        );
        let moved = carried.report.moved.expect("a displacement");
        assert!((moved.worst_traces - 10.0).abs() < 1e-9, "{moved:?}");
        assert_eq!(moved.worst_samples, 0.0, "y did not move");

        let out = carried.document.unwrap();
        let positions = out.features[0].geometry.positions();
        assert!((positions[0].x().unwrap() - 5.0).abs() < 1e-9);
    }

    #[test]
    fn a_pick_outside_the_new_revision_is_dropped_and_counted() {
        // SPEC §8.1 is explicit that these are dropped rather than clamped:
        // a pick pushed onto the boundary is a pick in a place nobody put
        // it, and it would look entirely reasonable there.
        let drawn_on = Axes {
            x: Some(tiepoints("trace_time", "s", 0.0, 40.0)),
            y: Some(regular("twtt", "ns", 0.0, 1.0)),
        };
        // Starts 100 seconds in, so a pick at trace 5 of the old revision
        // is before this one begins.
        let now = Axes {
            x: Some(tiepoints("trace_time", "s", 100.0, 40.0)),
            y: Some(regular("twtt", "ns", 0.0, 1.0)),
        };
        let doc = document("rev-a", &drawn_on, &[(5.0, 2.0), (6.0, 3.0)]);

        let carried = carry(&doc, &now, "rev-b");
        assert_eq!(carried.report.severity, Severity::Partial);
        assert_eq!(carried.report.dropped.len(), 1);
        assert_eq!(carried.report.dropped[0].label.as_deref(), Some("bed"));
        assert_eq!(carried.report.kept, 0);
        assert!(
            carried.report.moved.is_none(),
            "a drop changes which vertices exist, so pairing them by \
             position would compare unrelated points"
        );
        assert!(carried.report.headline.contains("did not fit"));
    }

    #[test]
    fn a_line_running_past_the_edge_is_cut_there_and_reported_as_partial() {
        // #434: a line with one end past the edge used to be dropped whole,
        // taking every pick inside the revision with it. Now the part
        // inside is kept and the cut reported.
        let drawn_on = Axes {
            x: Some(tiepoints("trace_time", "s", 0.0, 40.0)),
            y: Some(regular("twtt", "ns", 0.0, 1.0)),
        };
        // Starts 10 s later: old trace 5 is before it, old trace 30 is its 20.
        let now = Axes {
            x: Some(tiepoints("trace_time", "s", 10.0, 40.0)),
            y: Some(regular("twtt", "ns", 0.0, 1.0)),
        };
        let doc = document("rev-a", &drawn_on, &[(5.0, 2.0), (30.0, 7.0)]);

        let carried = carry(&doc, &now, "rev-b");
        assert_eq!(carried.report.severity, Severity::Partial);
        assert!(carried.report.dropped.is_empty());
        assert_eq!(carried.report.kept, 1);
        assert_eq!(carried.report.clipped.len(), 1);
        assert!((carried.report.clipped[0].beyond_traces - 5.0).abs() < 1e-9);
        let line = carried.document.unwrap().features[0]
            .geometry
            .positions()
            .iter()
            .map(|p| (p.x().unwrap(), p.y().unwrap()))
            .collect::<Vec<_>>();
        assert!((line[0].0 - 0.0).abs() < 1e-9 && (line[0].1 - 3.0).abs() < 1e-9);
        assert!((line[1].0 - 20.0).abs() < 1e-9 && (line[1].1 - 7.0).abs() < 1e-9);
        assert!(
            carried.report.headline.contains("cut there"),
            "{}",
            carried.report.headline
        );
    }

    #[test]
    fn a_line_ending_a_fraction_of_a_trace_past_the_edge_has_lost_nothing() {
        // The editor saves a vertex at 3547.8 on a radargram whose last
        // trace is 3547. Cutting it there is not a loss worth a banner.
        let drawn_on = Axes {
            x: Some(tiepoints("trace_time", "s", 0.0, 40.0)),
            y: Some(regular("twtt", "ns", 0.0, 1.0)),
        };
        let now = Axes {
            x: Some(tiepoints("trace_time", "s", 0.0, 40.0)),
            y: Some(regular("twtt", "ns", 0.0, 1.0)),
        };
        let doc = document("rev-a", &drawn_on, &[(10.0, 2.0), (40.4, 3.0)]);

        let carried = carry(&doc, &now, "rev-b");
        assert_eq!(carried.report.clipped.len(), 1);
        assert!(!carried.report.clipped[0].lost_picks());
        assert_ne!(carried.report.severity, Severity::Partial);
    }

    #[test]
    fn a_carry_that_moves_nothing_visibly_is_still_not_exact() {
        // Two revisions that agree to well within a sample. Every pick
        // lands where it was put, so the tier says so -- but SPEC §8.3 is
        // unconditional that a carried travel time is never exact, and the
        // banner has to keep saying it. `is_exact` is therefore false here
        // and true only for the revision the picks were drawn on.
        let drawn_on = axes(0.0, 0.0, "twtt");
        let now = axes(0.01, 0.0, "twtt");
        let doc = document("rev-a", &drawn_on, &[(15.0, 2.0), (30.0, 3.0)]);

        let carried = carry(&doc, &now, "rev-b");
        assert_eq!(carried.report.severity, Severity::Carried);
        assert!(carried.report.severity.has_view());
        assert!(
            !carried.report.severity.is_exact(),
            "§8.3 does not care how small the move was"
        );
        assert!(carried.report.headline.contains("estimate"));

        // And the revision it was drawn on is the only exact case.
        let same = carry(&doc, &drawn_on, "rev-a");
        assert!(same.report.severity.is_exact());
    }

    #[test]
    fn a_revision_that_cannot_describe_its_axes_refuses_rather_than_guessing() {
        // §8.1: never silently fall back to the raw index. Drawing the old
        // coordinates against the new grid is exactly that fallback, and it
        // is the failure this whole feature exists to prevent.
        let drawn_on = axes(0.0, 0.0, "twtt");
        let doc = document("rev-a", &drawn_on, &[(5.0, 2.0)]);

        let carried = carry(&doc, &Axes::default(), "rev-b");
        assert_eq!(carried.report.severity, Severity::Refused);
        assert!(carried.document.is_none(), "nothing to draw");
        assert!(carried.report.refusal.is_some());
        assert!(!carried.report.severity.has_view());
    }

    #[test]
    fn no_shared_anchor_refuses_rather_than_carrying_through_a_different_axis() {
        // Two revisions that each describe their axes, and name them
        // differently. Carrying `twtt` through `twtt_normal_incidence`
        // would re-anchor a normal-incidence axis onto an antenna-pair one.
        let drawn_on = axes(0.0, 0.0, "twtt");
        let now = axes(0.0, 0.0, "twtt_normal_incidence");
        let doc = document("rev-a", &drawn_on, &[(5.0, 2.0)]);

        let carried = carry(&doc, &now, "rev-b");
        assert_eq!(carried.report.severity, Severity::Refused);
        assert!(
            carried.report.refusal.as_deref().unwrap().contains("both"),
            "{:?}",
            carried.report.refusal
        );
    }
}
