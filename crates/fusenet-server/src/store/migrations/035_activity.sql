-- A successful settlement may have kept the existing file. Preserve the
-- decision at the point of import instead of guessing from the current path.
ALTER TABLE movie_grab ADD COLUMN filing TEXT;
ALTER TABLE series_grab ADD COLUMN filing TEXT;
CREATE INDEX movie_search_history ON movie_search(movie, id DESC);
