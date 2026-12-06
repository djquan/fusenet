//! What the server's tests share, so every conformance and routing test reads a request and an
//! answer the same way. `tests/main.rs` declares it once, and each test file uses the parts it
//! needs.

#![allow(dead_code)]

pub mod corpus;
pub mod curl;
pub mod fixtures;
pub mod mutate;
pub mod net;
pub mod prowlarr_shape;
pub mod rawhttp;
pub mod replay;
pub mod server;
pub mod shape;
pub mod upload;
pub mod xml;
