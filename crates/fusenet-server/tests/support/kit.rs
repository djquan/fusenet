//! The part of this harness that does not need the server crate's internals, for the tests of
//! other crates that replay the recorded SABnzbd requests against a running `fusenet serve`.
//! `fusenet-cli/tests/sab_conformance.rs` includes this file by path. The server's own tests
//! declare these modules through `mod.rs` instead.

#![allow(dead_code)]

pub mod curl;
pub mod fixtures;
pub mod rawhttp;
pub mod replay;
pub mod shape;
pub mod xml;
