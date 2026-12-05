//! `fusenet serve`: one process that downloads like SABnzbd, searches usenet indexers like
//! Prowlarr, and speaks both of their APIs. The build plan is `docs/web-server/plan.md`.

#[macro_use]
mod crash;
pub mod add;
pub mod admin;
pub mod app;
pub mod config_writer;
pub mod domain;
pub mod http;
pub mod logging;
pub mod outbound;
pub mod redact;
pub mod reload;
pub mod serve;
pub mod settings;
pub mod store;

pub use serve::{Kind, ServeError, ServeOptions, run};
