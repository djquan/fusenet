//! The HTTP side of `fusenet serve`: the accept loop that bounds connections, and the router
//! that turns a request into a family of handlers.

pub mod accept;
pub mod auth;
pub mod body;
pub mod key;
pub mod logged;
pub mod router;
pub mod sab;

mod ctx;
mod handlers;
mod login;
mod minimal_sab;
mod native;
mod pages;
mod reply;
pub(crate) mod setup;
