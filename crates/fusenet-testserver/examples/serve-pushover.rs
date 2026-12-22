//! Runs a [`PushoverServer`] on its own so a person, an agent or a journey can point
//! `[pushover] url` of `fusenet serve` at it and read what a phone would have been told. It prints
//! `listening <addr>` on stdout and serves until it is killed.
//!
//! ```text
//! cargo run -p fusenet-testserver --example serve-pushover -- --app-token T --user-key U --messages-file F
//! ```

use std::convert::Infallible;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use fusenet_testserver::{PushedMessage, PushoverConfig, PushoverServer};
use serde_json::{Map, Value};

const USAGE: &str = "\
usage: serve-pushover --app-token TOKEN --user-key KEY [--messages-file FILE]

  --app-token TOKEN      the token of the application it knows
  --user-key KEY         the key of the user it knows
  --messages-file FILE   write one line of JSON for each message it takes, as it takes it: an
                         object of title, message, url, url_title, device, sound and timestamp";

const FIELDS: [&str; 7] = [
    "title",
    "message",
    "url",
    "url_title",
    "device",
    "sound",
    "timestamp",
];

struct Options {
    app_token: String,
    user_key: String,
    messages_file: Option<PathBuf>,
}

fn parse(mut raw: impl Iterator<Item = String>) -> Result<Options, String> {
    let (mut app_token, mut user_key, mut messages_file) = (None, None, None);
    while let Some(flag) = raw.next() {
        let mut value = || raw.next().ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--app-token" => app_token = Some(value()?),
            "--user-key" => user_key = Some(value()?),
            "--messages-file" => messages_file = Some(value()?.into()),
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok(Options {
        app_token: app_token.ok_or("--app-token is missing")?,
        user_key: user_key.ok_or("--user-key is missing")?,
        messages_file,
    })
}

/// The message as a line of JSON, without who sent it and to whom.
fn line(message: &PushedMessage) -> String {
    let fields: Map<String, Value> = FIELDS
        .into_iter()
        .filter_map(|name| Some((name.to_owned(), message.field(name)?.into())))
        .collect();
    format!("{}\n", Value::Object(fields))
}

/// Appends a line for each message to `path`, and says how many it wrote.
fn append(path: &Path, messages: &[PushedMessage]) -> usize {
    if messages.is_empty() {
        return 0;
    }
    let text: String = messages.iter().map(line).collect();
    let wrote = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(text.as_bytes()));
    match wrote {
        Ok(()) => messages.len(),
        Err(error) => {
            eprintln!("serve-pushover: {}: {error}", path.display());
            0
        }
    }
}

fn run() -> Result<Infallible, String> {
    let options = parse(std::env::args().skip(1))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let config = PushoverConfig::new(options.app_token, options.user_key);
        let server = PushoverServer::start(config)
            .await
            .map_err(|e| format!("cannot start the server: {e}"))?;
        println!("listening {}", server.addr());
        std::io::stdout().flush().map_err(|e| e.to_string())?;
        let mut written = 0;
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        loop {
            tick.tick().await;
            if let Some(path) = &options.messages_file {
                written += append(path, &server.messages()[written..]);
            }
        }
    })
}

fn main() -> ExitCode {
    let Err(message) = run();
    eprintln!("serve-pushover: {message}\n\n{USAGE}");
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn the_token_and_the_key_are_needed() {
        let parsed = |args: &[&str]| parse(args.iter().map(|arg| (*arg).to_owned()));
        let options = parsed(&["--app-token", "t", "--user-key", "u"]).unwrap();
        assert_eq!(
            (options.app_token.as_str(), options.messages_file),
            ("t", None)
        );
        for args in [&["--app-token", "t"][..], &["--user-key", "u"], &["--nope"]] {
            assert!(parsed(args).is_err(), "{args:?}");
        }
    }
}
