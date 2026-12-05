//! The SABnzbd download client of Sonarr, Radarr and Lidarr, played from their source: the
//! requests it sends, the types it decodes the answers into, the checks of its client test, how
//! it turns the queue and the history into download items, and how it removes one. The sources
//! are those named in `docs/web-server/reviews/compat.md` (finding M1 and "What I checked and
//! found sound") and `docs/web-server/research/sabnzbd-api.md` section 2.2:
//! `Download/Clients/Sabnzbd/{Sabnzbd.cs, SabnzbdProxy.cs, SabnzbdSettings.cs, SabnzbdCategory.cs,
//! SabnzbdQueueItem.cs, SabnzbdHistoryItem.cs, SabnzbdDownloadStatus.cs, JsonConverters/*}` in
//! each app's repository.
//!
//! Decoding follows Json.NET, which the apps use: a JSON number or a numeric string reads into a
//! `decimal`, `int` or `long`, a `null` into a value type throws, and a string that is not one of
//! an enum's names throws. One answer that throws fails the whole poll, so every decoder here
//! returns the error where Sonarr would have thrown.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::sab::multipart;
use super::serve::{Req, Resp, Serve};

/// Which app is playing. They share the client; they differ in the category they default to and
/// in whether their configuration check looks at sorters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arr {
    Sonarr,
    Radarr,
    Lidarr,
}

impl Arr {
    /// The default category of the download client's settings (`SabnzbdSettings`).
    pub fn category(self) -> &'static str {
        match self {
            Self::Sonarr => "tv",
            Self::Radarr => "movies",
            Self::Lidarr => "music",
        }
    }

    fn user_agent(self) -> &'static str {
        match self {
            Self::Sonarr => "Sonarr/4.0.14.2939 (ubuntu 24.04)",
            Self::Radarr => "Radarr/5.17.2.9580 (ubuntu 24.04)",
            Self::Lidarr => "Lidarr/2.9.6.4552 (ubuntu 24.04)",
        }
    }

    /// Lidarr and Readarr have no `sorters` in their settings check.
    fn checks_sorters(self) -> bool {
        self != Self::Lidarr
    }

    /// The `misc` flag that turns on the app's own sorting in SABnzbd, which would move the
    /// files out from under it.
    fn sorting_flag(self) -> &'static str {
        match self {
            Self::Sonarr => "enable_tv_sorting",
            Self::Radarr => "enable_movie_sorting",
            Self::Lidarr => "enable_date_sorting",
        }
    }
}

/// The 16 names of `SabnzbdDownloadStatus`. A string that is none of them throws.
pub const STATUSES: [&str; 16] = [
    "Grabbing",
    "Queued",
    "Paused",
    "Checking",
    "Downloading",
    "QuickCheck",
    "Verifying",
    "Repairing",
    "Fetching",
    "Extracting",
    "Moving",
    "Running",
    "Completed",
    "Failed",
    "Deleted",
    "Propagating",
];

/// `Unpacking failed, write error or disk is full?`: a history item that fails with this text is
/// a warning, so a full disk does not blocklist a good release.
pub const DISK_FULL: &str = "Unpacking failed, write error or disk is full?";

/// What the app shows of a download (`DownloadItemStatus`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemStatus {
    Queued,
    Paused,
    Downloading,
    Completed,
    Failed,
    Warning,
}

/// A download client item, as `Sabnzbd.GetItems` makes it from a queue slot or a history slot.
#[derive(Clone, Debug)]
pub struct Item {
    pub id: String,
    pub title: String,
    pub status: ItemStatus,
    /// The status string the slot had, one of [`STATUSES`].
    pub sab_status: String,
    pub from_history: bool,
    /// History only: where the app imports from, after its own rule.
    pub output: Option<PathBuf>,
    /// Queue only: `mb` and `mbleft`, which the app turns into the progress it shows.
    pub mb: f64,
    pub mbleft: f64,
    pub percentage: i64,
    pub message: String,
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key)
}

fn string(value: &Value, key: &str) -> Result<String, String> {
    match field(value, key) {
        Some(Value::String(text)) => Ok(text.clone()),
        None | Some(Value::Null) => Ok(String::new()),
        Some(other) => Err(format!("{key}: {other} is not a string")),
    }
}

/// A `decimal`, `int` or `long` property: a number, or a string that holds one.
fn number(value: &Value, key: &str) -> Result<f64, String> {
    match field(value, key) {
        None => Ok(0.0),
        Some(Value::Number(n)) => n.as_f64().ok_or_else(|| format!("{key}: {n} is too big")),
        Some(Value::String(text)) => text
            .trim()
            .parse()
            .map_err(|_| format!("{key}: {text:?} is not a number")),
        Some(other) => Err(format!("{key}: {other} is not a number")),
    }
}

/// An `int` or `long` property: the number must be whole.
fn integer(value: &Value, key: &str) -> Result<i64, String> {
    let n = number(value, key)?;
    if n.fract() != 0.0 {
        return Err(format!("{key}: {n} is not an integer"));
    }
    Ok(n as i64)
}

fn boolean(value: &Value, key: &str) -> Result<bool, String> {
    match field(value, key) {
        Some(Value::Bool(b)) => Ok(*b),
        None => Ok(false),
        Some(other) => Err(format!("{key}: {other} is not a boolean")),
    }
}

fn status(value: &Value) -> Result<String, String> {
    let text = string(value, "status")?;
    if STATUSES.contains(&text.as_str()) {
        Ok(text)
    } else {
        Err(format!("status: {text:?} is none of the 16 names"))
    }
}

/// `SabnzbdQueueTimeConverter`: `H:MM:SS`, or `D:HH:MM:SS`, as integers.
fn time_left(value: &Value) -> Result<(), String> {
    let text = string(value, "timeleft")?;
    let parts: Vec<&str> = text.split(':').collect();
    if (parts.len() != 3 && parts.len() != 4) || parts.iter().any(|p| p.parse::<u32>().is_err()) {
        return Err(format!(
            "timeleft: {text:?} does not split into 3 or 4 integers"
        ));
    }
    Ok(())
}

/// What the app reads of `mode=queue`: `queue.paused` and the slots of its category.
#[derive(Debug)]
pub struct Queue {
    pub paused: bool,
    pub items: Vec<Item>,
}

/// `SabnzbdQueue` and `SabnzbdQueueItem`, then the queue half of `GetItems`.
pub fn decode_queue(body: &str, category: &str) -> Result<Queue, String> {
    let root: Value = serde_json::from_str(body).map_err(|e| format!("not JSON: {e}"))?;
    let queue = field(&root, "queue").ok_or("a queue answer with no queue")?;
    let paused = boolean(queue, "paused")?;
    if matches!(field(queue, "paused"), None | Some(Value::Null)) {
        return Err("queue.paused is missing or null".into());
    }
    let slots = match field(queue, "slots") {
        Some(Value::Array(slots)) => slots,
        other => return Err(format!("queue.slots is {other:?}")),
    };
    let mut items = Vec::new();
    for slot in slots {
        let sab_status = status(slot)?;
        integer(slot, "index")?;
        let id = string(slot, "nzo_id")?;
        let priority = match field(slot, "priority") {
            Some(Value::String(text)) => text.clone(),
            other => return Err(format!("priority: {other:?} is not a string")),
        };
        let cat = string(slot, "cat")?;
        let mb = number(slot, "mb")?;
        let mbleft = number(slot, "mbleft")?;
        let title = string(slot, "filename")?;
        time_left(slot)?;
        let percentage = integer(slot, "percentage")?;
        if cat != category && !(category.is_empty() && cat == "*") {
            continue;
        }
        let forced = priority == "Force";
        let status = if (paused && !forced) || sab_status == "Paused" {
            ItemStatus::Paused
        } else if matches!(sab_status.as_str(), "Queued" | "Grabbing" | "Propagating") {
            ItemStatus::Queued
        } else {
            ItemStatus::Downloading
        };
        items.push(Item {
            id,
            title,
            status,
            sab_status,
            from_history: false,
            output: None,
            mb,
            mbleft,
            percentage,
            message: String::new(),
        });
    }
    Ok(Queue { paused, items })
}

/// `SabnzbdHistory` and `SabnzbdHistoryItem`, then the history half of `GetItems`, with the
/// import rule: the topmost ancestor of `storage` whose name is the slot's `name`.
pub fn decode_history(body: &str, category: &str) -> Result<Vec<Item>, String> {
    let root: Value = serde_json::from_str(body).map_err(|e| format!("not JSON: {e}"))?;
    let history = field(&root, "history").ok_or("a history answer with no history")?;
    let slots = match field(history, "slots") {
        Some(Value::Array(slots)) => slots,
        other => return Err(format!("history.slots is {other:?}")),
    };
    let mut items = Vec::new();
    for slot in slots {
        let sab_status = status(slot)?;
        let id = string(slot, "nzo_id")?;
        let name = string(slot, "name")?;
        let cat = string(slot, "category")?;
        integer(slot, "bytes")?;
        integer(slot, "download_time")?;
        let message = string(slot, "fail_message")?;
        string(slot, "nzb_name")?;
        let storage = match field(slot, "storage") {
            Some(Value::String(text)) => Some(text.clone()),
            None | Some(Value::Null) => None,
            Some(other) => return Err(format!("storage: {other} is not a string")),
        };
        if cat != category && !(category.is_empty() && cat == "*") {
            continue;
        }
        let status = match sab_status.as_str() {
            "Failed" if message.eq_ignore_ascii_case(DISK_FULL) => ItemStatus::Warning,
            "Failed" => ItemStatus::Failed,
            "Completed" => ItemStatus::Completed,
            _ => ItemStatus::Downloading,
        };
        let output = storage
            .as_deref()
            .map(|storage| import_path(storage, &name));
        items.push(Item {
            id,
            title: name,
            status,
            sab_status,
            from_history: true,
            output,
            mb: 0.0,
            mbleft: 0.0,
            percentage: 0,
            message,
        });
    }
    Ok(items)
}

/// `Sabnzbd.GetItems`: the storage folder itself, or the topmost ancestor whose name is `name`.
pub fn import_path(storage: &str, name: &str) -> PathBuf {
    let mut found = PathBuf::from(storage);
    let mut at = Some(Path::new(storage));
    while let Some(path) = at {
        if path.file_name().is_some_and(|part| part == name) {
            found = path.to_owned();
        }
        at = path.parent();
    }
    found
}

/// What `mode=get_config` gave, as far as the client test reads it.
#[derive(Debug)]
pub struct Config {
    pub complete_dir: String,
    pub history_retention_option: String,
    categories: Vec<(String, Option<String>)>,
    sorter_categories: Vec<String>,
    misc: Value,
}

/// `SabnzbdConfig`, `SabnzbdConfigMisc`, `SabnzbdCategory`.
pub fn decode_config(body: &str) -> Result<Config, String> {
    let root: Value = serde_json::from_str(body).map_err(|e| format!("not JSON: {e}"))?;
    let config = field(&root, "config").ok_or("a config answer with no config")?;
    let misc = field(config, "misc").ok_or("config.misc is missing")?;
    for key in ["tv_categories", "movie_categories", "date_categories"] {
        match field(misc, key) {
            None | Some(Value::Null) => {}
            Some(Value::Array(list)) if list.iter().all(Value::is_string) => {}
            Some(other) => return Err(format!("misc.{key}: {other} is not a list of strings")),
        }
    }
    let mut categories = Vec::new();
    match field(config, "categories") {
        Some(Value::Array(list)) => {
            for category in list {
                let name = string(category, "name")?;
                let dir = match field(category, "dir") {
                    Some(Value::String(text)) => Some(text.clone()),
                    None | Some(Value::Null) => None,
                    Some(other) => return Err(format!("dir: {other} is not a string")),
                };
                categories.push((name, dir));
            }
        }
        other => return Err(format!("config.categories is {other:?}")),
    }
    let mut sorter_categories = Vec::new();
    if let Some(Value::Array(sorters)) = field(config, "sorters") {
        for sorter in sorters {
            if boolean(sorter, "is_active")? {
                sorter_categories.extend(match field(sorter, "sort_cats") {
                    Some(Value::Array(list)) => list
                        .iter()
                        .filter_map(|c| c.as_str().map(str::to_owned))
                        .collect(),
                    _ => Vec::new(),
                });
            }
        }
    }
    Ok(Config {
        complete_dir: string(misc, "complete_dir")?,
        history_retention_option: string(misc, "history_retention_option")?,
        categories,
        sorter_categories,
        misc: misc.clone(),
    })
}

/// `\d+\.\d+\.(\d+|x)`, unanchored, as `SabnzbdProxy.GetVersion` matches it.
pub fn version_matches(text: &str) -> bool {
    let bytes = text.as_bytes();
    (0..bytes.len()).any(|start| {
        let digits = |at: usize| {
            bytes[at..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .count()
        };
        let first = digits(start);
        if first == 0 || bytes.get(start + first) != Some(&b'.') {
            return false;
        }
        let second_at = start + first + 1;
        let second = digits(second_at);
        if second == 0 || bytes.get(second_at + second) != Some(&b'.') {
            return false;
        }
        let third_at = second_at + second + 1;
        digits(third_at) > 0 || bytes.get(third_at) == Some(&b'x')
    })
}

/// One app's connection to the server under test.
pub struct Client<'a> {
    pub serve: &'a Serve,
    pub arr: Arr,
    key: String,
}

impl<'a> Client<'a> {
    /// A client that uses the full key, as the apps' settings hold it.
    pub fn new(serve: &'a Serve, arr: Arr) -> Self {
        Self {
            serve,
            arr,
            key: serve.key("api_key"),
        }
    }

    /// Uses another key from now on, as the app does when its settings change.
    pub fn set_key(&mut self, key: &str) {
        key.clone_into(&mut self.key);
    }

    /// `{base}/api?mode=<query>&apikey=<key>&output=json`, with the app's headers.
    fn request(&self, query: &str) -> Req {
        Req::get(&format!("/api?{query}&apikey={}&output=json", self.key))
            .header("Accept", "application/json")
            .header("User-Agent", self.arr.user_agent())
    }

    async fn call(&self, query: &str) -> Result<String, String> {
        let response = self.serve.send(&self.request(query)).await;
        ok_body(&response)
    }

    /// `SabnzbdSettings` validation and `Sabnzbd.TestConnection`, in the order they run.
    pub async fn test(&self) -> Result<(), String> {
        let category = self.arr.category();
        let version = self.call("mode=version").await?;
        let version: Value =
            serde_json::from_str(&version).map_err(|_| "Unknown Version: not JSON".to_owned())?;
        let version = version.get("version").and_then(Value::as_str).unwrap_or("");
        if !version_matches(version) {
            return Err(format!("Unknown Version: {version:?}"));
        }
        let config = decode_config(&self.call("mode=get_config").await?)?;
        let entry = config
            .categories
            .iter()
            .find(|(name, _)| name == category)
            .ok_or_else(|| format!("the category {category} is not in {:?}", config.categories))?;
        let dir = entry
            .1
            .as_ref()
            .ok_or("a category with a null dir, which crashes TrimEnd")?;
        if dir.ends_with('*') {
            return Err(format!(
                "the category {category} has the dir {dir}, which ends in *"
            ));
        }
        if self.arr.checks_sorters() {
            if config.sorter_categories.iter().any(|name| name == category) {
                return Err(format!("an active sorter lists {category}"));
            }
            if boolean(&config.misc, self.arr.sorting_flag())? {
                return Err(format!("{} is on", self.arr.sorting_flag()));
            }
        }
        let complete_dir = if Path::new(&config.complete_dir).is_absolute() {
            config.complete_dir.clone()
        } else {
            let status = self.call("mode=fullstatus&skip_dashboard=1").await?;
            let status: Value = serde_json::from_str(&status).map_err(|e| e.to_string())?;
            status["status"]["completedir"]
                .as_str()
                .ok_or("fullstatus has no completedir")?
                .to_owned()
        };
        if !Path::new(&complete_dir).is_absolute() {
            return Err(format!("the complete dir {complete_dir} is not absolute"));
        }
        if config.history_retention_option != "all" {
            return Err(format!(
                "history_retention_option {:?} removes completed items",
                config.history_retention_option
            ));
        }
        Ok(())
    }

    /// `UsenetClientBase.Download`: the NZB as a multipart part `name`, the category and the
    /// priority in the query. Gives `nzo_ids[0]`, or fails as the app does when there is none.
    pub async fn add(&self, title: &str, nzb: &[u8]) -> Result<String, String> {
        let path = format!(
            "/api?mode=addfile&cat={}&priority=-100&apikey={}&output=json",
            self.arr.category(),
            self.key
        );
        let file = format!("{title}.nzb");
        let request = multipart(&path, &[("name", &file, nzb)], &[])
            .header("Accept", "application/json")
            .header("User-Agent", self.arr.user_agent());
        let response = self.serve.send(&request).await;
        let body = ok_body(&response)?;
        let answer: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        if answer.get("status") != Some(&Value::Bool(true)) {
            return Err(format!("rejected: {body}"));
        }
        answer["nzo_ids"][0]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| format!("rejected: no nzo_ids[0] in {body}"))
    }

    /// `Sabnzbd.GetItems`: the queue of the category, then its history.
    pub async fn items(&self) -> Result<(Queue, Vec<Item>), String> {
        let category = self.arr.category();
        let queue = decode_queue(
            &self
                .call(&format!("mode=queue&start=0&limit=0&category={category}"))
                .await?,
            category,
        )?;
        let history = decode_history(
            &self
                .call(&format!(
                    "mode=history&start=0&limit=60&category={category}"
                ))
                .await?,
            category,
        )?;
        Ok((queue, history))
    }

    /// `Sabnzbd.RemoveItem`: a queue item is deleted from the queue; anything else from the
    /// history, with `archive=0` for a failed one and `archive=1` for the rest.
    pub async fn remove(&self, item: &Item, delete_data: bool) -> Result<(), String> {
        let files = u8::from(delete_data);
        let body = if item.from_history {
            let archive = u8::from(item.status != ItemStatus::Failed);
            self.call(&format!(
                "mode=history&name=delete&del_files={files}&value={}&archive={archive}",
                item.id
            ))
            .await?
        } else {
            self.call(&format!(
                "mode=queue&name=delete&del_files={files}&value={}",
                item.id
            ))
            .await?
        };
        let answer: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        if answer.get("status") == Some(&Value::Bool(true)) {
            Ok(())
        } else {
            Err(format!("the delete answered {body}"))
        }
    }
}

/// An answer the app reads: a 200, and the body. A 403 is the app's "Unable to connect".
fn ok_body(response: &Resp) -> Result<String, String> {
    if response.status != 200 {
        return Err(format!(
            "Unable to connect to SABnzbd, HTTP request failed: [{}] {}",
            response.status,
            response.text()
        ));
    }
    let text = response.text();
    if let Ok(Value::Object(object)) = serde_json::from_str::<Value>(&text)
        && object.get("status") == Some(&Value::Bool(false))
        && let Some(Value::String(error)) = object.get("error")
        && (error.contains("API Key Incorrect") || error.contains("API Key Required"))
    {
        return Err(format!("API key: {error}"));
    }
    Ok(text)
}
