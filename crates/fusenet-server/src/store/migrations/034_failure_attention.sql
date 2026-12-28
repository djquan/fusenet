-- Acknowledgement belongs to one failure, never to the whole History page.
ALTER TABLE job ADD COLUMN dismissed_failure INTEGER;
CREATE INDEX job_attention ON job(archived, finished DESC, id DESC)
  WHERE phase = 'finished' AND outcome = 'failed' AND dismissed_failure IS NOT finished;
DELETE FROM meta WHERE key = 'failed_seen';

-- A script retry can reuse a job and finish in the same second.
CREATE TRIGGER reset_failure AFTER UPDATE OF phase ON job
WHEN OLD.dismissed_failure IS NOT NULL AND NEW.phase <> 'finished'
BEGIN
  UPDATE job SET dismissed_failure = NULL WHERE id = NEW.id;
END;

-- A replacement must be a new file placed by Fusenet. An older copy, a
-- library scan or a partially replaced pack cannot resolve a failure.
CREATE VIEW replaced_failure AS
SELECT j.nzo_id FROM job j
WHERE j.phase = 'finished' AND j.outcome = 'failed' AND j.dismissed_failure IS NOT j.finished
AND (
  EXISTS (SELECT 1 FROM movie_grab g JOIN movie m ON m.id = g.movie
          WHERE g.nzo_id = j.nzo_id AND m.file IS NOT NULL AND m.file_placed = 1
            AND m.file_at >= j.finished)
  OR (
    EXISTS (SELECT 1 FROM series_grab_episode WHERE nzo_id = j.nzo_id)
    AND NOT EXISTS (
      SELECT 1 FROM series_grab_episode g JOIN episode e ON e.id = g.episode
      WHERE g.nzo_id = j.nzo_id AND (e.file IS NULL OR e.file_placed = 0
        OR e.file_at IS NULL OR e.file_at < j.finished)
    )
  )
);

UPDATE job SET dismissed_failure = finished WHERE nzo_id IN (SELECT nzo_id FROM replaced_failure);

CREATE TRIGGER resolve_movie_failure AFTER UPDATE OF file_at ON movie
WHEN NEW.file_placed = 1 AND NEW.file IS NOT NULL
BEGIN
  UPDATE job SET dismissed_failure = finished WHERE nzo_id IN (
    SELECT nzo_id FROM movie_grab JOIN replaced_failure USING (nzo_id) WHERE movie = NEW.id
  );
END;

CREATE TRIGGER resolve_episode_failure AFTER UPDATE OF file_at ON episode
WHEN NEW.file_placed = 1 AND NEW.file IS NOT NULL
BEGIN
  UPDATE job SET dismissed_failure = finished WHERE nzo_id IN (
    SELECT nzo_id FROM series_grab_episode JOIN replaced_failure USING (nzo_id) WHERE episode = NEW.id
  );
END;
