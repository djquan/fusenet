#!/usr/bin/env bash
# Runs the jobs of .github/workflows/ci.yml on Linux the way a GitHub ubuntu-latest runner does:
# tests on 4 CPUs, with a fresh target directory and TMPDIR on disk, and, where the CPU can fault
# CPUID, with AVX-512, GFNI and VBMI2 hidden from the tests as on the runner's AMD EPYC.
#
#   scripts/ci-local/run.sh [fmt|clippy|bench|test|fuzz]...   (no argument runs them all)
#
# CI_LOCAL_DIR holds the target directory, TMPDIR and the shim. The default is a directory under
# ~/fusenet-ci-local named for this checkout: cargo does not tell the same path crate of two
# worktrees apart, so a shared target directory would serve one checkout's build to another.
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
dir=${CI_LOCAL_DIR:-$HOME/fusenet-ci-local/$(printf '%s' "$root" | sha256sum | cut -c1-12)}
mkdir -p "$dir/tmp"
cd "$root"

job_fmt() {
    cargo fmt --all --check
    cargo fmt --manifest-path fuzz/Cargo.toml --check
}

job_clippy() {
    cargo clippy --workspace --all-targets -- -D warnings
    cargo clippy -p fusenet --features fuzzing --all-targets -- -D warnings
    cargo clippy -p fusenet --features crash-points --all-targets -- -D warnings
    cargo clippy -p fusenet-server --features crash-points --all-targets -- -D warnings
    cargo clippy -p fusenet-cli --features crash-points --all-targets -- -D warnings
}

job_bench() {
    cargo bench --workspace --no-run
}

job_test() (
    if grep -qw cpuid_fault /proc/cpuinfo; then
        gcc -O2 -shared -fPIC -o "$dir/zen3_cpuid.so" scripts/ci-local/zen3_cpuid.c
        printf '#!/bin/sh\nLD_PRELOAD=%s exec "$@"\n' "$dir/zen3_cpuid.so" > "$dir/masked"
        chmod +x "$dir/masked"
        # A runner wraps the test binaries, and what they spawn inherits LD_PRELOAD; rustc
        # installs its own SIGSEGV handler and must not get the shim.
        export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="$dir/masked"
    else
        echo "ci-local: no CPUID faulting here; tests see every SIMD tier this CPU has" >&2
    fi
    export CARGO_TARGET_DIR="$dir/target" TMPDIR="$dir/tmp"
    # The UI's browser tests need Chrome and Node 22, as the runner has; here they are required
    # too, so a machine without them says so and does not pass without having looked at a page.
    export FUSENET_REQUIRE_BROWSER=1
    taskset -c 0-3 cargo test --workspace --no-fail-fast
    taskset -c 0-3 cargo test -p fusenet --features crash-points --test crash
    taskset -c 0-3 cargo test -p fusenet-server --features crash-points --test crash_points --test dispatch_crash
    taskset -c 0-3 cargo test -p fusenet-cli --features crash-points --test serve_holds --test serve_suspend --test serve_servers
)

job_fuzz() {
    rustup toolchain install nightly --profile minimal
    cargo +nightly install cargo-fuzz --locked
    cargo +nightly fuzz build
}

jobs=("$@")
if [ ${#jobs[@]} -eq 0 ]; then
    jobs=(fmt clippy bench test fuzz)
fi
for job in "${jobs[@]}"; do
    echo "== $job"
    "job_$job"
done
