use std::fmt;
use std::ops::Range;

use crate::error::RepairError;
use crate::gf;
use crate::ids::SetId;
use crate::set::{RecoveryBlock, RecoverySet};
use crate::solve::Solver;
use crate::verify::{DamageReport, FileState};

/// The most slices one repair rebuilds. Solving for `n` lost slices takes work proportional to
/// `n^3` and `4 * n^2` bytes, and a hostile set can claim any number of them.
pub const MAX_LOST_SLICES: u32 = 8192;

/// The format has `2^n` with `n` below this for recovery exponents: `2^65535` is `2^0` again.
const EXPONENT_LIMIT: u32 = 65535;

/// One slice to rebuild.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct Lost {
    /// Index into [`RecoverySet::files`].
    pub(crate) file: usize,
    /// Index of the slice within its file.
    pub(crate) slice: u32,
    /// Index of the slice over all files, which picks its constant.
    pub(crate) global: usize,
}

/// A file to write: create, extend, cut to length, and fill in its lost slices.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub(crate) struct Output {
    /// Index into [`RecoverySet::files`].
    pub(crate) file: usize,
    /// The file's slices among [`RepairPlan::lost`]; empty for a file that only needs its
    /// length fixed (an empty file that is missing, or one with bytes past its end).
    pub(crate) lost: Range<usize>,
}

/// Which recovery blocks repair uses and the solved system that turns them into the lost
/// slices. Made by [`RecoverySet::plan_repair`] without touching any file.
#[derive(Clone)]
pub struct RepairPlan {
    pub(crate) set: SetId,
    pub(crate) lost: Vec<Lost>,
    pub(crate) outputs: Vec<Output>,
    pub(crate) blocks: Vec<RecoveryBlock>,
    /// `lost.len() x blocks.len()`, row-major: row `k` weighs the blocks that sum to `lost[k]`
    /// once the surviving slices are taken out of them.
    pub(crate) inverse: Vec<u16>,
}

impl RepairPlan {
    /// Slices to rebuild.
    #[must_use]
    pub fn blocks_needed(&self) -> u32 {
        u32::try_from(self.lost.len()).unwrap_or(u32::MAX)
    }

    /// The recovery blocks repair reads: the lowest exponents that determine the lost slices.
    /// Their sources are the scans [`RecoveryBlock::source`] names, so only those recovery
    /// volumes need to be on disk.
    #[must_use]
    pub fn blocks_used(&self) -> &[RecoveryBlock] {
        &self.blocks
    }

    /// Files repair writes: those with lost slices, missing files (empty ones too) and files
    /// with bytes past their end.
    #[must_use]
    pub fn files_to_write(&self) -> u32 {
        u32::try_from(self.outputs.len()).unwrap_or(u32::MAX)
    }
}

impl fmt::Debug for RepairPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RepairPlan")
            .field("set", &self.set)
            .field("blocks_needed", &self.blocks_needed())
            .field("blocks_used", &self.blocks.len())
            .field("files_to_write", &self.outputs.len())
            .finish_non_exhaustive()
    }
}

impl RecoverySet {
    /// Chooses the recovery blocks that rebuild what `report` says is lost and solves for the
    /// lost slices, all before any file is touched.
    ///
    /// Blocks are taken in ascending exponent order. A block that adds nothing to the ones
    /// already chosen (the spec's matrix is not invertible for every set of exponents) is
    /// skipped in favour of the next. Blocks with an exponent of 65535 or more are never used.
    ///
    /// # Errors
    ///
    /// [`RepairError::Unrepairable`] when fewer usable blocks exist than slices are lost,
    /// [`RepairError::Singular`] when no choice of them determines every lost slice,
    /// [`RepairError::TooManySlices`] when the set has more slices than the format has
    /// constants for, [`RepairError::TooManyLost`] past [`MAX_LOST_SLICES`], and
    /// [`RepairError::ReportMismatch`] when `report` is not a report of this set.
    pub fn plan_repair(&self, report: &DamageReport) -> Result<RepairPlan, RepairError> {
        let (lost, outputs) = self.lost_slices(report)?;
        let mut plan = RepairPlan {
            set: self.id,
            lost,
            outputs,
            blocks: Vec::new(),
            inverse: Vec::new(),
        };
        let needed = plan.lost.len();
        if needed == 0 {
            return Ok(plan);
        }

        let usable: Vec<RecoveryBlock> = self
            .recovery_blocks
            .iter()
            .filter(|b| b.exponent < EXPONENT_LIMIT)
            .copied()
            .collect();
        if usable.len() < needed {
            return Err(RepairError::Unrepairable {
                needed: plan.blocks_needed(),
                available: u32::try_from(usable.len()).unwrap_or(u32::MAX),
            });
        }
        let constants = self.input_constants()?;
        if needed > MAX_LOST_SLICES as usize {
            return Err(RepairError::TooManyLost {
                lost: plan.blocks_needed(),
                max: MAX_LOST_SLICES,
            });
        }

        let lost_constants: Vec<u16> = plan.lost.iter().map(|l| constants[l.global]).collect();
        let mut solver = Solver::new(needed);
        let mut equation = vec![0u16; needed];
        for block in usable {
            for (weight, &constant) in equation.iter_mut().zip(&lost_constants) {
                *weight = gf::pow(constant, u64::from(block.exponent));
            }
            if solver.offer(&equation) {
                plan.blocks.push(block);
                if solver.is_full() {
                    break;
                }
            }
        }
        let rank = solver.rank();
        plan.inverse = solver.into_inverse().ok_or(RepairError::Singular {
            needed: plan.blocks_needed(),
            rank: u32::try_from(rank).unwrap_or(u32::MAX),
        })?;
        Ok(plan)
    }

    /// The constant of every input slice, in the order the spec numbers them: Main packet file
    /// order, then slice order within the file.
    pub(crate) fn input_constants(&self) -> Result<Vec<u16>, RepairError> {
        let total = self.total_slices();
        (0..total as usize)
            .map(|index| {
                gf::input_constant(index).ok_or(RepairError::TooManySlices { slices: total })
            })
            .collect()
    }

    /// The slices and files `report` asks to have rebuilt, checked against this set.
    fn lost_slices(&self, report: &DamageReport) -> Result<(Vec<Lost>, Vec<Output>), RepairError> {
        let mismatch = |reason| RepairError::ReportMismatch { reason };
        if report.files.len() != self.files.len() {
            return Err(mismatch("the report lists a different number of files"));
        }
        let mut lost = Vec::new();
        let mut outputs = Vec::new();
        let mut base = 0usize;
        for (index, (file, (id, state))) in self.files.iter().zip(&report.files).enumerate() {
            if file.id != *id {
                return Err(mismatch(
                    "the report lists other files, or in another order",
                ));
            }
            let count = file.slices.len();
            let first = lost.len();
            let slice = |s: usize| Lost {
                file: index,
                slice: u32::try_from(s).unwrap_or(u32::MAX),
                global: base + s,
            };
            let writes = match state {
                FileState::Complete => false,
                FileState::Missing => {
                    lost.extend((0..count).map(slice));
                    true
                }
                FileState::Damaged {
                    bad_slices,
                    oversize,
                } => {
                    let mut previous = None;
                    for &s in bad_slices {
                        let s = s as usize;
                        if s >= count || previous.is_some_and(|p| p >= s) {
                            return Err(mismatch(
                                "a file's bad slices are out of range or not ascending",
                            ));
                        }
                        previous = Some(s);
                        lost.push(slice(s));
                    }
                    !bad_slices.is_empty() || *oversize
                }
            };
            if writes {
                outputs.push(Output {
                    file: index,
                    lost: first..lost.len(),
                });
            }
            base += count;
        }
        if u32::try_from(lost.len()).ok() != Some(report.blocks_needed) {
            return Err(mismatch("blocks_needed is not the number of lost slices"));
        }
        Ok((lost, outputs))
    }
}
