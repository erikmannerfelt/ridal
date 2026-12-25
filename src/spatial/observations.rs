//! Values along lines, and where the lines cross.

use std::collections::{HashMap, HashSet};

use super::{distance, Xy};

/// One value at one place along one line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Observation {
    pub at: Xy,
    pub value: f64,
    /// Which line (radargram) it is on.
    pub line: usize,
    /// How far along that line, in metres.
    pub along: f64,
}

/// Two passes over the same place, and what each measured there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Crossover {
    pub at: Xy,
    pub lines: [usize; 2],
    /// How far along each line it is.
    pub along: [f64; 2],
    pub values: [f64; 2],
}

impl Crossover {
    pub fn difference(&self) -> f64 {
        self.values[0] - self.values[1]
    }
}

/// How much further apart than usual two neighbouring values may be and
/// still belong together. Past it there is a gap in the picks.
const GAP: f64 = 3.0;

/// How near, in spacings, two passes that do not cross still meet.
const BESIDE: f64 = 3.0;

/// How far, in spacings, a line has to go before it can meet itself, and
/// two lines that run beside each other before they meet again.
const AGAIN: f64 = 10.0;

/// Every place where two lines, or a line and itself, cross, or pass so
/// near that they measured the same: out and back along one track.
///
/// `observations` are in order along each line, and `spacing` is about how
/// far apart they are.
pub fn crossovers(observations: &[Observation], spacing: f64) -> Vec<Crossover> {
    let cell = spacing * 4.0;
    let key = |p: Xy| ((p[0] / cell).floor() as i64, (p[1] / cell).floor() as i64);
    let segments: Vec<[&Observation; 2]> = observations
        .windows(2)
        .map(|w| [&w[0], &w[1]])
        .filter(|[a, b]| a.line == b.line && b.along - a.along <= GAP * spacing)
        .collect();
    let mut cells: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (i, [a, b]) in segments.iter().enumerate() {
        let (from, to) = (key(a.at), key(b.at));
        for x in from.0.min(to.0)..=from.0.max(to.0) {
            for y in from.1.min(to.1)..=from.1.max(to.1) {
                cells.entry((x, y)).or_default().push(i);
            }
        }
    }
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for (i, [a, b]) in segments.iter().enumerate() {
        let (from, to) = (key(a.at), key(b.at));
        for x in from.0.min(to.0)..=from.0.max(to.0) {
            for y in from.1.min(to.1)..=from.1.max(to.1) {
                for &j in &cells[&(x, y)] {
                    let [c, d] = segments[j];
                    // A line crosses itself only once it has gone somewhere:
                    // position noise while standing still is no crossing.
                    if j <= i || (a.line == c.line && c.along - b.along < AGAIN * spacing) {
                        continue;
                    }
                    let Some((s, t)) = intersection(a.at, b.at, c.at, d.at) else {
                        continue;
                    };
                    if !seen.insert((i, j)) {
                        continue;
                    }
                    let between = |p: f64, q: f64, part: f64| p + (q - p) * part;
                    found.push(Crossover {
                        at: [between(a.at[0], b.at[0], s), between(a.at[1], b.at[1], s)],
                        lines: [a.line, c.line],
                        along: [between(a.along, b.along, s), between(c.along, d.along, t)],
                        values: [between(a.value, b.value, s), between(c.value, d.value, t)],
                    });
                }
            }
        }
    }
    beside(observations, spacing, &mut found);
    found
}

/// Add the places where two passes run beside each other without crossing.
fn beside(observations: &[Observation], spacing: f64, found: &mut Vec<Crossover>) {
    let reach = BESIDE * spacing;
    let key = |p: Xy, size: f64| ((p[0] / size).floor() as i64, (p[1] / size).floor() as i64);
    let around = |(x, y): (i64, i64)| {
        (x - 1..=x + 1).flat_map(move |i| (y - 1..=y + 1).map(move |j| (i, j)))
    };
    let mut cells: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (i, o) in observations.iter().enumerate() {
        cells.entry(key(o.at, reach)).or_default().push(i);
    }
    // What was found already, by the lines and about where.
    let again = AGAIN * spacing;
    let mut known: HashMap<(_, (i64, i64)), Vec<Xy>> = HashMap::new();
    for c in found.iter() {
        known
            .entry((c.lines, key(c.at, again)))
            .or_default()
            .push(c.at);
    }
    for (i, a) in observations.iter().enumerate() {
        let nearest = |line: usize| {
            around(key(a.at, reach))
                .filter_map(|cell| cells.get(&cell))
                .flatten()
                .map(|&j| (j, &observations[j]))
                .filter(|(j, b)| *j > i && b.line == line)
                .filter(|(_, b)| a.line != b.line || b.along - a.along >= again)
                .map(|(_, b)| (distance(a.at, b.at), b))
                .filter(|(h, _)| *h <= reach)
                .min_by(|p, q| p.0.total_cmp(&q.0))
        };
        let lines: HashSet<usize> = around(key(a.at, reach))
            .filter_map(|cell| cells.get(&cell))
            .flatten()
            .filter(|&&j| j > i)
            .map(|&j| observations[j].line)
            .collect();
        let mut lines: Vec<usize> = lines.into_iter().collect();
        lines.sort_unstable();
        for line in lines {
            let Some((_, b)) = nearest(line) else {
                continue;
            };
            let lines = [a.line, b.line];
            let place = key(a.at, again);
            let met = around(place)
                .filter_map(|cell| known.get(&(lines, cell)))
                .flatten()
                .any(|p| distance(*p, a.at) < again);
            if !met {
                known.entry((lines, place)).or_default().push(a.at);
                found.push(Crossover {
                    at: [(a.at[0] + b.at[0]) / 2.0, (a.at[1] + b.at[1]) / 2.0],
                    lines,
                    along: [a.along, b.along],
                    values: [a.value, b.value],
                });
            }
        }
    }
}

/// Where along `ab` and along `cd` they cross, each from 0 to 1.
fn intersection(a: Xy, b: Xy, c: Xy, d: Xy) -> Option<(f64, f64)> {
    let (u, v) = ([b[0] - a[0], b[1] - a[1]], [d[0] - c[0], d[1] - c[1]]);
    let across = u[0] * v[1] - u[1] * v[0];
    if across == 0.0 {
        return None;
    }
    let w = [c[0] - a[0], c[1] - a[1]];
    let s = (w[0] * v[1] - w[1] * v[0]) / across;
    let t = (w[0] * u[1] - w[1] * u[0]) / across;
    ((0.0..1.0).contains(&s) && (0.0..1.0).contains(&t)).then_some((s, t))
}

/// The mean of every `step` metres of each line, never across lines.
///
/// Averaging and not picking every n-th, so that nothing measured is thrown
/// away.
pub fn thin(observations: &[Observation], step: f64) -> Vec<Observation> {
    let mut out: Vec<Observation> = Vec::new();
    let mut current: Option<((usize, i64), usize)> = None;
    for o in observations {
        let bin = (o.line, (o.along / step).floor() as i64);
        match (&mut current, out.last_mut()) {
            (Some((key, n)), Some(sum)) if *key == bin => {
                let weight = 1.0 / (*n + 1) as f64;
                sum.at[0] += (o.at[0] - sum.at[0]) * weight;
                sum.at[1] += (o.at[1] - sum.at[1]) * weight;
                sum.value += (o.value - sum.value) * weight;
                sum.along += (o.along - sum.along) * weight;
                *n += 1;
            }
            _ => {
                out.push(*o);
                current = Some((bin, 1));
            }
        }
    }
    out
}

/// [`thin`] by as little as gives at most `most` values.
pub fn thin_to(observations: &[Observation], least_step: f64, most: usize) -> Vec<Observation> {
    let mut step = least_step;
    loop {
        let thinned = thin(observations, step);
        // Many short lines cannot be thinned below one value each.
        if thinned.len() <= most || step > 1e6 {
            return thinned;
        }
        step *= (thinned.len() as f64 / most as f64).clamp(1.05, 4.0);
    }
}

/// The greatest distance between two corners of what `points` span.
pub fn extent(points: impl Iterator<Item = Xy>) -> f64 {
    let mut low = [f64::INFINITY; 2];
    let mut high = [f64::NEG_INFINITY; 2];
    for p in points {
        for axis in 0..2 {
            low[axis] = low[axis].min(p[axis]);
            high[axis] = high[axis].max(p[axis]);
        }
    }
    if low[0].is_finite() {
        distance(low, high)
    } else {
        0.0
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A straight line of values `spacing` apart.
    pub fn line(
        index: usize,
        from: Xy,
        to: Xy,
        spacing: f64,
        value: impl Fn(Xy) -> f64,
    ) -> Vec<Observation> {
        let length = distance(from, to);
        let n = (length / spacing).floor() as usize;
        (0..=n)
            .map(|i| {
                let along = i as f64 * spacing;
                let part = along / length;
                let at = [
                    from[0] + (to[0] - from[0]) * part,
                    from[1] + (to[1] - from[1]) * part,
                ];
                Observation {
                    at,
                    value: value(at),
                    line: index,
                    along,
                }
            })
            .collect()
    }

    #[test]
    fn a_crossing_is_found_once_with_both_values() {
        let mut lines = line(0, [0.0, 0.0], [100.0, 0.0], 5.0, |p| p[0]);
        lines.extend(line(1, [42.0, -50.0], [42.0, 50.0], 5.0, |_| 50.0));
        // Too far from the first to have measured the same.
        lines.extend(line(2, [0.0, 20.0], [20.0, 20.0], 5.0, |_| 1.0));
        let found = crossovers(&lines, 5.0);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].lines, [0, 1]);
        assert!((found[0].at[0] - 42.0).abs() < 1e-9 && found[0].at[1].abs() < 1e-9);
        assert!((found[0].difference() + 8.0).abs() < 1e-9);
    }

    #[test]
    fn out_and_back_along_one_track_meets_now_and_then() {
        let mut lines = line(0, [0.0, 0.0], [500.0, 0.0], 5.0, |_| 10.0);
        lines.extend(line(1, [500.0, 4.0], [0.0, 4.0], 5.0, |_| 12.0));
        let found = crossovers(&lines, 5.0);
        assert!((8..=11).contains(&found.len()), "{}", found.len());
        assert!(found.iter().all(|c| c.difference() == -2.0));
        // One line that turns around does the same.
        let mut there_and_back = line(0, [0.0, 0.0], [500.0, 0.0], 5.0, |_| 10.0);
        there_and_back.extend(
            line(0, [500.0, 4.0], [0.0, 4.0], 5.0, |_| 12.0)
                .into_iter()
                .map(|o| Observation {
                    along: o.along + 505.0,
                    ..o
                }),
        );
        let found = crossovers(&there_and_back, 5.0);
        assert!((7..=11).contains(&found.len()), "{}", found.len());
    }

    #[test]
    fn a_gap_in_the_picks_is_not_crossed() {
        let mut lines = line(0, [0.0, 0.0], [100.0, 0.0], 5.0, |p| p[0]);
        lines.retain(|o| o.at[0] < 30.0 || o.at[0] > 61.0);
        lines.extend(line(1, [45.0, -50.0], [45.0, 50.0], 5.0, |_| 50.0));
        assert!(crossovers(&lines, 5.0).is_empty());
    }

    #[test]
    fn thinning_averages_and_keeps_lines_apart() {
        let mut lines = line(0, [0.0, 0.0], [95.0, 0.0], 5.0, |p| p[0]);
        lines.extend(line(1, [0.0, 1.0], [95.0, 1.0], 5.0, |_| 7.0));
        let thinned = thin(&lines, 50.0);
        assert_eq!(thinned.len(), 4);
        assert!((thinned[0].value - 22.5).abs() < 1e-9);
        assert_eq!(thinned[2].value, 7.0);
        assert!(thin_to(&lines, 5.0, 10).len() <= 10);
        assert_eq!(thin_to(&lines, 5.0, 100).len(), 40);
    }
}
