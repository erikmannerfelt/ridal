//! A place on a radargram that a note is about (#593).
//!
//! A [`Place`] is a point or an extent in the trace and sample indices of
//! the revision it was marked on, with the value of every anchor axis at
//! its ends. Indices belong to one revision; the anchors are what
//! [`Place::on`] places it on another through, by the same axes in the same
//! order of preference as picks (gprinterp SPEC §8, [`super::carry`]).
//!
//! # Values, not axes
//!
//! A set of picks carries whole axes because it has many vertices, and
//! falls back on the snapshot its revision left behind. A place has two
//! ends, so it keeps the anchor values there and nothing else. It then
//! needs no other document to be carried: archiving a thread, restoring it
//! or moving it to another id leaves its places placeable, and sweeping old
//! snapshots does not have to ask the notes first.
//!
//! # Cut, not dropped
//!
//! An extent that a crop left partly outside is cut at the edge, since what
//! is left is still what was marked. (gprinterp drops an area that is not
//! wholly inside, which is right for data and not for a pointer.) A place
//! with nothing inside is [`Status::Outside`]; it is never moved to the edge.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::anchors::Axes;
use crate::project::revisions::ledger::RevisionFacts;

/// What a place is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    /// One position: both ends of `traces` and of `samples` are the same.
    Point,
    /// A range of traces by a range of samples.
    Extent,
}

/// How the radargram was displayed when a view was attached to a note.
///
/// Not which picks and layers were shown: restoring those would put
/// someone's interpretation in front of a reader who did not ask for it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct Display {
    /// The render profile, by name. A personal one is only its owner's, so
    /// a reader may not have it.
    pub profile: String,
    /// Horizontal stretch, as a multiplier.
    pub x_scale: f64,
    /// Whether the topographically corrected view was on.
    pub topographic: bool,
    /// The viewer's contrast adjustment, as log2 of the factor: 0 is none.
    pub contrast: f64,
    /// The viewer's brightness adjustment, as log2 of the factor.
    pub brightness: f64,
}

/// A place on one revision of a radargram.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub shape: Shape,
    /// The revision the indices belong to. Not always the entry's own: a
    /// place can be marked again after a reprocessing.
    pub revision: String,
    /// First and last trace, as fractional indices.
    pub traces: [f64; 2],
    /// First and last sample, as fractional indices.
    pub samples: [f64; 2],
    /// The value of each of the revision's `x` anchor axes at `traces`.
    /// Empty when the revision could not describe its axes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub x_anchors: BTreeMap<String, [f64; 2]>,
    /// The value of each of its `y` anchor axes at `samples`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub y_anchors: BTreeMap<String, [f64; 2]>,
    /// For a view: how it was displayed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<Display>,
}

/// What became of a place on the current revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// It was marked on this revision.
    Current,
    /// Carried here from another revision, whole.
    Carried,
    /// Carried, and cut at the edge of this revision.
    Clipped,
    /// None of it is on this revision.
    Outside,
    /// The two revisions share no axis to carry it through.
    Unplaceable,
}

/// A place as it is drawn on the current revision.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub struct Placed {
    pub status: Status,
    /// The revision `traces` and `samples` are on: the radargram's current one.
    pub revision: String,
    /// `null` when it is nowhere on this revision.
    #[cfg_attr(feature = "server", schema(required = true))]
    pub traces: Option<[f64; 2]>,
    /// `null` when it is nowhere on this revision.
    #[cfg_attr(feature = "server", schema(required = true))]
    pub samples: Option<[f64; 2]>,
    /// Why it is not where it was marked, or a reason to check it against
    /// the data, for the reader.
    #[cfg_attr(feature = "server", schema(required = true))]
    pub message: Option<String>,
}

/// The revision a place is drawn on.
#[derive(Debug, Clone)]
pub struct Target<'a> {
    pub revision: &'a str,
    pub axes: &'a Axes,
    pub n_traces: usize,
    pub n_samples: usize,
    pub facts: RevisionFacts,
}

/// Half a pixel: index `i` is the centre of a pixel spanning `i ± 0.5`
/// (#509), so a radargram of `n` traces reaches from `-0.5` to `n - 0.5`.
const EDGE: f64 = 0.5;

fn bounds(n: usize) -> (f64, f64) {
    (-EDGE, n as f64 - EDGE)
}

/// Why a place cannot be marked, as a sentence.
fn check_range(name: &str, range: [f64; 2], n: usize) -> Result<(), String> {
    let (low, high) = bounds(n);
    if !(range[0].is_finite() && range[1].is_finite()) {
        return Err(format!("The {name}s of a place must be numbers."));
    }
    if range[0] > range[1] {
        return Err(format!(
            "The first {name} of a place must not be after the last."
        ));
    }
    if range[0] < low || range[1] > high {
        return Err(format!(
            "A place must be on the radargram, which has {n} {name}s; this one is from \
             {name} {} to {}.",
            range[0], range[1]
        ));
    }
    Ok(())
}

impl Place {
    /// Mark a place on `target`, keeping its anchors there.
    ///
    /// A revision that cannot describe its axes still takes one: it is
    /// right for as long as that revision is current.
    pub fn mark(
        shape: Shape,
        traces: [f64; 2],
        samples: [f64; 2],
        display: Option<Display>,
        target: &Target<'_>,
    ) -> Result<Place, String> {
        check_range("trace", traces, target.n_traces)?;
        check_range("sample", samples, target.n_samples)?;
        match shape {
            Shape::Point if traces[0] != traces[1] || samples[0] != samples[1] => {
                return Err("A point has one trace and one sample.".to_string());
            }
            Shape::Point if display.is_some() => {
                return Err("Only an extent can say how it was displayed.".to_string());
            }
            Shape::Extent if traces[0] == traces[1] || samples[0] == samples[1] => {
                return Err("An extent needs some traces and some samples in it.".to_string());
            }
            _ => {}
        }
        let (x_anchors, y_anchors) = match super::carry::target_axes(target.axes) {
            Ok(axes) => (values_at(&axes.x, traces), values_at(&axes.y, samples)),
            Err(_) => Default::default(),
        };
        Ok(Place {
            shape,
            revision: target.revision.to_string(),
            traces,
            samples,
            x_anchors,
            y_anchors,
            display,
        })
    }

    /// Where this place is on `target`. `from` is what the ledger recorded
    /// about the revision it was marked on.
    pub fn on(&self, target: &Target<'_>, from: RevisionFacts) -> Placed {
        let placed = |status, at: Option<([f64; 2], [f64; 2])>, message| Placed {
            status,
            revision: target.revision.to_string(),
            traces: at.map(|(traces, _)| traces),
            samples: at.map(|(_, samples)| samples),
            message,
        };
        if self.revision == target.revision {
            return placed(Status::Current, Some((self.traces, self.samples)), None);
        }
        let unplaceable = || {
            placed(
                Status::Unplaceable,
                None,
                Some(
                    "Marked on an earlier revision that shares no time axis with this \
                     one, so it cannot be placed here."
                        .to_string(),
                ),
            )
        };
        let Ok(axes) = super::carry::target_axes(target.axes) else {
            return unplaceable();
        };
        let (Some((_, traces)), Some((y_anchor, samples))) = (
            carried(
                &self.x_anchors,
                &axes.x,
                &gprinterp::reanchor::X_ANCHOR_PREFERENCE,
            ),
            carried(
                &self.y_anchors,
                &axes.y,
                &gprinterp::reanchor::Y_ANCHOR_PREFERENCE,
            ),
        ) else {
            return unplaceable();
        };
        let (Some((traces, cut_x)), Some((samples, cut_y))) = (
            clip(traces, bounds(target.n_traces)),
            clip(samples, bounds(target.n_samples)),
        ) else {
            return placed(
                Status::Outside,
                None,
                Some(
                    "Marked on an earlier revision, on a part of the recording that this \
                     one leaves out."
                        .to_string(),
                ),
            );
        };
        let mut messages = Vec::new();
        let status = if cut_x || cut_y {
            messages.push("Cut at the edge of this revision.".to_string());
            Status::Clipped
        } else {
            Status::Carried
        };
        messages.extend(processing_warnings(y_anchor, from, target.facts));
        placed(
            status,
            Some((traces, samples)),
            (!messages.is_empty()).then(|| messages.join(" ")),
        )
    }
}

/// The value of each usable anchor in `anchors` at the two ends of `range`.
/// A synthetic one says nothing about another revision (SPEC §8.4).
fn values_at(anchors: &[gprinterp::AnchorAxis], range: [f64; 2]) -> BTreeMap<String, [f64; 2]> {
    anchors
        .iter()
        .filter(|anchor| !anchor.synthetic)
        .filter_map(|anchor| {
            let mapping = anchor.mapping().ok()?;
            let values = range.map(|index| mapping.eval(index));
            values
                .iter()
                .all(|value| value.is_finite())
                .then(|| (anchor.name.clone(), values))
        })
        .collect()
}

/// `values` as indices on the revision offering `anchors`, through the
/// first axis in `preference` that both have, and which that was.
fn carried(
    values: &BTreeMap<String, [f64; 2]>,
    anchors: &[gprinterp::AnchorAxis],
    preference: &[&'static str],
) -> Option<(&'static str, [f64; 2])> {
    preference.iter().find_map(|name| {
        let at = values.get(*name)?;
        let anchor = anchors.iter().find(|a| a.name == *name && !a.synthetic)?;
        let mapping = anchor.mapping().ok()?;
        let indices = at.map(|value| mapping.invert(value));
        indices
            .iter()
            .all(|index| index.is_finite())
            .then_some((*name, indices))
    })
}

/// `range` cut to `bounds`, and whether that took off more than half a
/// pixel, which is an overshoot of the edge rather than a loss. `None` when
/// nothing is inside.
fn clip(range: [f64; 2], (low, high): (f64, f64)) -> Option<([f64; 2], bool)> {
    let point = range[0] == range[1];
    let cut = [range[0].max(low), range[1].min(high)];
    if cut[0] > cut[1] || (cut[0] == cut[1] && !point) {
        return None;
    }
    let lost = (cut[0] - range[0]).max(range[1] - cut[1]);
    Some((cut, lost > EDGE))
}

/// Reasons to check a carried place that the axes cannot see, as
/// [`super::carry::add_processing_warnings`] gives them for picks.
fn processing_warnings(y_anchor: &str, from: RevisionFacts, to: RevisionFacts) -> Vec<String> {
    let mut warnings = Vec::new();
    if let (Some(before), Some(now)) = (from.migrated, to.migrated) {
        if before != now {
            warnings.push(
                "Only one of the two revisions is migrated, so the reflectors here may have \
                 moved."
                    .to_string(),
            );
        }
    }
    // Through the recording clock it is on the same data wherever time zero
    // is; through a travel time the data moved under it.
    if let (Some(before), Some(now), Some(dt)) = (
        from.time_zero_ns,
        to.time_zero_ns,
        to.sample_interval_ns.or(from.sample_interval_ns),
    ) {
        let moved = (now - before).abs();
        if y_anchor != "recording_time" && moved > dt / 2. {
            warnings.push(format!(
                "It was placed by travel time, and time zero has moved by {:.1} samples since.",
                moved / dt
            ));
        }
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interp::anchors::{AnchorAxis, Axis};

    fn regular(name: &str, unit: &str, t0: f64, dt: f64) -> AnchorAxis {
        AnchorAxis {
            name: name.to_string(),
            unit: unit.to_string(),
            type_: "regular",
            t0: Some(t0),
            dt: Some(dt),
            points: None,
            interpolation: None,
        }
    }

    /// A revision starting at `trace` and `sample` of the recording, whose
    /// samples are 2 ns apart.
    fn axes(trace: f64, sample: f64, y_name: &str) -> Axes {
        let axis = |anchor| {
            Some(Axis {
                anchor: vec![anchor],
            })
        };
        Axes {
            x: axis(regular("trace_time", "s", 1000. + trace, 1.)),
            y: axis(regular(y_name, "ns", sample * 2., 2.)),
        }
    }

    fn target<'a>(revision: &'a str, axes: &'a Axes) -> Target<'a> {
        Target {
            revision,
            axes,
            n_traces: 100,
            n_samples: 50,
            facts: RevisionFacts::default(),
        }
    }

    fn extent(traces: [f64; 2], samples: [f64; 2]) -> Place {
        let axes = axes(0., 0., "recording_time");
        Place::mark(Shape::Extent, traces, samples, None, &target("a", &axes)).unwrap()
    }

    #[test]
    fn a_place_is_itself_on_the_revision_it_was_marked_on() {
        let place = extent([10., 20.], [5., 9.]);
        // Whatever the axes say: nothing is carried.
        let placed = place.on(&target("a", &Axes::default()), RevisionFacts::default());
        assert_eq!(placed.status, Status::Current);
        assert_eq!(placed.traces, Some([10., 20.]));
        assert_eq!(placed.message, None);
    }

    #[test]
    fn a_crop_moves_a_place_with_its_data() {
        let cropped = axes(4., 3., "recording_time");
        let placed =
            extent([10., 20.], [5., 9.]).on(&target("b", &cropped), RevisionFacts::default());
        assert_eq!(placed.status, Status::Carried);
        assert_eq!(placed.traces, Some([6., 16.]));
        assert_eq!(placed.samples, Some([2., 6.]));
    }

    #[test]
    fn an_extent_partly_outside_is_cut_and_one_wholly_outside_is_nowhere() {
        let cropped = axes(15., 0., "recording_time");
        let on = |place: Place| place.on(&target("b", &cropped), RevisionFacts::default());
        let cut = on(extent([10., 20.], [5., 9.]));
        assert_eq!(cut.status, Status::Clipped);
        assert_eq!(cut.traces, Some([-0.5, 5.]));
        assert!(cut.message.unwrap().contains("Cut"));

        let gone = on(extent([2., 8.], [5., 9.]));
        assert_eq!(gone.status, Status::Outside);
        assert_eq!((gone.traces, gone.samples), (None, None));
    }

    #[test]
    fn a_point_is_carried_or_outside_and_never_moved_to_the_edge() {
        let original = axes(0., 0., "recording_time");
        let point = Place::mark(
            Shape::Point,
            [10., 10.],
            [5., 5.],
            None,
            &target("a", &original),
        )
        .unwrap();
        let inside = axes(4., 0., "recording_time");
        assert_eq!(
            point
                .on(&target("b", &inside), RevisionFacts::default())
                .traces,
            Some([6., 6.])
        );
        let outside = axes(12., 0., "recording_time");
        assert_eq!(
            point
                .on(&target("b", &outside), RevisionFacts::default())
                .status,
            Status::Outside
        );
    }

    #[test]
    fn no_shared_axis_is_said_rather_than_guessed() {
        let travel_time = axes(0., 0., "twtt");
        let place = extent([10., 20.], [5., 9.]);
        for axes in [travel_time, Axes::default()] {
            let placed = place.on(&target("b", &axes), RevisionFacts::default());
            assert_eq!(placed.status, Status::Unplaceable);
            assert_eq!(placed.traces, None);
            assert!(placed.message.is_some());
        }
        // Marked where the axes were unknown: right there, nowhere else.
        let blind = Place::mark(
            Shape::Extent,
            [1., 2.],
            [1., 2.],
            None,
            &target("a", &Axes::default()),
        )
        .unwrap();
        let known = axes(0., 0., "twtt");
        assert_eq!(
            blind
                .on(&target("b", &known), RevisionFacts::default())
                .status,
            Status::Unplaceable
        );
    }

    #[test]
    fn a_moved_time_zero_warns_only_when_carried_by_travel_time() {
        let facts = |zero| RevisionFacts {
            time_zero_ns: Some(zero),
            sample_interval_ns: Some(2.),
            ..Default::default()
        };
        let message = |name| {
            let axes = self::axes(0., 0., name);
            let place =
                Place::mark(Shape::Extent, [1., 2.], [1., 2.], None, &target("a", &axes)).unwrap();
            let to = Target {
                facts: facts(14.),
                ..target("b", &axes)
            };
            place.on(&to, facts(10.)).message
        };
        assert!(message("twtt").unwrap().contains("2.0 samples"));
        assert_eq!(message("recording_time"), None);
    }

    #[test]
    fn a_migration_is_a_warning() {
        let axes = axes(0., 0., "recording_time");
        let facts = |migrated| RevisionFacts {
            migrated: Some(migrated),
            ..Default::default()
        };
        let to = Target {
            facts: facts(true),
            ..target("b", &axes)
        };
        let placed = extent([1., 2.], [1., 2.]).on(&to, facts(false));
        assert_eq!(placed.status, Status::Carried);
        assert!(placed.message.unwrap().contains("migrated"));
    }

    #[test]
    fn a_place_has_to_be_on_the_radargram_and_have_the_right_shape() {
        let axes = Axes::default();
        let mark =
            |shape, traces, samples| Place::mark(shape, traces, samples, None, &target("a", &axes));
        // Pixel edges are on it (#509).
        assert!(mark(Shape::Extent, [-0.5, 99.5], [-0.5, 49.5]).is_ok());
        for (shape, traces, samples) in [
            (Shape::Extent, [-1., 5.], [0., 5.]),
            (Shape::Extent, [0., 5.], [0., 50.]),
            (Shape::Extent, [5., 2.], [0., 5.]),
            (Shape::Extent, [5., 5.], [0., 5.]),
            (Shape::Extent, [f64::NAN, 5.], [0., 5.]),
            (Shape::Point, [1., 2.], [1., 1.]),
        ] {
            assert!(
                mark(shape, traces, samples).is_err(),
                "{traces:?} {samples:?}"
            );
        }
    }

    #[test]
    fn a_stored_place_reads_back_exactly() {
        let place = extent([10.123456789, 20.], [5., 9.]);
        let text = serde_json::to_string(&place).unwrap();
        assert_eq!(serde_json::from_str::<Place>(&text).unwrap(), place);
    }
}
