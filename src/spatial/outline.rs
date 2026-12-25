//! Polygons to interpolate within.

use super::{distance, Xy};

/// A closed ring, without the first point repeated at the end.
pub type Ring = Vec<Xy>;

/// One polygon with any holes in it (nunataks), in projected metres.
///
/// A multipart outline is several of these.
#[derive(Debug, Clone)]
pub struct Polygon {
    rings: Vec<Ring>,
    /// The least and greatest corner.
    pub bounds: [Xy; 2],
    /// Edges by the band of y they pass through, so that asking whether a
    /// point is inside looks at a few of them and not at all.
    bands: Vec<Vec<[Xy; 2]>>,
}

impl Polygon {
    /// The first ring is the outside, the rest are holes. `None` when the
    /// outside is not an area.
    pub fn new(rings: Vec<Ring>) -> Option<Self> {
        let mut rings: Vec<Ring> = rings
            .into_iter()
            .map(|mut ring| {
                ring.dedup();
                while ring.len() > 1 && ring.first() == ring.last() {
                    ring.pop();
                }
                ring
            })
            .collect();
        if rings.first().is_none_or(|ring| ring.len() < 3)
            || rings.iter().flatten().flatten().any(|v| !v.is_finite())
        {
            return None;
        }
        rings.retain(|ring| ring.len() >= 3);
        let mut bounds = [[f64::INFINITY; 2], [f64::NEG_INFINITY; 2]];
        for point in &rings[0] {
            for axis in 0..2 {
                bounds[0][axis] = bounds[0][axis].min(point[axis]);
                bounds[1][axis] = bounds[1][axis].max(point[axis]);
            }
        }
        let mut polygon = Self {
            rings,
            bounds,
            bands: Vec::new(),
        };
        if polygon.area() <= 0.0 {
            return None;
        }
        let n: usize = polygon.rings.iter().map(Vec::len).sum();
        let mut bands = vec![Vec::new(); (n / 4).clamp(1, 4096)];
        for edge in polygon.edges() {
            let low = polygon.band(edge[0][1].min(edge[1][1]), bands.len());
            let high = polygon.band(edge[0][1].max(edge[1][1]), bands.len());
            for band in &mut bands[low..=high] {
                band.push(edge);
            }
        }
        polygon.bands = bands;
        Some(polygon)
    }

    fn band(&self, y: f64, n: usize) -> usize {
        let part = (y - self.bounds[0][1]) / (self.bounds[1][1] - self.bounds[0][1]);
        ((part * n as f64).max(0.0) as usize).min(n - 1)
    }

    fn edges(&self) -> impl Iterator<Item = [Xy; 2]> + '_ {
        self.rings
            .iter()
            .flat_map(|ring| (0..ring.len()).map(|i| [ring[i], ring[(i + 1) % ring.len()]]))
    }

    /// In square metres, without the holes.
    pub fn area(&self) -> f64 {
        let of = |ring: &Ring| {
            // Relative to a corner, so that large coordinates lose nothing.
            let o = ring[0];
            (0..ring.len())
                .map(|i| (ring[i], ring[(i + 1) % ring.len()]))
                .map(|(a, b)| (a[0] - o[0]) * (b[1] - o[1]) - (b[0] - o[0]) * (a[1] - o[1]))
                .sum::<f64>()
                .abs()
                / 2.0
        };
        of(&self.rings[0]) - self.rings[1..].iter().map(of).sum::<f64>()
    }

    pub fn contains(&self, p: Xy) -> bool {
        if p[0] < self.bounds[0][0]
            || p[0] > self.bounds[1][0]
            || p[1] < self.bounds[0][1]
            || p[1] > self.bounds[1][1]
        {
            return false;
        }
        let mut inside = false;
        for [a, b] in &self.bands[self.band(p[1], self.bands.len())] {
            if (a[1] > p[1]) != (b[1] > p[1])
                && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
            {
                inside = !inside;
            }
        }
        inside
    }

    /// This polygon without its holes.
    pub fn filled(&self) -> Self {
        Self::new(vec![self.rings[0].clone()]).expect("its outside is an area")
    }

    /// Points about `spacing` apart along every ring, with which of
    /// `neighbours` lies on the other side of each.
    ///
    /// A neighbour is there when it contains the place `tolerance` outside
    /// the edge but not the one as far inside. The second half is what tells
    /// a neighbour from *another outline of the same glacier*, such as an
    /// older one in the same file, which has both. A sliver between two
    /// neighbours narrower than the tolerance is stepped over.
    pub fn edge_points(
        &self,
        spacing: f64,
        neighbours: &[(usize, &Polygon)],
        tolerance: f64,
    ) -> Vec<EdgePoint> {
        let mut points = Vec::new();
        for (r, ring) in self.rings.iter().enumerate() {
            let lengths: Vec<f64> = (0..ring.len())
                .map(|i| distance(ring[i], ring[(i + 1) % ring.len()]))
                .collect();
            let total: f64 = lengths.iter().sum();
            // At least a triangle, however small the ring.
            let n = ((total / spacing).round() as usize).max(3);
            let step = total / n as f64;
            let (mut i, mut before) = (0, 0.0);
            for k in 0..n {
                let along = k as f64 * step;
                while i + 1 < ring.len() && before + lengths[i] <= along {
                    before += lengths[i];
                    i += 1;
                }
                let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
                let part = if lengths[i] > 0.0 {
                    ((along - before) / lengths[i]).min(1.0)
                } else {
                    0.0
                };
                let at = [a[0] + (b[0] - a[0]) * part, a[1] + (b[1] - a[1]) * part];
                points.push(EdgePoint {
                    at,
                    ring: r,
                    neighbour: self.beyond(at, a, b, neighbours, tolerance),
                });
            }
        }
        points
    }

    fn beyond(
        &self,
        at: Xy,
        a: Xy,
        b: Xy,
        neighbours: &[(usize, &Polygon)],
        tolerance: f64,
    ) -> Option<usize> {
        let length = distance(a, b);
        if neighbours.is_empty() || length == 0.0 {
            return None;
        }
        let across = [
            (b[1] - a[1]) / length * tolerance,
            -(b[0] - a[0]) / length * tolerance,
        ];
        let one = [at[0] + across[0], at[1] + across[1]];
        let other = [at[0] - across[0], at[1] - across[1]];
        let (inside, outside) = match (self.contains(one), self.contains(other)) {
            (true, false) => (one, other),
            (false, true) => (other, one),
            // A spike or a neck narrower than the tolerance.
            _ => return None,
        };
        neighbours
            .iter()
            .find(|(_, polygon)| polygon.contains(outside) && !polygon.contains(inside))
            .map(|(index, _)| *index)
    }
}

/// A point on a polygon's edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgePoint {
    pub at: Xy,
    /// Which ring: 0 is the outside.
    pub ring: usize,
    /// The polygon on the other side, if there is one.
    pub neighbour: Option<usize>,
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn rectangle(x0: f64, y0: f64, x1: f64, y1: f64) -> Ring {
        vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]]
    }

    fn polygon(rings: Vec<Ring>) -> Polygon {
        Polygon::new(rings).unwrap()
    }

    #[test]
    fn a_hole_is_not_inside_and_not_part_of_the_area() {
        let glacier = polygon(vec![
            rectangle(0.0, 0.0, 100.0, 50.0),
            rectangle(40.0, 20.0, 60.0, 30.0),
        ]);
        assert_eq!(glacier.area(), 5000.0 - 200.0);
        assert!(glacier.contains([10.0, 10.0]));
        assert!(!glacier.contains([50.0, 25.0]));
        assert!(!glacier.contains([101.0, 25.0]));
        assert!(glacier.filled().contains([50.0, 25.0]));
    }

    #[test]
    fn a_ring_that_is_no_area_is_refused() {
        assert!(Polygon::new(vec![]).is_none());
        assert!(Polygon::new(vec![vec![[0.0, 0.0], [1.0, 1.0], [0.0, 0.0]]]).is_none());
        assert!(Polygon::new(vec![vec![[0.0, 0.0], [1.0, 1.0], [2.0, 2.0]]]).is_none());
        assert!(Polygon::new(vec![vec![[0.0, 0.0], [f64::NAN, 1.0], [2.0, 0.0]]]).is_none());
    }

    #[test]
    fn only_the_edge_towards_a_neighbour_is_shared() {
        let west = polygon(vec![
            rectangle(0.0, 0.0, 100.0, 100.0),
            rectangle(40.0, 40.0, 60.0, 60.0),
        ]);
        // Digitized 3 m away: a sliver, not a gap.
        let east = polygon(vec![rectangle(103.0, 0.0, 200.0, 100.0)]);
        let points = west.edge_points(5.0, &[(7, &east)], 10.0);
        for point in &points {
            let on_the_divide = point.at[0] == 100.0 && point.at[1] > 0.0 && point.at[1] < 100.0;
            // The corners may go either way.
            if point.at[1] > 0.0 && point.at[1] < 100.0 {
                assert_eq!(point.neighbour, on_the_divide.then_some(7), "{point:?}");
            }
        }
        assert!(points.iter().any(|p| p.neighbour.is_some()));
        assert!(points.iter().any(|p| p.ring == 1));
        // With no tolerance to speak of, the sliver is a gap.
        let strict = west.edge_points(5.0, &[(7, &east)], 1.0);
        assert!(strict.iter().all(|p| p.neighbour.is_none()));
    }

    #[test]
    fn an_older_outline_of_the_same_glacier_is_no_neighbour() {
        let now = polygon(vec![rectangle(10.0, 10.0, 90.0, 90.0)]);
        let before = polygon(vec![rectangle(0.0, 0.0, 100.0, 100.0)]);
        for (polygon, other) in [(&now, &before), (&before, &now)] {
            let points = polygon.edge_points(5.0, &[(0, other)], 10.0);
            assert!(points.iter().all(|p| p.neighbour.is_none()));
        }
    }
}
