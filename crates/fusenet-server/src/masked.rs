//! What a form's mask stands for. A page or an answer shows a stored password or key as
//! [`fusenet_config::MASK`], and a form that sends the mask back means "the one you have". It means
//! that only at the address the secret was stored for: a form that names another address would
//! otherwise send the stored secret to a host of the poster's choosing, who reads it off the wire.
//! So the stored secret of a form is only ever read here, with the address the form names.

use fusenet_config::{HttpUrl, Secret, SecretSource};

use crate::settings::Snapshot;

/// Where a secret is sent: a news server's host, port and TLS, or the scheme, host and port of an
/// indexer's or an app's URL. Hosts are compared without case and without a final dot or brackets.
#[derive(Debug, Clone)]
pub struct Address {
    tls: bool,
    host: String,
    port: u16,
}

impl Address {
    pub fn new(tls: bool, host: &str, port: u16) -> Self {
        let host = host
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .unwrap_or(host)
            .trim_end_matches('.')
            .to_ascii_lowercase();
        Self { tls, host, port }
    }

    pub fn of_url(url: &HttpUrl) -> Self {
        let https = url.is_https();
        let port = url.port().unwrap_or(if https { 443 } else { 80 });
        Self::new(https, url.host(), port)
    }
}

impl PartialEq for Address {
    fn eq(&self, other: &Self) -> bool {
        (self.tls, &self.host, self.port) == (other.tls, &other.host, other.port)
    }
}

/// The stored secret a form's mask is read against.
#[derive(Debug, Clone, Copy)]
pub enum Stored<'a> {
    /// The password of the `[[server]]` at this position.
    Server(usize),
    /// The key of the indexer with this id.
    Indexer(u16),
    /// The key of the `[[app]]` with this name.
    App(&'a str),
}

/// What a form's mask stands for.
#[derive(Debug, Clone, Copy)]
pub enum Kept<'s> {
    /// The form names the address the secret was stored for, or nothing is stored: the mask is
    /// the stored secret, if there is one.
    Here(Option<&'s Secret>),
    /// A secret is stored for another address, from this source: the mask is no secret.
    Elsewhere(&'s SecretSource),
}

impl<'s> Kept<'s> {
    /// What a test or a check sends: the stored secret, or none at another address.
    pub fn secret(self) -> Option<&'s Secret> {
        match self {
            Self::Here(secret) => secret,
            Self::Elsewhere(_) => None,
        }
    }

    /// Whether a save that keeps the mask may: at another address it is refused with the sentence
    /// that asks for `what` (`password`, `API key`) again, or, for one the form cannot take, says
    /// where it comes from.
    pub fn saved(self, what: &str) -> Result<(), String> {
        let from = match self {
            Self::Here(_) => return Ok(()),
            Self::Elsewhere(SecretSource::Inline(_)) => {
                return Err(format!("Type the {what} again for the new address."));
            }
            Self::Elsewhere(SecretSource::Env(name)) => format!("the environment variable {name}"),
            Self::Elsewhere(SecretSource::File(path)) => format!("the file {}", path.display()),
        };
        Err(format!(
            "This {what} comes from {from}, so the address is changed in the config file."
        ))
    }
}

impl Snapshot {
    /// What the mask in a form for `stored` stands for, when the form names `at`.
    pub fn kept(&self, stored: Stored<'_>, at: &Address) -> Kept<'_> {
        let found = match stored {
            Stored::Server(index) => self.settings.servers.get(index).map(|server| {
                (
                    Address::new(server.tls, &server.host, server.port),
                    server.password.as_ref(),
                    self.server_passwords.get(index).and_then(Option::as_ref),
                )
            }),
            Stored::Indexer(id) => self
                .settings
                .indexers
                .iter()
                .find(|indexer| indexer.id.get() == id)
                .map(|indexer| {
                    (
                        Address::of_url(&indexer.url),
                        indexer.api_key.as_ref(),
                        self.indexer_keys.get(&id),
                    )
                }),
            Stored::App(name) => {
                self.settings
                    .apps
                    .iter()
                    .find(|app| app.name == name)
                    .map(|app| {
                        (
                            Address::of_url(&app.url),
                            app.api_key.as_ref(),
                            self.app_keys.get(name),
                        )
                    })
            }
        };
        match found {
            Some((stored_at, Some(source), _)) if stored_at != *at => Kept::Elsewhere(source),
            Some((_, _, secret)) => Kept::Here(secret),
            None => Kept::Here(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_its_tls_host_and_port_with_the_host_written_any_way() {
        let news = Address::new(true, "News.Example.com.", 563);
        assert_eq!(news, Address::new(true, "news.example.com", 563));
        assert_ne!(news, Address::new(false, "news.example.com", 563));
        assert_ne!(news, Address::new(true, "news.example.com", 564));
        assert_ne!(news, Address::new(true, "news.example.net", 563));
        assert_eq!(
            Address::new(false, "[::1]", 119),
            Address::new(false, "::1", 119)
        );

        let url = |text: &str| Address::of_url(&text.parse::<HttpUrl>().unwrap());
        assert_eq!(
            url("https://indexer.example/api"),
            url("https://INDEXER.example:443")
        );
        assert_eq!(url("http://sonarr:8989"), url("http://sonarr:8989/base"));
        assert_ne!(
            url("http://indexer.example"),
            url("https://indexer.example")
        );
        assert_ne!(url("http://sonarr:8989"), url("http://sonarr:8990"));
    }
}
