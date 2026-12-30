//! The fusenet settings file, shared by `fusenet download` and `fusenet serve`.
//!
//! [`Settings::parse`] turns the text of the file into typed [`Settings`], and checks everything
//! that needs nothing but the text. [`ConfigFile`] reads the file from disk, resolves the secrets
//! it names, builds the engine's config, and changes the file safely. The README lists every key.

mod env;
mod error;
mod file;
mod password;
mod raw;
mod secret;
mod settings;
mod sys;
mod units;
mod values;
mod write;

pub use env::Env;
pub use error::{ConfigError, FileKind, Invalid, Located, Unresolved, ValueError, WriteError};
pub use file::{ConfigFile, EngineConfig, SecretHome};
pub use password::password_digest;
pub use secret::{MASK, Secret, SecretSource, WebSecret, generate_key};
/// Original name of the wall-clock time, when only UTC schedules were available.
pub use settings::WallTime as UtcTime;
pub use settings::{
    App, AppKind, AuthMode, Category, DEFAULT_METADATA_URL, DEFAULT_MOVIE_METADATA_URL,
    DEFAULT_PUSHOVER_URL, DEFAULT_TELEGRAM_URL, Delivery, Destination, DownloadMode, Downloads,
    HistoryRetention, Indexer, IndexerId, LimitsUnit, Movies, NoDupes, NoticeKind, Pp, Priority,
    Pushover, PushoverApi, Series, Server, Settings, SyncMode, Transport, TransportKind, WallTime,
    Web, WebTls,
};
pub use units::{ByteSize, parse_duration, parse_rate, parse_size};
pub use values::{Cidr, FileMode, HostPattern, HttpUrl, RESERVED_URL_BASES, UrlBase, parse_listen};
pub use write::MAX_SETTINGS_BYTES;

/// The crate whose document type [`ConfigFile::edit`] hands to its closure.
pub use toml_edit;

/// The README's examples, compiled and run as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
