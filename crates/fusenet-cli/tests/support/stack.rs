//! A running `fusenet serve` with a news server behind it, for the tests of what a job goes
//! through: the add, the queue, the history, a hold, a stop and a start again. The jobs are added
//! and read through the SABnzbd API with the full key, as an app does.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use fusenet_testserver::{ArticleSource, Faults, ServerConfig, TestServer};

use super::json::Json;
use super::sab::{added, api, upload, urlencode};
use super::serve::{Opts, Serve};
use super::{PASSWORD, USER};

/// What a stack is made of.
#[derive(Default)]
pub struct Make {
    /// The files the news server has. A job that adds one of its NZBs can finish.
    pub files: Vec<(&'static str, usize)>,
    /// Or the files of `fixtures/e2e/<case>/`, a post with its PAR2 set, which `files` then does
    /// not describe.
    pub fixture: Option<&'static str>,
    pub part_size: usize,
    pub faults: Faults,
    /// An absolute directory for the engine's work and the finished folders, or `~/dl`.
    pub root: Option<PathBuf>,
    /// No `[[server]]` in the file: no engine.
    pub no_server: bool,
    pub env: Vec<(String, String)>,
    /// More arguments of `fusenet serve`.
    pub args: Vec<String>,
    /// More lines of `[downloads]`.
    pub downloads: String,
}

pub struct Stack {
    pub serve: Serve,
    pub news: TestServer,
    pub source: ArticleSource,
    pub nzb: String,
    pub complete: PathBuf,
    pub work: PathBuf,
}

impl Stack {
    pub async fn start(name: &str, make: Make) -> Self {
        let source = match make.fixture {
            Some(case) => super::fixture_source(case, make.part_size.max(1)),
            None => super::files_source(
                &make.files.iter().map(|(n, l)| (*n, *l)).collect::<Vec<_>>(),
                make.part_size.max(1),
            ),
        };
        let nzb = source.nzb("news.test");
        let news = TestServer::start(ServerConfig {
            credentials: Some((USER.into(), PASSWORD.into())),
            faults: make.faults.clone(),
            ..ServerConfig::new(source.clone())
        })
        .await
        .unwrap();
        let (work_dir, complete_dir) = match &make.root {
            Some(root) => (root.join("work"), root.join("complete")),
            None => (
                PathBuf::from("~/dl/incomplete"),
                PathBuf::from("~/dl/complete"),
            ),
        };
        let server = if make.no_server {
            String::new()
        } else {
            server_table(news.addr().port())
        };
        let config = format!(
            "work_dir = \"{}\"\n\n[web]\nlisten = \"{{listen}}\"\n\n\
             [downloads]\ncomplete_dir = \"{}\"\n{}\n{server}",
            work_dir.display(),
            complete_dir.display(),
            make.downloads
        );
        let serve = Serve::start(
            name,
            Opts {
                config: Some(config),
                env: make.env,
                args: make.args,
                ..Opts::default()
            },
        )
        .await;
        let root = serve.scratch.root.clone();
        Self {
            work: make
                .root
                .as_ref()
                .map_or(root.join("dl/incomplete"), |r| r.join("work")),
            complete: make
                .root
                .as_ref()
                .map_or(root.join("dl/complete"), |r| r.join("complete")),
            serve,
            news,
            source,
            nzb,
        }
    }

    pub fn key(&self) -> String {
        self.serve.key("api_key")
    }

    /// The NZB of file `file` of the source alone, so that each file can be a job.
    pub fn nzb_of(&self, file: usize) -> Vec<u8> {
        let start = self.nzb.find(" <file ").unwrap();
        let end = self.nzb.rfind("</nzb>").unwrap();
        let blocks: Vec<&str> = self.nzb[start..end].split_inclusive(" </file>\n").collect();
        format!("{}{}{}", &self.nzb[..start], blocks[file], &self.nzb[end..]).into_bytes()
    }

    pub async fn call(&self, query: &str) -> Json {
        api(&self.serve, query, &self.key()).await
    }

    /// Adds NZB `nzb` as `name` in category `tv`, and says the id.
    pub async fn add_nzb(&self, name: &str, nzb: &[u8], extra: &str) -> String {
        let query = format!("mode=addfile&cat=tv&nzbname={}{extra}", urlencode(name));
        added(
            &upload(
                &self.serve,
                &query,
                &self.key(),
                &[("name", &format!("{name}.nzb"), nzb)],
            )
            .await,
        )
    }

    /// Adds the files of the news server as `name`.
    pub async fn add(&self, name: &str) -> String {
        self.add_nzb(name, self.nzb.as_bytes(), "").await
    }

    /// The queue slot or the history slot of `id`, and which list it is in.
    pub async fn find(&self, id: &str) -> Option<(&'static str, Json)> {
        let queue = self.call("mode=queue").await;
        if let Some(slot) = queue
            .get("queue")
            .get("slots")
            .arr()
            .iter()
            .find(|slot| slot.get("nzo_id").str() == id)
        {
            return Some(("queue", slot.clone()));
        }
        let history = self.call("mode=history&limit=0").await;
        history
            .get("history")
            .get("slots")
            .arr()
            .iter()
            .find(|slot| slot.get("nzo_id").str() == id)
            .map(|slot| ("history", slot.clone()))
    }

    /// Polls until `check` holds of where the job is, and gives the slot.
    pub async fn until(&self, id: &str, what: &str, check: impl Fn(&str, &Json) -> bool) -> Json {
        let started = Instant::now();
        loop {
            let found = self.find(id).await;
            if let Some((list, slot)) = &found
                && check(list, slot)
            {
                return slot.clone();
            }
            assert!(
                started.elapsed() < Duration::from_secs(90),
                "{id} never {what}: {found:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    pub async fn completed(&self, id: &str) -> Json {
        let slot = self
            .until(id, "completed", |list, slot| {
                list == "history" && matches!(slot.get("status").str(), "Completed" | "Failed")
            })
            .await;
        assert_eq!(slot.get("status").str(), "Completed", "{slot:?}");
        slot
    }

    pub async fn failed(&self, id: &str) -> Json {
        let slot = self
            .until(id, "failed", |list, slot| {
                list == "history" && matches!(slot.get("status").str(), "Completed" | "Failed")
            })
            .await;
        assert_eq!(slot.get("status").str(), "Failed", "{slot:?}");
        slot
    }

    /// The labels of a queue slot.
    pub fn labels(slot: &Json) -> Vec<String> {
        slot.get("labels")
            .arr()
            .iter()
            .map(|label| label.str().to_owned())
            .collect()
    }

    /// The finished folder of a job named `name` in category `tv`.
    pub fn folder(&self, name: &str) -> PathBuf {
        self.complete.join("tv").join(name)
    }

    /// What `fullstatus` says of each news server: its name and its `servererror`, empty for one
    /// that works.
    pub async fn server_errors(&self) -> Vec<(String, String)> {
        self.call("mode=fullstatus&skip_dashboard=1")
            .await
            .get("status")
            .get("servers")
            .arr()
            .iter()
            .map(|server| {
                (
                    server.get("servername").str().to_owned(),
                    server.get("servererror").str().to_owned(),
                )
            })
            .collect()
    }

    /// Polls until `fullstatus` says that the news server `name` refused the login.
    pub async fn refused(&self, name: &str) {
        let started = Instant::now();
        loop {
            let errors = self.server_errors().await;
            if errors.iter().any(|(server, error)| {
                server == name && error.contains("Wrong user name or password")
            }) {
                return;
            }
            assert!(
                started.elapsed() < super::PATIENCE,
                "{name} was never said to refuse the login: {errors:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The `warning` rows of the store, as `(kind, text)`, newest last, read as another tool would.
    pub fn warnings(&self) -> Vec<(String, String)> {
        let conn = rusqlite::Connection::open(self.serve.data_dir().join("fusenet.db")).unwrap();
        let mut statement = conn
            .prepare("SELECT kind, text FROM warning ORDER BY id")
            .unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}

pub fn server_table(port: u16) -> String {
    format!(
        "[[server]]\nname = \"news\"\nhost = \"127.0.0.1\"\nport = {port}\ntls = false\n\
         username = \"{USER}\"\npassword = \"{PASSWORD}\"\nconnections = 4\n"
    )
}
