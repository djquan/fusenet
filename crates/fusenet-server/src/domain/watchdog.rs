//! The disk watchdog's rule (HP17): what it does with the pause, given how much room the disks
//! have and what `download_free` asks for.

/// What the watchdog does about the disk pause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    /// Pause downloading for the disk.
    Pause,
    /// Lift the disk's pause.
    Resume,
    /// Leave things as they are.
    Keep,
}

/// What to do about the disk pause when the watched disks have `free` bytes (one number for
/// each), `download_free` is the setting, and the queue is `paused` for the disk or not.
///
/// A disk with less than `download_free` pauses downloading. The pause is lifted only when every
/// disk has more than `download_free` and a tenth over, so a disk at the threshold does not make
/// the queue flap with every file written. No setting, or 0, is no watchdog: it lifts a pause
/// that the setting once made.
pub fn judge(free: &[u64], download_free: Option<u64>, paused: bool) -> Move {
    let Some(limit) = download_free.filter(|limit| *limit > 0) else {
        return if paused { Move::Resume } else { Move::Keep };
    };
    let Some(least) = free.iter().min().copied() else {
        return Move::Keep;
    };
    match (paused, least) {
        (false, least) if least < limit => Move::Pause,
        (true, least) if least > limit.saturating_add(limit / 10) => Move::Resume,
        _ => Move::Keep,
    }
}

/// Whether a disk with `free` bytes has the room for a disk-held job that needs `needed`: the
/// job's own need beside what the engine's running jobs are `promised` on that disk, which is
/// the engine's own rule at submit, and `download_free` on top, so that the job is not released
/// into a pause.
pub fn room(free: u64, needed: u64, promised: u64, download_free: Option<u64>) -> bool {
    free >= needed
        .saturating_add(promised)
        .saturating_add(download_free.unwrap_or(0))
}

/// Whether a disk of `total` bytes has no room for a job that needs `needed` however much is freed, with
/// what `download_free` keeps free as [`room`] counts it. No wait helps such a job.
pub fn never_fits(total: u64, needed: u64, download_free: Option<u64>) -> bool {
    !room(total, needed, 0, download_free)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;

    #[test]
    fn a_disk_below_the_setting_pauses_downloading_and_one_at_it_does_not() {
        assert_eq!(judge(&[9 * GB], Some(10 * GB), false), Move::Pause);
        assert_eq!(judge(&[10 * GB - 1], Some(10 * GB), false), Move::Pause);
        assert_eq!(judge(&[10 * GB], Some(10 * GB), false), Move::Keep);
        assert_eq!(judge(&[50 * GB], Some(10 * GB), false), Move::Keep);
    }

    #[test]
    fn the_least_room_of_any_disk_decides() {
        assert_eq!(judge(&[50 * GB, 9 * GB], Some(10 * GB), false), Move::Pause);
        assert_eq!(judge(&[9 * GB, 50 * GB], Some(10 * GB), false), Move::Pause);
        assert_eq!(judge(&[50 * GB, 60 * GB], Some(10 * GB), false), Move::Keep);
    }

    #[test]
    fn the_pause_is_lifted_only_above_the_setting_plus_a_tenth_on_every_disk() {
        let paused = |free: &[u64]| judge(free, Some(10 * GB), true);
        assert_eq!(paused(&[9 * GB]), Move::Keep);
        assert_eq!(paused(&[10 * GB]), Move::Keep);
        assert_eq!(paused(&[10 * GB + 1]), Move::Keep);
        assert_eq!(
            paused(&[11 * GB]),
            Move::Keep,
            "exactly a tenth over is not over"
        );
        assert_eq!(paused(&[11 * GB + 1]), Move::Resume);
        assert_eq!(paused(&[50 * GB, 11 * GB]), Move::Keep);
        assert_eq!(paused(&[50 * GB, 11 * GB + 1]), Move::Resume);
    }

    #[test]
    fn no_setting_and_zero_are_no_watchdog_and_lift_a_pause_the_setting_made() {
        for setting in [None, Some(0)] {
            assert_eq!(judge(&[0], setting, false), Move::Keep);
            assert_eq!(judge(&[0], setting, true), Move::Resume);
        }
    }

    #[test]
    fn disks_that_cannot_be_read_neither_pause_nor_lift() {
        assert_eq!(judge(&[], Some(10 * GB), false), Move::Keep);
        assert_eq!(judge(&[], Some(10 * GB), true), Move::Keep);
    }

    #[test]
    fn a_setting_near_the_largest_number_does_not_overflow() {
        assert_eq!(judge(&[u64::MAX], Some(u64::MAX), true), Move::Keep);
        assert_eq!(judge(&[1], Some(u64::MAX), false), Move::Pause);
    }

    #[test]
    fn a_held_job_is_released_when_the_disk_has_what_it_needs_and_the_setting_on_top() {
        assert!(room(30 * GB, 10 * GB, 0, None));
        assert!(room(10 * GB, 10 * GB, 0, None));
        assert!(!room(10 * GB - 1, 10 * GB, 0, None));
        assert!(room(30 * GB, 10 * GB, 0, Some(20 * GB)));
        assert!(!room(30 * GB - 1, 10 * GB, 0, Some(20 * GB)));
        assert!(room(30 * GB, 10 * GB, 0, Some(0)));
        assert!(
            !room(u64::MAX - 1, u64::MAX, 0, Some(u64::MAX)),
            "no overflow"
        );
        assert!(room(u64::MAX, u64::MAX, 0, Some(u64::MAX)));
    }

    #[test]
    fn a_held_job_waits_for_what_the_running_jobs_are_promised_beside_its_own_need() {
        assert!(!room(30 * GB, 10 * GB, 25 * GB, None));
        assert!(room(35 * GB, 10 * GB, 25 * GB, None));
        assert!(!room(35 * GB, 10 * GB, 25 * GB, Some(1)));
        assert!(
            room(10 * GB, 10 * GB, 0, None),
            "once the promise is gone the job's own need is all it waits for"
        );
        assert!(!room(u64::MAX - 1, 1, u64::MAX, None), "no overflow");
    }
}
