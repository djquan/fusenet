-- What a movie's import is putting in the library (docs/features/plan.md, Upgrades and Replace), said
-- before the file is there: only a file a row names so is taken for fusenet's own by an import that
-- runs again. Both are NULL but while an import is under way.
ALTER TABLE movie_grab ADD COLUMN placing      TEXT;     -- the path below the library
ALTER TABLE movie_grab ADD COLUMN placing_size INTEGER;  -- the size of the video that goes there

-- When a person was told that the watcher gave the movie up; NULL again once something is new.
ALTER TABLE movie ADD COLUMN gave_up INTEGER;

-- Nothing says who placed the files that are recorded already, so none has a window of upgrades.
UPDATE movie SET file_first = NULL;
