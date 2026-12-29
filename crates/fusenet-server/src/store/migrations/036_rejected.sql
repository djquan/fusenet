-- Samples expire with their search, including when a title is removed.
ALTER TABLE movie_search ADD COLUMN rejected TEXT;
ALTER TABLE series_search ADD COLUMN rejected TEXT;
