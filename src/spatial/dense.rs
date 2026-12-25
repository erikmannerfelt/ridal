//! Solving one dense linear system, for [`super::interpolate`].

use rayon::prelude::*;

/// A square matrix, by rows.
#[derive(Debug, Clone)]
pub struct Matrix {
    pub n: usize,
    pub data: Vec<f64>,
}

impl Matrix {
    /// Each row filled in by `row(i, values)`, in parallel.
    pub fn from_rows(n: usize, row: impl Fn(usize, &mut [f64]) + Sync) -> Self {
        let mut data = vec![0.0; n * n];
        if n > 0 {
            data.par_chunks_mut(n)
                .enumerate()
                .for_each(|(i, values)| row(i, values));
        }
        Self { n, data }
    }

    pub fn at(&self, i: usize, j: usize) -> f64 {
        self.data[i * self.n + j]
    }
}

/// An LU factorization with partial pivoting.
///
/// Not a Cholesky one: a system with a trend in it is symmetric but not
/// positive definite, and neither is a spline's.
#[derive(Debug)]
pub struct Lu {
    n: usize,
    data: Vec<f64>,
    order: Vec<usize>,
}

impl Lu {
    /// `None` when the matrix is singular.
    pub fn new(matrix: Matrix) -> Option<Self> {
        let Matrix { n, mut data } = matrix;
        let mut order: Vec<usize> = (0..n).collect();
        let largest = data.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
        for k in 0..n {
            let pivot =
                (k..n).max_by(|&a, &b| data[a * n + k].abs().total_cmp(&data[b * n + k].abs()))?;
            let value = data[pivot * n + k];
            if !value.is_finite() || value.abs() <= largest * 1e-14 {
                return None;
            }
            if pivot != k {
                order.swap(pivot, k);
                let (above, below) = data.split_at_mut(pivot * n);
                above[k * n..(k + 1) * n].swap_with_slice(&mut below[..n]);
            }
            let (above, below) = data.split_at_mut((k + 1) * n);
            let top = &above[k * n..];
            let eliminate = |row: &mut [f64]| {
                let factor = row[k] / value;
                row[k] = factor;
                if factor != 0.0 {
                    for (a, b) in row[k + 1..].iter_mut().zip(&top[k + 1..]) {
                        *a -= factor * b;
                    }
                }
            };
            // Handing out short rows costs more than eliminating them.
            if n - k > 128 {
                below.par_chunks_mut(n).with_min_len(32).for_each(eliminate);
            } else {
                below.chunks_mut(n).for_each(eliminate);
            }
        }
        Some(Self { n, data, order })
    }

    pub fn solve(&self, b: &[f64]) -> Vec<f64> {
        let n = self.n;
        let mut x: Vec<f64> = self.order.iter().map(|&i| b[i]).collect();
        for i in 0..n {
            let row = &self.data[i * n..i * n + i];
            let sum: f64 = row.iter().zip(&x).map(|(a, b)| a * b).sum();
            x[i] -= sum;
        }
        for i in (0..n).rev() {
            let row = &self.data[i * n + i + 1..(i + 1) * n];
            let sum: f64 = row.iter().zip(&x[i + 1..]).map(|(a, b)| a * b).sum();
            x[i] = (x[i] - sum) / self.data[i * n + i];
        }
        x
    }

    /// The inverse. Of a symmetric matrix, as every one here is, so that its
    /// columns may be returned as its rows.
    pub fn inverse_of_symmetric(&self) -> Matrix {
        Matrix::from_rows(self.n, |i, row| {
            let mut unit = vec![0.0; self.n];
            unit[i] = 1.0;
            row.copy_from_slice(&self.solve(&unit));
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Symmetric, with a zero on the diagonal so that it needs a pivot.
    fn example() -> Matrix {
        Matrix {
            n: 3,
            data: vec![0.0, 2.0, 1.0, 2.0, 5.0, -1.0, 1.0, -1.0, 3.0],
        }
    }

    #[test]
    fn solves_a_system_that_needs_pivoting() {
        let lu = Lu::new(example()).unwrap();
        let x = lu.solve(&[7.0, 9.0, 8.0]);
        let m = example();
        for (i, expected) in [7.0, 9.0, 8.0].iter().enumerate() {
            let got: f64 = (0..3).map(|j| m.at(i, j) * x[j]).sum();
            assert!((got - expected).abs() < 1e-12, "{got} {expected}");
        }
    }

    #[test]
    fn the_inverse_times_the_matrix_is_the_identity() {
        let inverse = Lu::new(example()).unwrap().inverse_of_symmetric();
        let m = example();
        for i in 0..3 {
            for j in 0..3 {
                let got: f64 = (0..3).map(|k| inverse.at(i, k) * m.at(k, j)).sum();
                assert!((got - f64::from(u8::from(i == j))).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn a_singular_matrix_is_refused() {
        let twice = Matrix {
            n: 2,
            data: vec![1.0, 2.0, 2.0, 4.0],
        };
        assert!(Lu::new(twice).is_none());
    }
}
