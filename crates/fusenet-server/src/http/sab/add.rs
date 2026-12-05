//! `addfile`, `addurl` and `addlocalfile`: the parameters they read, and the answer of each.
//!
//! The add itself needs the store and, for a link, the network, so it is `crate::add`'s. What is
//! here is only what a request says and what SABnzbd answers.

use serde::Serialize;

use super::error::SabError;
use super::params::SabParams;
use super::reply::SabAnswer;
use crate::add::name::without_nzb_extension;
use crate::add::{AddError, LocalError, Wanted};
use crate::domain::NzoId;

impl Wanted {
    /// What an add asks for in `params`. A value that is not a number is left out, as SABnzbd
    /// reads it as the default.
    pub fn from_params(params: &SabParams<'_>) -> Self {
        Self {
            nzbname: params
                .text("nzbname")
                .map(|name| without_nzb_extension(name).to_owned()),
            cat: params.text("cat").map(str::to_owned),
            priority: params.integer("priority"),
            pp: params.integer("pp"),
            password: params.text("password").map(str::to_owned),
            script: params.text("script").map(str::to_owned),
        }
    }
}

#[derive(Serialize)]
struct Added<'a> {
    status: bool,
    nzo_ids: &'a [String],
}

/// `{"status":true,"nzo_ids":[...]}`: the job was added.
pub fn added(id: &NzoId) -> SabAnswer {
    SabAnswer::json(&Added {
        status: true,
        nzo_ids: &[id.to_string()],
    })
}

/// `{"status":false,"nzo_ids":[]}`: what SABnzbd says of a file it could not take as an NZB, and
/// of one it discarded as a duplicate. The *arr apps read it as rejected.
pub fn not_added() -> SabAnswer {
    SabAnswer::json(&Added {
        status: false,
        nzo_ids: &[],
    })
}

/// The answer to an add that ran: the id, `false` for a file that is no NZB, and a 500 that says
/// nothing of the store for a job the store could not take.
pub fn answer(added: Result<NzoId, AddError>) -> SabAnswer {
    match added {
        Ok(id) => self::added(&id),
        Err(AddError::Invalid(error)) => {
            tracing::debug!(%error, "an upload was not an NZB");
            not_added()
        }
        Err(AddError::Duplicate) => {
            tracing::info!("an upload was discarded as a duplicate of a job that completed");
            not_added()
        }
        Err(AddError::Store(error)) => {
            tracing::warn!(%error, "a job could not be added");
            SabAnswer::internal_error()
        }
    }
}

/// The answer to an `addlocalfile`: as `answer` for a file that was read, and one error for every
/// path that may not be, which is 4.5.4's for a path that is not there.
pub fn answer_local(added: Result<NzoId, LocalError>) -> SabAnswer {
    match added {
        Err(LocalError::Refused) => SabAnswer::error(SabError::NoPath),
        Err(LocalError::Add(error)) => answer(Err(error)),
        Ok(id) => self::added(&id),
    }
}
