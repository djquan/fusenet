//! What `serve_config_edit.rs` and `serve_config_misc.rs` share: a settings file with comments of
//! every kind, a server started on it, and the calls and reads that show what `set_config` and
//! `del_config` did to it.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;

use super::sab::{added, api, nzb, slot, upload};
use super::serve::{Opts, Req, Resp, Serve, send};

/// The 32 edits need every slot for an address. The startup ping from
/// 127.0.0.1 may still hold its slot after the client has seen EOF.
pub async fn concurrent_edit(addr: SocketAddr, path: String) -> Resp {
    send(addr, Some([127, 0, 0, 2].into()), &Req::get(&path)).await
}

pub const HEADER: &str = "# my notes, kept\n";

/// A file with comments of every kind: above the file, above a table, above a key, and after a
/// value. `tv` has every key a category can have; `docs` has two.
pub const CONFIG: &str = "\
# my notes, kept
work_dir = \"~/incomplete\"

[web]
listen = \"{listen}\"

# where finished jobs go
[downloads]
complete_dir = \"~/complete\"   # on the big disk
addurl_allowed_hosts = [\"127.0.0.1\"]

# the category the arrs use
[[category]]
name = \"tv\"        # sonarr's
dir = \"tv\"
# unpack and repair
pp = 2               # keep this note
priority = \"high\"
newznab = [5000]

[[category]]
name = \"docs\"
dir = \"docs\"
";

/// A file whose `[downloads]` has every setting that `set_config` may write, with a comment
/// above one and after two.
pub const DOWNLOADS_CONFIG: &str = "\
# my notes, kept
work_dir = \"~/incomplete\"

[web]
listen = \"{listen}\"

# where finished jobs go
[downloads]
complete_dir = \"~/complete\"   # on the big disk
addurl_allowed_hosts = [\"127.0.0.1\"]
# how long history stays
history_retention = \"days:30\"   # a month
no_dupes = \"pause\"              # the arrs retry
";

pub async fn start(name: &str, verbose: u8) -> Serve {
    start_with(name, CONFIG, verbose).await
}

pub async fn start_with(name: &str, config: &str, verbose: u8) -> Serve {
    Serve::start(
        name,
        Opts {
            config: Some(config.to_owned()),
            verbose,
            ..Opts::default()
        },
    )
    .await
}

/// A call of the SABnzbd API with the full key.
pub async fn call(serve: &Serve, query: &str) -> Resp {
    call_with(serve, query, &serve.key("api_key")).await
}

pub async fn call_with(serve: &Serve, query: &str, key: &str) -> Resp {
    serve
        .get(&format!("/api?{query}&apikey={key}&output=json"))
        .await
}

/// The answer to a call, which must be a 200.
pub async fn answer(serve: &Serve, query: &str) -> String {
    let response = call(serve, query).await;
    assert_eq!(response.status, 200, "{query}: {}", response.text());
    response.text()
}

pub fn file(serve: &Serve) -> String {
    std::fs::read_to_string(&serve.config).unwrap()
}

/// The category names `get_cats` lists, the default first.
pub async fn cats(serve: &Serve) -> Vec<String> {
    let answer = api(serve, "mode=get_cats", &serve.key("api_key")).await;
    answer
        .get("categories")
        .arr()
        .iter()
        .map(|name| name.str().to_owned())
        .collect()
}

/// What `get_config` says of one category.
pub async fn category(serve: &Serve, name: &str) -> serde_json::Value {
    let text = answer(
        serve,
        &format!("mode=get_config&section=categories&keyword={name}"),
    )
    .await;
    let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
    value["config"]["categories"][0].take()
}

/// The lines each side has that the other has not, once the lines the two files share at the
/// start and at the end are set aside, and blank lines are ignored. An edit in place is a line in
/// each; an added table is lines in `added` only.
pub fn changed(before: &str, after: &str) -> (Vec<String>, Vec<String>) {
    let before: Vec<&str> = before.lines().collect();
    let after: Vec<&str> = after.lines().collect();
    let head = before
        .iter()
        .zip(&after)
        .take_while(|(a, b)| a == b)
        .count();
    let tail = before[head..]
        .iter()
        .rev()
        .zip(after[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let middle = |lines: &[&str]| -> Vec<String> {
        lines[head..lines.len() - tail]
            .iter()
            .filter(|line| !line.trim().is_empty())
            .map(|line| (*line).to_owned())
            .collect()
    };
    (middle(&before), middle(&after))
}

/// Adds an NZB with `query`, and says the slot it got as `(category, pp, priority)`.
pub async fn added_with(serve: &Serve, tag: &str, query: &str) -> (String, String, String) {
    let id = added(
        &upload(
            serve,
            &format!("mode=addfile&{query}"),
            &serve.key("nzb_key"),
            &[("name", &format!("{tag}.nzb"), &nzb(tag, None))],
        )
        .await,
    );
    let queue = api(serve, "mode=queue", &serve.key("api_key")).await;
    let slot = slot(&queue, &id);
    (
        slot.get("cat").str().to_owned(),
        slot.get("unpackopts").str().to_owned(),
        slot.get("priority").str().to_owned(),
    )
}

pub fn is(found: &(String, String, String), want: [&str; 3]) {
    assert_eq!(
        [&found.0, &found.1, &found.2].map(String::as_str),
        want,
        "category, pp, priority"
    );
}
