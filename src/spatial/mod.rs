//! Interpolating values along radargrams to a grid within an outline.
//!
//! The parts, none of which does any I/O:
//!
//! - [`outline`]: polygons, what is inside them, and which stretches of
//!   their edge face a neighbour (an ice divide) rather than bare ground.
//! - [`observations`]: values along lines, where lines cross, and thinning.
//! - [`model`]: how alike two places are at a distance (the variogram), and
//!   how far a measurement may be off.
//! - [`dense`]: the linear algebra.
//! - [`interpolate`]: puts them together into a [`interpolate::Surface`].
//! - [`geotiff`]: writes one.
//!
//! **Crossovers.** Two lines that cross disagree, and an interpolator that
//! goes through both draws a step or a bullseye there. A nugget alone does
//! not help: neighbouring values of *one* line agree closely, so the nugget
//! they suggest is far too small. What differs is the line as a whole (its
//! time zero, its velocity, who picked it, what lay off to the side).
//!
//! So the lines are levelled first ([`level`]), as survey lines are in
//! airborne geophysics: each difference is split between the two lines, and
//! the correction fades along each. It is worked out from the crossovers
//! alone. Having the error in the kriging system instead, correlated along
//! each line, was tried and is wrong: the steep sides of a glacier are
//! unlikely to a variogram, and "every line is 25 m off" was then the
//! cheaper explanation of them, though all the lines agreed.

pub mod dense;
pub mod geotiff;
pub mod interpolate;
pub mod level;
pub mod model;
pub mod observations;
pub mod outline;

/// A projected position, in metres.
pub type Xy = [f64; 2];

pub(crate) fn distance(a: Xy, b: Xy) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}
