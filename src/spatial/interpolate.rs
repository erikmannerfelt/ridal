//! A surface through values along lines, within polygons.

use std::collections::HashMap;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use super::dense::{Lu, Matrix};
use super::level::level;
use super::model::{
    self, independent_error, shared_error, Covariance, MeasurementError, Shape, Variogram,
};
use super::observations::{self, Crossover, Observation};
use super::outline::Polygon;
use super::{distance, Xy};

/// How values between the lines are worked out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub enum Method {
    /// Ordinary kriging: a constant mean, and a fitted variogram.
    Kriging,
    /// Kriging around a trend that grows with the square root of the
    /// distance from the edge, as the thickness of a glacier does.
    KrigingEdgeTrend,
    /// A smoothed thin-plate spline: the least bent surface that passes the
    /// measurements within their error.
    Spline,
}

/// What the edge of the outline says about the value there.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub enum Edge {
    /// Nothing: it is only where the surface ends.
    Limit,
    /// The value is known there: 0 for the thickness of a glacier.
    Value { value: f64 },
}

/// What to do, in the units of the values and in metres.
#[derive(Debug, Clone)]
pub struct Settings {
    /// `None` chooses the one that best predicts lines it was not shown.
    pub method: Option<Method>,
    pub shape: Shape,
    pub edge: Edge,
    /// Whether an edge with another polygon behind it has no known value.
    pub open_divides: bool,
    /// How far apart two polygons may be and still share an edge.
    pub divide_tolerance: f64,
    /// Whether holes are filled in rather than left out.
    pub fill_holes: bool,
    /// The size of a grid cell. `None` for [`Resolution::cell`].
    pub cell: Option<f64>,
    /// How far off one line may be. `None` to estimate it from where lines
    /// meet, and 0 to go through every value as it was measured.
    pub error: Option<f64>,
    /// `None` to fit it to the values.
    pub range: Option<f64>,
    /// `None` for what the values themselves keep to: see [`limits`].
    pub least: Option<f64>,
    pub greatest: Option<f64>,
    /// The part of the outline to make a surface of. `None` for all of it.
    pub within: Option<Within>,
}

/// A part of the outline.
///
/// It only says where the surface is wanted. What is outside it is still
/// used: the edge of the glacier is as known there, and so are the values,
/// and the surface is the same as that of the whole outline cut to shape.
#[derive(Debug, Clone)]
pub enum Within {
    /// As near as this to a measurement. `None` for
    /// [`Surface::suggested_distance`].
    Near(Option<f64>),
    /// In any of these.
    Polygons(Vec<Polygon>),
}

/// The cells that suit a surface, and why.
///
/// The recommendation is the coarsest of [`STEPS`] in which the surface
/// changes by less, from one cell to the next, than a line may be off by.
/// Coarser cells would round away something that was measured, and finer ones
/// only draw what was made up between the lines more smoothly. On Drønbreen,
/// scored against surveys of other years, it is also where smaller cells stop
/// helping.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub struct Resolution {
    /// The recommended cell, in metres.
    pub cell: f64,
    /// How much the surface typically changes over one such cell.
    pub change: f64,
    /// How far off one line may be, which that is held against.
    pub error: f64,
    /// About how far apart the lines are: the area by their length.
    pub gap: f64,
    /// How far apart values are, along the lines or from one line to the next,
    /// whichever is less.
    pub apart: f64,
    /// The finest cell there may be, in metres. Half of `apart` is the finest
    /// detail that values can tell of, and this is a round number below that,
    /// or more where there would be too many cells.
    pub finest: f64,
    /// Whether it is the number of cells that decides `finest`.
    pub finest_by_count: bool,
}

/// The cells that are recommended, in metres.
pub const STEPS: [f64; 12] = [
    0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0,
];

impl Default for Settings {
    fn default() -> Self {
        Self {
            method: None,
            shape: Shape::default(),
            edge: Edge::Value { value: 0.0 },
            open_divides: true,
            divide_tolerance: 10.0,
            fill_holes: false,
            cell: None,
            error: None,
            range: None,
            least: None,
            greatest: None,
            within: None,
        }
    }
}

/// The most measurements one glacier's system is solved for. The time goes
/// up with the cube of it, and thinning to it leaves lines of 30 km with a
/// value every 25 m.
const MOST_VALUES: usize = 1200;
/// The most edge points beside them.
const MOST_EDGE: usize = 350;
/// The same for the smaller system that uncertainty and the comparison of
/// methods come from.
const MOST_VALUES_CHECK: usize = 350;
const MOST_EDGE_CHECK: usize = 120;
/// About how many places the outline is looked at in before there is a grid.
const PROBES: f64 = 6000.0;
/// The most cells of a grid that is recommended.
const MOST_RECOMMENDED: f64 = 1_000_000.0;
/// The most cells of any grid.
pub const MOST_CELLS: usize = 4_000_000;

/// A grid of square cells, north up. Rows go south from the top.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub struct Grid {
    /// The west edge of the first column.
    pub west: f64,
    /// The north edge of the first row.
    pub north: f64,
    pub cell: f64,
    pub columns: usize,
    pub rows: usize,
}

impl Grid {
    fn around([low, high]: [Xy; 2], cell: f64) -> Result<Self, Error> {
        // On whole multiples of the cell, so that grids made on different
        // days, of different glaciers, line up.
        let west = (low[0] / cell).floor() * cell;
        let north = (high[1] / cell).ceil() * cell;
        let columns = ((high[0] - west) / cell).ceil().max(1.0);
        let rows = ((north - low[1]) / cell).ceil().max(1.0);
        if columns * rows > MOST_CELLS as f64 {
            return Err(Error::TooManyCells {
                cells: columns * rows,
            });
        }
        Ok(Self {
            west,
            north,
            cell,
            columns: columns as usize,
            rows: rows as usize,
        })
    }

    /// The middle of a cell.
    pub fn center(&self, column: usize, row: usize) -> Xy {
        [
            self.west + (column as f64 + 0.5) * self.cell,
            self.north - (row as f64 + 0.5) * self.cell,
        ]
    }

    /// The value at a place, between the middles of the cells around it, or
    /// of the one it is in where not all of those have one.
    pub fn sample(&self, values: &[f32], at: Xy) -> f32 {
        let x = (at[0] - self.west) / self.cell;
        let y = (self.north - at[1]) / self.cell;
        if x < 0.0 || y < 0.0 || x >= self.columns as f64 || y >= self.rows as f64 {
            return f32::NAN;
        }
        let nearest = values[y as usize * self.columns + x as usize];
        if nearest.is_nan() {
            return nearest;
        }
        let (x, y) = (x - 0.5, y - 0.5);
        if x < 0.0 || y < 0.0 {
            return nearest;
        }
        let (c, r) = (x as usize, y as usize);
        if c + 1 >= self.columns || r + 1 >= self.rows {
            return nearest;
        }
        let (s, t) = (x.fract() as f32, y.fract() as f32);
        let i = r * self.columns + c;
        let value = (values[i] * (1.0 - s) + values[i + 1] * s) * (1.0 - t)
            + (values[i + self.columns] * (1.0 - s) + values[i + self.columns + 1] * s) * t;
        if value.is_nan() {
            nearest
        } else {
            value
        }
    }
}

/// The least and greatest corner of all of them.
fn bounds(all: impl Iterator<Item = [Xy; 2]>) -> [Xy; 2] {
    let mut bounds = [[f64::INFINITY; 2], [f64::NEG_INFINITY; 2]];
    for [low, high] in all {
        for axis in 0..2 {
            bounds[0][axis] = bounds[0][axis].min(low[axis]);
            bounds[1][axis] = bounds[1][axis].max(high[axis]);
        }
    }
    bounds
}

/// Tells quickly whether a place is near any measurement.
struct Nearby {
    cells: HashMap<(i64, i64), Vec<Xy>>,
    distance: f64,
}

impl Nearby {
    fn new(observations: &[Observation], distance: f64) -> Self {
        let mut nearby = Self {
            cells: HashMap::new(),
            distance,
        };
        // Near enough: this moves the edge by a twentieth of the distance.
        for o in observations::thin(observations, distance / 10.0) {
            let key = nearby.key(o.at);
            nearby.cells.entry(key).or_default().push(o.at);
        }
        nearby
    }

    fn key(&self, at: Xy) -> (i64, i64) {
        let cell = |v: f64| (v / self.distance).floor() as i64;
        (cell(at[0]), cell(at[1]))
    }

    fn has(&self, at: Xy) -> bool {
        let (x, y) = self.key(at);
        (x - 1..=x + 1)
            .flat_map(|x| (y - 1..=y + 1).map(move |y| (x, y)))
            .filter_map(|key| self.cells.get(&key))
            .flatten()
            .any(|p| distance(*p, at) <= self.distance)
    }
}

/// [`Within`], ready to be asked.
enum Domains<'a> {
    Whole,
    Near(Nearby),
    Polygons(&'a [Polygon]),
}

impl Domains<'_> {
    fn has(&self, at: Xy) -> bool {
        match self {
            Domains::Whole => true,
            Domains::Near(nearby) => nearby.has(at),
            Domains::Polygons(polygons) => polygons.iter().any(|p| p.contains(at)),
        }
    }
}

/// How far a measurement tells much about: where the model has two places
/// half as alike as they can be. The round number below.
fn telling_distance(shape: Shape, range: f64) -> f64 {
    let half = (1..=1000)
        .map(|i| f64::from(i) / 1000.0 * range)
        .find(|h| shape.correlation(*h, range) <= 0.5)
        .unwrap_or(range);
    let power = 10f64.powf(half.log10().floor());
    [7.5, 5.0, 4.0, 3.0, 2.5, 2.0, 1.5]
        .map(|m| m * power)
        .into_iter()
        .find(|v| *v <= half)
        .unwrap_or(power)
}

/// To two digits, to be read.
fn rounded(v: f64) -> f64 {
    let power = 10f64.powf(v.log10().floor() - 1.0);
    // Divided by its inverse where it is small, which has no digits of its own
    // to add: 3.8 and not 3.8000000000000003.
    if power < 1.0 {
        let inverse = (1.0 / power).round();
        (v * inverse).round() / inverse
    } else {
        (v / power).round() * power
    }
}

/// 1, 2.5 or 5 times a power of ten: the nearest that is not above `size`.
fn step_below(size: f64) -> f64 {
    let power = 10f64.powf(size.log10().floor());
    [5.0, 2.5]
        .map(|m| m * power)
        .into_iter()
        .find(|v| *v <= size * 1.001)
        .unwrap_or(power)
}

/// The finest cell for `detail`, the finest detail there is, and whether that
/// was too many cells so that a larger one had to do.
///
/// A step finer than the values call for is let through: it costs little, and
/// whoever wants it to match another grid has a reason. What it is there to
/// stop is a cell of a millimetre, which looks like accuracy and is none.
fn finest(detail: f64, wanted: [Xy; 2]) -> (f64, bool) {
    let by_values = step_below(detail / 2.0);
    if Grid::around(wanted, by_values).is_ok() {
        return (by_values, false);
    }
    let two_digits = |v: f64| {
        let power = 10f64.powf(v.log10().floor() - 1.0);
        rounded((v / power - 1e-6).ceil() * power)
    };
    let [low, high] = wanted;
    let box_ = (high[0] - low[0]) * (high[1] - low[1]);
    let mut cell = two_digits((box_ / MOST_CELLS as f64).sqrt().max(by_values));
    while Grid::around(wanted, cell).is_err() {
        cell = two_digits(cell * 1.02);
    }
    (cell, true)
}

/// See [`Resolution`]. `slope` is how steep the surface typically is, and
/// `spacing` how far apart values along a line are.
fn recommend(
    slope: f64,
    error: f64,
    area: f64,
    length: f64,
    spacing: f64,
    wanted_box: [Xy; 2],
) -> Resolution {
    let [low, high] = wanted_box;
    let box_ = (high[0] - low[0]) * (high[1] - low[1]);
    let gap = area / length.max(spacing);
    let apart = gap.min(spacing);
    // Lines that agree to the centimetre still say nothing about what is
    // between them, and a surface that is flat still has a shape.
    let least = (gap / 40.0).max(apart / 2.0);
    let most = (gap / 2.0).min(area.sqrt() / 20.0).max(least);
    let wanted = if slope > 0.0 { error / slope } else { most }.clamp(least, most);
    let cell = STEPS
        .into_iter()
        .filter(|step| box_ / (step * step) <= MOST_RECOMMENDED)
        .take_while(|step| *step <= wanted * 1.001)
        .last()
        .or_else(|| {
            STEPS
                .into_iter()
                .find(|step| box_ / (step * step) <= MOST_RECOMMENDED)
        })
        .unwrap_or(STEPS[STEPS.len() - 1]);
    let (finest, finest_by_count) = finest(apart / 2.0, wanted_box);
    Resolution {
        cell: cell.max(finest),
        change: slope * cell.max(finest),
        error,
        gap,
        apart,
        finest,
        finest_by_count,
    }
}

/// Why there is no surface.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    NoPolygons,
    /// No measurement is inside the outline.
    NothingInside {
        outside: usize,
    },
    TooManyCells {
        cells: f64,
    },
    /// Finer than [`Resolution::finest`].
    TooFine {
        cell: f64,
        resolution: Resolution,
    },
    /// The part asked for is not on the outline.
    NothingWithin,
    /// The equations have no answer, for the settings given.
    Unsolvable,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NoPolygons => write!(f, "There is no outline to interpolate within."),
            Error::NothingInside { outside: 0 } => {
                write!(f, "There are no values to interpolate.")
            }
            Error::NothingInside { outside } => write!(
                f,
                "None of the {outside} values is inside the outline. Choose the polygon that \
                 the lines are on."
            ),
            Error::TooManyCells { cells } => write!(
                f,
                "That would be a grid of {:.0} million cells, and {} million is the most. \
                 Choose larger cells.",
                cells / 1e6,
                MOST_CELLS / 1_000_000
            ),
            // Whoever asks for a millimetre most likely thinks it is a matter
            // of accuracy, so this says that it is not.
            Error::TooFine { cell, resolution } => write!(
                f,
                "Cells of {cell} m are too small: {} m is the finest here, since {}. {} m is \
                 recommended, and smaller cells do not make the map more accurate.",
                resolution.finest,
                if resolution.finest_by_count {
                    format!(
                        "a grid can have at most {} million cells",
                        MOST_CELLS / 1_000_000
                    )
                } else {
                    format!("values are about {} m apart", rounded(resolution.apart))
                },
                resolution.cell
            ),
            Error::NothingWithin => write!(
                f,
                "No part of the outline is within the part to interpolate. Choose another part, \
                 a longer distance or smaller cells."
            ),
            Error::Unsolvable => write!(
                f,
                "The surface cannot be solved for with these settings. Try another method, a \
                 shorter range or a larger measurement error."
            ),
        }
    }
}

/// How far off a method is on lines it was not shown.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub struct Score {
    pub method: Method,
    /// Root mean square of what it was off by.
    pub rmse: f64,
    /// Mean of it: above 0 when it says too much.
    pub bias: f64,
}

/// The result.
#[derive(Debug, Clone)]
pub struct Surface {
    pub grid: Grid,
    /// By row from the north. NaN outside.
    pub values: Vec<f32>,
    /// One standard deviation of what the surface may be off by, as the
    /// model sees it.
    pub uncertainty: Vec<f32>,
    pub method: Method,
    pub shape: Shape,
    /// Every method that could be tried, best first. Empty when there is too
    /// little to leave any out.
    pub scores: Vec<Score>,
    /// Whether whole lines were left out for `scores`, or parts of lines
    /// because there are fewer than three.
    pub left_out_lines: bool,
    pub variogram: Option<Variogram>,
    pub error: MeasurementError,
    pub crossovers: Vec<Crossover>,
    /// What was kept to, after [`Settings::least`] and
    /// [`Settings::greatest`] or what the values said.
    pub least: Option<f64>,
    pub greatest: Option<f64>,
    /// Values inside and outside the outline.
    pub used: usize,
    pub outside: usize,
    /// The cells that suit it, whether they were used or not.
    pub resolution: Resolution,
    /// How far from a line the lines still say much, in metres.
    pub suggested_distance: f64,
    /// How much of the surface is further than that from any line, 0 to 1.
    pub far: f64,
    /// Which of the polygons have no value on them, and so no surface.
    pub empty: Vec<usize>,
    /// Whether the value at the edge was known, and whether not at divides.
    pub known_edge: bool,
    pub open_divides: bool,
    /// Every edge point, by polygon.
    pub edges: Vec<Vec<super::outline::EdgePoint>>,
}

/// One glacier: polygons that share edges, and what was measured on them.
struct Domain {
    /// Levelled.
    values: Vec<Observation>,
    /// Where the value at the edge is known.
    known_edge: Vec<Xy>,
}

/// Interpolate `observations`, in order along each line and about `spacing`
/// apart, within the `chosen` ones of `polygons`.
///
/// The others are only looked at to tell which edges are shared.
pub fn interpolate(
    observations: &[Observation],
    spacing: f64,
    polygons: &[Polygon],
    chosen: &[usize],
    settings: &Settings,
) -> Result<Surface, Error> {
    if chosen.is_empty() {
        return Err(Error::NoPolygons);
    }
    let filled: Vec<Polygon>;
    let areas: Vec<&Polygon> = if settings.fill_holes {
        filled = chosen.iter().map(|&i| polygons[i].filled()).collect();
        filled.iter().collect()
    } else {
        chosen.iter().map(|&i| &polygons[i]).collect()
    };
    let whole = bounds(areas.iter().map(|a| a.bounds));
    let size = |[low, high]: [Xy; 2]| (high[0] - low[0]) * (high[1] - low[1]);
    // As close as the whole edge looks smooth. Not the size of a cell, on
    // which what the surface is must not depend.
    let edge_spacing = (size(whole) / 60_000.0).sqrt();

    let edges: Vec<Vec<_>> = areas
        .par_iter()
        .enumerate()
        .map(|(a, area)| {
            let neighbours: Vec<(usize, &Polygon)> = polygons
                .iter()
                .enumerate()
                .filter(|(i, other)| *i != chosen[a] && near(area, other, settings))
                .collect();
            area.edge_points(edge_spacing, &neighbours, settings.divide_tolerance)
        })
        .collect();

    // Which value is on which polygon. The first, should two overlap.
    let on: Vec<Option<usize>> = observations
        .par_iter()
        .map(|o| areas.iter().position(|area| area.contains(o.at)))
        .collect();
    let used: Vec<Observation> = observations
        .iter()
        .zip(&on)
        .filter(|(_, on)| on.is_some())
        .map(|(o, _)| *o)
        .collect();
    let outside = observations.len() - used.len();
    if used.is_empty() {
        return Err(Error::NothingInside { outside });
    }

    let part_of = join(&edges, chosen);
    let parts = part_of.iter().max().map_or(0, |m| m + 1);
    let mut domains: Vec<Domain> = (0..parts)
        .map(|_| Domain {
            values: Vec::new(),
            known_edge: Vec::new(),
        })
        .collect();
    if let Edge::Value { .. } = settings.edge {
        for (a, points) in edges.iter().enumerate() {
            domains[part_of[a]].known_edge.extend(
                points
                    .iter()
                    .filter(|p| !(settings.open_divides && p.neighbour.is_some()))
                    .map(|p| p.at),
            );
        }
    }
    let crossovers = observations::crossovers(&used, spacing);
    let levelled = |crossovers: &[Crossover], size: f64, length: f64| {
        if settings.error == Some(0.0) {
            used.clone()
        } else {
            level(&used, crossovers, size, length)
        }
    };
    let spread = spread(&used);
    // An error of exactly nothing cannot be solved for where two lines
    // disagree, nor values that are all the same.
    let largest = used.iter().map(|o| o.value.abs()).fold(0.0, f64::max);
    let least_error = (spread * 1e-3).max(largest * 1e-6).max(1e-9);
    let estimated = MeasurementError::estimate(&crossovers, spread);
    let error = match settings.error {
        Some(size) => MeasurementError {
            size: size.max(least_error),
            crossovers: 0,
        },
        None => {
            let mut error = estimated;
            error.size = error.size.max(least_error);
            error
        }
    };
    let (least, greatest) = limits(settings, &used);

    // How far along a line its error reaches: about as far as the surface
    // is alike, so that levelling leaves no bend of its own in it.
    let used_parts: Vec<usize> = on.iter().flatten().map(|&a| part_of[a]).collect();
    let by_part = |values: &[Observation]| -> Vec<Vec<Observation>> {
        let mut split = vec![Vec::new(); parts];
        for (o, part) in values.iter().zip(&used_parts) {
            split[*part].push(*o);
        }
        split
    };
    let thin_all = |split: &[Vec<Observation>], most: usize| -> Vec<Vec<Observation>> {
        split
            .iter()
            .map(|values| observations::thin_to(values, spacing, most))
            .collect()
    };
    let alike = model::fit(
        &thin_all(&by_part(&used), MOST_VALUES),
        settings.shape,
        error.size * error.size,
        settings.range,
    )
    .map_or(2000.0, |fitted| fitted.range);
    let error_length = alike / 2.0;
    for (domain, values) in
        domains
            .iter_mut()
            .zip(by_part(&levelled(&crossovers, error.size, error_length)))
    {
        domain.values = values;
    }
    let empty: Vec<usize> = (0..areas.len())
        .filter(|&a| domains[part_of[a]].values.is_empty())
        .map(|a| chosen[a])
        .collect();

    let thinned = |values: usize, edge: usize| -> Vec<Domain> {
        domains
            .iter()
            .map(|d| Domain {
                values: observations::thin_to(&d.values, spacing, values),
                known_edge: every_nth(&d.known_edge, edge),
            })
            .collect()
    };
    let full = thinned(MOST_VALUES, MOST_EDGE);
    let small = thinned(MOST_VALUES_CHECK, MOST_EDGE_CHECK);

    // What is left when each line is left out, levelled without it: what
    // it says must not reach the others by way of where it crosses them.
    let lines: std::collections::BTreeSet<usize> = used.iter().map(|o| o.line).collect();
    let left_out_lines = lines.len() >= 3;
    let folds: Vec<Vec<Fold>> = if left_out_lines {
        let lines: Vec<usize> = lines.into_iter().collect();
        let raw = thin_all(&by_part(&used), MOST_VALUES_CHECK);
        let by_line: Vec<Vec<Vec<Observation>>> = lines
            .par_iter()
            .map(|line| {
                let others: Vec<Crossover> = crossovers
                    .iter()
                    .filter(|c| !c.lines.contains(line))
                    .copied()
                    .collect();
                let values = levelled(&others, error.size, error_length);
                thin_all(&by_part(&values), MOST_VALUES_CHECK)
            })
            .collect();
        (0..parts)
            .map(|part| {
                lines
                    .iter()
                    .zip(&by_line)
                    .map(|(line, levelled)| Fold {
                        out: (0..raw[part].len())
                            .filter(|&i| raw[part][i].line == *line)
                            .collect(),
                        values: levelled[part].iter().map(|o| o.value).collect(),
                    })
                    .collect()
            })
            .collect()
    } else {
        small
            .iter()
            .map(|d| {
                let count = d.values.len();
                let size = count.div_ceil(6).max(1);
                (0..count)
                    .collect::<Vec<_>>()
                    .chunks(size)
                    .map(|out| Fold {
                        out: out.to_vec(),
                        values: d.values.iter().map(|o| o.value).collect(),
                    })
                    .collect()
            })
            .collect()
    };

    // What each method would use, and how well it then does.
    let context = Context {
        settings,
        error: error.size,
        spacing,
        domains: &domains,
        small: &small,
        folds: &folds,
    };
    let candidates: Vec<Method> = [Method::Kriging, Method::KrigingEdgeTrend, Method::Spline]
        .into_iter()
        .filter(|m| {
            *m != Method::KrigingEdgeTrend || domains.iter().any(|d| !d.known_edge.is_empty())
        })
        .collect();
    let mut scores = Vec::new();
    for method in &candidates {
        let Some(setup) = context.setup(*method) else {
            continue;
        };
        scores.extend(context.score(*method, &setup));
    }
    scores.sort_by(|a, b| a.rmse.total_cmp(&b.rmse));
    let method = settings
        .method
        .or(scores.first().map(|s| s.method))
        .unwrap_or(Method::Kriging);
    let setup = context.setup(method).ok_or(Error::Unsolvable)?;

    let low = least.unwrap_or(f64::NEG_INFINITY);
    let high = greatest.unwrap_or(f64::INFINITY);
    // One glacier, solved: a system for the values and a smaller one, with
    // what lines are off by in it, for the uncertainty. How far a line may be
    // off is kept out of the values: see the module's documentation.
    struct Solved<'a> {
        system: System<'a>,
        weights: Vec<f64>,
        check: System<'a>,
        inverse: Matrix,
    }
    let solved: Vec<Option<Solved>> = domains
        .iter()
        .enumerate()
        .map(|(part, domain)| {
            if domain.values.is_empty() {
                return Ok(None);
            }
            let system = |thinned, shared| {
                System::new(
                    thinned, domain, method, &setup, settings, error.size, shared,
                )
                .ok_or(Error::Unsolvable)
            };
            let check = system(&small[part], Some(error_length))?;
            let system = system(&full[part], None)?;
            Ok(Some(Solved {
                inverse: check.lu.inverse_of_symmetric(),
                check,
                weights: system.weights(),
                system,
            }))
        })
        .collect::<Result<_, Error>>()?;
    let value_at = |solved: &Solved, at: Xy| -> f64 {
        let row = solved.system.row(at);
        let sum: f64 = row.iter().zip(&solved.weights).map(|(a, b)| a * b).sum();
        sum.clamp(low, high)
    };

    // Where a surface is wanted, and in which box.
    let suggested_distance = telling_distance(settings.shape, alike);
    let (within, wanted) = match &settings.within {
        None => (Domains::Whole, whole),
        Some(Within::Near(distance)) => {
            let distance = distance.unwrap_or(suggested_distance);
            let around = used.iter().map(|o| {
                let [x, y] = o.at;
                [[x - distance, y - distance], [x + distance, y + distance]]
            });
            (Domains::Near(Nearby::new(&used, distance)), bounds(around))
        }
        Some(Within::Polygons(polygons)) => (
            Domains::Polygons(polygons),
            bounds(polygons.iter().map(|p| p.bounds)),
        ),
    };
    let wanted: [Xy; 2] = [
        [0, 1].map(|axis| whole[0][axis].max(wanted[0][axis])),
        [0, 1].map(|axis| whole[1][axis].min(wanted[1][axis])),
    ];
    if !(0..2).all(|axis| wanted[0][axis] < wanted[1][axis]) {
        return Err(Error::NothingWithin);
    }
    // Which part a place is in, if a surface is wanted there.
    let part_at = |at: Xy| -> Option<usize> {
        let part = areas
            .iter()
            .position(|area| area.contains(at))
            .map(|a| part_of[a])?;
        (solved[part].is_some() && within.has(at)).then_some(part)
    };

    // Looked at here and there first, for how steep it is and how far from
    // the lines.
    let probes = Grid::around(wanted, (size(wanted) / PROBES).sqrt())?;
    let near = Nearby::new(&used, suggested_distance);
    let probed: Vec<(f64, bool)> = (0..probes.rows * probes.columns)
        .into_par_iter()
        .filter_map(|i| {
            let at = probes.center(i % probes.columns, i / probes.columns);
            let solved = solved[part_at(at)?].as_ref()?;
            let step = probes.cell * 0.05;
            let slope = |x: f64, y: f64| {
                let one = value_at(solved, [at[0] + x, at[1] + y]);
                let other = value_at(solved, [at[0] - x, at[1] - y]);
                (one - other) / (2.0 * step)
            };
            Some((slope(step, 0.0).hypot(slope(0.0, step)), !near.has(at)))
        })
        .collect();
    // The root mean square, since a median is 0 of ice that is mostly cold.
    let squares: f64 = probed.iter().map(|p| p.0 * p.0).sum();
    let slope = (squares / probed.len().max(1) as f64).sqrt();
    let far = probed.iter().filter(|p| p.1).count() as f64 / probed.len().max(1) as f64;
    let length: f64 = used
        .windows(2)
        .filter(|w| w[0].line == w[1].line && w[1].along - w[0].along <= 3.0 * spacing)
        .map(|w| w[1].along - w[0].along)
        .sum();
    let resolution = recommend(
        slope,
        estimated.size,
        probed.len() as f64 * probes.cell.powi(2),
        length,
        spacing,
        wanted,
    );
    if let Some(cell) = settings
        .cell
        .filter(|cell| *cell < resolution.finest * 0.999)
    {
        return Err(Error::TooFine { cell, resolution });
    }

    let grid = Grid::around(wanted, settings.cell.unwrap_or(resolution.cell))?;
    let cells: Vec<Option<usize>> = (0..grid.rows * grid.columns)
        .into_par_iter()
        .map(|i| part_at(grid.center(i % grid.columns, i / grid.columns)))
        .collect();
    if cells.iter().all(Option::is_none) {
        return Err(Error::NothingWithin);
    }
    let mut values = vec![f32::NAN; cells.len()];
    let mut uncertainty = vec![f32::NAN; cells.len()];
    for (part, solved) in solved.iter().enumerate() {
        let Some(solved) = solved else { continue };
        values
            .par_iter_mut()
            .enumerate()
            .filter(|(i, _)| cells[*i] == Some(part))
            .for_each(|(i, value)| {
                let at = grid.center(i % grid.columns, i / grid.columns);
                *value = value_at(solved, at) as f32;
            });
        // It varies slowly, and costs far more: every few cells, and
        // between those.
        let every = ((cells.len() as f64 / 6000.0).sqrt().ceil() as usize).max(1);
        let coarse = Grid {
            cell: grid.cell * every as f64,
            columns: grid.columns.div_ceil(every) + 1,
            rows: grid.rows.div_ceil(every) + 1,
            // The middles of its first cells are on those of `grid`.
            west: grid.west + 0.5 * grid.cell - 0.5 * grid.cell * every as f64,
            north: grid.north - 0.5 * grid.cell + 0.5 * grid.cell * every as f64,
        };
        let coarse_values: Vec<f32> = (0..coarse.columns * coarse.rows)
            .into_par_iter()
            .map(|i| {
                let at = coarse.center(i % coarse.columns, i / coarse.columns);
                let row = solved.check.row(at);
                let explained: f64 = solved
                    .inverse
                    .data
                    .chunks(solved.inverse.n)
                    .zip(&row)
                    .map(|(line, r)| r * line.iter().zip(&row).map(|(a, b)| a * b).sum::<f64>())
                    .sum();
                (setup.covariance.at(0.0) - explained).max(0.0).sqrt() as f32
            })
            .collect();
        uncertainty
            .par_iter_mut()
            .enumerate()
            .filter(|(i, _)| cells[*i] == Some(part))
            .for_each(|(i, u)| {
                *u = coarse.sample(
                    &coarse_values,
                    grid.center(i % grid.columns, i / grid.columns),
                );
            });
    }

    Ok(Surface {
        grid,
        values,
        uncertainty,
        method,
        shape: settings.shape,
        scores,
        left_out_lines,
        variogram: setup.variogram,
        error,
        crossovers,
        least,
        greatest,
        used: used.len(),
        outside,
        resolution,
        suggested_distance,
        far,
        empty,
        known_edge: settings.edge != Edge::Limit,
        open_divides: settings.open_divides,
        edges,
    })
}

/// Whether two polygons are close enough to share an edge.
fn near(a: &Polygon, b: &Polygon, settings: &Settings) -> bool {
    let gap = settings.divide_tolerance;
    (0..2).all(|axis| {
        a.bounds[0][axis] <= b.bounds[1][axis] + gap && b.bounds[0][axis] <= a.bounds[1][axis] + gap
    })
}

/// Which polygons belong together: those sharing an edge, and those sharing
/// one with them. Numbered from 0.
fn join(edges: &[Vec<super::outline::EdgePoint>], chosen: &[usize]) -> Vec<usize> {
    let mut part: Vec<usize> = (0..edges.len()).collect();
    for (a, points) in edges.iter().enumerate() {
        for neighbour in points.iter().filter_map(|p| p.neighbour) {
            if let Some(b) = chosen.iter().position(|&c| c == neighbour) {
                let (from, to) = (part[a].max(part[b]), part[a].min(part[b]));
                for p in &mut part {
                    if *p == from {
                        *p = to;
                    }
                }
            }
        }
    }
    let mut names: Vec<usize> = part.clone();
    names.sort_unstable();
    names.dedup();
    part.iter()
        .map(|p| names.binary_search(p).expect("it is one of them"))
        .collect()
}

fn every_nth(points: &[Xy], most: usize) -> Vec<Xy> {
    let step = points.len().div_ceil(most).max(1);
    points.iter().step_by(step).copied().collect()
}

fn spread(values: &[Observation]) -> f64 {
    let n = values.len() as f64;
    let mean = values.iter().map(|o| o.value).sum::<f64>() / n;
    (values.iter().map(|o| (o.value - mean).powi(2)).sum::<f64>() / n).sqrt()
}

/// What the surface is kept within.
///
/// Values that are never below 0 are of something that cannot be, such as a
/// thickness, and ones that also never exceed 1 while some do reach past a
/// half are taken to be a fraction only when asked: a thickness in metres
/// can be that small, so the caller says.
fn limits(settings: &Settings, used: &[Observation]) -> (Option<f64>, Option<f64>) {
    let least = settings
        .least
        .or_else(|| used.iter().all(|o| o.value >= 0.0).then_some(0.0));
    (least, settings.greatest)
}

/// Values left out to see how well the others predict them.
struct Fold {
    /// Which ones.
    out: Vec<usize>,
    /// All of them, as they are when these have had no say.
    values: Vec<f64>,
}

/// What a method works with.
struct Setup {
    covariance: Covariance,
    variogram: Option<Variogram>,
}

struct Context<'a> {
    settings: &'a Settings,
    error: f64,
    spacing: f64,
    domains: &'a [Domain],
    small: &'a [Domain],
    /// By domain.
    folds: &'a [Vec<Fold>],
}

impl Context<'_> {
    fn setup(&self, method: Method) -> Option<Setup> {
        // From the lines alone. The edge is where a glacier is least like
        // the rest of itself.
        let mut groups: Vec<Vec<Observation>> = self
            .domains
            .iter()
            .filter(|d| !d.values.is_empty())
            .map(|d| observations::thin_to(&d.values, self.spacing, MOST_VALUES))
            .collect();
        if method == Method::KrigingEdgeTrend {
            for (group, domain) in groups
                .iter_mut()
                .zip(self.domains.iter().filter(|d| !d.values.is_empty()))
            {
                without_trend(group, domain, self.settings);
            }
        }
        match method {
            Method::Kriging | Method::KrigingEdgeTrend => {
                let nugget = independent_error(self.error);
                let settings = self.settings;
                let fitted = model::fit(&groups, settings.shape, nugget, settings.range)?;
                Some(Setup {
                    covariance: Covariance::Stationary {
                        shape: settings.shape,
                        sill: fitted.sill,
                        range: fitted.range,
                    },
                    variogram: Some(fitted),
                })
            }
            Method::Spline => {
                // How stiff it is has no variogram to come from, so it is
                // the one that best predicts what it was not shown.
                let extent = self.extent();
                let spread = groups.iter().map(|g| spread(g)).fold(0.0, f64::max);
                (0..7)
                    .map(|i| Setup {
                        covariance: Covariance::ThinPlate {
                            scale: spread.max(1e-6).powi(2) * 10f64.powi(i - 1),
                            unit: extent,
                        },
                        variogram: None,
                    })
                    .filter_map(|setup| {
                        let rmse = self.score(method, &setup)?.rmse;
                        Some((setup, rmse))
                    })
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(setup, _)| setup)
            }
        }
    }

    fn extent(&self) -> f64 {
        self.domains
            .iter()
            .map(|d| {
                observations::extent(
                    d.values
                        .iter()
                        .map(|o| o.at)
                        .chain(d.known_edge.iter().copied()),
                )
            })
            .fold(1.0, f64::max)
    }

    /// Leave each line out in turn, and see how far off the rest are along
    /// it. With too few lines, leave out parts of them.
    ///
    /// Neighbouring values on a line are nearly the same, so leaving out
    /// single values says that everything is good at everything.
    fn score(&self, method: Method, setup: &Setup) -> Option<Score> {
        let (mut n, mut sum, mut squares) = (0.0, 0.0, 0.0);
        for ((small, whole), folds) in self.small.iter().zip(self.domains).zip(self.folds) {
            if small.values.is_empty() {
                continue;
            }
            let system = System::new(small, whole, method, setup, self.settings, self.error, None)?;
            let inverse = system.lu.inverse_of_symmetric();
            let count = small.values.len();
            for fold in folds {
                // Something has to be left to predict it from.
                if fold.out.is_empty() || (fold.out.len() == count && small.known_edge.is_empty()) {
                    continue;
                }
                // How far each is from what the others say, from the inverse
                // of the whole system and no other solution.
                let block = Matrix::from_rows(fold.out.len(), |i, row| {
                    for (v, &j) in row.iter_mut().zip(&fold.out) {
                        *v = inverse.at(fold.out[i], j);
                    }
                });
                let right = system.right_side(fold.values.iter().copied());
                let weighted: Vec<f64> = fold
                    .out
                    .iter()
                    .map(|&i| (0..inverse.n).map(|j| inverse.at(i, j) * right[j]).sum())
                    .collect();
                let Some(lu) = Lu::new(block) else { continue };
                for residual in lu.solve(&weighted) {
                    // Measured less predicted.
                    sum -= residual;
                    squares += residual * residual;
                    n += 1.0;
                }
            }
        }
        (n > 0.0 && f64::is_finite(squares)).then(|| Score {
            method,
            rmse: (squares / n).sqrt(),
            bias: sum / n,
        })
    }
}

/// The square root of the distance to the nearest place where the edge is
/// known, which a glacier's thickness roughly follows.
fn edge_trend(at: Xy, edge: &[Xy], scale: f64) -> f64 {
    let nearest = edge
        .iter()
        .map(|p| (p[0] - at[0]).powi(2) + (p[1] - at[1]).powi(2))
        .fold(f64::INFINITY, f64::min);
    if nearest.is_finite() {
        (nearest.sqrt() / scale).sqrt()
    } else {
        0.0
    }
}

/// Take out the least-squares trend, so that the variogram is of the rest.
fn without_trend(group: &mut [Observation], domain: &Domain, settings: &Settings) {
    let Edge::Value { value } = settings.edge else {
        return;
    };
    let trend: Vec<f64> = group
        .par_iter()
        .map(|o| edge_trend(o.at, &domain.known_edge, 1.0))
        .collect();
    // Through the known value at the edge, where the trend is 0.
    let up: f64 = trend
        .iter()
        .zip(&*group)
        .map(|(t, o)| t * (o.value - value))
        .sum();
    let down: f64 = trend.iter().map(|t| t * t).sum();
    if down > 0.0 {
        for (o, t) in group.iter_mut().zip(&trend) {
            o.value -= value + up / down * t;
        }
    }
}

/// The equations of one glacier, solved.
struct System<'a> {
    values: &'a [Observation],
    known_edge: &'a [Xy],
    /// Every edge point rather than the ones in the system, for the trend.
    whole_edge: &'a [Xy],
    edge_value: f64,
    covariance: Covariance,
    trend: Trend,
    trend_size: f64,
    lu: Lu,
}

#[derive(Debug, Clone, Copy)]
enum Trend {
    Constant,
    Edge { scale: f64 },
    Plane { middle: Xy, scale: f64 },
}

impl Trend {
    fn terms(self) -> usize {
        match self {
            Trend::Constant => 1,
            Trend::Edge { .. } => 2,
            Trend::Plane { .. } => 3,
        }
    }

    /// Its terms at a place, each times `size`.
    fn at(self, at: Xy, edge: &[Xy], size: f64, out: &mut [f64]) {
        out[0] = 1.0;
        match self {
            Trend::Constant => {}
            Trend::Edge { scale } => out[1] = edge_trend(at, edge, scale),
            Trend::Plane { middle, scale } => {
                out[1] = (at[0] - middle[0]) / scale;
                out[2] = (at[1] - middle[1]) / scale;
            }
        }
        for term in out {
            *term *= size;
        }
    }
}

impl<'a> System<'a> {
    /// `shared` is how far along a line its error reaches, to count that as
    /// well as the part of it that is each value's own.
    fn new(
        thinned: &'a Domain,
        whole: &'a Domain,
        method: Method,
        setup: &Setup,
        settings: &Settings,
        error: f64,
        shared: Option<f64>,
    ) -> Option<Self> {
        let edge_value = match settings.edge {
            Edge::Value { value } => value,
            Edge::Limit => 0.0,
        };
        let places: Vec<Xy> = thinned
            .values
            .iter()
            .map(|o| o.at)
            .chain(thinned.known_edge.iter().copied())
            .collect();
        let extent = observations::extent(places.iter().copied()).max(1.0);
        let trend = match method {
            Method::Kriging => Trend::Constant,
            // Without an edge, or with nothing but it, there is no trend to
            // tell from the constant.
            Method::KrigingEdgeTrend if whole.known_edge.is_empty() => Trend::Constant,
            Method::KrigingEdgeTrend => Trend::Edge { scale: extent },
            Method::Spline => Trend::Plane {
                middle: places[0],
                scale: extent,
            },
        };
        // The trend's equations are given the size of the covariances, so
        // that neither drowns in the other's rounding.
        let trend_size = match setup.covariance {
            Covariance::Stationary { sill, .. } => sill,
            Covariance::ThinPlate { scale, .. } => scale,
        };
        let trends: Vec<Vec<f64>> = places
            .par_iter()
            .map(|&at| {
                let mut row = vec![0.0; trend.terms()];
                trend.at(at, &whole.known_edge, trend_size, &mut row);
                row
            })
            .collect();
        let n = places.len();
        let independent = independent_error(error);
        let covariance = setup.covariance;
        let count = thinned.values.len();
        let matrix = Matrix::from_rows(n + trend.terms(), |i, row| {
            if i >= n {
                for (j, t) in trends.iter().enumerate() {
                    row[j] = t[i - n];
                }
                return;
            }
            for (j, v) in row[..n].iter_mut().enumerate() {
                *v = covariance.at(distance(places[i], places[j]));
                if let (Some(length), true) = (shared, i < count && j < count) {
                    let (a, b) = (&thinned.values[i], &thinned.values[j]);
                    if a.line == b.line {
                        *v += shared_error(a.along - b.along, error, length);
                    }
                }
            }
            row[i] += independent;
            row[n..].copy_from_slice(&trends[i]);
        });
        Some(Self {
            values: &thinned.values,
            known_edge: &thinned.known_edge,
            whole_edge: &whole.known_edge,
            edge_value,
            covariance,
            trend,
            trend_size,
            lu: Lu::new(matrix)?,
        })
    }

    /// `values`, what is known at the edge, and nothing for the trend.
    fn right_side(&self, values: impl Iterator<Item = f64>) -> Vec<f64> {
        let mut right: Vec<f64> = values.collect();
        right.resize(right.len() + self.known_edge.len(), self.edge_value);
        right.resize(right.len() + self.trend.terms(), 0.0);
        right
    }

    /// What each measurement counts for: times [`row`](Self::row), the value.
    fn weights(&self) -> Vec<f64> {
        self.lu
            .solve(&self.right_side(self.values.iter().map(|o| o.value)))
    }

    /// How a place relates to each measurement: the surface's covariance
    /// alone, so that errors are smoothed away and not drawn.
    fn row(&self, at: Xy) -> Vec<f64> {
        let n = self.values.len() + self.known_edge.len();
        let mut row = Vec::with_capacity(n + self.trend.terms());
        row.extend(
            self.values
                .iter()
                .map(|o| o.at)
                .chain(self.known_edge.iter().copied())
                .map(|p| self.covariance.at(distance(p, at))),
        );
        row.resize(n + self.trend.terms(), 0.0);
        self.trend
            .at(at, self.whole_edge, self.trend_size, &mut row[n..]);
        row
    }
}

#[cfg(test)]
mod tests {
    use super::super::observations::tests::line;
    use super::super::outline::tests::rectangle;
    use super::*;

    const LENGTH: f64 = 3000.0;
    const WIDTH: f64 = 1000.0;

    fn glacier() -> Polygon {
        Polygon::new(vec![rectangle(0.0, 0.0, LENGTH, WIDTH)]).unwrap()
    }

    /// 100 m thick in the middle, and nothing at the edge.
    fn truth(p: Xy) -> f64 {
        let across = |v: f64, size: f64| (4.0 * v * (size - v) / size / size).max(0.0);
        100.0 * (across(p[0], LENGTH) * across(p[1], WIDTH)).sqrt()
    }

    /// One line along the glacier and five across, each off by its own
    /// amount.
    fn survey(off: [f64; 6]) -> Vec<Observation> {
        let mut lines = line(0, [200.0, 500.0], [2800.0, 500.0], 10.0, |p| {
            truth(p) + off[0]
        });
        for i in 1..6 {
            let x = f64::from(i) * 500.0;
            let off = off[i as usize];
            lines.extend(line(i as usize, [x, 100.0], [x, 900.0], 10.0, |p| {
                truth(p) + off
            }));
        }
        lines
    }

    fn at(surface: &Surface, p: Xy) -> f64 {
        f64::from(surface.grid.sample(&surface.values, p))
    }

    fn run(observations: &[Observation], settings: &Settings) -> Surface {
        interpolate(observations, 10.0, &[glacier()], &[0], settings).unwrap()
    }

    #[test]
    fn every_method_finds_a_glacier_between_its_lines() {
        for method in [Method::Kriging, Method::KrigingEdgeTrend, Method::Spline] {
            let surface = run(
                &survey([0.0; 6]),
                &Settings {
                    method: Some(method),
                    cell: Some(50.0),
                    ..Settings::default()
                },
            );
            assert_eq!((surface.grid.columns, surface.grid.rows), (60, 20));
            for p in [[750.0, 500.0], [1250.0, 300.0], [1750.0, 700.0]] {
                let (got, wanted) = (at(&surface, p), truth(p));
                assert!(
                    (got - wanted).abs() < 12.0,
                    "{method:?} {p:?}: {got} {wanted}"
                );
            }
            // Towards nothing at the edge, and never below it.
            assert!(at(&surface, [1250.0, 10.0]) < 40.0, "{method:?}");
            assert!(surface.values.iter().all(|v| v.is_nan() || *v >= 0.0));
            assert_eq!(surface.scores.len(), 3);
            assert!(surface.left_out_lines);
        }
    }

    /// The point of the error model: lines that disagree where they cross
    /// are both a little wrong, and the surface is smooth past them.
    #[test]
    fn a_line_that_disagrees_leaves_no_step_where_it_crosses() {
        let mut off = [0.0; 6];
        off[3] = 12.0;
        let observations = survey(off);
        let settings = Settings {
            method: Some(Method::Kriging),
            cell: Some(10.0),
            ..Settings::default()
        };
        let surface = run(&observations, &settings);
        assert_eq!(surface.crossovers.len(), 5);
        let crossing = [1500.0, 500.0];
        let between = at(&surface, crossing) - truth(crossing);
        assert!((1.0..11.0).contains(&between), "off by {between}");

        // The steepest that the surface is along the long line near the
        // crossing, where the glacier itself is nearly flat.
        let steepest = |surface: &Surface| {
            (0..40)
                .map(|i| 1300.0 + f64::from(i) * 10.0)
                .map(|x| (at(surface, [x + 10.0, 500.0]) - at(surface, [x, 500.0])).abs())
                .fold(0.0, f64::max)
        };
        let trusting = run(
            &observations,
            &Settings {
                error: Some(0.0),
                ..settings
            },
        );
        assert!(
            steepest(&surface) < steepest(&trusting) / 3.0,
            "{} {}",
            steepest(&surface),
            steepest(&trusting)
        );
    }

    #[test]
    fn a_divide_is_not_an_edge_of_no_thickness() {
        // The glacier goes on past x = 3000 as another one.
        let deep = |p: Xy| {
            100.0
                * (4.0 * p[1] * (WIDTH - p[1]) / WIDTH / WIDTH)
                    .max(0.0)
                    .sqrt()
        };
        let mut lines = line(0, [200.0, 500.0], [2800.0, 500.0], 10.0, deep);
        for i in 1..6 {
            let x = f64::from(i) * 500.0;
            lines.extend(line(i as usize, [x, 100.0], [x, 900.0], 10.0, deep));
        }
        let next = Polygon::new(vec![rectangle(LENGTH, 0.0, 5000.0, WIDTH)]).unwrap();
        let polygons = [glacier(), next];
        let mut settings = Settings {
            method: Some(Method::Kriging),
            cell: Some(20.0),
            ..Settings::default()
        };
        let open = interpolate(&lines, 10.0, &polygons, &[0], &settings).unwrap();
        settings.open_divides = false;
        let closed = interpolate(&lines, 10.0, &polygons, &[0], &settings).unwrap();
        let by_the_divide = [2985.0, 500.0];
        assert!(
            at(&open, by_the_divide) > 60.0,
            "{}",
            at(&open, by_the_divide)
        );
        assert!(at(&closed, by_the_divide) < 30.0);
    }

    #[test]
    fn a_polygon_nobody_measured_has_no_surface_rather_than_none_of_the_ice() {
        let apart = Polygon::new(vec![rectangle(0.0, 3000.0, 500.0, 3500.0)]).unwrap();
        let surface = interpolate(
            &survey([0.0; 6]),
            10.0,
            &[glacier(), apart],
            &[0, 1],
            &Settings {
                cell: Some(50.0),
                ..Settings::default()
            },
        )
        .unwrap();
        assert_eq!(surface.empty, [1]);
        assert!(at(&surface, [250.0, 3250.0]).is_nan());
        assert!(at(&surface, [1500.0, 500.0]) > 80.0);
    }

    #[test]
    fn a_hole_is_an_edge_unless_filled() {
        let with_hole = Polygon::new(vec![
            rectangle(0.0, 0.0, LENGTH, WIDTH),
            rectangle(1200.0, 600.0, 1300.0, 700.0),
        ])
        .unwrap();
        let mut settings = Settings {
            cell: Some(20.0),
            ..Settings::default()
        };
        let lines = survey([0.0; 6]);
        let polygons = [with_hole];
        let kept = interpolate(&lines, 10.0, &polygons, &[0], &settings).unwrap();
        assert!(at(&kept, [1250.0, 650.0]).is_nan());
        assert!(at(&kept, [1250.0, 715.0]) < 45.0);
        settings.fill_holes = true;
        let filled = interpolate(&lines, 10.0, &polygons, &[0], &settings).unwrap();
        assert!(at(&filled, [1250.0, 650.0]) > 70.0);
    }

    #[test]
    fn an_edge_that_is_only_a_limit_leaves_the_values_alone() {
        let mut lines = line(0, [200.0, 500.0], [2800.0, 500.0], 10.0, |_| 0.4);
        lines.extend(line(1, [1500.0, 100.0], [1500.0, 900.0], 10.0, |_| 0.4));
        let surface = run(
            &lines,
            &Settings {
                edge: Edge::Limit,
                cell: Some(50.0),
                ..Settings::default()
            },
        );
        for p in [[30.0, 30.0], [1500.0, 500.0], [2970.0, 970.0]] {
            assert!((at(&surface, p) - 0.4).abs() < 0.01, "{}", at(&surface, p));
        }
        // There is no edge to have a trend from.
        assert!(surface
            .scores
            .iter()
            .all(|s| s.method != Method::KrigingEdgeTrend));
        assert!(!surface.left_out_lines);
    }

    #[test]
    fn uncertainty_grows_away_from_the_lines() {
        let surface = run(
            &survey([0.0; 6]),
            &Settings {
                method: Some(Method::Kriging),
                cell: Some(20.0),
                ..Settings::default()
            },
        );
        let u = |p| surface.grid.sample(&surface.uncertainty, p);
        assert!(u([1250.0, 250.0]) > 1.5 * u([1500.0, 500.0]));
    }

    #[test]
    fn a_part_of_the_outline_is_cut_out_of_the_same_surface() {
        let settings = Settings {
            cell: Some(20.0),
            ..Settings::default()
        };
        let whole = run(&survey([0.0; 6]), &settings);
        let part = |within: Within| {
            run(
                &survey([0.0; 6]),
                &Settings {
                    within: Some(within),
                    ..settings.clone()
                },
            )
        };
        let near = part(Within::Near(Some(100.0)));
        assert!(at(&near, [1250.0, 200.0]).is_nan());
        assert!(!at(&near, [1050.0, 200.0]).is_nan());

        // Of the glacier and of ground beside it, which stays out.
        let square = Polygon::new(vec![rectangle(1100.0, -500.0, 1700.0, 400.0)]).unwrap();
        let drawn = part(Within::Polygons(vec![square]));
        assert_eq!((drawn.grid.columns, drawn.grid.rows), (30, 20));
        assert!(at(&drawn, [1000.0, 200.0]).is_nan());
        // The same values, those at the edge of the glacier too, and the same
        // measurements behind them.
        for p in [[1250.0, 200.0], [1250.0, 10.0], [1110.0, 390.0]] {
            assert!((at(&drawn, p) - at(&whole, p)).abs() < 1e-3, "{p:?}");
        }
        assert_eq!(drawn.used, whole.used);

        let away = Polygon::new(vec![rectangle(5000.0, 0.0, 6000.0, 100.0)]).unwrap();
        let settings = Settings {
            within: Some(Within::Polygons(vec![away])),
            ..settings
        };
        let error = interpolate(&survey([0.0; 6]), 10.0, &[glacier()], &[0], &settings);
        assert_eq!(error.unwrap_err(), Error::NothingWithin);
    }

    /// Whether a surface reaches further than the lines tell of it.
    #[test]
    fn what_is_far_from_every_line_is_counted() {
        let everywhere = run(&survey([0.0; 6]), &Settings::default());
        assert!(
            everywhere.far < 0.05,
            "{} {}",
            everywhere.far,
            everywhere.suggested_distance
        );
        // Only the line furthest west, on a glacier of 3 km.
        let one: Vec<_> = survey([0.0; 6])
            .into_iter()
            .filter(|o| o.line == 1)
            .collect();
        let one = run(&one, &Settings::default());
        assert!(one.far > 0.4, "{} {}", one.far, one.suggested_distance);
    }

    #[test]
    fn what_cannot_be_done_is_said() {
        let settings = Settings::default();
        let lines = survey([0.0; 6]);
        let error = |lines: &[Observation], chosen: &[usize], settings: &Settings| {
            interpolate(lines, 10.0, &[glacier()], chosen, settings).unwrap_err()
        };
        assert_eq!(error(&lines, &[], &settings), Error::NoPolygons);
        let far: Vec<Observation> = lines
            .iter()
            .map(|o| Observation {
                at: [o.at[0], o.at[1] + 9000.0],
                ..*o
            })
            .collect();
        assert_eq!(
            error(&far, &[0], &settings),
            Error::NothingInside { outside: far.len() }
        );
        let fine = Settings {
            cell: Some(0.1),
            ..settings
        };
        // Values are 10 m apart.
        let error = error(&lines, &[0], &fine);
        assert!(
            matches!(error, Error::TooFine { resolution, .. } if resolution.finest == 2.5),
            "{error}"
        );
    }

    #[test]
    fn the_recommended_cell_rounds_off_less_than_a_line_is_off_by() {
        // Lines about 400 m apart over 20 km2, as on a valley glacier.
        let of_size = |x: f64, y: f64| [[5e5, 8e6], [5e5 + x, 8e6 + y]];
        let glacier = of_size(8e3, 5e3);
        let of = |slope: f64, error: f64| recommend(slope, error, 2e7, 5e4, 5.0, glacier).cell;
        assert_eq!(of(0.15, 1.8), 10.0);
        assert_eq!(of(0.15, 3.2), 20.0);
        assert_eq!(of(0.15, 10.0), 50.0);
        // However well lines agree, nothing is known that close to them.
        assert_eq!(of(0.15, 1e-6), 10.0);
        // A flat surface still has a shape.
        assert_eq!(of(0.0, 1.0), 200.0);
        // Lines 1 m apart over 100 m by 50 m.
        assert_eq!(
            recommend(0.2, 0.1, 5e3, 5e3, 0.25, of_size(100.0, 50.0)).cell,
            0.5
        );
        // Never a grid too large to make.
        assert!(recommend(1.0, 1e-6, 1e10, 1e10, 0.25, of_size(1e5, 1e5)).cell >= 100.0);
        let surface = run(&survey([0.0; 6]), &Settings::default());
        assert_eq!(surface.grid.cell, surface.resolution.cell);
        assert!(STEPS.contains(&surface.grid.cell));
        // Choosing another does not change what is recommended.
        let finer = Settings {
            cell: Some(7.0),
            ..Settings::default()
        };
        let finer = run(&survey([0.0; 6]), &finer);
        assert_eq!(
            (finer.grid.cell, finer.resolution.cell),
            (7.0, surface.grid.cell)
        );
    }

    /// Somebody will ask for a millimetre.
    #[test]
    fn the_finest_cell_is_a_little_finer_than_the_values_can_tell() {
        let of_size = |x: f64, y: f64| [[5e5, 8e6], [5e5 + x, 8e6 + y]];
        // Values 5 m apart tell of nothing finer than 2.5 m.
        assert_eq!(finest(2.5, of_size(1500.0, 1000.0)), (1.0, false));
        // Lines 1 m apart with values as close, and closer.
        assert_eq!(finest(0.5, of_size(100.0, 50.0)), (0.25, false));
        assert_eq!(finest(0.125, of_size(100.0, 50.0)), (0.05, false));
        // A whole glacier, which would be too many of those.
        let glacier = of_size(7110.0, 7700.0);
        let (cell, by_count) = finest(2.5, glacier);
        assert!(by_count && (3.7..3.9).contains(&cell), "{cell}");
        assert!(Grid::around(glacier, cell).is_ok());
        // Long and thin, where rounding out to whole cells adds the most.
        let thin = of_size(1e6, 1.0);
        let (cell, _) = finest(1e-3, thin);
        assert!(Grid::around(thin, cell).is_ok());

        // Densely measured from line to line, though not along the lines.
        let dense = recommend(0.5, 0.1, 4e4, 3e4, 5.0, of_size(200.0, 200.0));
        assert_eq!((dense.cell, dense.finest), (0.5, 0.25));
        for cell in [1e-3, 5e-9, 1e-300] {
            let settings = Settings {
                cell: Some(cell),
                ..Settings::default()
            };
            let error = interpolate(
                &survey([0.0; 6]),
                10.0,
                &[super::tests::glacier()],
                &[0],
                &settings,
            );
            assert!(matches!(error, Err(Error::TooFine { .. })), "{cell}");
        }
    }
}
