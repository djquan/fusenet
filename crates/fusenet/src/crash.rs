//! Where a test may kill the process, and how patient it may make the engine.
//!
//! Both are compiled out without the `crash-points` feature: [`crash_point!`] expands to nothing
//! and [`tuned`] returns what it is given. The windows a point names last microseconds, which a
//! kill from outside cannot hit.

use crate::tuning::Tuning;

/// Aborts the process when `FUSENET_CRASH_AT` names this point. Place it where a crash leaves
/// a state worth testing a restart from.
#[cfg(feature = "crash-points")]
macro_rules! crash_point {
    ($name:literal) => {
        $crate::crash::at($name)
    };
}

#[cfg(not(feature = "crash-points"))]
macro_rules! crash_point {
    ($name:literal) => {};
}

/// Aborts the process if the environment names `point`.
#[cfg(feature = "crash-points")]
pub(crate) fn at(point: &str) {
    if std::env::var_os("FUSENET_CRASH_AT").is_some_and(|named| named == point) {
        std::process::abort();
    }
}

/// The tuning the engine runs with: `given`, or [`Tuning::quick`] when `FUSENET_TEST_TUNING` is
/// `quick`.
#[cfg(feature = "crash-points")]
pub(crate) fn tuned(given: Tuning) -> Tuning {
    tuned_by(std::env::var("FUSENET_TEST_TUNING").ok().as_deref(), given)
}

#[cfg(feature = "crash-points")]
fn tuned_by(setting: Option<&str>, given: Tuning) -> Tuning {
    match setting {
        Some("quick") => Tuning::quick(),
        _ => given,
    }
}

#[cfg(not(feature = "crash-points"))]
pub(crate) fn tuned(given: Tuning) -> Tuning {
    given
}

#[cfg(all(test, feature = "crash-points"))]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn only_the_quick_setting_replaces_the_tuning() {
        let given = Tuning {
            penalty: Duration::from_secs(7),
            ..Tuning::default()
        };
        assert_eq!(tuned_by(Some("quick"), given.clone()), Tuning::quick());
        for setting in [None, Some(""), Some("Quick"), Some("quick "), Some("slow")] {
            assert_eq!(tuned_by(setting, given.clone()), given, "{setting:?}");
        }
    }

    #[test]
    fn a_point_the_environment_does_not_name_returns() {
        at("no_such_point_is_named_by_the_test_environment");
    }
}
