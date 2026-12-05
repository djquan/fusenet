use super::Timestamp;

/// Why the whole queue is paused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PauseReason {
    /// The user paused it, for good or until a time.
    User,
    /// The disk watchdog paused downloading because free space ran low.
    Disk,
}

impl PauseReason {
    /// The text the `pause_reasons` list holds.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Disk => "disk",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "user" => Some(Self::User),
            "disk" => Some(Self::Disk),
            _ => None,
        }
    }
}

/// The global pause: the set of reasons the queue is paused for, and when a timed user pause
/// ends. A user pause with an end time is SABnzbd's `pause_int`.
///
/// The two `meta` keys it lives in are written together, and a time exists only with a user
/// pause, so the state cannot say "paused until 5 pm" with nobody having paused.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PauseState {
    user: Option<UserPause>,
    disk: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UserPause {
    until: Option<Timestamp>,
}

/// Why the `meta` values of the pause are not a pause state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the stored pause is not valid: {0}")]
pub struct PauseError(pub &'static str);

impl PauseState {
    /// Not paused for any reason.
    pub const fn running() -> Self {
        Self {
            user: None,
            disk: false,
        }
    }

    /// Whether the queue is paused for any reason.
    pub const fn is_paused(&self) -> bool {
        self.user.is_some() || self.disk
    }

    /// Whether `reason` is among the reasons.
    pub const fn has(&self, reason: PauseReason) -> bool {
        match reason {
            PauseReason::User => self.user.is_some(),
            PauseReason::Disk => self.disk,
        }
    }

    /// When a timed user pause ends. `None` for no user pause, and for one with no end.
    pub fn until(&self) -> Option<Timestamp> {
        self.user.and_then(|pause| pause.until)
    }

    /// The user pauses, for good (`None`) or until `until`. A pause already on is replaced.
    pub fn pause_user(&mut self, until: Option<Timestamp>) {
        self.user = Some(UserPause { until });
    }

    /// The user resumes, which ends any end time with the pause.
    pub fn resume_user(&mut self) {
        self.user = None;
    }

    /// The disk watchdog pauses downloading, or lifts its pause.
    pub fn set_disk(&mut self, on: bool) {
        self.disk = on;
    }

    /// The state the stored values hold. A missing `pause_reasons` is not paused, and a time with
    /// no user pause is refused.
    pub fn from_meta(reasons: Option<&[u8]>, until: Option<&[u8]>) -> Result<Self, PauseError> {
        let mut state = Self::running();
        let mut user = false;
        if let Some(reasons) = reasons {
            let names: Vec<String> = serde_json::from_slice(reasons)
                .map_err(|_| PauseError("the reasons are not a list of text"))?;
            for name in names {
                match PauseReason::parse(&name) {
                    Some(PauseReason::User) => user = true,
                    Some(PauseReason::Disk) => state.disk = true,
                    None => return Err(PauseError("a reason nobody writes")),
                }
            }
        }
        let until = until
            .map(|text| {
                std::str::from_utf8(text)
                    .ok()
                    .and_then(|text| text.parse::<i64>().ok())
                    .map(Timestamp::from_secs)
                    .ok_or(PauseError("the end time is not a number"))
            })
            .transpose()?;
        match (user, until) {
            (true, until) => state.user = Some(UserPause { until }),
            (false, None) => {}
            (false, Some(_)) => return Err(PauseError("an end time with no user pause")),
        }
        Ok(state)
    }

    /// The `pause_reasons` value: a JSON list, the user's reason first.
    pub fn reasons_json(&self) -> String {
        let mut names = Vec::new();
        if self.user.is_some() {
            names.push(PauseReason::User.as_str());
        }
        if self.disk {
            names.push(PauseReason::Disk.as_str());
        }
        format!(
            "[{}]",
            names
                .iter()
                .map(|name| format!("\"{name}\""))
                .collect::<Vec<_>>()
                .join(",")
        )
    }

    /// The `pause_until` value, if there is an end time: decimal epoch seconds.
    pub fn until_text(&self) -> Option<String> {
        self.until().map(|until| until.secs().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(reasons: &str, until: Option<&str>) -> Result<PauseState, PauseError> {
        PauseState::from_meta(Some(reasons.as_bytes()), until.map(str::as_bytes))
    }

    #[test]
    fn nothing_stored_is_not_paused() {
        let state = PauseState::from_meta(None, None).unwrap();
        assert_eq!(state, PauseState::running());
        assert!(!state.is_paused());
        assert_eq!(from("[]", None).unwrap(), PauseState::running());
    }

    #[test]
    fn the_reasons_and_the_end_time_read_back_as_they_were_written() {
        let mut state = PauseState::running();
        state.pause_user(Some(Timestamp::from_secs(1_800_000_600)));
        state.set_disk(true);
        let back = PauseState::from_meta(
            Some(state.reasons_json().as_bytes()),
            state.until_text().as_deref().map(str::as_bytes),
        )
        .unwrap();
        assert_eq!(back, state);
        assert_eq!(state.reasons_json(), "[\"user\",\"disk\"]");
        assert_eq!(state.until_text().as_deref(), Some("1800000600"));
        assert!(back.has(PauseReason::User) && back.has(PauseReason::Disk));
    }

    #[test]
    fn a_pause_for_good_has_no_end_time() {
        let mut state = PauseState::running();
        state.pause_user(None);
        assert!(state.is_paused());
        assert_eq!(state.until(), None);
        assert_eq!(state.until_text(), None);
        assert_eq!(state.reasons_json(), "[\"user\"]");
    }

    #[test]
    fn resuming_ends_the_time_with_the_pause_and_leaves_the_disk_pause() {
        let mut state = PauseState::running();
        state.pause_user(Some(Timestamp::from_secs(5)));
        state.set_disk(true);
        state.resume_user();
        assert!(!state.has(PauseReason::User) && state.has(PauseReason::Disk));
        assert_eq!(state.until(), None);
        state.set_disk(false);
        assert_eq!(state, PauseState::running());
    }

    #[test]
    fn a_new_user_pause_replaces_the_old_ones_end_time() {
        let mut state = PauseState::running();
        state.pause_user(Some(Timestamp::from_secs(5)));
        state.pause_user(None);
        assert_eq!(state.until(), None);
        assert!(state.has(PauseReason::User));
    }

    #[test]
    fn values_nobody_writes_are_refused() {
        assert!(from("[\"sleepy\"]", None).is_err());
        assert!(from("{\"user\":true}", None).is_err());
        assert!(from("not json", None).is_err());
        assert!(from("[\"user\"]", Some("soon")).is_err());
        assert!(from("[\"user\"]", Some("")).is_err());
        assert!(
            from("[\"disk\"]", Some("5")).is_err(),
            "a time with no user pause"
        );
        assert!(
            PauseState::from_meta(None, Some(b"5")).is_err(),
            "a time and no reasons"
        );
        assert!(PauseState::from_meta(Some(&[0xff, 0xfe]), None).is_err());
        assert!(PauseState::from_meta(Some(b"[\"user\"]"), Some(&[0xff])).is_err());
    }

    #[test]
    fn a_reason_listed_twice_is_one_reason() {
        let state = from("[\"user\",\"user\",\"disk\"]", None).unwrap();
        assert!(state.has(PauseReason::User) && state.has(PauseReason::Disk));
    }
}
