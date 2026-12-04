//! Hooks for the fuzz targets, tests and benches, which sit outside the crate. Not a supported
//! API: it exists only with the `fuzzing` feature.

use crate::gf::kernel::{self, Kernel};

/// The GF(2^16) multiply-accumulate kernels this machine can run, slowest (the scalar oracle)
/// first.
#[must_use]
pub fn kernels() -> Vec<&'static str> {
    Kernel::available().iter().map(|k| k.name()).collect()
}

/// The kernel repair uses now.
#[must_use]
pub fn selected_kernel() -> &'static str {
    Kernel::selected().name()
}

/// Makes the whole process use the kernel called `name`, or the fastest for `None`. Returns
/// false, changing nothing, if this machine does not have it.
pub fn force_kernel(name: Option<&str>) -> bool {
    Kernel::force(name)
}

/// Runs `dst ^= c * src` (little-endian words) through every kernel and panics, naming the
/// kernel, if any leaves other bytes than the scalar function.
pub fn assert_kernels_agree(dst: &[u8], src: &[u8], c: u16) {
    kernel::assert_kernels_agree(dst, src, c);
}

/// `dst ^= c * src` with the kernel called `name`. Returns false, doing nothing, if this machine
/// does not have it.
pub fn mul_acc_with(name: &str, dst: &mut [u8], src: &[u8], c: u16) -> bool {
    let Some(kernel) = Kernel::available().iter().find(|k| k.name() == name) else {
        return false;
    };
    kernel.mul_acc(dst, src, &kernel::MulTable::new(c));
    true
}

/// `dst ^= sum of coefficients[j] * srcs[j]` with the kernel called `name`, on buffers already in
/// its layout. Returns false, doing nothing, if this machine does not have it.
pub fn mul_acc_many_with(name: &str, dst: &mut [u8], srcs: &[&[u8]], coefficients: &[u16]) -> bool {
    let Some(kernel) = Kernel::available().iter().find(|k| k.name() == name) else {
        return false;
    };
    kernel.mul_acc_many(dst, srcs, coefficients);
    true
}
