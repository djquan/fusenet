-- Daily shows and anime, and the days of the calendar (docs/features/plan.md). `aired` is an
-- instant, so the day an episode airs where it airs, which names the releases of a daily show, is
-- kept beside it, with whether TVmaze gives a time of day at all: a calendar shows the ones it does
-- not as a whole day.

ALTER TABLE series ADD COLUMN numbering TEXT
  CHECK (numbering IN ('seasons', 'daily', 'absolute'));  -- NULL until TVmaze's answer was read for it
ALTER TABLE episode ADD COLUMN airdate TEXT;              -- YYYY-MM-DD, NULL when unknown
ALTER TABLE episode ADD COLUMN timed INTEGER NOT NULL DEFAULT 1 CHECK (timed IN (0, 1));

-- Every show is read from TVmaze again at the next step, which fills the new columns.
UPDATE series SET refreshed = NULL;
