-- Why an indexer is held, beside disabled_until, so the web UI can say it: 'auth' (its key was
-- refused; disabled_until is the largest integer, and only an edit or a test lifts it),
-- 'backoff' (it failed to answer, failures times in a row) or 'limit' (it said its request
-- limit is reached). NULL when disabled_until is. A hold of a version without the column had no
-- kind; it is read the way that version kept it: the largest integer is a refused key, a hold
-- with failures is a backoff, and one with none is a limit, which does not count a failure.
ALTER TABLE indexer_state ADD COLUMN hold_kind TEXT CHECK (hold_kind IN ('auth', 'backoff', 'limit'));

UPDATE indexer_state SET hold_kind = CASE
    WHEN disabled_until = 9223372036854775807 THEN 'auth'
    WHEN failures > 0 THEN 'backoff'
    ELSE 'limit'
  END
WHERE disabled_until IS NOT NULL;
