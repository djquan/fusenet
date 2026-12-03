//! Post-processing over real files: the checked-in fixture sets, copied into a scratch job
//! directory, damaged the way a download damages them, and run through the real processor.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod archives;
mod classes;
mod damage;
mod hashed;
mod obfuscated;
mod scale;
mod support;
