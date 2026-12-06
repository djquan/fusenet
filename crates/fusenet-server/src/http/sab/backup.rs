//! `config&name=create_backup`: 4.5.4 zips its settings and answers
//! `{"value":{"result":<bool>,"message":<path>}}`, with `false` for the message when it failed
//! (`_api_config_create_backup`). Here a backup is a directory (`crate::backup`) and the message is
//! its path.

use std::path::Path;

use serde::Serialize;

use super::reply::SabAnswer;

#[derive(Serialize)]
#[serde(untagged)]
enum Message<'a> {
    Path(&'a str),
    Failed(bool),
}

#[derive(Serialize)]
struct Made<'a> {
    result: bool,
    message: Message<'a>,
}

/// The directory a backup was made in, or `None` for a backup that could not be made.
pub fn answer(made: Option<&Path>) -> SabAnswer {
    let path = made.map(Path::to_string_lossy);
    SabAnswer::value(&Made {
        result: path.is_some(),
        message: path
            .as_deref()
            .map_or(Message::Failed(false), Message::Path),
    })
}
