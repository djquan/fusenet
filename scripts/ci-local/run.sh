#!/usr/bin/env bash
# Runs the jobs of .github/workflows/ci.yml on Linux the way a GitHub ubuntu-latest runner does:
# tests on 4 CPUs, as the runner has, with a target directory of their
# own and TMPDIR on disk, and, where the CPU can fault CPUID, with AVX-512, GFNI and VBMI2 hidden
# from the tests as on the runner's AMD EPYC, and Chrome with the runner's fonts, clock and language
# where DejaVu Sans is installed. The test build must fit in TEST_BUILD_BUDGET_GIB, which a
# runner's free disk holds with room to spare (the workflow's first step prints its CPUs, memory
# and free disk): a build bigger than that fails here before it fills the runner's disk.
#
#   scripts/ci-local/run.sh [fmt|clippy|bench|test|fuzz]...   (no argument runs them all)
#
# CI_LOCAL_CPUS=0-1 runs the tests on 2 CPUs, the floor they must pass on, in about three times the
# time. CI_LOCAL_DIR holds the target directory, TMPDIR and the shim. The default is a directory under
# ~/fusenet-ci-local named for this checkout: cargo does not tell the same path crate of two
# worktrees apart, so a shared target directory would serve one checkout's build to another.
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
dir=${CI_LOCAL_DIR:-$HOME/fusenet-ci-local/$(printf '%s' "$root" | sha256sum | cut -c1-12)}
mkdir -p "$dir/tmp"
cd "$root"
export CARGO_INCREMENTAL=0 # as in the workflow

job_fmt() {
    cargo fmt --all --check
    cargo fmt --manifest-path fuzz/Cargo.toml --check
    # GitHub refuses a workflow it cannot parse and runs no job at all, so a local pass would say
    # nothing. A plain `run:` holding ": " is the usual cause.
    ruby -ryaml -e 'ARGV.each { |f| YAML.load_file(f) }' .github/workflows/*.yml
}

job_clippy() {
    scripts/check-test-timing.sh
    cargo clippy --workspace --all-targets -- -D warnings
    cargo clippy -p fusenet --features fuzzing --all-targets -- -D warnings
    cargo clippy -p fusenet --features crash-points --all-targets -- -D warnings
    cargo clippy -p fusenet-server --features crash-points --all-targets -- -D warnings
    cargo clippy -p fusenet-cli --features crash-points --all-targets -- -D warnings
    python3 -I scripts/third-party-notices.py --check
}

job_bench() {
    cargo bench --workspace --no-run
}

# Each run of the test job, as cargo test arguments. The job builds them all, checks the size of
# the build, then runs them.
test_runs=(
    "--workspace --no-fail-fast"
    "-p fusenet --features crash-points --test crash"
    "-p fusenet-server --features crash-points --test server -- crash_points:: dispatch_crash::"
    "-p fusenet-cli --features crash-points --test cli -- serve_holds:: serve_suspend:: serve_servers:: dod:: serve_ui_restore::a_crash_during_a_restore serve_ui_series::a_crash_during_manual_import"
)
TEST_BUILD_BUDGET_GIB=10
# The CPUs the tests may use: four, as the runner has (its first step prints `nproc`). The build
# takes every CPU, since what it makes does not depend on them.
TEST_CPUS=${CI_LOCAL_CPUS:-0-3}
# Most of a test is waiting for a server or a page, so two run for each CPU, as in the workflow.
export RUST_TEST_THREADS=${RUST_TEST_THREADS:-$((2 * $(taskset -c "$TEST_CPUS" nproc)))}

build_tests() {
    local run args
    for run in "${test_runs[@]}"; do
        read -ra args <<< "$run"
        cargo test --no-run "${args[@]}"
    done
}

target_gib() {
    du -s --block-size=1G "$CARGO_TARGET_DIR" | cut -f1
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
    # The runner's clock is UTC and its language C.UTF-8, which Chrome takes for American English.
    export TZ=UTC LANG=C.UTF-8 LC_ALL=C.UTF-8
    unset LANGUAGE
    # Its `system-ui` is DejaVu Sans, a tenth wider than the Noto Sans of an Ubuntu desktop: a row that
    # fits here takes a line more there.
    if [ "$(FONTCONFIG_FILE=$root/scripts/ci-local/fonts.conf fc-match -f '%{family}' system-ui 2> /dev/null)" = "DejaVu Sans" ]; then
        export FONTCONFIG_FILE=$root/scripts/ci-local/fonts.conf
    else
        echo "ci-local: no DejaVu Sans here (fonts-dejavu-core); the pages are drawn in this machine's font" >&2
    fi
    echo "ci-local: $("${FUSENET_CHROME:-google-chrome}" --version 2> /dev/null || echo 'no google-chrome'); the runner's is in the runner image's readme (actions/runner-images)"
    build_tests
    if [ "$(target_gib)" -gt "$TEST_BUILD_BUDGET_GIB" ]; then
        # The directory outlives a run, and holds what older builds left. A runner starts empty.
        echo "ci-local: $CARGO_TARGET_DIR is $(target_gib) GiB; building again from empty" >&2
        rm -rf "$CARGO_TARGET_DIR"
        build_tests
    fi
    local size
    size=$(target_gib)
    if [ "$size" -gt "$TEST_BUILD_BUDGET_GIB" ]; then
        echo "ci-local: the test build is $size GiB, over the $TEST_BUILD_BUDGET_GIB GiB budget, and would fill a GitHub runner's disk." >&2
        echo "ci-local: the size is test binaries: each [[test]] target links the whole crate and its dependencies." >&2
        echo "ci-local: add a test as a module of the crate's tests/main.rs, not as a new binary, and keep debug info to line tables (Cargo.toml)." >&2
        exit 1
    fi
    echo "ci-local: the test build is $size GiB of the $TEST_BUILD_BUDGET_GIB GiB budget"
    local run args
    for run in "${test_runs[@]}"; do
        read -ra args <<< "$run"
        taskset -c "$TEST_CPUS" cargo test "${args[@]}"
    done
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
