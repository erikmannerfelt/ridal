//! Making lines agree where they meet.

use super::dense::{Lu, Matrix};
use super::model::{independent_error, shared_error};
use super::observations::{Crossover, Observation};

/// The most meetings the corrections are solved from. More are thinned.
const MOST: usize = 800;

/// Move each line towards the others where they meet.
///
/// A line's error is taken to be of `size`, to fade along it over `length`,
/// and to have nothing to do with any other line's. The most likely errors,
/// given how far the lines differ where they meet, are taken off. Two lines
/// that meet once each move nearly half of the way, and lines that agree do
/// not move.
pub fn level(
    observations: &[Observation],
    crossovers: &[Crossover],
    size: f64,
    length: f64,
) -> Vec<Observation> {
    let mut levelled = observations.to_vec();
    let step = crossovers.len().div_ceil(MOST).max(1);
    let meetings: Vec<&Crossover> = crossovers.iter().step_by(step).collect();
    if meetings.is_empty() {
        return levelled;
    }
    // Of the error at one place of a line with the difference at a meeting,
    // which is the first line's error less the second's.
    let with = |line: usize, along: f64, meeting: &Crossover| {
        let of = |side: usize| {
            if meeting.lines[side] == line {
                shared_error(meeting.along[side] - along, size, length)
            } else {
                0.0
            }
        };
        of(0) - of(1)
    };
    let matrix = Matrix::from_rows(meetings.len(), |i, row| {
        let a = meetings[i];
        for (v, b) in row.iter_mut().zip(&meetings) {
            *v = with(a.lines[0], a.along[0], b) - with(a.lines[1], a.along[1], b);
        }
        row[i] += 2.0 * independent_error(size);
    });
    let differences: Vec<f64> = meetings.iter().map(|m| m.difference()).collect();
    let Some(lu) = Lu::new(matrix) else {
        return levelled;
    };
    let weights = lu.solve(&differences);
    for o in &mut levelled {
        o.value -= meetings
            .iter()
            .zip(&weights)
            .map(|(m, w)| w * with(o.line, o.along, m))
            .sum::<f64>();
    }
    levelled
}

#[cfg(test)]
mod tests {
    use super::super::observations::crossovers;
    use super::super::observations::tests::line;
    use super::*;

    fn at(observations: &[Observation], line: usize, along: f64) -> f64 {
        observations
            .iter()
            .find(|o| o.line == line && o.along == along)
            .unwrap()
            .value
    }

    #[test]
    fn a_difference_is_split_and_fades_along_the_lines() {
        let mut lines = line(0, [0.0, 2.0], [4000.0, 2.0], 10.0, |_| 100.0);
        lines.extend(line(1, [2003.0, -2000.0], [2003.0, 2000.0], 10.0, |_| {
            110.0
        }));
        let met = crossovers(&lines, 10.0);
        assert_eq!(met.len(), 1);
        let levelled = level(&lines, &met, 5.0, 1000.0);
        let (a, b) = (at(&levelled, 0, 2000.0), at(&levelled, 1, 2000.0));
        assert!(
            (a - 104.8).abs() < 0.2 && (b - 105.2).abs() < 0.2,
            "{a} {b}"
        );
        assert!((at(&levelled, 0, 1000.0) - 100.0).abs() < 0.3);
        assert!((at(&levelled, 1, 0.0) - 110.0).abs() < 0.1);
    }

    #[test]
    fn lines_that_agree_do_not_move() {
        let slope = |p: [f64; 2]| p[0] / 10.0 + p[1] / 20.0;
        let mut lines = line(0, [0.0, 0.0], [1000.0, 0.0], 10.0, slope);
        lines.extend(line(1, [500.0, -500.0], [500.0, 500.0], 10.0, slope));
        // However large the error is said to be.
        let levelled = level(&lines, &crossovers(&lines, 10.0), 50.0, 1000.0);
        for (before, after) in lines.iter().zip(&levelled) {
            assert!((before.value - after.value).abs() < 1e-9);
        }
    }
}
