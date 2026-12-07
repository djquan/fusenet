#!/usr/bin/env bash
# Fails when test code compares a measured time with a bound and does not say why a slow machine
# cannot fail the comparison. A test asserts what it can hold or count (AGENTS.md, Tests).
#
# A comparison passes when a `// timing: <why>` comment stands on its line or on a line of the
# same statement above it: a floor that the product's own timer sets, measured from before the
# cause, or a ceiling far beyond the work that only a hang reaches. A wait that only a hang can
# run out is not checked: a comparison with PATIENCE, WAIT, a deadline, or 20 s or more.
#
#   scripts/check-test-timing.sh
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

# Test code is every file under a tests/ directory or named tests.rs, and, in any other source
# file, the lines from its first #[cfg(test)] on.
git ls-files -z 'crates/*.rs' | xargs -0 awk '
    FNR == 1 { in_test = (FILENAME ~ /\/tests\// || FILENAME ~ /\/tests\.rs$/); noted = 0 }
    /#\[cfg\(test\)\]/ { in_test = 1 }
    {
        line = $0
        comment = line ~ /^[[:space:]]*\/\//
        if (line ~ /\/\/ timing: /) {
            noted = 1
        }
        timed = line ~ /\.(elapsed|as_millis|as_micros|as_nanos|as_secs|as_secs_f64|as_secs_f32)\(\)( as [a-z0-9]+)?[[:space:]]*[<>]/ ||
            line ~ /[^=<>-][<>]=?[[:space:]]*[A-Za-z_.]*\.elapsed\(\)/ ||
            line ~ /[^=<>-][<>]=?[[:space:]]*([A-Za-z_]+::)*Duration::from_/ ||
            line ~ /Duration::from_[a-z0-9_]+\([^)]*\)[[:space:]]*[<>]/ ||
            line ~ /\.mul_f(32|64)\(/
        waits = line ~ /[<>]=?[[:space:]]*([A-Za-z_]+::)*(PATIENCE|WAIT|deadline)([^A-Za-z_]|$)/ ||
            line ~ /<=?[[:space:]]*([A-Za-z_]+::)*Duration::from_secs\(([2-9][0-9]|[1-9][0-9][0-9]+)\)/
        if (in_test && !comment && timed && !waits && !noted) {
            printf "%s:%d: %s\n", FILENAME, FNR, line
            found = 1
        }
        # A note covers the statement it stands above, to the line that ends it.
        if (!comment && line ~ /(;|\{|\})[[:space:]]*$/) {
            noted = 0
        }
    }
    END { exit found }
' || {
    echo "check-test-timing: a test compares a measured time with a bound (listed above)." >&2
    echo "check-test-timing: assert what you can hold or count instead: Faults::hold, fuzzing::Hold, an event, a Stats count, a journal record, a manual clock (AGENTS.md, Tests)." >&2
    echo "check-test-timing: if a slow machine cannot fail the bound, say why in a '// timing: ...' comment above its statement." >&2
    exit 1
}
