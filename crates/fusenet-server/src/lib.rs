//! `fusenet serve`: one process that downloads like SABnzbd, searches usenet indexers like
//! Prowlarr, and speaks both of their APIs. The build plan is `docs/web-server/plan.md`.

#[macro_use]
mod crash;
pub mod add;
pub mod admin;
pub mod app;
pub mod apps;
mod automation;
pub mod backup;
pub mod browse;
pub mod calendar;
pub mod category_dir;
pub mod collect;
pub mod config_edit;
pub mod config_writer;
pub mod dispatch;
pub mod domain;
pub mod download_dirs;
mod follow;
pub mod http;
pub mod import;
pub mod indexer_edit;
pub mod indexers;
pub mod live;
pub mod logging;
pub mod masked;
pub mod movies;
pub mod notify;
pub mod notify_edit;
pub mod outbound;
pub mod plain;
pub mod post;
pub mod redact;
pub mod release;
pub mod reload;
pub mod retry;
mod rss;
pub mod series;
pub mod serve;
pub mod server_status;
pub mod settings;
pub mod stop;
pub mod store;
pub mod tls;
mod unfollowed;
pub mod watch;

pub use serve::{Kind, ServeError, ServeOptions, run};
pub use stop::Stopped;
