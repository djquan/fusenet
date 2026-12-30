//! What the watched series and the watched movies share: the library their files go to, putting a
//! file in it, the offers a release is chosen from, and the step of a watcher.
//!
//! ```text
//!   series::Watch ─┐                         ┌─► offers   posts of the indexers ─► Offer
//!                  ├─► one step each minute ─┼─► step     what stops a step, how long a failure waits
//!   movies::Watch ─┘                         ├─► library  the folder of the category
//!                                            ├─► files    videos of a finished job ─► the library
//!                                            ├─► stand    the file that is there: does it give way
//!                                            └─► replaced files that gave way ─► a week in .fusenet
//! ```
//!
//! What a show or a movie is, what it wants and how its files are named is not here.

pub(crate) mod decisions;
pub mod files;
pub(crate) mod health;
pub(crate) mod history;
pub(crate) mod inventory;
mod library;
pub(crate) mod maintenance;
pub(crate) mod manual;
pub(crate) mod media;
pub mod offers;
pub mod replaced;
pub(crate) mod scan;
pub mod stand;
pub mod step;
pub(crate) mod subtitles;

pub(crate) use library::Locations;
pub use library::{INCOMING, Library, REPLACED, note_published};
