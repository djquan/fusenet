-- The Wanted and Upcoming pages of Series read the episodes of every show by air date: those that
-- aired and are still missing, newest first, and those about to air, soonest first. Each index
-- holds only the episodes its page can list (monitored, numbered, and for Wanted with no file), so
-- a page walks what it shows and not every show's every episode.
CREATE INDEX episode_missing ON episode (aired)
  WHERE file IS NULL AND monitored = 1 AND number IS NOT NULL;
CREATE INDEX episode_airs ON episode (aired) WHERE monitored = 1 AND number IS NOT NULL;
