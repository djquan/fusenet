-- Upgrades and Replace (docs/features/plan.md). A show says whether a lower resolution is taken
-- until the wanted one is found, off for every show there is. An episode remembers when its first
-- file and its present one came, and of which release, and a file that was replaced is kept for a
-- week. The files that are here have no first time, so none of them is ever upgraded by itself.

ALTER TABLE series ADD COLUMN upgrade INTEGER NOT NULL DEFAULT 0 CHECK (upgrade IN (0, 1));

ALTER TABLE episode ADD COLUMN file_revision INTEGER NOT NULL DEFAULT 1;  -- 2 for a PROPER or REPACK
ALTER TABLE episode ADD COLUMN file_release  TEXT;     -- the release it came from; NULL for one found on the disk
ALTER TABLE episode ADD COLUMN file_first    INTEGER;  -- when the first file came: the window of upgrades counts from it
ALTER TABLE episode ADD COLUMN file_at       INTEGER;  -- when this file came
ALTER TABLE episode ADD COLUMN replace_asked INTEGER;  -- when a person asked for another file in its place

UPDATE episode SET (file_release, file_at) = (
  SELECT g.title, g.settled FROM series_grab_episode ge JOIN series_grab g ON g.nzo_id = ge.nzo_id
   WHERE ge.episode = episode.id AND g.settled IS NOT NULL
     AND (g.outcome = 'imported' OR g.outcome LIKE 'no video for %')
   ORDER BY g.settled DESC, g.grabbed DESC, g.nzo_id DESC LIMIT 1)
 WHERE file IS NOT NULL;

CREATE INDEX episode_arrived ON episode (file_at) WHERE file_at IS NOT NULL;

ALTER TABLE series_grab ADD COLUMN revision INTEGER NOT NULL DEFAULT 1;

-- The files that gave way to another, of episodes and movies.
CREATE TABLE replaced_file (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  library      TEXT NOT NULL,        -- the library's folder when the file gave way
  path         TEXT NOT NULL,        -- where the file was, below it
  size         INTEGER NOT NULL,     -- as fusenet recorded it: a file of another size is not touched
  at           INTEGER NOT NULL,     -- when it gave way
  moved        INTEGER               -- when it went to <library>/.fusenet/replaced/<id>/; NULL while it is to go
);
