//! `shutdown`, `restart` and `restart_repair`: what 4.5.4 does (`api.py`, `_api_shutdown`,
//! `_api_restart`, `_api_restart_repair`) is answer `report()` and then end the process, a restart
//! by starting it again. Here the answer is the same bare status, and the stop is the one a
//! signal asks for, which the caller makes after the answer is built. Starting again is a
//! supervisor's: the server leaves with the exit code that asks for it and never starts itself.

use super::act;
use super::reply::SabAnswer;
use crate::stop::Stopped;

/// A request to end the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// `shutdown`.
    Shutdown,
    /// `restart`.
    Restart,
    /// `restart_repair`: 4.5.4 rebuilds its queue from the folders at the next start. A start
    /// here always reconciles the store with the work folders, so this is a restart that says why.
    RestartRepair,
}

impl Stop {
    /// The request a mode is, matched exactly.
    pub(super) fn of(mode: &str) -> Option<Self> {
        match mode {
            "shutdown" => Some(Self::Shutdown),
            "restart" => Some(Self::Restart),
            "restart_repair" => Some(Self::RestartRepair),
            _ => None,
        }
    }

    /// How the server ends for this request.
    pub fn stopped(self) -> Stopped {
        match self {
            Self::Shutdown => Stopped::Shutdown,
            Self::Restart | Self::RestartRepair => Stopped::Restart,
        }
    }

    /// What the log says of the request.
    pub fn said(self) -> &'static str {
        match self {
            Self::Shutdown => "the SABnzbd API asked for a shutdown",
            Self::Restart => "the SABnzbd API asked for a restart",
            Self::RestartRepair => {
                "the SABnzbd API asked for a restart with a repair of the queue, which every start does"
            }
        }
    }

    /// `{"status":true}`, as `report()` with no data writes it.
    pub fn answer(self) -> SabAnswer {
        act::done()
    }
}
