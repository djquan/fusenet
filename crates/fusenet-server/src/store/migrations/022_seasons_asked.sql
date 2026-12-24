-- A show that an app asked for by its seasons (Seerr, through Sonarr's API).

-- 1: an episode that TVmaze adds goes as its season does, and monitor_new is for a season that
-- starts later. 0: monitor_new is for every episode that TVmaze adds.
ALTER TABLE series ADD COLUMN by_season INTEGER NOT NULL DEFAULT 0 CHECK (by_season IN (0, 1));
