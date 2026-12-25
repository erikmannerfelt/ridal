//! How alike two places are at a distance, and how far a value may be off.

use serde::{Deserialize, Serialize};

use super::distance;
use super::observations::{Crossover, Observation};

/// The shape of the variogram, from the roughest surface to the smoothest.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub enum Shape {
    Exponential,
    Spherical,
    /// Matérn 3/2: smooth without being stiff.
    #[default]
    Matern,
    Gaussian,
}

impl Shape {
    /// The correlation at `h`, where `range` is the distance at which it has
    /// all but gone (5 %, or none at all for the spherical one).
    pub fn correlation(self, h: f64, range: f64) -> f64 {
        let r = h / range;
        match self {
            Shape::Exponential => (-3.0 * r).exp(),
            Shape::Spherical if r >= 1.0 => 0.0,
            Shape::Spherical => 1.0 - 1.5 * r + 0.5 * r * r * r,
            Shape::Matern => {
                let t = 4.744 * r;
                (1.0 + t) * (-t).exp()
            }
            Shape::Gaussian => (-3.0 * r * r).exp(),
        }
    }
}

/// How far measurements are off, and how that is known.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub struct MeasurementError {
    /// Standard deviation of one line's value at one place.
    pub size: f64,
    /// The crossovers it was estimated from. 0 when it is assumed, or given.
    pub crossovers: usize,
}

/// The share of the error's variance that is not shared along the line.
const INDEPENDENT: f64 = 0.05;

impl MeasurementError {
    /// From how much crossing lines differ.
    ///
    /// Two values each off by `size` differ by `size * sqrt(2)`. With few
    /// crossovers the answer is drawn towards 5 % of the spread of the
    /// values, as if two more crossovers had said that; with none it is that.
    ///
    /// What 68.3 % of the differences are below stands in for their standard
    /// deviation (Höhle and Höhle, 2009): it is the same when they are
    /// normally distributed, and they are not. Somebody follows the wrong
    /// reflector somewhere, and on Drønbreen the few places where that shows
    /// made the root mean square four times what lines usually differ by.
    pub fn estimate(crossovers: &[Crossover], spread: f64) -> Self {
        const PRIOR_WEIGHT: f64 = 2.0;
        let prior = (0.05 * spread).powi(2);
        let mut differences: Vec<f64> = crossovers.iter().map(|c| c.difference().abs()).collect();
        differences.sort_by(f64::total_cmp);
        let usual = match differences.len() {
            0 => 0.0,
            n => {
                let at = 0.683 * (n - 1) as f64;
                let (low, part) = (at as usize, at.fract());
                let high = differences[(low + 1).min(n - 1)];
                differences[low] + (high - differences[low]) * part
            }
        };
        let n = crossovers.len() as f64;
        let measured = usual.powi(2) / 2.0;
        Self {
            size: ((n * measured + PRIOR_WEIGHT * prior) / (n + PRIOR_WEIGHT)).sqrt(),
            crossovers: crossovers.len(),
        }
    }
}

/// Covariance between places and between measurements.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Covariance {
    /// Kriging's.
    Stationary { shape: Shape, sill: f64, range: f64 },
    /// A thin-plate spline's: `scale * r^2 * ln(r)`, with `r` in units of
    /// `unit`. Only means something together with a plane as the trend.
    ThinPlate { scale: f64, unit: f64 },
}

impl Covariance {
    pub fn at(&self, h: f64) -> f64 {
        match *self {
            Covariance::Stationary { shape, sill, range } => sill * shape.correlation(h, range),
            Covariance::ThinPlate { scale, unit } => {
                let r = h / unit;
                if r > 0.0 {
                    scale * r * r * r.ln()
                } else {
                    0.0
                }
            }
        }
    }
}

/// The covariance of a line's error at two places `apart` along it. It
/// fades over `length`, and between lines there is none.
///
/// By distance *along* the line, so that a line crossing itself counts as
/// two passes like any other crossover.
pub fn shared_error(apart: f64, size: f64, length: f64) -> f64 {
    size * size * (1.0 - INDEPENDENT) * (-3.0 * apart.abs() / length).exp()
}

/// The part of the error that no other measurement shares.
pub fn independent_error(size: f64) -> f64 {
    size * size * INDEPENDENT
}

/// How much values differ at about one distance: half the mean square.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub struct VariogramBin {
    pub distance: f64,
    pub semivariance: f64,
    pub pairs: usize,
}

/// A variogram fitted to observations.
#[derive(Debug, Clone, PartialEq)]
pub struct Variogram {
    pub bins: Vec<VariogramBin>,
    pub sill: f64,
    pub range: f64,
}

const BINS: usize = 18;

/// Fit `shape` to `groups` of observations, of which only those in one group
/// are compared (a group is a glacier).
///
/// `nugget` is how much two measurements of one place differ, as half the
/// mean square. `range` fixes the range instead of fitting it. `None` when
/// there is nothing to fit to.
pub fn fit(
    groups: &[Vec<Observation>],
    shape: Shape,
    nugget: f64,
    range: Option<f64>,
) -> Option<Variogram> {
    let extent = groups
        .iter()
        .map(|g| super::observations::extent(g.iter().map(|o| o.at)))
        .fold(0.0, f64::max);
    let furthest = extent / 2.0;
    if furthest <= 0.0 {
        return None;
    }
    let mut sums = vec![(0.0_f64, 0.0_f64, 0_usize); BINS];
    for group in groups {
        for (i, a) in group.iter().enumerate() {
            for b in &group[i + 1..] {
                let h = distance(a.at, b.at);
                if h >= furthest {
                    continue;
                }
                let bin = &mut sums[(h / furthest * BINS as f64) as usize];
                bin.0 += h;
                bin.1 += (a.value - b.value).powi(2) / 2.0;
                bin.2 += 1;
            }
        }
    }
    let bins: Vec<VariogramBin> = sums
        .into_iter()
        .filter(|(_, _, n)| *n > 0)
        .map(|(h, s, n)| VariogramBin {
            distance: h / n as f64,
            semivariance: s / n as f64,
            pairs: n,
        })
        .collect();

    // The best sill for a range, and how well it then fits. Near pairs count
    // most (N / h^2), because they decide what the surface does between
    // lines.
    let sill_for = |range: f64| {
        let terms: Vec<[f64; 3]> = bins
            .iter()
            .map(|bin| {
                let weight = bin.pairs as f64 / (bin.distance * bin.distance).max(1e-6);
                let grown = 1.0 - shape.correlation(bin.distance, range);
                [weight, grown, bin.semivariance - nugget]
            })
            .collect();
        let up: f64 = terms.iter().map(|[w, g, s]| w * g * s).sum();
        let down: f64 = terms.iter().map(|[w, g, _]| w * g * g).sum();
        let sill = if down > 0.0 {
            (up / down).max(0.0)
        } else {
            0.0
        };
        let misfit: f64 = terms
            .iter()
            .map(|[w, g, s]| w * (s - sill * g).powi(2))
            .sum();
        (sill, misfit)
    };
    let range = range.unwrap_or_else(|| {
        // Evenly spaced on a logarithmic scale, from the first bin to
        // well past the last.
        let (least, most) = (furthest / BINS as f64, extent * 1.5);
        (0..=60)
            .map(|i| least * (most / least).powf(f64::from(i) / 60.0))
            .min_by(|a, b| sill_for(*a).1.total_cmp(&sill_for(*b).1))
            .expect("there are ranges to choose from")
    });
    let (sill, _) = sill_for(range);
    // Values that do not vary at all still need a positive sill to solve.
    let floor = nugget.max(1e-12);
    Some(Variogram {
        bins,
        sill: sill.max(floor),
        range,
    })
}

#[cfg(test)]
mod tests {
    use super::super::observations::tests::line;
    use super::*;

    #[test]
    fn every_shape_fades_with_distance_to_almost_nothing_at_the_range() {
        for shape in [
            Shape::Exponential,
            Shape::Spherical,
            Shape::Matern,
            Shape::Gaussian,
        ] {
            assert_eq!(shape.correlation(0.0, 100.0), 1.0);
            let steps: Vec<f64> = (0..=20)
                .map(|i| shape.correlation(f64::from(i) * 5.0, 100.0))
                .collect();
            assert!(steps.windows(2).all(|w| w[1] < w[0]), "{shape:?}");
            assert!(steps[20] < 0.051, "{shape:?} {}", steps[20]);
        }
    }

    #[test]
    fn the_error_comes_from_the_crossovers() {
        let crossing = |difference: f64| Crossover {
            at: [0.0, 0.0],
            lines: [0, 1],
            along: [0.0, 0.0],
            values: [100.0 + difference, 100.0],
        };
        // Differences of 10 are two errors of 7.07.
        let many: Vec<Crossover> = (0..200)
            .map(|i| crossing(if i % 2 == 0 { 10.0 } else { -10.0 }))
            .collect();
        let error = MeasurementError::estimate(&many, 40.0);
        assert!((error.size - 7.07).abs() < 0.1, "{error:?}");
        assert_eq!(error.crossovers, 200);
        // One pair of lines that happens to agree does not make them exact.
        assert!(MeasurementError::estimate(&[crossing(0.0)], 40.0).size > 1.0);
        assert_eq!(MeasurementError::estimate(&[], 40.0).size, 2.0);
        // A few where somebody followed the wrong reflector.
        let mut some_wrong: Vec<_> = (0..90).map(|_| crossing(2.0)).collect();
        some_wrong.extend((0..10).map(|_| crossing(50.0)));
        let error = MeasurementError::estimate(&some_wrong, 40.0);
        assert!((error.size - 1.42).abs() < 0.1, "{error:?}");
    }

    #[test]
    fn a_wave_is_given_a_range_of_about_its_size() {
        let wave = |p: [f64; 2]| 50.0 * (p[0] / 300.0).sin() * (p[1] / 300.0).cos();
        let mut lines = Vec::new();
        for i in 0..8 {
            let at = f64::from(i) * 400.0;
            lines.extend(line(i as usize, [0.0, at], [2800.0, at], 50.0, wave));
            lines.extend(line(8 + i as usize, [at, 0.0], [at, 2800.0], 50.0, wave));
        }
        let fitted = fit(&[lines.clone()], Shape::Matern, 0.0, None).unwrap();
        assert!(
            (400.0..1800.0).contains(&fitted.range),
            "range {}",
            fitted.range
        );
        assert!(
            (300.0..1200.0).contains(&fitted.sill),
            "sill {}",
            fitted.sill
        );
        let fixed = fit(&[lines], Shape::Matern, 0.0, Some(700.0)).unwrap();
        assert_eq!(fixed.range, 700.0);
    }
}
