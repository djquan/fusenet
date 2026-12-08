//! Answers that wait for runs to end. A command that has to see a follower or a server step
//! end (a delete of a job whose script runs, `cancel_pp` of a job the engine post-processes) does
//! not wait for it in the dispatcher's task: it leaves a [`Then`] on the run and its answer here,
//! and the task goes on with other commands and the queue. When the run ends, the task finishes
//! what the `Then` says, adds that to the answer, and sends it once the last run it waits for
//! has ended.
//!
//! ```text
//!   command ─▶ open(reply) ─▶ each id: done now ─▶ answer_mut
//!                                     or a run to wait for ─▶ Then on the run, wait()
//!           ─▶ close: sent now when nothing is waited for
//!   run ends ─▶ the Then's work ─▶ answer_mut, ended: sent with the last
//! ```

use super::DispatchError;
use super::handle::Reply;
use crate::store::StoreError;

/// What a command left on a run, to finish when the run ends. It is kept in memory only: a stop
/// of the server before the run ends drops it, and the next start finds the row as a crash leaves
/// it. A job whose script was running then comes back in history, failed and with its published
/// folder kept, whatever the delete asked for.
#[derive(Clone, Copy, Debug)]
pub(super) enum Then {
    /// Delete the run's row, and its files as asked, for the `at`th id of the answer `owed`.
    Remove {
        files: super::Files,
        owed: u64,
        at: usize,
    },
    /// Fail the run's job as cancelled if the engine stopped it in post-processing, for the
    /// `at`th id of the answer `owed`.
    CancelPost { owed: u64, at: usize },
}

/// The answers of one kind that are owed: each is built as an `A`, one part for each id of its
/// command so that the order of the ids holds whatever order the runs end in, and sent as the
/// `R` that `finish` makes of it.
pub(super) struct Owing<A, R> {
    next: u64,
    owed: Vec<Owed<A, R>>,
    finish: fn(A) -> R,
}

struct Owed<A, R> {
    id: u64,
    waiting: usize,
    reply: Reply<R>,
    answer: A,
}

impl<A, R> Owing<A, R> {
    pub(super) fn new(finish: fn(A) -> R) -> Self {
        Self {
            next: 0,
            owed: Vec::new(),
            finish,
        }
    }

    /// Opens the answer to `reply`, which starts as `answer`, and gives its id.
    pub(super) fn open(&mut self, reply: Reply<R>, answer: A) -> u64 {
        let id = self.next;
        self.next += 1;
        self.owed.push(Owed {
            id,
            waiting: 0,
            reply,
            answer,
        });
        id
    }

    /// The answer `id` so far, while it is owed.
    pub(super) fn answer_mut(&mut self, id: u64) -> Option<&mut A> {
        self.owed
            .iter_mut()
            .find(|owed| owed.id == id)
            .map(|owed| &mut owed.answer)
    }

    /// The answer `id` waits for one more run.
    pub(super) fn wait(&mut self, id: u64) {
        if let Some(owed) = self.owed.iter_mut().find(|owed| owed.id == id) {
            owed.waiting += 1;
        }
    }

    /// The command of the answer `id` has done what it could at once: sends it when it waits for
    /// no run, or at once with the error that ended the command.
    pub(super) fn close(&mut self, id: u64, done: Result<(), StoreError>) {
        match done {
            Ok(()) => self.send_if_whole(id),
            Err(error) => self.fail(id, error),
        }
    }

    /// A run the answer `id` waited for has ended, and what it came to is in the answer.
    pub(super) fn ended(&mut self, id: u64) {
        if let Some(owed) = self.owed.iter_mut().find(|owed| owed.id == id) {
            owed.waiting = owed.waiting.saturating_sub(1);
        }
        self.send_if_whole(id);
    }

    /// Sends the answer `id` as the error, and owes it no more.
    pub(super) fn fail(&mut self, id: u64, error: StoreError) {
        if let Some(at) = self.owed.iter().position(|owed| owed.id == id) {
            let owed = self.owed.swap_remove(at);
            let _ = owed.reply.send(Err(DispatchError::from(error)));
        }
    }

    fn send_if_whole(&mut self, id: u64) {
        if let Some(at) = self
            .owed
            .iter()
            .position(|owed| owed.id == id && owed.waiting == 0)
        {
            let owed = self.owed.swap_remove(at);
            let _ = owed.reply.send(Ok((self.finish)(owed.answer)));
        }
    }
}
