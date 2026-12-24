//! The HTTP side of `fusenet serve`: the accept loop that bounds connections, and the router
//! that turns a request into a family of handlers.

pub mod accept;
mod api;
mod arr;
pub mod auth;
mod backup;
pub mod body;
mod calendar;
pub mod key;
pub mod logged;
pub mod metrics;
pub mod read;
pub mod router;
pub mod sab;

mod ctx;
mod date;
mod edit;
mod handlers;
mod login;
mod measure;
mod native;
mod newznab;
mod pages;
mod process;
mod prowlarr;
mod reply;
mod rotate;
mod search;
mod server_test;
pub(crate) mod setup;
mod surface;
pub mod ui;
