-- A reviewed folder stays put, even before its first video arrives.
ALTER TABLE movie ADD COLUMN adopted INTEGER NOT NULL DEFAULT 0 CHECK (adopted IN (0, 1));

-- History retries need the numbering under which the release was chosen.
-- For jobs from earlier versions the show's current map is the only one known.
ALTER TABLE series_grab ADD COLUMN scene TEXT NOT NULL DEFAULT '';
UPDATE series_grab SET scene = (SELECT mapping FROM series_scene WHERE series = series_grab.series)
WHERE series IN (SELECT series FROM series_scene);
