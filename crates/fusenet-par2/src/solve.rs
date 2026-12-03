//! Picks recovery blocks and inverts their system in one pass.
//!
//! Each recovery block gives one equation in the lost slices: the sum over the lost slices of
//! `constant ^ exponent * slice` is known. The solver takes candidate equations one at a time,
//! reduces each against the ones it already holds, and keeps it only if something new is left.
//! That is Gauss-Jordan elimination with row selection built in, so a block that is dependent on
//! the earlier ones (the spec's Vandermonde-like system is not invertible for every choice of
//! exponents) is skipped and the next block takes its place.
//!
//! Every kept row is stored as `[reduced coefficients | combination]`. The combination tracks
//! which kept equations were added up to get the reduced row. Once the coefficients are a unit
//! vector for every column, the combinations are the rows of the inverse.
//!
//! Rows are kept as little-endian words, the layout repair's vector kernels work on, so each
//! row update is the same multiply-accumulate that rebuilds the slices.

use std::num::NonZeroU16;

use rayon::prelude::*;

use crate::gf;
use crate::gf::kernel::{self, MulTable};

/// Bytes of a row handled by one parallel task.
const BYTES_PER_TASK: usize = 1024;

pub(crate) struct Solver {
    columns: usize,
    /// Kept rows, `2 * columns` little-endian words each.
    rows: Vec<u8>,
    /// The column each kept row has its leading one in.
    pivots: Vec<usize>,
}

/// The word of `row` in `column`.
fn word(row: &[u8], column: usize) -> u16 {
    u16::from_le_bytes([row[2 * column], row[2 * column + 1]])
}

impl Solver {
    /// A solver for `columns` unknowns.
    pub(crate) fn new(columns: usize) -> Self {
        Self {
            columns,
            rows: Vec::with_capacity(columns * 4 * columns),
            pivots: Vec::with_capacity(columns),
        }
    }

    /// How many independent equations are held.
    pub(crate) fn rank(&self) -> usize {
        self.pivots.len()
    }

    /// Whether the held equations determine every unknown.
    pub(crate) fn is_full(&self) -> bool {
        self.rank() == self.columns
    }

    /// Offers one equation, given as its `columns` coefficients. Returns whether it was kept: it
    /// is not when the held equations already imply it.
    pub(crate) fn offer(&mut self, coefficients: &[u16]) -> bool {
        if coefficients.len() != self.columns || self.is_full() {
            return false;
        }
        let stride = 4 * self.columns;
        let mut row = vec![0u8; stride];
        for (bytes, coefficient) in row.as_chunks_mut::<2>().0.iter_mut().zip(coefficients) {
            *bytes = coefficient.to_le_bytes();
        }
        row[2 * (self.columns + self.rank())] = 1;

        // Held rows are zero in each other's pivot columns, so the factor that clears pivot
        // column `p` is the coefficient the new row started with, and the clears do not
        // disturb each other.
        let factors: Vec<MulTable> = self
            .pivots
            .iter()
            .map(|&p| MulTable::new(word(&row, p)))
            .collect();
        let held = &self.rows;
        row.par_chunks_mut(BYTES_PER_TASK)
            .enumerate()
            .for_each(|(i, part)| {
                let start = i * BYTES_PER_TASK;
                for (r, factor) in factors.iter().enumerate() {
                    let from = r * stride + start;
                    kernel::mul_acc(part, &held[from..from + part.len()], factor);
                }
            });

        let Some((pivot_column, pivot)) = (0..self.columns)
            .find_map(|column| NonZeroU16::new(word(&row, column)).map(|p| (column, p)))
        else {
            return false;
        };
        let mut scaled = vec![0u8; stride];
        kernel::mul_acc(&mut scaled, &row, &MulTable::new(gf::inv(pivot)));
        let row = scaled;

        self.rows.par_chunks_mut(stride).for_each(|held_row| {
            let factor = MulTable::new(word(held_row, pivot_column));
            kernel::mul_acc(held_row, &row, &factor);
        });
        self.rows.extend_from_slice(&row);
        self.pivots.push(pivot_column);
        true
    }

    /// The inverse, as a `columns x columns` row-major matrix. Row `q` holds the weights of the
    /// kept equations, in the order they were kept, whose sum is unknown `q`. `None` unless
    /// [`is_full`](Self::is_full).
    pub(crate) fn into_inverse(self) -> Option<Vec<u16>> {
        if !self.is_full() {
            return None;
        }
        let n = self.columns;
        let mut inverse = vec![0u16; n * n];
        for (kept, &column) in self.pivots.iter().enumerate() {
            let combination = &self.rows[kept * 4 * n + 2 * n..(kept + 1) * 4 * n];
            for (to, from) in inverse[column * n..(column + 1) * n]
                .iter_mut()
                .zip(combination.as_chunks::<2>().0)
            {
                *to = u16::from_le_bytes(*from);
            }
        }
        Some(inverse)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lcg(state: &mut u64) -> u16 {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (*state >> 40) as u16
    }

    /// `inverse * kept` must be the identity: unknown `q` is the combination of the kept
    /// equations that has a one in column `q` and zeros elsewhere.
    fn assert_is_inverse(inverse: &[u16], kept: &[Vec<u16>]) {
        let n = kept.len();
        for q in 0..n {
            for column in 0..n {
                let sum = kept.iter().enumerate().fold(0u16, |acc, (t, row)| {
                    acc ^ gf::mul(inverse[q * n + t], row[column])
                });
                assert_eq!(sum, u16::from(q == column), "row {q}, column {column}");
            }
        }
    }

    fn vandermonde_row(logs: &[usize], exponent: u64) -> Vec<u16> {
        logs.iter()
            .map(|&i| gf::pow(gf::input_constant(i).unwrap(), exponent))
            .collect()
    }

    #[test]
    fn inverts_random_systems() {
        let mut state = 7;
        for n in 1..=12 {
            let mut solver = Solver::new(n);
            let mut kept = Vec::new();
            while !solver.is_full() {
                let row: Vec<u16> = (0..n).map(|_| lcg(&mut state)).collect();
                if solver.offer(&row) {
                    kept.push(row);
                }
            }
            assert_eq!(solver.rank(), n);
            assert_is_inverse(&solver.into_inverse().unwrap(), &kept);
        }
    }

    #[test]
    fn a_larger_system_than_one_parallel_task_covers_still_inverts() {
        let n = BYTES_PER_TASK / 4 + 20;
        let logs: Vec<usize> = (0..n).collect();
        let mut solver = Solver::new(n);
        let mut kept = Vec::new();
        for exponent in 0..n as u64 {
            let row = vandermonde_row(&logs, exponent);
            assert!(solver.offer(&row));
            kept.push(row);
        }
        assert_is_inverse(&solver.into_inverse().unwrap(), &kept);
    }

    #[test]
    fn consecutive_exponents_always_give_an_invertible_system() {
        let logs: Vec<usize> = (0..40).step_by(3).collect();
        for first in [0u64, 1, 2, 100, 65500] {
            let mut solver = Solver::new(logs.len());
            let mut kept = Vec::new();
            for exponent in first..first + logs.len() as u64 {
                let row = vandermonde_row(&logs, exponent);
                assert!(solver.offer(&row), "exponent {exponent} from {first}");
                kept.push(row);
            }
            assert_is_inverse(&solver.into_inverse().unwrap(), &kept);
        }
    }

    #[test]
    fn rejects_zero_repeated_and_implied_rows_and_keeps_going() {
        let mut solver = Solver::new(3);
        assert!(!solver.offer(&[0, 0, 0]));
        assert!(solver.offer(&[1, 2, 3]));
        assert!(!solver.offer(&[1, 2, 3]));
        assert!(!solver.offer(&[gf::mul(7, 1), gf::mul(7, 2), gf::mul(7, 3)]));
        assert_eq!(solver.rank(), 1);
        assert!(solver.offer(&[0, 1, 0]));
        assert!(!solver.offer(&[1, 3, 3]));
        assert!(!solver.is_full());
        assert!(solver.offer(&[5, 5, 9]));
        assert!(solver.is_full());
        assert_eq!(solver.rank(), 3);
        assert!(!solver.offer(&[9, 9, 9]));
        let kept = vec![vec![1, 2, 3], vec![0, 1, 0], vec![5, 5, 9]];
        assert_is_inverse(&solver.into_inverse().unwrap(), &kept);
    }

    #[test]
    fn a_wrongly_sized_row_is_refused() {
        let mut solver = Solver::new(2);
        assert!(!solver.offer(&[1, 2, 3]));
        assert!(!solver.offer(&[1]));
        assert_eq!(solver.rank(), 0);
    }

    #[test]
    fn exponents_whose_difference_cancels_the_constants_are_dependent() {
        // Slices 2 and 3 have constants 2^4 and 2^7, whose exponents differ by 3. Exponent 0 gives
        // the row (1, 1); exponent 21845 gives (g, g) with g = 2^21845, because both 4 * 21845 and
        // 7 * 21845 are 21845 modulo 65535. So the pair is singular, and a third exponent repairs
        // the choice.
        let logs = [2usize, 3];
        let mut solver = Solver::new(2);
        assert!(solver.offer(&vandermonde_row(&logs, 0)));
        assert!(!solver.offer(&vandermonde_row(&logs, 21845)));
        assert!(solver.offer(&vandermonde_row(&logs, 1)));
        assert!(solver.is_full());
    }

    #[test]
    fn the_inverse_is_not_available_before_the_system_is_full() {
        let mut solver = Solver::new(2);
        assert!(solver.offer(&[1, 0]));
        assert!(solver.into_inverse().is_none());
    }
}
