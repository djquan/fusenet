//! How a destination is reached. A service is a file beside this one and a variant of
//! [`Transport`], made of its variant in the settings (`fusenet_config::Transport`). The README of
//! this crate lists every place a second service touches ("A second service").

use fusenet_config::Destination;

use super::pushover::Pushover;
use crate::domain::Timestamp;
use crate::notify_edit::Service;
use crate::outbound::{BuildError, Outbound, Purpose, Timeouts};
use crate::redact::Redactor;
use crate::settings::Snapshot;

/// A message as every service is given it, with no key in it. Cutting it to what a service takes
/// is the service's.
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

impl SendError {
    /// The sentence.
    pub fn why(&self) -> &str {
        match self {
            Self::Refused(why) | Self::Later(why) => why,
        }
    }
}

/// The HTTP clients every service sends through.
#[derive(Debug, Clone)]
pub struct Clients {
    public: Outbound,
    own: Outbound,
}

impl Clients {
    /// Clients that log through `redactor`.
    pub fn new(redactor: &Redactor) -> Result<Self, BuildError> {
        let client = |allow_private| {
            Outbound::with_timeouts(
                Purpose::Notify { allow_private },
                redactor.clone(),
                Timeouts {
                    connect: super::SEND_TIME,
                    idle: super::SEND_TIME,
                    total: super::SEND_TIME,
                },
            )
        };
        Ok(Self {
            public: client(false)?,
            own: client(true)?,
        })
    }

    /// The client for a service at an address that the settings file gives in place of the
    /// default (`own`), which may be private, or for the service itself, which may not.
    pub(super) fn of(&self, own: bool) -> Outbound {
        let client = if own { &self.own } else { &self.public };
        client.clone()
    }
}

/// A service with the keys to send through it.
#[derive(Debug, Clone)]
pub enum Transport {
    /// Pushover.
    Pushover(Pushover),
}

impl Transport {
    /// The service of `destination`, with the keys the settings hold. Refused when one of them is
    /// not there: an environment variable that is not set.
    pub fn of(
        clients: &Clients,
        snap: &Snapshot,
        destination: &Destination,
    ) -> Result<Self, SendError> {
        let secret = |key| {
            let name = destination.name.clone();
            snap.notify_secrets.get(&(name, key)).cloned()
        };
        match &destination.transport {
            fusenet_config::Transport::Pushover(to) => Pushover::new(
                clients,
                &snap.settings.pushover,
                secret("user_key"),
                secret("app_token"),
                to.device.clone(),
                to.sound.clone(),
            )
            .map(Self::Pushover),
        }
    }

    /// The service as a form describes it, for its Test. A key the form does not give is the one
    /// `saved`, the destination it edits, has.
    pub fn of_form(
        clients: &Clients,
        snap: &Snapshot,
        saved: Option<&Destination>,
        form: &Service,
    ) -> Result<Self, SendError> {
        let secret = |typed: &Option<String>, key| match typed {
            Some(typed) => Some(fusenet_config::Secret::new(typed.as_str())),
            None => {
                let name = saved?.name.clone();
                snap.notify_secrets.get(&(name, key)).cloned()
            }
        };
        let given = |text: &String| (!text.is_empty()).then(|| text.clone());
        match form {
            Service::Pushover {
                user_key,
                app_token,
                device,
                sound,
            } => Pushover::new(
                clients,
                &snap.settings.pushover,
                secret(user_key, "user_key"),
                secret(app_token, "app_token"),
                given(device),
                given(sound),
            )
            .map(Self::Pushover),
        }
    }

    /// Sends the message.
    pub async fn send(&self, message: &Outgoing) -> Result<(), SendError> {
        match self {
            Self::Pushover(to) => to.send(message).await,
        }
    }

    /// Finds what the service would take in silence: a device it does not know.
    pub async fn check(&self) -> Result<(), SendError> {
        match self {
            Self::Pushover(to) => to.check().await,
        }
    }
}
