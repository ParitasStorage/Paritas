//! Small dense matrices over GF(2⁸).
//!
//! Used to verify the coefficient table and, for recovery, to invert the
//! submatrix that maps surviving members back to lost ones.

use crate::gf;

/// A dense `rows × cols` matrix over GF(2⁸), stored row-major.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Matrix {
    rows: usize,
    cols: usize,
    data: Vec<u8>,
}

impl Matrix {
    /// A matrix whose entry at (r, c) is `f(r, c)`.
    pub fn from_fn(rows: usize, cols: usize, mut f: impl FnMut(usize, usize) -> u8) -> Matrix {
        let mut data = Vec::with_capacity(rows * cols);
        for r in 0..rows {
            for c in 0..cols {
                data.push(f(r, c));
            }
        }
        Matrix { rows, cols, data }
    }

    /// The `n × n` identity matrix.
    pub fn identity(n: usize) -> Matrix {
        Matrix::from_fn(n, n, |r, c| u8::from(r == c))
    }

    /// Number of rows.
    pub fn rows(&self) -> usize {
        self.rows
    }

    /// Number of columns.
    pub fn cols(&self) -> usize {
        self.cols
    }

    /// The entry at row `r`, column `c`.
    pub fn get(&self, r: usize, c: usize) -> u8 {
        assert!(r < self.rows && c < self.cols, "index out of range");
        self.data[r * self.cols + c]
    }

    /// One row as a slice.
    pub fn row(&self, r: usize) -> &[u8] {
        &self.data[r * self.cols..(r + 1) * self.cols]
    }

    /// The submatrix made of the given rows and columns, in the given order.
    pub fn select(&self, rows: &[usize], cols: &[usize]) -> Matrix {
        Matrix::from_fn(rows.len(), cols.len(), |r, c| self.get(rows[r], cols[c]))
    }

    /// The matrix product `self · other`.
    ///
    /// # Panics
    /// If the inner dimensions differ.
    pub fn mul(&self, other: &Matrix) -> Matrix {
        assert_eq!(self.cols, other.rows, "dimension mismatch");
        Matrix::from_fn(self.rows, other.cols, |r, c| {
            (0..self.cols).fold(0, |acc, k| acc ^ gf::mul(self.get(r, k), other.get(k, c)))
        })
    }

    /// The inverse, or `None` if the matrix is singular.
    ///
    /// # Panics
    /// If the matrix is not square.
    pub fn invert(&self) -> Option<Matrix> {
        assert_eq!(self.rows, self.cols, "only square matrices have inverses");
        let n = self.rows;
        let mut a = self.clone();
        let mut inv = Matrix::identity(n);
        for col in 0..n {
            let pivot = (col..n).find(|&r| a.get(r, col) != 0)?;
            a.swap_rows(col, pivot);
            inv.swap_rows(col, pivot);

            let scale = gf::inv(a.get(col, col));
            a.scale_row(col, scale);
            inv.scale_row(col, scale);

            for r in 0..n {
                let factor = a.get(r, col);
                if r != col && factor != 0 {
                    a.add_scaled_row(r, col, factor);
                    inv.add_scaled_row(r, col, factor);
                }
            }
        }
        Some(inv)
    }

    fn swap_rows(&mut self, a: usize, b: usize) {
        if a != b {
            for c in 0..self.cols {
                self.data.swap(a * self.cols + c, b * self.cols + c);
            }
        }
    }

    fn scale_row(&mut self, r: usize, factor: u8) {
        for x in &mut self.data[r * self.cols..(r + 1) * self.cols] {
            *x = gf::mul(*x, factor);
        }
    }

    /// row[dst] += factor · row[src]
    fn add_scaled_row(&mut self, dst: usize, src: usize, factor: u8) {
        for c in 0..self.cols {
            let v = gf::mul(self.data[src * self.cols + c], factor);
            self.data[dst * self.cols + c] ^= v;
        }
    }
}

/// Whether the top-left `k × k` block of `m` is invertible. Destroys `m`.
///
/// A fixed-size, allocation-free version of [`Matrix::invert`] for checking
/// billions of small submatrices quickly.
pub fn is_invertible_6(m: &mut [[u8; 6]; 6], k: usize) -> bool {
    debug_assert!(k <= 6);
    for col in 0..k {
        let Some(pivot) = (col..k).find(|&r| m[r][col] != 0) else {
            return false;
        };
        m.swap(col, pivot);
        let pivot_inv = gf::inv(m[col][col]);
        for r in col + 1..k {
            let factor = gf::mul(m[r][col], pivot_inv);
            if factor != 0 {
                let (above, below) = m.split_at_mut(r);
                for (x, &p) in below[0][col..k].iter_mut().zip(&above[col][col..k]) {
                    *x ^= gf::mul(p, factor);
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn square(n: usize) -> impl Strategy<Value = Matrix> {
        proptest::collection::vec(any::<u8>(), n * n).prop_map(move |data| Matrix {
            rows: n,
            cols: n,
            data,
        })
    }

    #[test]
    fn identity_inverts_to_itself() {
        assert_eq!(Matrix::identity(5).invert(), Some(Matrix::identity(5)));
    }

    #[test]
    fn singular_has_no_inverse() {
        // Rows 0 and 2 are equal.
        let m = Matrix::from_fn(3, 3, |r, c| {
            let r = if r == 2 { 0 } else { r };
            gf::mul((c + 1) as u8, (r + 1) as u8)
        });
        assert_eq!(m.invert(), None);
        assert!(!is_invertible_6(&mut fixed(&m), 3));
    }

    fn fixed(m: &Matrix) -> [[u8; 6]; 6] {
        let mut a = [[0u8; 6]; 6];
        for (r, row) in a.iter_mut().enumerate().take(m.rows()) {
            row[..m.cols()].copy_from_slice(m.row(r));
        }
        a
    }

    proptest! {
        #[test]
        fn inverse_is_inverse(m in (1usize..8).prop_flat_map(square)) {
            let n = m.rows();
            if let Some(inv) = m.invert() {
                prop_assert_eq!(m.mul(&inv), Matrix::identity(n));
                prop_assert_eq!(inv.mul(&m), Matrix::identity(n));
            }
        }

        #[test]
        fn fast_check_agrees(m in (1usize..=6).prop_flat_map(square)) {
            let n = m.rows();
            prop_assert_eq!(is_invertible_6(&mut fixed(&m), n), m.invert().is_some());
        }
    }
}
