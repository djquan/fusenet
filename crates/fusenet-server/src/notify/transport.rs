//! How a destination is reached. A service is a file beside this one and a variant of
//! [`Transport`], made by [`Transport::of`] of its variant in the settings
//! (`fusenet_config::Transport`).

use fusenet_config::Destination;

use crate::domain::Timestamp;
use crate::settings::Snapshot;

/// A message as every service is given it. Cutting it to what a service takes is the service's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    /// Its first line.
    pub title: String,
    /// What follows.
    pub body: String,
    /// The page of it, as a phone opens it.
    pub link: Option<String>,
    /// When what it tells of happened.
    pub at: Timestamp,
}

/// Why a message was not sent, in a sentence for Needs attention that holds no key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    /// The service refuses it, and would refuse it again.
    Refused(String),
    /// The service did not answer, or says to try later.
    Later(String),
}

/// A service a message can be sent through.
#[derive(Debug, Clone)]
pub enum Transport {}

impl Transport {
    /// The service of `destination`, if this version has it.
    pub fn of(destination: &Destination) -> Option<Self> {
        match destination.transport {
            fusenet_config::Transport::Pushover(_) => None,
        }
    }

    /// Sends the message, with the keys the settings hold.
    pub async fn send(&self, _snap: &Snapshot, _message: &Outgoing) -> Result<(), SendError> {
        match *self {}
    }
}
