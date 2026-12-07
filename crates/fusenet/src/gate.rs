//! The download gate: one job downloads at a time, so no server sees more connections than its
//! limit, and a job whose post-processing needs PAR2 recovery volumes borrows the slot from the
//! job that downloads.
//!
//! `docs/web-server/models/gate/DownloadGate.tla` is the model this follows, method for method
//! (`request`, `yielded`, `leave`), and its README has what TLC checked. A job holds a [`Seat`]
//! from its request until it drops it, and reads its [`Turn`] wherever it waits:
//!
//! ```text
//!               Go                    a recovery request: Yield
//!   waiting ─────────▶ downloading ───────────────────────────────▶ yielding
//!      │                 ▲     │                                      │ connections closed:
//!      │ Yield           │     │ done: drop the seat                  │ yielded()
//!      │ (granted while  │ Go  ▼                                      ▼
//!      │  a recovery     │   the next waiter, recovery first      yielded ── the slot is lent
//!      │  request waits) │                                          │        to the recovery job
//!      └─ yielded() ─────┴──────────── Go: the borrower dropped ────┘
//!                                       its seat
//! ```
//!
//! A holder is told to yield only by a recovery request, and only while it downloads; a recovery
//! job is never told to yield. A user's resume never reaches the gate: only `Go` reopens
//! connections, so a yielded holder and a borrower never both hold them.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;

/// What a job may do with the download slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Turn {
    /// The slot is another job's.
    Wait,
    /// Download.
    Go,
    /// Hand out no more articles, close the connections, then call [`Seat::yielded`]. A job
    /// with no connection open calls it at once.
    Yield,
}

/// Why a job asks for the slot. Recovery requests go before fresh ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Class {
    /// Post-processing needs recovery volumes.
    Recovery,
    /// A job's own download.
    Fresh,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HolderState {
    Downloading,
    /// Told to yield; its connections are still open.
    Yielding,
    /// Its connections are closed and the slot is lent, or about to be.
    Yielded,
}

struct Entry {
    seat: u64,
    class: Class,
    turn: watch::Sender<Turn>,
}

impl Entry {
    fn tell(&self, turn: Turn) {
        self.turn.send_replace(turn);
    }
}

#[derive(Default)]
struct GateState {
    holder: Option<(Entry, HolderState)>,
    /// The recovery job the yielded holder lent the slot to.
    borrower: Option<Entry>,
    /// Recovery requests first, each class in the order it came.
    waiters: VecDeque<Entry>,
    seats: u64,
}

impl GateState {
    fn free(&self) -> bool {
        self.holder.is_none() && self.borrower.is_none()
    }

    fn enqueue(&mut self, entry: Entry) {
        let after = self
            .waiters
            .iter()
            .take_while(|waiter| waiter.class <= entry.class)
            .count();
        self.waiters.insert(after, entry);
    }

    /// A free gate goes to the first waiter.
    fn promote(&mut self) {
        if self.free()
            && let Some(next) = self.waiters.pop_front()
        {
            next.tell(Turn::Go);
            self.holder = Some((next, HolderState::Downloading));
        }
    }

    fn recovery_first(&self) -> bool {
        self.waiters
            .front()
            .is_some_and(|waiter| waiter.class == Class::Recovery)
    }

    /// Lends the slot to the first waiter, which is a recovery request.
    fn lend(&mut self) {
        if let Some(borrower) = self.waiters.pop_front() {
            borrower.tell(Turn::Go);
            self.borrower = Some(borrower);
        }
    }

    /// Gives the slot back to the yielded holder.
    fn give_back(&mut self) {
        if let Some((holder, state)) = &mut self.holder {
            *state = HolderState::Downloading;
            holder.tell(Turn::Go);
        }
    }

    fn request(&mut self, class: Class) -> (u64, watch::Receiver<Turn>) {
        self.seats += 1;
        let seat = self.seats;
        let (turn, receiver) = watch::channel(Turn::Wait);
        self.enqueue(Entry { seat, class, turn });
        self.promote();
        if class == Class::Recovery
            && let Some((holder, state)) = &mut self.holder
            && holder.seat != seat
            && holder.class == Class::Fresh
            && *state == HolderState::Downloading
        {
            *state = HolderState::Yielding;
            holder.tell(Turn::Yield);
        }
        (seat, receiver)
    }

    fn yielded(&mut self, seat: u64) {
        let lend = self.recovery_first();
        let Some((holder, state)) = &mut self.holder else {
            return;
        };
        if holder.seat != seat || *state != HolderState::Yielding {
            return;
        }
        if lend {
            *state = HolderState::Yielded;
            holder.tell(Turn::Wait);
            self.lend();
        } else {
            self.give_back();
        }
    }

    fn leave(&mut self, seat: u64) {
        if self
            .borrower
            .as_ref()
            .is_some_and(|entry| entry.seat == seat)
        {
            self.borrower = None;
            if self.holder.is_none() {
                self.promote();
            } else if self.recovery_first() {
                self.lend();
            } else {
                self.give_back();
            }
        } else if self
            .holder
            .as_ref()
            .is_some_and(|(entry, _)| entry.seat == seat)
        {
            self.holder = None;
            self.promote();
        } else {
            self.waiters.retain(|waiter| waiter.seat != seat);
        }
    }
}

/// Replaces a one-permit semaphore: one holder downloads, and waiters are ordered by class, then
/// by arrival.
#[derive(Default)]
pub(crate) struct DownloadGate {
    state: Mutex<GateState>,
}

impl DownloadGate {
    fn locked(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks for the slot. The seat's turn says `Go` once the job has it.
    pub(crate) fn request(self: &Arc<Self>, class: Class) -> Seat {
        let (id, turn) = self.locked().request(class);
        Seat {
            gate: Arc::clone(self),
            id,
            turn,
        }
    }
}

/// A job's place at the gate. Dropping it leaves the gate, whatever the job held there or
/// waited for.
pub(crate) struct Seat {
    gate: Arc<DownloadGate>,
    id: u64,
    turn: watch::Receiver<Turn>,
}

impl Seat {
    /// The latest turn, which marks it seen.
    pub(crate) fn turn(&mut self) -> Turn {
        *self.turn.borrow_and_update()
    }

    /// Completes when the turn changes after the last [`turn`](Self::turn).
    pub(crate) async fn changed(&mut self) {
        // The gate keeps the sender as long as the seat is in it, which is until it is dropped.
        if self.turn.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }

    /// The job has closed its connections after a [`Turn::Yield`].
    pub(crate) fn yielded(&self) {
        self.gate.locked().yielded(self.id);
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        self.gate.locked().leave(self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate() -> Arc<DownloadGate> {
        Arc::new(DownloadGate::default())
    }

    #[test]
    fn the_first_request_goes_and_the_next_waits_until_it_leaves() {
        let gate = gate();
        let mut a = gate.request(Class::Fresh);
        let mut b = gate.request(Class::Fresh);
        assert_eq!((a.turn(), b.turn()), (Turn::Go, Turn::Wait));
        drop(a);
        assert_eq!(b.turn(), Turn::Go);
    }

    #[test]
    fn fresh_waiters_go_in_the_order_they_came() {
        let gate = gate();
        let a = gate.request(Class::Fresh);
        let mut seats: Vec<Seat> = (0..3).map(|_| gate.request(Class::Fresh)).collect();
        drop(a);
        assert_eq!(seats[0].turn(), Turn::Go);
        assert_eq!((seats[1].turn(), seats[2].turn()), (Turn::Wait, Turn::Wait));
        seats.remove(0);
        assert_eq!((seats[0].turn(), seats[1].turn()), (Turn::Go, Turn::Wait));
    }

    #[test]
    fn a_recovery_request_on_a_free_gate_goes_at_once() {
        let gate = gate();
        let mut recovery = gate.request(Class::Recovery);
        assert_eq!(recovery.turn(), Turn::Go);
        let mut fresh = gate.request(Class::Fresh);
        assert_eq!(
            fresh.turn(),
            Turn::Wait,
            "a recovery holder is not told to yield"
        );
        assert_eq!(recovery.turn(), Turn::Go);
    }

    #[test]
    fn a_recovery_request_borrows_the_slot_and_gives_it_back() {
        let gate = gate();
        let mut holder = gate.request(Class::Fresh);
        let mut fresh = gate.request(Class::Fresh);
        let mut recovery = gate.request(Class::Recovery);
        assert_eq!(holder.turn(), Turn::Yield);
        assert_eq!(
            recovery.turn(),
            Turn::Wait,
            "nothing is lent until the holder yields"
        );
        holder.yielded();
        assert_eq!(
            (holder.turn(), recovery.turn(), fresh.turn()),
            (Turn::Wait, Turn::Go, Turn::Wait)
        );
        drop(recovery);
        assert_eq!(holder.turn(), Turn::Go, "the slot goes back to the holder");
        assert_eq!(fresh.turn(), Turn::Wait);
    }

    #[test]
    fn recovery_requests_go_before_fresh_ones_that_came_first() {
        let gate = gate();
        let holder = gate.request(Class::Recovery);
        let mut fresh = gate.request(Class::Fresh);
        let mut recovery = gate.request(Class::Recovery);
        drop(holder);
        assert_eq!((recovery.turn(), fresh.turn()), (Turn::Go, Turn::Wait));
    }

    #[test]
    fn a_holder_told_to_yield_keeps_the_slot_when_the_request_leaves_first() {
        let gate = gate();
        let mut holder = gate.request(Class::Fresh);
        let recovery = gate.request(Class::Recovery);
        assert_eq!(holder.turn(), Turn::Yield);
        drop(recovery);
        holder.yielded();
        assert_eq!(holder.turn(), Turn::Go);
    }

    #[test]
    fn a_holder_that_ends_while_it_yields_hands_the_slot_to_the_recovery_request() {
        let gate = gate();
        let holder = gate.request(Class::Fresh);
        let mut fresh = gate.request(Class::Fresh);
        let mut recovery = gate.request(Class::Recovery);
        drop(holder);
        assert_eq!((recovery.turn(), fresh.turn()), (Turn::Go, Turn::Wait));
        drop(recovery);
        assert_eq!(fresh.turn(), Turn::Go);
    }

    #[test]
    fn a_holder_that_ends_while_its_slot_is_lent_is_not_given_it_back() {
        let gate = gate();
        let holder = gate.request(Class::Fresh);
        let mut fresh = gate.request(Class::Fresh);
        let mut recovery = gate.request(Class::Recovery);
        holder.yielded();
        assert_eq!(recovery.turn(), Turn::Go);
        drop(holder);
        assert_eq!(fresh.turn(), Turn::Wait, "the borrower still has the slot");
        drop(recovery);
        assert_eq!(fresh.turn(), Turn::Go, "then the next waiter has it");
    }

    /// The path TLC found: the slot comes back to a yielded holder, and a second recovery
    /// request tells it to yield again before it heard. Reading the latest turn, it sees `Yield`
    /// and yields at once, and the second request gets the slot.
    #[test]
    fn a_holder_told_to_yield_again_before_it_heard_of_the_give_back_yields_again() {
        let gate = gate();
        let mut holder = gate.request(Class::Fresh);
        let first = gate.request(Class::Recovery);
        assert_eq!(holder.turn(), Turn::Yield);
        holder.yielded();
        assert_eq!(holder.turn(), Turn::Wait);
        drop(first);
        let mut second = gate.request(Class::Recovery);
        assert_eq!(holder.turn(), Turn::Yield, "the give-back it never saw");
        holder.yielded();
        assert_eq!((holder.turn(), second.turn()), (Turn::Wait, Turn::Go));
        drop(second);
        assert_eq!(holder.turn(), Turn::Go);
    }

    #[test]
    fn a_waiter_that_leaves_is_never_granted() {
        let gate = gate();
        let holder = gate.request(Class::Fresh);
        let gone = gate.request(Class::Fresh);
        let mut next = gate.request(Class::Fresh);
        drop(gone);
        drop(holder);
        assert_eq!(next.turn(), Turn::Go);
    }

    #[test]
    fn a_yield_from_a_seat_that_is_not_yielding_changes_nothing() {
        let gate = gate();
        let mut holder = gate.request(Class::Fresh);
        let mut waiter = gate.request(Class::Fresh);
        holder.yielded();
        waiter.yielded();
        assert_eq!((holder.turn(), waiter.turn()), (Turn::Go, Turn::Wait));
    }

    #[tokio::test]
    async fn a_seat_wakes_when_its_turn_changes() {
        let gate = gate();
        let holder = gate.request(Class::Fresh);
        let mut waiter = gate.request(Class::Fresh);
        assert_eq!(waiter.turn(), Turn::Wait);
        let woken = tokio::spawn(async move {
            waiter.changed().await;
            waiter.turn()
        });
        drop(holder);
        assert_eq!(woken.await.unwrap(), Turn::Go);
    }
}
