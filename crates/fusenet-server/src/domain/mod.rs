//! The server's domain types. Each one is parsed once at the edge (a client's number, a stored
//! column, a config name), so nothing past the edge re-checks it.

mod category;
mod job;
mod nzo_id;

pub use category::{CategoryName, CategoryNameError};
pub use job::{GrabOrigin, PhaseKind, Pp, Priority, Source, SourceColumns, Target, Timestamp};
pub use nzo_id::NzoId;
