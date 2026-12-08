//! The modes of the SABnzbd API that act on the process itself and the machine it runs on: its
//! stop, its log and the folders it can see. A restart is the same stop with the exit code that
//! asks a supervisor to start the process again.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use super::api::Call;
use super::sab::browse::Browse;
use super::sab::showlog::{self, Parts};
use super::sab::{SabAnswer, Stop, act};
use crate::app::AppState;

/// `shutdown`, `restart` and `restart_repair`: asks for the stop and answers. The stop begins
/// with the loop that accepts connections, which lets this request's answer finish on the wire
/// before it closes the connection, so the client reads `{"status":true}` to its end.
///
/// One stop is made whoever asks, and the first ask decides how it ends. A request that comes
/// while the stop is under way is answered the same, and changes nothing.
pub(super) fn stop(call: &Call<'_>, stop: Stop) -> SabAnswer {
    if call.app.startup().stop.ask(stop.stopped()) {
        tracing::info!("{}", stop.said());
    } else {
        tracing::info!("{}, and a stop is under way already", stop.said());
    }
    stop.answer()
}

/// `showlog`: the end of the log file and the settings file, as text with the secrets out of it
/// (`sab::showlog`). The reads and the passes over the text are bounded, 4 MiB of the log and
/// 1 MiB of the settings, and run off the runtime's threads. `secrets.toml` is never read.
pub(super) async fn show_log(call: &Call<'_>) -> SabAnswer {
    match showlog_text(call.app).await {
        Ok(text) => showlog::answer(text),
        Err(error) => {
            tracing::warn!(%error, "showlog did not finish");
            SabAnswer::internal_error()
        }
    }
}

/// The text of `showlog`, which the System page's **Download log** sends too.
pub(super) async fn showlog_text(app: &AppState) -> Result<String, tokio::task::JoinError> {
    let startup = app.startup();
    let logs = startup.logs.clone();
    let config = startup.config_path.clone();
    let redactor = app.live().redactor().clone();
    tokio::task::spawn_blocking(move || {
        let log = logs.tail(showlog::LOG_TAIL).unwrap_or_else(|error| {
            tracing::warn!(%error, "the log could not be read for showlog");
            None
        });
        let settings = read_at_most(&config, showlog::SETTINGS_MAX).unwrap_or_else(|error| {
            tracing::warn!(%error, "the settings file could not be read for showlog");
            None
        });
        showlog::compose(
            &Parts {
                log: log.as_deref(),
                settings: settings.as_deref(),
                user: user_name().as_deref(),
            },
            &redactor,
        )
    })
    .await
}

/// `config` `purge_log_files`: every `fusenet.log.<n>` is removed and the log is emptied.
pub(super) async fn purge_logs(call: &Call<'_>) -> SabAnswer {
    let logs = call.app.startup().logs.clone();
    match tokio::task::spawn_blocking(move || logs.purge()).await {
        Ok(Ok(())) => {
            tracing::info!("the log files were purged by the SABnzbd API");
            act::done()
        }
        Ok(Err(error)) => {
            tracing::warn!(%error, "the log files could not be purged");
            SabAnswer::internal_error()
        }
        Err(error) => {
            tracing::warn!(%error, "the purge of the log files did not finish");
            SabAnswer::internal_error()
        }
    }
}

/// `browse`: the names in a folder of the machine, any folder, and nothing else of what is there.
/// Only the full key reaches it, which already reads every key and password of the settings
/// through `get_config`, and what it learns here is names and whether each is a folder. The
/// folder picker that 4.5.4's interface is would be no use if it stopped at the folders the server
/// uses, since the folder a person picks is one it does not use yet. `local_roots` governs the
/// files `addlocalfile` may read, and `browse` reads none. The listing runs off the runtime's
/// threads, and what it holds is the 5,000 entries of the answer, however many are in the folder.
pub(super) async fn browse(request: &Browse) -> SabAnswer {
    let name = request.listed().to_owned();
    let options = request.options;
    let home = std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(std::path::PathBuf::from);
    let listed =
        tokio::task::spawn_blocking(move || crate::browse::list(home.as_deref(), &name, options))
            .await;
    match listed {
        Ok(listing) => request.answer(&listing),
        Err(error) => {
            tracing::warn!(%error, "browse did not finish");
            SabAnswer::internal_error()
        }
    }
}

/// The file as text, or none when it is longer than `max`: it is never read past `max` + 1.
fn read_at_most(path: &Path, max: usize) -> io::Result<Option<String>> {
    let mut bytes = Vec::new();
    let limit = u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1);
    File::open(path)?.take(limit).read_to_end(&mut bytes)?;
    Ok((bytes.len() <= max).then(|| String::from_utf8_lossy(&bytes).into_owned()))
}

/// The name of the user the process runs as, as Python's `getpass.getuser` finds it first:
/// the environment says.
fn user_name() -> Option<String> {
    ["LOGNAME", "USER", "LNAME", "USERNAME"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
}
