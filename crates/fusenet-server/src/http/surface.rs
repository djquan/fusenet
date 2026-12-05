//! The modes of `sab::surface`: what each does through the dispatcher, the store and the engine,
//! and the answer of SABnzbd 4.5.4.

use super::api::{Call, dispatch_failed};
use super::sab::act;
use super::sab::{SabAnswer, Surface};
use crate::dispatch;

/// Does what `surface` says and answers it.
pub(super) async fn run(call: &Call<'_>, surface: Surface) -> SabAnswer {
    match surface {
        Surface::HistoryBulk(bulk) => {
            let taken =
                dispatch::delete_history_bulk(call.app.store(), call.app.dispatcher(), &bulk).await;
            match taken {
                Ok(taken) => {
                    tracing::debug!(taken, "a bulk history delete");
                    act::done()
                }
                Err(error) => dispatch_failed(&error),
            }
        }
    }
}
