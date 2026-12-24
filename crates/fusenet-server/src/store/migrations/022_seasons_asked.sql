-- A show that an app asked for by its seasons (Seerr, through Sonarr's API).

-- The seasons that are wanted as a whole: an app asked for one, or a person turned it on. An episode
-- that TVmaze adds to one is monitored. One that TVmaze lists no more stays here. A show from before
-- has none, and takes new episodes as it did.
CREATE TABLE series_asked (
  series  INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
  season  INTEGER NOT NULL,
  PRIMARY KEY (series, season)
) WITHOUT ROWID;

-- 1: monitor_new is for a season that starts later. 0: it is for every episode that TVmaze adds.
ALTER TABLE series ADD COLUMN by_season INTEGER NOT NULL DEFAULT 0 CHECK (by_season IN (0, 1));

-- 1: TVmaze says no TheTVDB id of the show any more, and tvdb is the last it said.
ALTER TABLE series ADD COLUMN tvdb_kept INTEGER NOT NULL DEFAULT 0 CHECK (tvdb_kept IN (0, 1));
