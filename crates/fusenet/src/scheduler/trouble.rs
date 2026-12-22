//! What a failing connection or server means for the job: backoff, the penalty box, giving a
//! server up, and giving up on a job that nothing reaches.

use super::*;

impl Scheduler {
    /// A connection could not bring its article. What that says about the segment, the
    /// connection and the server depends on how far it got and on what the failure was.
    pub(super) fn failed(&mut self, conn: ConnId, failed: Failed) -> Result<(), Stop> {
        let now = Instant::now();
        let Some(server_id) = self.slots.get(conn).map(|slot| slot.server) else {
            return Err(internal("a connection that is not in the table failed"));
        };
        let at = server_id.get() as usize;
        self.servers[at].stats.bytes_fetched += failed.wire_bytes;
        let failure = failed.failure;
        let mut backs_off = true;
        let setback = match (&failure, failed.phase) {
            (ServerFailure::AuthFailed(_) | ServerFailure::Protocol(_), Phase::Connecting) => {
                self.disable(server_id, failure.clone())?;
                backs_off = false;
                Setback::Abandoned
            }
            (ServerFailure::ConnectionLimit(_), _) => {
                backs_off = self.connection_limit(conn, server_id, now);
                Setback::Abandoned
            }
            (_, Phase::Connecting | Phase::Unanswered) => Setback::Abandoned,
            (_, Phase::Fetching) => Setback::Transient,
        };
        if backs_off && self.servers[at].usable() {
            self.slot_failed(conn, server_id, &failure, failed.phase, now)?;
        }
        self.setback(failed.segment, server_id, setback)
    }

    /// A connection of `server` failed in a way that may pass: it waits, and so does the
    /// server if this was one failure too many.
    pub(super) fn slot_failed(
        &mut self,
        conn: ConnId,
        server: ServerId,
        failure: &ServerFailure,
        phase: Phase,
        now: Instant,
    ) -> Result<(), Stop> {
        let at = server.get() as usize;
        let Some(slot) = self.slots.get_mut(conn) else {
            return Err(internal("a connection that is not in the table failed"));
        };
        slot.cooling = true;
        slot.failures += 1;
        let in_a_row = slot.failures;
        let key =
            mix(self.seed ^ mix(u64::from(server.get()) << 32 | conn as u64)) ^ u64::from(in_a_row);
        let wait = jittered(self.tuning.backoff(in_a_row), key);
        self.delayed.push(Reverse((now + wait, conn)));
        let verdict = self.servers[at].note_failure(failure, phase, in_a_row, now, &self.tuning);
        if !self.servers[at].reported_failing {
            self.servers[at].reported_failing = true;
            self.warn(JobWarning::ConnectionLost {
                server,
                failure: failure.clone(),
            });
        }
        match verdict {
            Verdict::Retry => {}
            Verdict::Penalise(duration) => {
                self.warn(JobWarning::ServerPenalised { server, duration });
                self.refresh(now);
            }
            Verdict::Disable => self.disable(server, failure.clone())?,
        }
        Ok(())
    }

    /// The server refused a connection for having too many. Returns whether the connection is
    /// to try again, which it does when it is the last one the server allows.
    pub(super) fn connection_limit(
        &mut self,
        conn: ConnId,
        server: ServerId,
        now: Instant,
    ) -> bool {
        let at = server.get() as usize;
        let parked = self.servers[at].note_connection_limit(now, &self.tuning);
        self.warn(JobWarning::ConnectionLimit {
            server,
            connections: self.servers[at].target(),
        });
        if parked && let Some(slot) = self.slots.get_mut(conn) {
            slot.parked = true;
        }
        !parked
    }

    /// The job will not use the server again. What it alone could still serve is lost, and
    /// the job fails if no server is left.
    pub(super) fn disable(&mut self, server: ServerId, failure: ServerFailure) -> Result<(), Stop> {
        let at = server.get() as usize;
        if !self.servers[at].usable() {
            return Ok(());
        }
        self.servers[at].disable(failure.clone());
        self.event(JobEvent::ServerUnavailable {
            server,
            reason: failure,
        });
        self.refresh(Instant::now());
        if self.usable.is_empty() && self.counters.unresolved > self.counters.writing {
            return Err(self.all_servers_failed());
        }
        for segment in self.queue.drain_exhausted(self.usable) {
            let reason = self.table.exhaust(segment)?;
            self.resolve_missing(segment, reason)?;
        }
        Ok(())
    }

    pub(super) fn all_servers_failed(&self) -> Stop {
        let failures = self
            .servers
            .iter()
            .map(|server| {
                let failure = server.last_failure.clone().unwrap_or_else(|| {
                    ServerFailure::Unreachable("no connection could be made".into())
                });
                (server.id(), failure)
            })
            .collect();
        Stop::Failed(JobError::AllServersFailed { failures })
    }

    /// Fails the job when nothing has come in for too long while there is still work: every
    /// server it could use is backing off, in the penalty box, failing every request, or holding
    /// a connection open in silence. A byte of an article counts, however long the article
    /// takes, and so does a writer at work: the connections wait for it, so a disk that stalls
    /// makes the servers look silent. Looked at on the progress tick, so the limit is kept to a
    /// fifth of a second.
    pub(super) fn check_stall(&mut self) -> Result<(), Stop> {
        let heard = self.heard.load(Ordering::Relaxed);
        let at_disk = self
            .writers_busy
            .iter()
            .any(|busy| busy.load(Ordering::Relaxed));
        if heard != self.heard_seen || at_disk {
            self.heard_seen = heard;
            self.last_progress = Instant::now();
        }
        if self.state != JobState::Downloading || self.counters.unresolved == 0 {
            return Ok(());
        }
        if self.rate_wait.is_some() {
            self.last_progress = Instant::now();
            return Ok(());
        }
        if Instant::now().duration_since(self.last_progress) < self.tuning.stall_limit {
            return Ok(());
        }
        let stuck: Vec<ServerId> = self
            .servers
            .iter()
            .filter(|server| server.usable())
            .map(ServerState::id)
            .collect();
        for server in stuck {
            let reason = self.servers[server.get() as usize]
                .last_failure
                .get_or_insert_with(|| ServerFailure::Unreachable("nothing arrived".into()))
                .clone();
            self.event(JobEvent::ServerUnavailable { server, reason });
        }
        Err(self.all_servers_failed())
    }

    /// Lets connections that a full server cost the job try again, when that is due.
    pub(super) fn regain_connections(&mut self, now: Instant) {
        for at in 0..self.servers.len() {
            let more = self.servers[at].regain(now, &self.tuning);
            let server = self.servers[at].id();
            let parked: Vec<ConnId> = (0..self.slots.len())
                .filter(|&conn| self.slots[conn].parked && self.slots[conn].server == server)
                .take(usize::from(more))
                .collect();
            for conn in parked {
                self.slots[conn].parked = false;
                self.offer(conn);
            }
        }
    }

    /// When the scheduler next has something to do without being told: a connection leaves its
    /// backoff or may try a server that was full again, a server leaves the penalty box, or the
    /// speed limit lets the next article go.
    pub(super) fn next_wake(&self) -> Option<Instant> {
        let backoffs = self.delayed.peek().map(|Reverse((at, _))| *at);
        let penalties = self.servers.iter().filter_map(ServerState::penalty_until);
        backoffs
            .into_iter()
            .chain(penalties)
            .chain(self.servers.iter().filter_map(ServerState::regain_at))
            .chain(self.rate_wait)
            .min()
    }
}
