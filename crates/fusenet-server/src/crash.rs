//! Where a test may kill the process, as in the engine (`crates/fusenet/src/crash.rs`).
//!
//! `crash_point!("name")` aborts the process when `FUSENET_CRASH_AT` is `name`, so a test can
//! stop it in a window of microseconds that a kill from outside cannot hit. Without the
//! `crash-points` feature the macro expands to nothing. The points and the state each leaves
//! are the crash table of HP2 in `docs/web-server/plan.md`.
//!
//! `crash_point!("name", if condition)` aborts only when `condition` holds, for a place that
//! more than one kind of command passes through.

#[cfg(feature = "crash-points")]
macro_rules! crash_point {
    ($name:literal) => {
        $crate::crash::at($name)
    };
    ($name:literal, if $condition:expr) => {
        if $condition {
            $crate::crash::at($name)
        }
    };
}

#[cfg(not(feature = "crash-points"))]
macro_rules! crash_point {
    ($name:literal) => {};
    ($name:literal, if $condition:expr) => {
        let _ = &$condition;
    };
}

/// Aborts the process if the environment names `point`.
#[cfg(feature = "crash-points")]
pub(crate) fn at(point: &str) {
    if std::env::var_os("FUSENET_CRASH_AT").is_some_and(|named| named == point) {
        std::process::abort();
    }
}

#[cfg(all(test, feature = "crash-points"))]
mod tests {
    #[test]
    fn a_point_the_environment_does_not_name_returns() {
        super::at("no_such_point_is_named_by_the_test_environment");
    }
}
